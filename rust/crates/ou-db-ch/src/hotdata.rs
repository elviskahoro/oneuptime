//! Hotdata backend: OneUptime's analytics tables on Hotdata instead of
//! ClickHouse, selected with `CLICKHOUSE_BACKEND=hotdata`.
//!
//! The query compiler in this crate keeps emitting ClickHouse SQL with
//! `{name:Type}` placeholders. On this backend the SQL runs through
//! Hotdata's `clickhouse` dialect transpiler (`POST /v1/query` with
//! `dialect: "clickhouse"`), its `{name:Type}` placeholders are bound
//! server-side from `params`, and inserts are NDJSON uploads followed by
//! a load (`replace` for a new table, `append` after). This mirrors the
//! Langfuse and ClickStack ports: same client surface, ClickHouse stays
//! the default, and the dialect gaps are rewritten in
//! [`rewrite_for_hotdata`] until upstream closes them.
//!
//! Tables keep their ClickHouse *Distributed* names (`LogItemV3`); the
//! `*Local` storage names and `<database>.` qualifiers are rewritten
//! away. DDL, row-deletion mutations, `system.*` reads and
//! AggregateFunction state columns are not supported on this backend:
//! schema comes from [`ClickHouseClient::bootstrap_hotdata_tables`],
//! which creates each storage table from one sample row built from the
//! baseline column definitions and deletes that row by its ORDER BY key.

use crate::client::{ClickHouseClient, ClickHouseError};
use crate::schema::{BaselineObject, ClickHouseBaseline};
use ou_config::{ConfigWarning, EnvSource};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

/// Where Hotdata's API lives when `HOTDATA_API_URL` is unset.
pub const DEFAULT_HOTDATA_API_URL: &str = "https://api.hotdata.dev/v1";

/// Hotdata tenant a `CLICKHOUSE_BACKEND=hotdata` client talks to.
#[derive(Clone)]
pub struct HotdataConfig {
    /// API base URL (`HOTDATA_API_URL`, default [`DEFAULT_HOTDATA_API_URL`]).
    pub api_url: String,
    /// API key, sent as a Bearer token (`HOTDATA_API_KEY`).
    pub api_key: String,
    /// Workspace id (`HOTDATA_WORKSPACE_ID`, or `HOTDATA_WORKSPACE`).
    pub workspace_id: String,
    /// Instant database id queries run inside (`HOTDATA_DATABASE_ID`, or
    /// `HOTDATA_DATABASE`).
    pub database_id: String,
}

impl std::fmt::Debug for HotdataConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HotdataConfig")
            .field("api_url", &self.api_url)
            .field("api_key", &"<redacted>")
            .field("workspace_id", &self.workspace_id)
            .field("database_id", &self.database_id)
            .finish()
    }
}

impl HotdataConfig {
    /// The Hotdata config `env` selects, when `CLICKHOUSE_BACKEND=hotdata`:
    /// `HOTDATA_API_KEY`, `HOTDATA_WORKSPACE_ID` and `HOTDATA_DATABASE_ID`
    /// are required (the `HOTDATA_WORKSPACE` / `HOTDATA_DATABASE` spellings
    /// ClickStack uses also count); `HOTDATA_API_URL` defaults to
    /// [`DEFAULT_HOTDATA_API_URL`]. Missing pieces are warnings, and the
    /// calls then fail with Hotdata's own answer instead of silently
    /// falling back to ClickHouse.
    pub fn from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Option<Self> {
        if env.get_non_empty("CLICKHOUSE_BACKEND").as_deref() != Some("hotdata") {
            return None;
        }
        let need = |name: &str, aliases: &[&str], warnings: &mut Vec<ConfigWarning>| {
            for key in std::iter::once(&name).chain(aliases) {
                if let Some(value) = env.get_non_empty(key) {
                    return value;
                }
            }
            warnings.push(ConfigWarning {
                key: "CLICKHOUSE_BACKEND".to_string(),
                message: format!(
                    "CLICKHOUSE_BACKEND=hotdata needs {name} (or {})",
                    aliases.join("/")
                ),
            });
            String::new()
        };
        Some(Self {
            api_url: env
                .get_non_empty("HOTDATA_API_URL")
                .unwrap_or_else(|| DEFAULT_HOTDATA_API_URL.to_string())
                .trim_end_matches('/')
                .to_string(),
            api_key: need("HOTDATA_API_KEY", &[], warnings),
            workspace_id: need("HOTDATA_WORKSPACE_ID", &["HOTDATA_WORKSPACE"], warnings),
            database_id: need("HOTDATA_DATABASE_ID", &["HOTDATA_DATABASE"], warnings),
        })
    }
}

/// Whether `env` selects the Hotdata backend.
pub fn env_selects_hotdata(env: &EnvSource) -> bool {
    env.get_non_empty("CLICKHOUSE_BACKEND").as_deref() == Some("hotdata")
}

/// Hotdata's answer to `POST /v1/query`.
#[derive(Debug, Deserialize)]
struct HotdataQueryResponse {
    columns: Vec<String>,
    rows: Vec<Vec<Value>>,
}

fn protocol(said: String) -> ClickHouseError {
    ClickHouseError::Protocol(said)
}

// ---------------------------------------------------------------------------
// Baseline table names: storage (`LogItemV3Local`) -> its Distributed
// table (`LogItemV3`), the name the Hotdata table carries.
// ---------------------------------------------------------------------------

struct TableNames {
    distributed: BTreeSet<String>,
    /// Lowercased distributed names: the names Hotdata tables carry.
    distributed_lower: BTreeSet<String>,
    storage_to_distributed: BTreeMap<String, String>,
}

fn table_names() -> &'static TableNames {
    static NAMES: OnceLock<TableNames> = OnceLock::new();
    NAMES.get_or_init(|| {
        let mut distributed = BTreeSet::new();
        let mut storage_to_distributed = BTreeMap::new();
        if let Ok(baseline) = ClickHouseBaseline::embedded() {
            for object in baseline.objects() {
                let name = object.name();
                if object.is_distributed() {
                    distributed.insert(name.to_string());
                } else if object.is_storage_table() {
                    if let Some(public) = name.strip_suffix("Local") {
                        storage_to_distributed.insert(name.to_string(), public.to_string());
                    }
                }
            }
        }
        let distributed_lower = distributed.iter().map(|name| name.to_lowercase()).collect();
        TableNames {
            distributed,
            distributed_lower,
            storage_to_distributed,
        }
    })
}

/// The Hotdata table `table` (`<name>`, `<db>.<name>` or a `*Local`
/// storage name) is loaded into: its Distributed/public name, lowercased
/// — Hotdata lowercases table names on load and only answers to the
/// lowercase name afterwards (verified live; Langfuse's tables are
/// already lowercase snake_case and never hit this).
pub fn hotdata_table_name(table: &str) -> String {
    let bare = table
        .rsplit('.')
        .next()
        .unwrap_or(table)
        .trim()
        .trim_matches('`')
        .trim_matches('"');
    let names = table_names();
    if let Some(public) = names.storage_to_distributed.get(bare) {
        return public.to_lowercase();
    }
    bare.to_lowercase()
}

// ---------------------------------------------------------------------------
// SQL rewrites for gaps in Hotdata's clickhouse dialect. Each maps to an
// upstream hotdata-dev/hotdata-cli issue; delete a rewrite when it closes.
// Ported from the Langfuse and ClickStack forks.
// ---------------------------------------------------------------------------

/// Split `sql` into string-literal and plain pieces, as the TS ports do.
fn split_quoted(sql: &str) -> Vec<(String, bool)> {
    let bytes = sql.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    let mut buf_start = 0;
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            if buf_start < i {
                out.push((sql[buf_start..i].to_string(), false));
            }
            let mut j = i + 1;
            while j < bytes.len() {
                if bytes[j] == b'\\' {
                    j += 2;
                } else if bytes[j] == b'\'' && bytes.get(j + 1) == Some(&b'\'') {
                    j += 2;
                } else if bytes[j] == b'\'' {
                    break;
                } else {
                    j += 1;
                }
            }
            let end = (j + 1).min(bytes.len());
            out.push((sql[i..end].to_string(), true));
            i = end;
            buf_start = end;
        } else {
            i += 1;
        }
    }
    if buf_start < bytes.len() {
        out.push((sql[buf_start..].to_string(), false));
    }
    out
}

/// Hide string literals behind `\0N\0` placeholders.
fn hide_literals(sql: &str) -> (String, Vec<String>) {
    let mut lits = Vec::new();
    let mut out = String::with_capacity(sql.len());
    for (text, quoted) in split_quoted(sql) {
        if quoted {
            out.push('\u{0}');
            out.push_str(&lits.len().to_string());
            out.push('\u{0}');
            lits.push(text);
        } else {
            out.push_str(&text);
        }
    }
    (out, lits)
}

fn restore_literals(text: &str, lits: &[String]) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('\u{0}') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('\u{0}') else {
            out.push('\u{0}');
            break;
        };
        match after[..close].parse::<usize>() {
            Ok(index) if lits.get(index).is_some() => {
                out.push_str(&lits[index]);
                rest = &after[close + 1..];
            }
            _ => {
                out.push('\u{0}');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Split the top-level comma-separated args starting just after `(` at
/// `start` (byte index of the first arg char). Returns the args and the
/// byte index of the closing bracket.
fn parse_args(s: &str, start: usize) -> Option<(Vec<String>, usize)> {
    let bytes = s.as_bytes();
    let mut args = Vec::new();
    let mut depth = 0i32;
    let mut cur_start = start;
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => {
                if depth == 0 {
                    args.push(s[cur_start..i].trim().to_string());
                    return Some((args, i));
                }
                depth -= 1;
            }
            b',' if depth == 0 => {
                args.push(s[cur_start..i].trim().to_string());
                i += 1;
                cur_start = i;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Replace calls `name(a, b)` (case-insensitive, word-boundaried) using
/// `f`, recursing into the args so nested same-name calls rewrite too.
fn rewrite_call(s: &str, name: &str, arity: usize, f: &dyn Fn(&[String]) -> String) -> String {
    let lower = s.to_ascii_lowercase();
    let needle = name.to_ascii_lowercase();
    let mut out = String::with_capacity(s.len());
    let mut rest_start = 0;
    let mut search = 0;
    while let Some(rel) = lower[search..].find(&needle) {
        let at = search + rel;
        let before_ok = at == 0 || !is_ident_byte(s.as_bytes()[at - 1]);
        let mut open = at + needle.len();
        while open < s.len() && s.as_bytes()[open].is_ascii_whitespace() {
            open += 1;
        }
        if !before_ok || s.as_bytes().get(open) != Some(&b'(') {
            search = at + needle.len();
            continue;
        }
        let Some((args, end)) = parse_args(s, open + 1) else {
            search = open + 1;
            continue;
        };
        if args.len() != arity {
            out.push_str(&s[rest_start..open]);
            rest_start = open;
            search = open;
            continue;
        }
        let args: Vec<String> = args
            .iter()
            .map(|a| rewrite_call(a, name, arity, f))
            .collect();
        out.push_str(&s[rest_start..at]);
        out.push_str(&f(&args));
        rest_start = end + 1;
        search = rest_start;
    }
    out.push_str(&s[rest_start..]);
    out
}

/// `x [NOT] IN ({p:Array(T)})` / `x [NOT] IN {p:Array(T)}` ->
/// `[NOT] has({p:Array(T)}, x)` (hotdata-cli#408: the IN form fails type
/// coercion; `has(array, x)` is equivalent for one array parameter).
/// Hand scan over the literal-hidden text; returns the input unchanged
/// when no such shape is found.
fn rewrite_in_array_param(s: &str) -> String {
    let bytes = s.as_bytes();
    let lower = s.to_ascii_lowercase();
    let mut out = String::with_capacity(s.len());
    let mut copied = 0;
    let mut search = 0;
    while let Some(rel) = lower[search..].find(" in ") {
        let in_at = search + rel + 1;
        // LHS: identifier chain ending just before ` IN`.
        let mut lhs_end = in_at;
        while lhs_end > copied && bytes[lhs_end - 1].is_ascii_whitespace() {
            lhs_end -= 1;
        }
        let mut lhs_start = lhs_end;
        while lhs_start > copied {
            let b = bytes[lhs_start - 1];
            if is_ident_byte(b) || matches!(b, b'.' | b'"' | b'`') {
                lhs_start -= 1;
            } else {
                break;
            }
        }
        if lhs_start == lhs_end {
            search = in_at + 2;
            continue;
        }
        let mut lhs = s[lhs_start..lhs_end].to_string();
        let mut negated = false;
        if lhs.eq_ignore_ascii_case("not") {
            // `x NOT IN ...`: the chain scan stopped at NOT; the real LHS
            // is the identifier chain before it.
            negated = true;
            let mut start = lhs_start;
            while start > copied && bytes[start - 1].is_ascii_whitespace() {
                start -= 1;
            }
            while start > copied {
                let b = bytes[start - 1];
                if is_ident_byte(b) || matches!(b, b'.' | b'"' | b'`') {
                    start -= 1;
                } else {
                    break;
                }
            }
            if start == lhs_start {
                search = in_at + 2;
                continue;
            }
            lhs_start = start;
            lhs = s[lhs_start..lhs_end].to_string();
            // Strip the trailing NOT (and its separating space) off lhs.
            let core_end = lhs.to_ascii_lowercase().rfind("not").unwrap_or(lhs.len());
            lhs = lhs[..core_end].trim_end().to_string();
        }
        // After `IN`: optional `(`, then `{name:Array(...)}`, then `)`.
        let mut p = in_at + 2;
        while p < bytes.len() && bytes[p].is_ascii_whitespace() {
            p += 1;
        }
        let paren = bytes.get(p) == Some(&b'(');
        if paren {
            p += 1;
            while p < bytes.len() && bytes[p].is_ascii_whitespace() {
                p += 1;
            }
        }
        if bytes.get(p) != Some(&b'{') {
            search = in_at + 2;
            continue;
        }
        let Some(close) = s[p..].find('}') else {
            break;
        };
        let param = &s[p..p + close + 1];
        let Some(colon) = param.find(':') else {
            search = in_at + 2;
            continue;
        };
        if !param[colon + 1..param.len() - 1]
            .trim()
            .to_ascii_lowercase()
            .starts_with("array(")
        {
            search = in_at + 2;
            continue;
        }
        let mut end = p + close + 1;
        if paren {
            let mut q = end;
            while q < bytes.len() && bytes[q].is_ascii_whitespace() {
                q += 1;
            }
            if bytes.get(q) == Some(&b')') {
                end = q + 1;
            }
        }
        out.push_str(&s[copied..lhs_start]);
        if negated {
            out.push_str("NOT ");
        }
        out.push_str(&format!("has({param}, {lhs})"));
        copied = end;
        search = end;
    }
    out.push_str(&s[copied..]);
    out
}

/// Quote the column list of `LIMIT n BY ...` (hotdata-cli#386: bare names
/// lose their case). Operates on literal-hidden text.
fn rewrite_limit_by(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let mut out = String::with_capacity(s.len());
    let mut copied = 0;
    let mut search = 0;
    while let Some(rel) = lower[search..].find("limit ") {
        let at = search + rel;
        let before_ok = at == 0 || !is_ident_byte(s.as_bytes()[at - 1]);
        let mut p = at + 6;
        let digits_start = p;
        while p < s.len() && s.as_bytes()[p].is_ascii_digit() {
            p += 1;
        }
        if !before_ok || p == digits_start {
            search = at + 6;
            continue;
        }
        // Optional OFFSET d, then BY.
        let mut q = p;
        while q < s.len() && s.as_bytes()[q].is_ascii_whitespace() {
            q += 1;
        }
        if lower[q..].starts_with("offset ") {
            q += 7;
            while q < s.len() && s.as_bytes()[q].is_ascii_digit() {
                q += 1;
            }
            while q < s.len() && s.as_bytes()[q].is_ascii_whitespace() {
                q += 1;
            }
        }
        if !lower[q..].starts_with("by ") {
            search = p;
            continue;
        }
        let cols_start = q + 3;
        // Column list ends at a top-level keyword, `)` or the end.
        let mut end = s.len();
        let mut depth = 0i32;
        let mut i = cols_start;
        let bytes = s.as_bytes();
        while i < bytes.len() {
            match bytes[i] {
                b'(' | b'[' => depth += 1,
                b')' => {
                    if depth == 0 {
                        end = i;
                        break;
                    }
                    depth -= 1;
                }
                b']' => depth -= 1,
                _ => {
                    if depth == 0 && (bytes[i].is_ascii_whitespace()) {
                        let word: String = lower[i..]
                            .chars()
                            .skip_while(|c| c.is_whitespace())
                            .take_while(|c| c.is_ascii_alphabetic())
                            .collect();
                        if matches!(
                            word.as_str(),
                            "settings" | "format" | "union" | "limit" | "offset"
                        ) {
                            end = i + (lower[i..].len() - lower[i..].trim_start().len());
                            break;
                        }
                    }
                }
            }
            i += 1;
        }
        let cols = &s[cols_start..end];
        let quoted: Vec<String> = cols
            .split(',')
            .map(|c| {
                let t = c.trim();
                if !t.is_empty()
                    && t.chars()
                        .next()
                        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                    && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    format!("\"{t}\"")
                } else {
                    t.to_string()
                }
            })
            .collect();
        out.push_str(&s[copied..cols_start]);
        out.push_str(&quoted.join(", "));
        copied = end;
        search = end;
    }
    out.push_str(&s[copied..]);
    out
}

/// Map table identifiers to their Hotdata names on literal-hidden text:
/// `db.LogItemV3`, `` `db`.`LogItemV3Local` `` and bare `LogItemV3Local`
/// all become the Distributed name. `system.*` is left alone (the server
/// refuses it; only the schema bootstrap avoids it).
fn rewrite_table_names(s: &str) -> String {
    let names = table_names();
    if names.distributed.is_empty() && names.storage_to_distributed.is_empty() {
        return s.to_string();
    }
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'`' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j] != b'`' {
                j += 1;
            }
            if j >= bytes.len() {
                out.push_str(&s[i..]);
                break;
            }
            let inner = &s[i + 1..j];
            let mapped = hotdata_table_name(inner);
            if names.distributed_lower.contains(&mapped)
                || names.storage_to_distributed.contains_key(inner)
            {
                out.push('`');
                out.push_str(&mapped);
                out.push('`');
            } else {
                out.push_str(&s[i..=j]);
            }
            i = j + 1;
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && is_ident_byte(bytes[i]) {
                i += 1;
            }
            let word = &s[start..i];
            if bytes.get(i) == Some(&b'.') {
                let mut j = i + 1;
                let name_start = j;
                if bytes.get(j) == Some(&b'`') {
                    j += 1;
                    let inner_start = j;
                    while j < bytes.len() && bytes[j] != b'`' {
                        j += 1;
                    }
                    let inner = &s[inner_start..j];
                    let mapped = hotdata_table_name(inner);
                    if names.distributed_lower.contains(&mapped) {
                        out.push('`');
                        out.push_str(&mapped);
                        out.push('`');
                        i = (j + 1).min(bytes.len());
                        continue;
                    }
                } else {
                    while j < bytes.len() && is_ident_byte(bytes[j]) {
                        j += 1;
                    }
                    let name = &s[name_start..j];
                    if names.distributed.contains(name)
                        || names.storage_to_distributed.contains_key(name)
                    {
                        out.push_str(&hotdata_table_name(name));
                        i = j;
                        continue;
                    }
                }
            }
            if let Some(public) = names.storage_to_distributed.get(word) {
                out.push_str(&public.to_lowercase());
            } else if names.distributed.contains(word) {
                out.push_str(&word.to_lowercase());
            } else {
                out.push_str(word);
            }
            continue;
        }
        let ch_len = utf8_len(b);
        let end = (i + ch_len).min(bytes.len());
        out.push_str(&s[i..end]);
        i = end;
    }
    out
}

fn utf8_len(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first >= 0xF0 {
        4
    } else if first >= 0xE0 {
        3
    } else {
        2
    }
}

/// Index of the last top-level (paren depth 0) ` keyword ` in
/// literal-hidden text.
fn trailing_keyword_at(s: &str, keyword: &str) -> Option<usize> {
    let lower = s.to_ascii_lowercase();
    let needle = format!(" {keyword} ");
    let mut depth = 0i32;
    let mut last = None;
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth = (depth - 1).max(0),
            b' ' if depth == 0 && lower[i..].starts_with(&needle) => {
                last = Some(i);
            }
            _ => {}
        }
        i += 1;
    }
    last
}

/// The trailing `FORMAT <word>` / `SETTINGS ...` clauses OneUptime appends
/// for the ClickHouse HTTP interface: Hotdata selects its dialect instead,
/// and ClickHouse settings mean nothing there. Operates on
/// literal-hidden text.
fn strip_format_and_settings(s: &str) -> String {
    let mut text = s.trim().trim_end_matches(';').trim_end().to_string();
    if let Some(at) = trailing_keyword_at(&text, "format") {
        let tail = text[at + 8..].trim();
        if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            text.truncate(at);
            text = text.trim_end().to_string();
        }
    }
    if let Some(at) = trailing_keyword_at(&text, "settings") {
        let tail = text[at + 10..].to_ascii_lowercase();
        if !tail.contains(" select ") && !tail.contains(" from ") {
            text.truncate(at);
            text = text.trim_end().trim_end_matches(';').trim_end().to_string();
        }
    }
    text
}

/// Rewrite ClickHouse SQL for Hotdata's clickhouse dialect: dialect-gap
/// rewrites, table-name mapping, and dropping the trailing
/// `FORMAT`/`SETTINGS` the ClickHouse HTTP transport appends.
pub fn rewrite_for_hotdata(sql: &str) -> String {
    let (hidden, lits) = hide_literals(sql);
    let mut t = hidden;
    // hotdata-cli#388: bitAnd/bitOr/bitXor are not mapped.
    t = rewrite_call(&t, "bitAnd", 2, &|a| format!("(({}) & ({}))", a[0], a[1]));
    t = rewrite_call(&t, "bitOr", 2, &|a| format!("(({}) | ({}))", a[0], a[1]));
    t = rewrite_call(&t, "bitXor", 2, &|a| format!("(({}) # ({}))", a[0], a[1]));
    // hotdata-cli#387: mapContains is not defined.
    t = rewrite_call(&t, "mapContains", 2, &|a| {
        format!("({}[{}] IS NOT NULL)", a[0], a[1])
    });
    // hotdata-cli#391: array set predicates and functional operators.
    t = rewrite_call(&t, "hasAny", 2, &|a| {
        format!("arrays_overlap({}, {})", a[0], a[1])
    });
    t = rewrite_call(&t, "hasAll", 2, &|a| {
        format!("array_has_all({}, {})", a[0], a[1])
    });
    t = rewrite_call(&t, "divide", 2, &|a| format!("(({}) / ({}))", a[0], a[1]));
    t = rewrite_call(&t, "plus", 2, &|a| format!("(({}) + ({}))", a[0], a[1]));
    t = rewrite_call(&t, "minus", 2, &|a| format!("(({}) - ({}))", a[0], a[1]));
    t = rewrite_call(&t, "multiply", 2, &|a| format!("(({}) * ({}))", a[0], a[1]));
    t = rewrite_call(&t, "negate", 1, &|a| format!("(-({}))", a[0]));
    // hotdata-cli#408: `x IN ({p:Array(T)})` fails type coercion.
    t = rewrite_in_array_param(&t);
    // hotdata-cli#409: OrNull only differs on empty input, where SQL
    // aggregates already return NULL.
    t = rewrite_call(&t, "maxOrNull", 1, &|a| format!("max({})", a[0]));
    t = rewrite_call(&t, "minOrNull", 1, &|a| format!("min({})", a[0]));
    // hotdata-cli#394: indexHint never changes results; it is always true.
    t = rewrite_call(&t, "indexHint", 1, &|_| "true".to_string());
    // hotdata-cli#386: LIMIT n BY loses identifier case; quote bare names.
    t = rewrite_limit_by(&t);
    t = rewrite_table_names(&t);
    t = strip_format_and_settings(&t);
    restore_literals(&t, &lits)
}

// ---------------------------------------------------------------------------
// Parameters: Hotdata does not bind `{x:Identifier}`, so those are inlined
// quoted; the rest bind server-side from their typed JSON values.
// ---------------------------------------------------------------------------

/// Inline `{name:Identifier}` placeholders as quoted identifiers and
/// drop them from the params (Langfuse's `inlineIdentifierParams`).
pub fn inline_identifier_params(
    sql: &str,
    params: &BTreeMap<String, String>,
) -> (String, BTreeMap<String, String>) {
    let mut rest = params.clone();
    let mut out = String::with_capacity(sql.len());
    let mut copied = 0;
    let mut search = 0;
    while let Some(rel) = sql[search..].find('{') {
        let open = search + rel;
        let Some(close_rel) = sql[open..].find('}') else {
            break;
        };
        let inside = &sql[open + 1..open + close_rel];
        let Some((name, ty)) = inside.split_once(':') else {
            search = open + 1;
            continue;
        };
        if ty.trim() != "Identifier" {
            search = open + 1;
            continue;
        }
        let Some(value) = rest.remove(name.trim()) else {
            search = open + 1;
            continue;
        };
        let bare = value.trim().trim_matches('`').trim_matches('"');
        out.push_str(&sql[copied..open]);
        out.push_str(&format!("\"{}\"", bare.replace('"', "\"\"")));
        copied = open + close_rel + 1;
        search = copied;
    }
    out.push_str(&sql[copied..]);
    (out, rest)
}

/// Encode `Statement` params (raw strings) as the typed JSON values
/// Hotdata binds. Array params stay ClickHouse literal text, which the
/// clickhouse dialect binds from (Langfuse's `encodeParams`).
pub fn encode_params(
    params: &BTreeMap<String, String>,
    types: &BTreeMap<&str, &str>,
) -> Map<String, Value> {
    let mut out = Map::new();
    for (key, value) in params {
        let ty = types.get(key.as_str()).copied().unwrap_or("");
        let encoded = if ty.starts_with("Array(") {
            Value::String(value.clone())
        } else if ty == "Bool" {
            Value::Bool(matches!(value.as_str(), "true" | "1" | "True"))
        } else if ty == "JSON" {
            serde_json::from_str(value).unwrap_or_else(|_| Value::String(value.clone()))
        } else if ty.starts_with("Int") || ty.starts_with("UInt") {
            value
                .parse::<i64>()
                .map(Value::from)
                .or_else(|_| value.parse::<u64>().map(Value::from))
                .unwrap_or_else(|_| Value::String(value.clone()))
        } else if ty.starts_with("Float") || ty == "Double" || ty.starts_with("Decimal") {
            value
                .parse::<f64>()
                .ok()
                .and_then(serde_json::Number::from_f64)
                .map_or_else(|| Value::String(value.clone()), Value::Number)
        } else {
            Value::String(value.clone())
        };
        out.insert(key.clone(), encoded);
    }
    out
}

/// Output column names of a plain `SELECT a, b AS c FROM ...`, as
/// ClickHouse names them. Hotdata names unaliased expressions its own
/// way, so rows are renamed from the SELECT text when the counts match
/// (ClickStack's `selectListNames`).
fn select_list_names(sql: &str) -> Option<Vec<String>> {
    let (hidden, lits) = hide_literals(sql);
    let lower = hidden.to_ascii_lowercase();
    let mut start = lower.find("select")?;
    if hidden[..start].trim().chars().any(|c| !c.is_whitespace())
        && !hidden[..start].trim().is_empty()
    {
        // `WITH ... SELECT` and friends are not plain select lists.
        if !lower[..start].trim().is_empty() {
            return None;
        }
    }
    start += 6;
    let bytes = hidden.as_bytes();
    while start < bytes.len() && bytes[start].is_ascii_whitespace() {
        start += 1;
    }
    if lower[start..].starts_with("distinct ") {
        start += 9;
        while start < bytes.len() && bytes[start].is_ascii_whitespace() {
            start += 1;
        }
    }
    let mut items = Vec::new();
    let mut depth = 0i32;
    let mut cur_start = start;
    let mut i = start;
    let mut closed = false;
    while i < bytes.len() {
        match bytes[i] {
            b'(' | b'[' => depth += 1,
            b']' => depth -= 1,
            b')' => depth -= 1,
            b',' if depth == 0 => {
                items.push(hidden[cur_start..i].to_string());
                cur_start = i + 1;
            }
            b' ' | b'\n' | b'\t' => {
                if depth == 0 && lower[i..].trim_start().starts_with("from ") {
                    closed = true;
                    break;
                }
            }
            _ => {}
        }
        i += 1;
    }
    if !closed {
        return None;
    }
    items.push(hidden[cur_start..i].to_string());
    let mut names = Vec::new();
    for raw in &items {
        let item = raw.trim();
        if item.is_empty() || item == "*" || item.ends_with(".*") {
            return None;
        }
        // Trailing `AS alias` (alias may be quoted).
        let item_lower = item.to_ascii_lowercase();
        let mut name = restore_literals(item, &lits).trim().to_string();
        if let Some(as_at) = item_lower.rfind(" as ") {
            let alias = item[as_at + 4..].trim();
            name = alias.trim_matches(|c| c == '"' || c == '`').to_string();
        }
        names.push(name);
    }
    Some(names)
}

// ---------------------------------------------------------------------------
// Transport: queries through the clickhouse dialect, inserts as uploads
// plus loads. Mirrors the Langfuse `HotdataClient`.
// ---------------------------------------------------------------------------

/// Empty objects/arrays anywhere in a row become null: Hotdata's loader
/// answers HTTP 500 for them (found by Langfuse's RWX e2e, not unit tests).
fn empty_to_null(value: &Value) -> Value {
    match value {
        Value::Array(items) if items.is_empty() => Value::Null,
        Value::Array(items) => Value::Array(items.iter().map(empty_to_null).collect()),
        Value::Object(map) if map.is_empty() => Value::Null,
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), empty_to_null(v)))
                .collect(),
        ),
        other => other.clone(),
    }
}

impl ClickHouseClient {
    /// Whether this client's statements run on Hotdata.
    pub fn is_hotdata_backend(&self) -> bool {
        self.config.hotdata.is_some()
    }

    /// The Hotdata config this client runs on, if any.
    pub fn hotdata_config(&self) -> Option<&HotdataConfig> {
        self.config.hotdata.as_ref()
    }

    fn hotdata_headers(&self) -> Result<Vec<(String, String)>, ClickHouseError> {
        let Some(config) = &self.config.hotdata else {
            return Err(protocol(
                "Hotdata transport used without HOTDATA_* config (CLICKHOUSE_BACKEND=hotdata)"
                    .to_string(),
            ));
        };
        Ok(vec![
            (
                "Authorization".to_string(),
                format!("Bearer {}", config.api_key),
            ),
            ("X-Workspace-Id".to_string(), config.workspace_id.clone()),
            ("X-Database-Id".to_string(), config.database_id.clone()),
        ])
    }

    /// One Hotdata JSON call; the error says what Hotdata said.
    async fn hotdata_json(
        &self,
        method: reqwest::Method,
        path: &str,
        body: &Value,
        extra_headers: &[(String, String)],
    ) -> Result<Value, ClickHouseError> {
        let config = self
            .config
            .hotdata
            .as_ref()
            .ok_or_else(|| protocol("Hotdata transport without config".to_string()))?;
        let url = format!("{}{path}", config.api_url.trim_end_matches('/'));
        let mut request = self.http.request(method, &url);
        for (name, value) in self.hotdata_headers()? {
            request = request.header(name.as_str(), value);
        }
        for (name, value) in extra_headers {
            request = request.header(name.as_str(), value);
        }
        let response = request.json(body).send().await?;
        let status = response.status();
        let text = response.text().await.unwrap_or_default();
        let json: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if !status.is_success() {
            let said = json
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .unwrap_or(&text);
            return Err(ClickHouseError::Http(format!(
                "Hotdata HTTP {status}: {said}"
            )));
        }
        Ok(json)
    }

    /// Run `sql` (already rewritten, no trailing FORMAT) on Hotdata and
    /// answer its rows as objects, renaming unaliased expressions from
    /// the SELECT list as ClickHouse would name them.
    pub(super) async fn hotdata_query_rows(
        &self,
        sql: &str,
        params: Map<String, Value>,
    ) -> Result<Vec<Value>, ClickHouseError> {
        let body = serde_json::json!({
            "sql": sql,
            "dialect":"clickhouse",
            "params": params,
        });
        let json = self
            .hotdata_json(reqwest::Method::POST, "/query", &body, &[])
            .await?;
        let parsed: HotdataQueryResponse = serde_json::from_value(json)
            .map_err(|e| protocol(format!("Hotdata query answer unreadable: {e}")))?;
        let names = select_list_names(sql).filter(|names| names.len() == parsed.columns.len());
        let mut rows = Vec::with_capacity(parsed.rows.len());
        for row in &parsed.rows {
            let mut object = Map::new();
            for (i, column) in parsed.columns.iter().enumerate() {
                let name = names
                    .as_ref()
                    .and_then(|names| names.get(i))
                    .unwrap_or(column);
                object.insert(name.clone(), row.get(i).cloned().unwrap_or(Value::Null));
            }
            rows.push(Value::Object(object));
        }
        Ok(rows)
    }

    /// The columns of `table` on Hotdata, or `None` when it does not exist.
    pub(super) async fn hotdata_columns_of(
        &self,
        table: &str,
    ) -> Result<Option<Vec<String>>, ClickHouseError> {
        let escaped = table.replace('\'', "''");
        let sql = format!(
            "SELECT column_name FROM information_schema.columns WHERE table_schema = 'public' AND table_name = '{escaped}' ORDER BY ordinal_position"
        );
        let rows = self.hotdata_query_rows(&sql, Map::new()).await?;
        if rows.is_empty() {
            return Ok(None);
        }
        Ok(Some(
            rows.iter()
                .filter_map(|r| r.get("column_name").and_then(Value::as_str))
                .map(str::to_string)
                .collect(),
        ))
    }

    /// Upload NDJSON `rows` and return the finalized upload id.
    async fn hotdata_upload(&self, ndjson: &str) -> Result<String, ClickHouseError> {
        let created = self
            .hotdata_json(
                reqwest::Method::POST,
                "/uploads",
                &serde_json::json!({
                    "content_type": "application/x-ndjson",
                    "declared_size_bytes": ndjson.len(),
                }),
                &[],
            )
            .await?;
        let upload_id = created
            .get("upload_id")
            .and_then(Value::as_str)
            .ok_or_else(|| protocol("Hotdata upload answer has no upload_id".to_string()))?
            .to_string();
        let url = created
            .get("url")
            .and_then(Value::as_str)
            .ok_or_else(|| protocol("Hotdata upload answer has no url".to_string()))?
            .to_string();
        let token = created
            .get("finalize_token")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let mut put = self.http.put(&url).body(ndjson.to_string());
        if let Some(headers) = created.get("headers").and_then(Value::as_object) {
            for (name, value) in headers {
                if let Some(value) = value.as_str() {
                    put = put.header(name.as_str(), value);
                }
            }
        }
        let response = put.send().await?;
        if !response.status().is_success() {
            return Err(ClickHouseError::Http(format!(
                "Hotdata upload PUT failed (HTTP {})",
                response.status()
            )));
        }
        self.hotdata_json(
            reqwest::Method::POST,
            &format!("/uploads/{upload_id}/finalize"),
            &serde_json::json!({}),
            &[("x-upload-finalize-token".to_string(), token)],
        )
        .await?;
        Ok(upload_id)
    }

    /// Load `upload_id` into `table` in `mode` (`replace` creates it,
    /// `append` adds rows, `delete` removes by `key` columns).
    async fn hotdata_load(
        &self,
        table: &str,
        upload_id: &str,
        mode: &str,
        key: Option<&[String]>,
    ) -> Result<(), ClickHouseError> {
        let config = self
            .config
            .hotdata
            .as_ref()
            .ok_or_else(|| protocol("Hotdata transport without config".to_string()))?;
        let mut body = serde_json::json!({
            "upload_id": upload_id,
            "format": "json",
            "mode": mode,
        });
        if let Some(key) = key {
            body["key"] = serde_json::json!(key);
        }
        let path = format!(
            "/databases/{}/schemas/public/tables/{}/loads",
            config.database_id,
            percent_encoding::utf8_percent_encode(table, percent_encoding::NON_ALPHANUMERIC)
        );
        self.hotdata_json(reqwest::Method::POST, &path, &body, &[])
            .await?;
        Ok(())
    }

    /// Insert NDJSON rows into `table` (its Distributed/public name) as a
    /// Hotdata load: `replace` creates a missing table with types detected
    /// from the rows, later loads `append`. Empty maps/arrays are sent as
    /// null, and columns the table does not have are dropped with a
    /// warning (the bootstrap sample cannot type every column).
    pub(super) async fn hotdata_insert(
        &self,
        table: &str,
        ndjson_bytes: &[u8],
    ) -> Result<(), ClickHouseError> {
        let public = hotdata_table_name(table);
        let text = String::from_utf8_lossy(ndjson_bytes);
        let mut rows: Vec<Value> = Vec::new();
        for line in text.lines().filter(|line| !line.trim().is_empty()) {
            let parsed: Value = serde_json::from_str(line)
                .map_err(|e| protocol(format!("insert row is not JSON: {e}")))?;
            rows.push(empty_to_null(&parsed));
        }
        if rows.is_empty() {
            return Ok(());
        }
        let existing = self.hotdata_columns_of(&public).await?;
        if let Some(columns) = &existing {
            for row in &mut rows {
                if let Value::Object(map) = row {
                    let dropped: Vec<String> = map
                        .keys()
                        .filter(|key| !columns.contains(key))
                        .cloned()
                        .collect();
                    if !dropped.is_empty() {
                        tracing::warn!(
                            table = %public,
                            columns = %dropped.join(","),
                            "Hotdata load drops columns the table was bootstrapped without"
                        );
                        for key in &dropped {
                            map.remove(key);
                        }
                    }
                    for column in columns {
                        map.entry(column.clone()).or_insert(Value::Null);
                    }
                }
            }
        }
        let mut ndjson = String::with_capacity(text.len() + 1);
        for row in &rows {
            ndjson.push_str(&row.to_string());
            ndjson.push('\n');
        }
        let upload_id = self.hotdata_upload(&ndjson).await?;
        let mode = if existing.is_some() {
            "append"
        } else {
            "replace"
        };
        self.hotdata_load(&public, &upload_id, mode, None).await
    }

    /// Run a raw statement the way `execute`/`post` run it on ClickHouse:
    /// a read answers its rows as `FORMAT JSONEachRow` lines (or a
    /// synthesized `FORMAT JSON` body when the statement asks for that
    /// format, as the Health query console does). Anything that writes
    /// or administers is refused loudly: Hotdata has no DDL here, and
    /// schema comes from [`Self::bootstrap_hotdata_tables`].
    pub(super) async fn hotdata_execute_raw(&self, sql: &str) -> Result<String, ClickHouseError> {
        let want_json = sql
            .trim()
            .trim_end_matches(';')
            .trim_end()
            .to_ascii_lowercase()
            .ends_with("format json");
        let rewritten = rewrite_for_hotdata(sql);
        let first = rewritten
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_ascii_uppercase();
        match first.as_str() {
            "SELECT" | "WITH" | "SHOW" | "DESCRIBE" | "DESC" | "EXPLAIN" | "EXISTS" => {
                let rows = self.hotdata_query_rows(&rewritten, Map::new()).await?;
                if want_json {
                    let meta: Vec<Value> = rows
                        .first()
                        .and_then(Value::as_object)
                        .map(|object| {
                            object
                                .keys()
                                .map(|name| serde_json::json!({ "name": name, "type": "String" }))
                                .collect()
                        })
                        .unwrap_or_default();
                    return Ok(serde_json::json!({
                        "meta": meta,
                        "data": rows,
                        "rows": rows.len(),
                    })
                    .to_string());
                }
                let mut out = String::new();
                for row in &rows {
                    out.push_str(&row.to_string());
                    out.push('\n');
                }
                Ok(out)
            }
            _ => Err(protocol(format!(
                "Hotdata backend does not support {first} statements ({}); schema is bootstrapped by apply_clickhouse_baseline and writes go through inserts",
                sql.split_whitespace().take(4).collect::<Vec<_>>().join(" ")
            ))),
        }
    }

    /// Create every baseline storage table that Hotdata lacks, typed from
    /// one sample row per table (built from the baseline column
    /// definitions), then delete the sample by the table's ORDER BY key.
    /// Distributed wrappers, materialized views, indexes, projections and
    /// TTLs have no Hotdata counterpart and are skipped; reads and writes
    /// use the storage tables' public names. Returns how many tables were
    /// created.
    pub async fn bootstrap_hotdata_tables(
        &self,
        baseline: &ClickHouseBaseline,
    ) -> Result<usize, ClickHouseError> {
        let mut created = 0;
        for object in baseline.objects() {
            if !object.is_storage_table() {
                continue;
            }
            let public = hotdata_table_name(object.name());
            if self.hotdata_columns_of(&public).await?.is_some() {
                continue;
            }
            let Some(sample) = sample_row(object) else {
                tracing::warn!(
                    table = %public,
                    "Hotdata bootstrap skips a table with no sampleable columns"
                );
                continue;
            };
            let sample_text = format!("{}\n", Value::Object(sample.clone()));
            let upload_id = self.hotdata_upload(&sample_text).await?;
            self.hotdata_load(&public, &upload_id, "replace", None)
                .await?;
            let key = order_by_columns(object);
            if !key.is_empty() {
                let key_row: Map<String, Value> = key
                    .iter()
                    .filter_map(|column| sample.get(column).map(|v| (column.clone(), v.clone())))
                    .collect();
                if !key_row.is_empty() {
                    let key_text = format!("{}\n", Value::Object(key_row));
                    let delete_id = self.hotdata_upload(&key_text).await?;
                    self.hotdata_load(&public, &delete_id, "delete", Some(&key))
                        .await?;
                }
            }
            created += 1;
        }
        Ok(created)
    }
}

// ---------------------------------------------------------------------------
// Bootstrap samples: one fully populated row per storage table, typed by
// the baseline column definitions (which the TS analytics models
// generate). Columns with no sampleable type (AggregateFunction states)
// are left out; inserts then drop them with a warning.
// ---------------------------------------------------------------------------

/// The type part of a column definition: everything before the first
/// top-level space (`String CODEC(...)`, `Array(String) DEFAULT ...`).
fn column_type(definition: &str) -> &str {
    let bytes = definition.as_bytes();
    let mut depth = 0i32;
    for (i, b) in bytes.iter().enumerate() {
        match b {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b' ' if depth == 0 => return definition[..i].trim(),
            _ => {}
        }
    }
    definition.trim()
}

/// If `ty` is `Wrapper(inner)` with the closing paren at the end, the inner.
fn unwrap_wrapper<'a>(ty: &'a str, wrapper: &str) -> Option<&'a str> {
    let inner = ty.strip_prefix(wrapper)?.strip_suffix(')')?;
    Some(inner)
}

/// A sample JSON value of ClickHouse type `ty`, or `None` when the type
/// has no sample (AggregateFunction states).
fn sample_value(ty: &str) -> Option<Value> {
    let ty = ty.trim();
    if let Some(inner) = unwrap_wrapper(ty, "Nullable(") {
        return sample_value(inner);
    }
    if let Some(inner) = unwrap_wrapper(ty, "LowCardinality(") {
        return sample_value(inner);
    }
    if ty.starts_with("AggregateFunction(") {
        return None;
    }
    if let Some(inner) = unwrap_wrapper(ty, "Array(") {
        return sample_value(inner).map(|one| Value::Array(vec![one]));
    }
    if let Some(inner) = unwrap_wrapper(ty, "Map(") {
        let (key_ty, value_ty) = split_top_level(inner)?;
        let key = sample_value(key_ty.trim())?;
        let value = sample_value(value_ty.trim())?;
        let key = key.as_str().unwrap_or("hotdata-bootstrap").to_string();
        let mut map = Map::new();
        map.insert(key, value);
        return Some(Value::Object(map));
    }
    if ty.starts_with("Enum8(") || ty.starts_with("Enum16(") {
        // `'a'=1,'b'=2`: the first literal is a valid member.
        let start = ty.find('\'')? + 1;
        let end = ty[start..].find('\'')? + start;
        return Some(Value::String(ty[start..end].to_string()));
    }
    let head = ty.split('(').next().unwrap_or(ty);
    Some(match head {
        "String" | "FixedString" => Value::String("hotdata-bootstrap".to_string()),
        "UUID" => Value::String("00000000-0000-0000-0000-000000000000".to_string()),
        "Date" | "Date32" => Value::String("2024-01-01".to_string()),
        "DateTime" => Value::String("2024-01-01 00:00:00".to_string()),
        "DateTime64" => Value::String("2024-01-01 00:00:00.000000000".to_string()),
        "Bool" => Value::Bool(false),
        "Float32" | "Float64" => serde_json::json!(0.0),
        "IPv4" => Value::String("127.0.0.1".to_string()),
        "IPv6" => Value::String("::1".to_string()),
        "JSON" => serde_json::json!({ "hotdata-bootstrap": 1 }),
        _ if head.starts_with("Int") || head.starts_with("UInt") || head.starts_with("Decimal") => {
            Value::from(0)
        }
        _ => Value::String("hotdata-bootstrap".to_string()),
    })
}

/// Split `a, b` at the first top-level comma.
fn split_top_level(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    let mut depth = 0i32;
    for (i, b) in bytes.iter().enumerate() {
        match b {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b',' if depth == 0 => return Some((&s[..i], &s[i + 1..])),
            _ => {}
        }
    }
    None
}

/// One sample row for `object` from its column definitions; `None` when
/// no column is sampleable.
fn sample_row(object: &BaselineObject) -> Option<Map<String, Value>> {
    let mut row = Map::new();
    for column in object.column_definitions() {
        if let Some(value) = sample_value(column_type(&column.definition)) {
            row.insert(column.name.clone(), value);
        }
    }
    if row.is_empty() {
        None
    } else {
        Some(row)
    }
}

/// The ORDER BY key columns of `object`'s statement that are plain
/// column names of the table.
fn order_by_columns(object: &BaselineObject) -> Vec<String> {
    let columns: BTreeSet<&str> = object.columns().iter().map(String::as_str).collect();
    let Some(line) = object.statement().lines().find_map(|line| {
        let trimmed = line.trim();
        trimmed
            .strip_prefix("ORDER BY")
            .or_else(|| trimmed.strip_prefix("order by"))
            .map(str::trim)
    }) else {
        return Vec::new();
    };
    let body = line.strip_prefix('(').unwrap_or(line);
    let body = match body.rfind(')') {
        Some(end) if body.starts_with('(') => &body[..end],
        _ => body,
    };
    let mut keys = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    let bytes = body.as_bytes();
    let mut parts: Vec<&str> = Vec::new();
    for (i, b) in bytes.iter().enumerate() {
        match b {
            b'(' | b'[' => depth += 1,
            b')' | b']' => depth -= 1,
            b',' if depth == 0 => {
                parts.push(&body[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&body[start..]);
    for part in parts {
        let trimmed = part.trim();
        let name = trimmed
            .strip_prefix('`')
            .and_then(|rest| rest.split('`').next())
            .unwrap_or_else(|| {
                trimmed
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .next()
                    .unwrap_or("")
            });
        if columns.contains(name) && !name.is_empty() {
            keys.push(name.to_string());
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_functional_operators() {
        assert_eq!(
            rewrite_for_hotdata("SELECT bitAnd(a, b), hasAny(x, y) FROM t"),
            "SELECT ((a) & (b)), arrays_overlap(x, y) FROM t"
        );
        assert_eq!(
            rewrite_for_hotdata("SELECT maxOrNull(v), indexHint(idx_time) FROM t"),
            "SELECT max(v), true FROM t"
        );
        assert_eq!(
            rewrite_for_hotdata("SELECT * FROM t WHERE mapContains(m, 'k')"),
            "SELECT * FROM t WHERE (m['k'] IS NOT NULL)"
        );
    }

    #[test]
    fn rewrites_do_not_touch_string_literals() {
        assert_eq!(
            rewrite_for_hotdata("SELECT 'bitAnd(a, b)' FROM t"),
            "SELECT 'bitAnd(a, b)' FROM t"
        );
    }

    #[test]
    fn rewrites_in_array_param() {
        assert_eq!(
            rewrite_for_hotdata("SELECT * FROM t WHERE id IN ({p0:Array(String)})"),
            "SELECT * FROM t WHERE has({p0:Array(String)}, id)"
        );
        assert_eq!(
            rewrite_for_hotdata("SELECT * FROM t WHERE id NOT IN {p0:Array(Int64)}"),
            "SELECT * FROM t WHERE NOT has({p0:Array(Int64)}, id)"
        );
        // A literal list is not a parameter: untouched.
        assert_eq!(
            rewrite_for_hotdata("SELECT * FROM t WHERE id IN (1, 2)"),
            "SELECT * FROM t WHERE id IN (1, 2)"
        );
    }

    #[test]
    fn rewrites_strip_format_and_settings() {
        assert_eq!(
            rewrite_for_hotdata(
                "SELECT a FROM t SETTINGS max_execution_time = 60 FORMAT JSONEachRow"
            ),
            "SELECT a FROM t"
        );
    }

    #[test]
    fn rewrites_table_names_to_public() {
        assert_eq!(
            rewrite_for_hotdata("SELECT * FROM oneuptime.LogItemV3Local"),
            "SELECT * FROM logitemv3"
        );
        assert_eq!(
            rewrite_for_hotdata("SELECT * FROM LogItemV3"),
            "SELECT * FROM logitemv3"
        );
        assert_eq!(
            rewrite_for_hotdata("INSERT INTO LogItemV3Local9300000000000000 FORMAT JSONEachRow"),
            "INSERT INTO LogItemV3Local9300000000000000"
        );
    }

    #[test]
    fn inline_identifiers_and_encode_params() {
        let mut params = BTreeMap::new();
        params.insert("p0".to_string(), "projectId".to_string());
        params.insert("p1".to_string(), "2024-01-01 00:00:00".to_string());
        params.insert("p2".to_string(), "['a', 'b']".to_string());
        params.insert("p3".to_string(), "42".to_string());
        let (sql, rest) = inline_identifier_params(
            "SELECT {p0:Identifier} FROM t WHERE t.at > {p1:DateTime} AND {p2:Array(String)} has x AND n = {p3:Int64}",
            &params,
        );
        assert!(sql.contains("\"projectId\""));
        assert!(!rest.contains_key("p0"));
        let mut types = BTreeMap::new();
        types.insert("p1", "DateTime");
        types.insert("p2", "Array(String)");
        types.insert("p3", "Int64");
        let encoded = encode_params(&rest, &types);
        assert_eq!(encoded["p3"], serde_json::json!(42));
        assert_eq!(encoded["p2"], serde_json::json!("['a', 'b']"));
        assert_eq!(encoded["p1"], serde_json::json!("2024-01-01 00:00:00"));
    }

    #[test]
    fn sample_values_by_type() {
        assert_eq!(
            sample_value("Nullable(String)"),
            Some(Value::String("hotdata-bootstrap".to_string()))
        );
        assert_eq!(sample_value("UInt64"), Some(Value::from(0)));
        assert_eq!(
            sample_value("Array(Int32)"),
            Some(Value::Array(vec![Value::from(0)]))
        );
        assert_eq!(
            sample_value("Map(String, String)"),
            Some(serde_json::json!({ "hotdata-bootstrap": "hotdata-bootstrap" }))
        );
        assert_eq!(sample_value("AggregateFunction(stddevPop, Float64)"), None);
        assert_eq!(
            column_type("Array(String) DEFAULT mapKeys(attributes) CODEC(ZSTD(3))"),
            "Array(String)"
        );
        assert_eq!(
            column_type("Map(String, String) CODEC(ZSTD(3))"),
            "Map(String, String)"
        );
    }

    #[test]
    fn hotdata_names_map_local_to_public() {
        assert_eq!(hotdata_table_name("LogItemV3Local"), "logitemv3");
        assert_eq!(hotdata_table_name("oneuptime.LogItemV3"), "logitemv3");
        assert_eq!(hotdata_table_name("`SpanItemV3Local`"), "spanitemv3");
        assert_eq!(
            hotdata_table_name("ou_ch_data_migrations"),
            "ou_ch_data_migrations"
        );
    }

    #[test]
    fn empty_maps_and_arrays_become_null() {
        let row = serde_json::json!({ "a": {}, "b": [], "c": { "d": {} }, "e": [1] });
        assert_eq!(
            empty_to_null(&row),
            serde_json::json!({ "a": null, "b": null, "c": { "d": null }, "e": [1] })
        );
    }

    #[test]
    fn select_list_names_plain_select() {
        assert_eq!(
            select_list_names("SELECT a, count() AS n FROM t"),
            Some(vec!["a".to_string(), "n".to_string()])
        );
        assert_eq!(select_list_names("SELECT * FROM t"), None);
        assert_eq!(
            select_list_names("WITH x AS (SELECT 1) SELECT * FROM x"),
            None
        );
    }

    #[test]
    fn sample_row_and_order_by_from_baseline() {
        let baseline = ClickHouseBaseline::embedded().expect("baseline");
        let log = baseline
            .objects()
            .iter()
            .find(|o| o.name() == "LogItemV3Local")
            .expect("LogItemV3Local");
        let row = sample_row(log).expect("sample");
        assert!(row.contains_key("projectId"));
        let keys = order_by_columns(log);
        assert!(keys.contains(&"projectId".to_string()), "keys: {keys:?}");
        assert!(keys.iter().all(|k| row.contains_key(k)));
    }
}

#[cfg(test)]
mod transport_tests {
    use super::*;
    use crate::statement::Statement;
    use parking_lot::Mutex;
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A fake Hotdata API recording every call: the uploads dance
    /// (`POST /uploads`, PUT the bytes, finalize) plus loads and queries.
    struct FakeHotdata {
        url: String,
        seen: Arc<Mutex<Vec<(String, String)>>>,
        columns: Arc<Mutex<Option<Vec<String>>>>,
    }

    impl FakeHotdata {
        async fn start(columns: Option<Vec<String>>) -> std::io::Result<Self> {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let url = format!("http://{}", listener.local_addr()?);
            let seen = Arc::new(Mutex::new(Vec::new()));
            let cols = Arc::new(Mutex::new(columns));
            let kept = Arc::clone(&seen);
            let kept_cols = Arc::clone(&cols);
            let base = url.clone();
            tokio::spawn(async move {
                while let Ok((mut socket, _)) = listener.accept().await {
                    let kept = Arc::clone(&kept);
                    let kept_cols = Arc::clone(&kept_cols);
                    let base = base.clone();
                    tokio::spawn(async move {
                        let mut raw = Vec::new();
                        let mut buf = [0_u8; 8192];
                        let head_at = loop {
                            match socket.read(&mut buf).await {
                                Ok(0) | Err(_) => return,
                                Ok(read) => {
                                    raw.extend_from_slice(&buf[..read]);
                                    if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n")
                                    {
                                        break at + 4;
                                    }
                                }
                            }
                        };
                        let head = String::from_utf8_lossy(&raw[..head_at]).into_owned();
                        let length: usize = head
                            .lines()
                            .find_map(|line| {
                                let (key, value) = line.split_once(':')?;
                                key.trim()
                                    .eq_ignore_ascii_case("content-length")
                                    .then(|| value.trim().parse().ok())
                            })
                            .flatten()
                            .unwrap_or(0);
                        while raw.len() < head_at + length {
                            match socket.read(&mut buf).await {
                                Ok(0) | Err(_) => break,
                                Ok(read) => raw.extend_from_slice(&buf[..read]),
                            }
                        }
                        let end = (head_at + length).min(raw.len());
                        let body = String::from_utf8_lossy(&raw[head_at..end]).into_owned();
                        let line = head.lines().next().unwrap_or_default().to_string();
                        kept.lock().push((line.clone(), body.clone()));
                        let reply = route(&line, &body, &base, &kept_cols);
                        let response = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            reply.len(),
                            reply
                        );
                        let _ = socket.write_all(response.as_bytes()).await;
                    });
                }
            });
            Ok(Self {
                url,
                seen,
                columns: cols,
            })
        }

        fn seen(&self) -> Vec<(String, String)> {
            self.seen.lock().clone()
        }
    }

    fn route(
        line: &str,
        body: &str,
        base: &str,
        columns: &Arc<Mutex<Option<Vec<String>>>>,
    ) -> String {
        if line.contains("/uploads") && line.starts_with("POST") && !line.contains("finalize") {
            serde_json::json!({
                "upload_id": "up1",
                "url": format!("{base}/put-here"),
                "finalize_token": "tok",
            })
            .to_string()
        } else if line.starts_with("PUT") {
            "{}".to_string()
        } else if line.contains("finalize") || line.contains("/loads") {
            // A load creates the table with the fake's columns.
            "{}".to_string()
        } else if line.contains("/query") {
            let sql: Value = serde_json::from_str(body).unwrap_or(Value::Null);
            let text = sql.get("sql").and_then(Value::as_str).unwrap_or("");
            if text.contains("information_schema.columns") {
                match &*columns.lock() {
                    Some(cols) => {
                        let rows: Vec<Value> =
                            cols.iter().map(|c| serde_json::json!([c])).collect();
                        serde_json::json!({
                            "columns": ["column_name"],
                            "rows": rows,
                            "row_count": rows.len(),
                        })
                        .to_string()
                    }
                    None => serde_json::json!({
                        "columns": ["column_name"],
                        "rows": [],
                        "row_count": 0,
                    })
                    .to_string(),
                }
            } else if text.contains("SELECT 1") {
                serde_json::json!({"columns": ["1"], "rows": [[1]], "row_count": 1}).to_string()
            } else {
                serde_json::json!({
                    "columns": ["projectId", "n"],
                    "rows": [["p1", 7]],
                    "row_count": 1,
                })
                .to_string()
            }
        } else {
            "{}".to_string()
        }
    }

    fn hotdata_client(url: String) -> Result<ClickHouseClient, ClickHouseError> {
        let mut config = crate::ClickHouseConfig::new("http://127.0.0.1:8123");
        config.hotdata = Some(HotdataConfig {
            api_url: url,
            api_key: "test-key".to_string(),
            workspace_id: "ws1".to_string(),
            database_id: "db1".to_string(),
        });
        ClickHouseClient::new(config)
    }

    #[tokio::test]
    async fn ping_query_insert_and_statement_on_hotdata() -> Result<(), Box<dyn std::error::Error>>
    {
        let fake = FakeHotdata::start(None).await?;
        let client = hotdata_client(fake.url.clone())?;
        assert!(client.is_hotdata_backend());
        client.ping().await?;

        // Insert into a missing table: replace load of the NDJSON rows,
        // with the empty map sent as null.
        client
            .insert_json_each_row_bytes(
                "LogItemV3Local",
                b"{\"projectId\":\"p1\",\"attributes\":{}}\n",
            )
            .await?;
        let seen = fake.seen();
        let joined = seen
            .iter()
            .map(|(l, b)| format!("{l} {b}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(joined.contains("\"mode\":\"replace\""), "{joined}");
        assert!(joined.contains("\"attributes\":null"), "{joined}");
        assert!(joined.contains("/tables/logitemv3/loads"), "{joined}");

        // After creation the fake reports columns; a statement binds and
        // its rows rename from the SELECT list.
        *fake.columns.lock() = Some(vec!["projectId".to_string(), "attributes".to_string()]);
        let mut statement = Statement::from_sql(
            "SELECT projectId, count() AS n FROM oneuptime.LogItemV3 WHERE projectId = {p0:String}",
        );
        statement.push_param(crate::statement::ChParamType::String, "p1");
        let rows = client
            .query_statement_json_values(&statement, &crate::QuerySettings::default())
            .await?;
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["projectId"], serde_json::json!("p1"));
        assert_eq!(rows[0]["n"], serde_json::json!(7));
        let seen = fake.seen();
        let query_body = seen
            .iter()
            .filter(|(line, _)| line.contains("/query"))
            .last()
            .map(|(_, body)| body.clone())
            .unwrap_or_default();
        assert!(
            query_body.contains("\"dialect\":\"clickhouse\""),
            "{query_body}"
        );
        assert!(query_body.contains("FROM logitemv3"), "{query_body}");
        assert!(query_body.contains("\"p0\":\"p1\""), "{query_body}");
        Ok(())
    }

    #[tokio::test]
    async fn raw_ddl_is_refused_on_hotdata() -> Result<(), Box<dyn std::error::Error>> {
        let fake = FakeHotdata::start(None).await?;
        let client = hotdata_client(fake.url.clone())?;
        let error = client
            .execute("CREATE TABLE t (x String) ENGINE = MergeTree")
            .await
            .unwrap_err();
        assert!(
            error
                .to_string()
                .contains("Hotdata backend does not support"),
            "{error}"
        );
        Ok(())
    }
}
