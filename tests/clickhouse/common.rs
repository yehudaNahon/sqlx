use sqlx::clickhouse::ClickHouseConnection;
use sqlx::{AssertSqlSafe, Executor};

pub async fn create_table(
    conn: &mut ClickHouseConnection,
    columns: &str,
) -> anyhow::Result<String> {
    let table = format!("test_{}", rand::random::<u64>());
    conn.execute(AssertSqlSafe(format!(
        "CREATE TABLE {table} ({columns}) ENGINE = MergeTree ORDER BY tuple()"
    )))
    .await?;
    Ok(table)
}

pub async fn count(conn: &mut ClickHouseConnection, table: &str) -> sqlx::Result<u64> {
    sqlx::query_scalar(AssertSqlSafe(format!("SELECT count() FROM {table}")))
        .fetch_one(conn)
        .await
}

pub async fn drop_table(conn: &mut ClickHouseConnection, table: &str) -> anyhow::Result<()> {
    conn.execute(AssertSqlSafe(format!("DROP TABLE {table}")))
        .await?;
    Ok(())
}
