# Running OneUptime analytics on Hotdata instead of ClickHouse

Set `CLICKHOUSE_BACKEND=hotdata` and OneUptime's analytics tables (logs,
metrics, spans, traces, profiles, security events, costs — everything the
ClickHouse baseline creates) run on [Hotdata](https://hotdata.dev) instead
of ClickHouse. Unset, ClickHouse behaves exactly as before. This is the
same shape as the Langfuse and ClickStack ports: one env flag selects the
backend, the query compiler keeps emitting ClickHouse SQL, and the client
carries the differences.

```sh
CLICKHOUSE_BACKEND=hotdata
HOTDATA_API_KEY=...            # Bearer token
HOTDATA_WORKSPACE_ID=...       # X-Workspace-Id
HOTDATA_DATABASE_ID=...        # X-Database-Id (the instant database)
HOTDATA_API_URL=https://api.hotdata.dev/v1   # optional
```

`HOTDATA_WORKSPACE` / `HOTDATA_DATABASE` (the ClickStack spellings) are
also accepted. Self-hosted: the values pass through `docker-compose.base.yml`'s
app environment from `config.env`, and the bundled ClickHouse service can
be left out of the stack (`--profile` / service selection stays yours).

## How it works

- `ou-db-ch` gains a `hotdata` module. `ClickHouseClient` branches at the
  transport: queries are `POST /v1/query` with
  `{"sql": ..., "dialect": "clickhouse", "params": {...}}` (Hotdata
  transpile the ClickHouse SQL and bind `{name:Type}` server-side), and
  `{name:Identifier}` params are inlined quoted because Hotdata does not
  bind them. Inserts are NDJSON uploads (`POST /uploads`, PUT, finalize)
  followed by a load: `replace` creates a missing table from the rows'
  types, later loads `append`.
- Tables keep their ClickHouse **Distributed** names (`LogItemV3`).
  Writers insert through `*Local` names and readers use
  `<database>.<name>` or the bare name; the rewrite maps all of those to
  the public name, whose columns are the storage table's. Hotdata
  lowercases table names on load and answers only to the lowercase name
  afterwards (verified live), so the public names here are lowercase
  (`logitemv3`); column names keep their case.
- Schema: `apply_clickhouse_baseline` on this backend runs
  `bootstrap_hotdata_tables`: for each baseline storage table that does
  not exist yet, one sample row built from the baseline column
  definitions (generated from the TS analytics models) is loaded with
  `replace`, then deleted by the table's ORDER BY key. Types come from
  that first load, as with Langfuse.
- Dialect gaps are rewritten in `hotdata.rs` (`rewrite_for_hotdata`),
  ported from the Langfuse/ClickStack rewrites, each tied to an upstream
  hotdata-cli issue: `bitAnd`/`bitOr`/`bitXor`, `mapContains`,
  `hasAny`/`hasAll`, functional `plus`/`minus`/`multiply`/`divide`/`negate`,
  `x IN ({p:Array(T)})` → `has({p}, x)`, `maxOrNull`/`minOrNull`,
  `indexHint` → `true`, `LIMIT n BY` quoting, and stripping the trailing
  `FORMAT`/`SETTINGS` the ClickHouse HTTP transport appends.
- Row deletions (`execute_row_deletion`) run through the query path like
  reads: lightweight `DELETE FROM ... WHERE` first, falling back to
  `ALTER TABLE ... DELETE WHERE` (both supported upstream since
  hotdata-dev/cli#431, live 2026-12-30; upstream accepts and ignores
  `SETTINGS mutations_sync` and `ON CLUSTER`). `IN PARTITION` and
  multi-action `ALTER` statements are not supported upstream.
- Empty `{}` / `[]` anywhere in an inserted row are sent as null: the
  Hotdata loader answers HTTP 500 for them (Langfuse's RWX e2e found this).
- Unaliased SELECT expressions are renamed from the SELECT list, as
  ClickHouse names them, so result rows key like ClickHouse's.

## Not supported yet (fails loudly, never silently)

- **DDL and data migrations** (`CREATE`/`ALTER`/`DROP`/… through
  `execute`, and `run_data_migrations`): refused with a protocol error.
  Schema comes only from the bootstrap above; column additions to an
  existing Hotdata table need a new table (or an upstream DDL path).
- **`system.*` reads** (parts, disks, mutations, replication health,
  most of the Health page's ClickHouse panels and `plan_clickhouse_baseline`):
  no such tables on Hotdata. `verify_table_columns` is answered from
  `information_schema` instead.
- **Map columns (fixed via Parquet)**: JSON loads type a
  `Map(String, String)` column as a struct of the first row's keys and
  refuse every other key set (409, verified live). With the `hotdata`
  cargo feature (the server enables it), baseline-table inserts and the
  bootstrap sample go up as Parquet loads whose Map columns carry any
  keys — verified live with per-row different attribute keys read back.
  Without the feature, inserts fall back to JSON loads and this refusal
  returns.
- **Materialized views**: the rollup MVs (`MetricItemAggMV1m*`,
  baselines) are not maintained on Hotdata. Their target tables are
  bootstrapped empty. `AggregateFunction` state columns cannot be sampled,
  so those tables lack the state columns (inserts drop them with a
  warning) and `*Merge`-function reads will fail. Metric aggregate reads
  stay on raw `MetricItemV3` rows on this backend: the rollup router
  skips every MV tier when `CLICKHOUSE_BACKEND=hotdata`
  (`MetricRoutingHints::skip_mv_rollups`, set from the client backend),
  so no metric read silently returns empty rollup rows.
- **Projections, skip indexes, TTLs**: no counterpart; ignored at the
  transport. Span/log count and aggregate reads stay on the raw tables:
  both projection routers skip their projection tiers when
  `CLICKHOUSE_BACKEND=hotdata` (`with_skip_projections`, plumbed from
  `client.is_hotdata_backend()`), so no read depends on a projection.
- **`CLICKHOUSE_READ_HOST` read replica**, insert compression/settings,
  `readonly`/`max_execution_time` HTTP params: meaningless here, dropped.

## Deploying on Modal

`deploy/modal/` runs the unified `oneuptime` binary on Modal (Neon
Postgres, Hotdata analytics, modal-redis cache), the way Langfuse moved
its compute. Image builds on RWX (`.rwx/image.yml`) push to Cloudflare's
registry; `deploy/modal/deploy.sh` deploys. See `deploy/modal/README.md`.

## Verifying

```sh
# Unit + fake-transport tests (no credentials):
cargo test -p ou-db-ch hotdata::

# Live round-trip against a real Hotdata database (Infisical `dev`):
HOTDATA_LIVE_TEST=1 cargo test -p ou-db-ch --test hotdata_live -- --nocapture
```

## Full-stack e2e (RWX)

`.rwx/hotdata-e2e.yml` runs `Scripts/hotdata-e2e.sh` on an 8 CPU / 32 GB
RWX runner: it builds the server, boots it with
`CLICKHOUSE_BACKEND=hotdata` against Neon Postgres and a
[modal-redis](https://github.com/elviskahoro/bristol-ventures/tree/main/python/modal-redis)
Valkey (no Docker, no in-task services), seeds a project + ingestion key,
POSTs real OTLP logs to `/otlp/v1/logs`, and reads them back from Hotdata
(asserting bodies and attribute maps). Run secrets come from the RWX
vault (`hotdata-*`, `neon-*`, `modal-redis-*`).

Verified 2026-12-26: run
<https://cloud.rwx.com/isabelmay/runs/01a2b49ea6bd71439439ac3a0ebf7721>
boots (migrations on Neon, Hotdata schema sync), accepts the ingest
(HTTP 200), and reads both logs back from Hotdata with their per-row
attribute keys intact (`READBACK OK`).

Live Modal (`deploy/modal/`, `Scripts/modal-hotdata-verify.sh`): verified
2026-12-28 — deploy
<https://cloud.rwx.com/isabelmay/runs/01a2bbd17fdf7fca9514ec13670e6791>
OTLP ingest on `https://elviskahoro--oneuptime-web.us-east.modal.run` +
Hotdata readback; strict gRPC check
<https://cloud.rwx.com/isabelmay/runs/01a2bbd2e62c74d69ceb21d74c0a2270>.
Requires `TELEMETRY_WRITER_URL` unset on the Modal secret so WAL drains
in-process.
