//! Live Hotdata round-trip: bootstrap the baseline tables, insert a log
//! row, read it back raw and parameterized. Gated on `HOTDATA_LIVE_TEST=1`
//! and the `HOTDATA_*` env (Infisical `dev` carries them), so CI without
//! credentials skips it instead of failing.

use ou_config::EnvSource;
use ou_db_ch::{
    ClickHouseBaseline, ClickHouseClient, ClickHouseConfig, HotdataConfig, QuerySettings,
};
use serde_json::Value;

fn live_client() -> Result<Option<ClickHouseClient>, Box<dyn std::error::Error>> {
    if std::env::var_os("HOTDATA_LIVE_TEST").is_none() {
        eprintln!("skipping hotdata_live: HOTDATA_LIVE_TEST unset");
        return Ok(None);
    }
    let env = EnvSource::from_process_env()?;
    let mut cmd_env = std::collections::BTreeMap::new();
    cmd_env.insert("CLICKHOUSE_BACKEND".to_string(), "hotdata".to_string());
    for key in [
        "HOTDATA_API_KEY",
        "HOTDATA_API_URL",
        "HOTDATA_WORKSPACE_ID",
        "HOTDATA_WORKSPACE",
        "HOTDATA_DATABASE_ID",
        "HOTDATA_DATABASE",
    ] {
        if let Some(value) = env.get_non_empty(key) {
            cmd_env.insert(key.to_string(), value);
        }
    }
    let source = EnvSource::from_pairs(cmd_env.iter().map(|(k, v)| (k.clone(), v.clone())));
    let mut config = ClickHouseConfig::new("http://127.0.0.1:8123");
    let warnings = config.apply_env(&source);
    assert!(
        config.hotdata.is_some(),
        "HOTDATA_* env incomplete (warnings: {warnings:?})"
    );
    Ok(Some(ClickHouseClient::new(config)?))
}

#[tokio::test]
async fn hotdata_round_trip() -> Result<(), Box<dyn std::error::Error>> {
    let Some(client) = live_client()? else {
        return Ok(());
    };
    assert!(client.is_hotdata_backend());
    client.ping().await?;

    let baseline = ClickHouseBaseline::embedded()?;
    let created = client.bootstrap_hotdata_tables(&baseline).await?;
    eprintln!("hotdata_live: bootstrapped {created} tables");

    let project = format!(
        "hotdata-e2e-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs()
    );
    let row = serde_json::json!({
        "projectId": project,
        "_id": "hotdata-live-1",
        "severityText": "info",
        "severityNumber": 9,
        "body": "hotdata live round trip",
        "time": "2024-01-01 00:00:00",
        "createdAt": "2024-01-01 00:00:00",
        // Free-form attribute maps: the rows a JSON load refuses (409
        // struct widening) and a Parquet Map load carries.
        "attributes": { "region": "eu-west-1", "user.id": "42" },
        "attributeKeys": ["region", "user.id"],
    });
    let row2 = serde_json::json!({
        "projectId": project,
        "_id": "hotdata-live-2",
        "severityText": "error",
        "severityNumber": 17,
        "body": "hotdata live round trip two",
        "time": "2024-01-01 00:01:00",
        "createdAt": "2024-01-01 00:01:00",
        "attributes": { "k8s.namespace": "prod", "region": "us-east-1" },
        "attributeKeys": ["k8s.namespace", "region"],
    });
    client
        .insert_json_each_row_bytes("LogItemV3", format!("{row}\n{row2}\n").as_bytes())
        .await?;

    // Raw read path, including the map values themselves.
    let sql = format!(
        "SELECT projectId, _id, attributes FROM LogItemV3 WHERE projectId = '{project}' ORDER BY _id"
    );
    let rows: Vec<Value> = client.query_json_rows(&sql).await?;
    assert_eq!(rows.len(), 2, "raw read-back: {rows:?}");
    assert_eq!(rows[0]["_id"], serde_json::json!("hotdata-live-1"));
    assert_eq!(
        rows[0]["attributes"]["region"],
        serde_json::json!("eu-west-1"),
        "attributes read-back: {rows:?}"
    );
    assert_eq!(
        rows[1]["attributes"]["k8s.namespace"],
        serde_json::json!("prod"),
        "attributes read-back: {rows:?}"
    );

    // Parameterized statement path ({p0:String} bound server-side).
    let mut statement = ou_db_ch::Statement::from_sql(
        "SELECT projectId, _id FROM LogItemV3 WHERE projectId = {p0:String}",
    );
    statement.push_param(ou_db_ch::ChParamType::String, project.clone());
    let rows = client
        .query_statement_json_values(&statement, &QuerySettings::default())
        .await?;
    assert_eq!(rows.len(), 2, "parameterized read-back: {rows:?}");

    // Column verification reads information_schema on this backend.
    let report = client
        .verify_table_columns("LogItemV3", &["projectId", "_id"])
        .await?;
    assert!(report.compatible, "missing: {:?}", report.missing_columns);
    Ok(())
}

#[test]
fn hotdata_config_from_env_shape() {
    let source = EnvSource::from_pairs([
        ("CLICKHOUSE_BACKEND", "hotdata"),
        ("HOTDATA_API_KEY", "k"),
        ("HOTDATA_WORKSPACE", "ws"),
        ("HOTDATA_DATABASE", "db"),
    ]);
    let mut warnings = Vec::new();
    let config = HotdataConfig::from_env(&source, &mut warnings).expect("hotdata config");
    assert_eq!(config.workspace_id, "ws");
    assert_eq!(config.database_id, "db");
    assert!(warnings.is_empty());
}
