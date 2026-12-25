use futures_util::TryStreamExt;
use sqlx::clickhouse::{ClickHouse, ClickHouseConnection};
use sqlx::{
    AssertSqlSafe, Column, Connection, Error, Executor, Row, SqlSafeStr, Statement, TypeInfo,
};
use sqlx_test::{new, pool};

/// Returns `None` if the server does not have `allow_experimental_transactions`.
async fn connect() -> anyhow::Result<Option<ClickHouseConnection>> {
    let mut conn = new::<ClickHouse>().await?;
    match conn.begin().await {
        Ok(tx) => tx.rollback().await?,
        Err(Error::Database(error)) if error.code().as_deref() == Some("48") => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    Ok(Some(conn))
}

async fn create_table(conn: &mut ClickHouseConnection) -> anyhow::Result<String> {
    let table = format!("transaction_{}", rand::random::<u64>());
    conn.execute(AssertSqlSafe(format!(
        "CREATE TABLE {table} (id UInt64) ENGINE = MergeTree ORDER BY id"
    )))
    .await?;
    Ok(table)
}

async fn insert(conn: &mut ClickHouseConnection, table: &str, id: u64) -> sqlx::Result<()> {
    sqlx::query(AssertSqlSafe(format!("INSERT INTO {table} VALUES (?)")))
        .bind(id)
        .execute(conn)
        .await
        .map(drop)
}

async fn count(conn: &mut ClickHouseConnection, table: &str) -> sqlx::Result<u64> {
    sqlx::query_scalar(AssertSqlSafe(format!("SELECT count() FROM {table}")))
        .fetch_one(conn)
        .await
}

async fn drop_table(conn: &mut ClickHouseConnection, table: &str) -> anyhow::Result<()> {
    conn.execute(AssertSqlSafe(format!("DROP TABLE {table}")))
        .await?;
    Ok(())
}

#[sqlx_macros::test]
async fn it_works_after_begin_failed() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let is_supported = match conn.begin().await {
        Ok(tx) => {
            tx.rollback().await?;
            true
        }
        Err(error) => {
            assert!(error.as_database_error().is_some(), "{error:?}");
            false
        }
    };

    let error = conn.begin_with("SELECT 1").await.unwrap_err();
    assert!(matches!(error, Error::BeginFailed), "{error:?}");
    assert!(!conn.is_in_transaction());
    let one: u8 = sqlx::query_scalar("SELECT 1").fetch_one(&mut conn).await?;
    assert_eq!(one, 1);

    assert_eq!(conn.begin().await.is_ok(), is_supported);
    conn.ping().await?;
    Ok(())
}

#[sqlx_macros::test]
async fn it_commits() -> anyhow::Result<()> {
    let Some(mut conn) = connect().await? else {
        return Ok(());
    };
    let mut observer = new::<ClickHouse>().await?;
    let table = create_table(&mut conn).await?;

    let mut tx = conn.begin().await?;
    assert!(tx.is_in_transaction());
    insert(&mut tx, &table, 1).await?;
    insert(&mut tx, &table, 2).await?;
    assert_eq!(count(&mut tx, &table).await?, 2);

    let mut other = observer.begin().await?;
    assert_eq!(count(&mut other, &table).await?, 0);
    other.rollback().await?;

    tx.commit().await?;
    assert!(!conn.is_in_transaction());
    assert_eq!(count(&mut observer, &table).await?, 2);
    drop_table(&mut conn, &table).await
}

#[sqlx_macros::test]
async fn it_rolls_back() -> anyhow::Result<()> {
    let Some(mut conn) = connect().await? else {
        return Ok(());
    };
    let table = create_table(&mut conn).await?;

    let mut tx = conn.begin().await?;
    insert(&mut tx, &table, 1).await?;
    tx.rollback().await?;
    assert_eq!(count(&mut conn, &table).await?, 0);

    // A rollback occurs if the transaction is dropped.
    let mut tx = conn.begin().await?;
    insert(&mut tx, &table, 2).await?;
    drop(tx);
    assert_eq!(count(&mut conn, &table).await?, 0);

    // After an error, only a rollback is possible.
    let mut tx = conn.begin().await?;
    insert(&mut tx, &table, 3).await?;
    assert!(tx.execute("SELECT throwIf(1)").await.is_err());
    assert!(insert(&mut tx, &table, 4).await.is_err());
    drop(tx);
    assert_eq!(count(&mut conn, &table).await?, 0);

    // The same with a stream that is not complete.
    let mut tx = conn.begin().await?;
    insert(&mut tx, &table, 5).await?;
    drop(tx.fetch("SELECT number FROM system.numbers"));
    drop(tx);
    insert(&mut conn, &table, 6).await?;
    assert_eq!(count(&mut conn, &table).await?, 1);
    drop_table(&mut conn, &table).await
}

#[sqlx_macros::test]
async fn it_begins_with_a_custom_statement() -> anyhow::Result<()> {
    let Some(mut conn) = connect().await? else {
        return Ok(());
    };
    let table = create_table(&mut conn).await?;
    let mut tx = conn.begin_with("BEGIN TRANSACTION").await?;
    insert(&mut tx, &table, 1).await?;
    tx.commit().await?;
    assert_eq!(count(&mut conn, &table).await?, 1);
    drop_table(&mut conn, &table).await
}

#[sqlx_macros::test]
async fn it_rejects_nested_transactions() -> anyhow::Result<()> {
    let Some(mut conn) = connect().await? else {
        return Ok(());
    };
    let table = create_table(&mut conn).await?;

    let mut tx = conn.begin().await?;
    insert(&mut tx, &table, 1).await?;
    let error = tx.begin().await.unwrap_err();
    assert!(matches!(error, Error::Protocol(_)), "{error:?}");
    let error = tx.begin_with("BEGIN").await.unwrap_err();
    assert!(
        matches!(error, Error::InvalidSavePointStatement),
        "{error:?}"
    );

    // The outer transaction continues.
    insert(&mut tx, &table, 2).await?;
    tx.commit().await?;
    assert_eq!(count(&mut conn, &table).await?, 2);
    drop_table(&mut conn, &table).await
}

#[sqlx_macros::test]
async fn it_describes_statements() -> anyhow::Result<()> {
    let Some(mut conn) = connect().await? else {
        return Ok(());
    };
    let mut tx = conn.begin().await?;
    let statement = tx
        .prepare(
            "SELECT id, owner_id AS `a b`, count() FROM tweet WHERE id = ? GROUP BY ALL"
                .into_sql_str(),
        )
        .await?;
    let columns: Vec<_> = statement
        .columns()
        .iter()
        .map(|column| (column.name(), column.type_info().name()))
        .collect();
    assert_eq!(
        columns,
        [
            ("id", "UInt64"),
            ("a b", "Nullable(UInt64)"),
            ("count()", "UInt64")
        ]
    );
    let row = statement.query().bind(1).fetch_one(&mut *tx).await?;
    assert_eq!(row.get::<u64, _>("count()"), 1);
    tx.commit().await?;
    Ok(())
}

#[sqlx_macros::test]
async fn it_works_with_bulk_inserts() -> anyhow::Result<()> {
    let Some(mut conn) = connect().await? else {
        return Ok(());
    };
    let table = create_table(&mut conn).await?;

    for commit in [false, true] {
        let mut tx = conn.begin().await?;
        let mut insert = tx.bulk_insert(&table, &["id"]).await?;
        for id in 0..10_u64 {
            insert
                .push_row(|row| {
                    row.push_bind(id);
                })
                .await?;
        }
        insert.finish().await?;
        if commit {
            tx.commit().await?;
        }
    }
    assert_eq!(count(&mut conn, &table).await?, 10);
    drop_table(&mut conn, &table).await
}

#[sqlx_macros::test]
async fn it_rolls_back_in_a_pool() -> anyhow::Result<()> {
    let Some(mut conn) = connect().await? else {
        return Ok(());
    };
    let table = create_table(&mut conn).await?;
    let pool = pool::<ClickHouse>().await?;

    for id in 0..10 {
        let mut tx = pool.begin().await?;
        insert(&mut tx, &table, id).await?;
        if id % 2 == 0 {
            tx.commit().await?;
        }
    }
    pool.close().await;
    assert_eq!(count(&mut conn, &table).await?, 5);
    drop_table(&mut conn, &table).await
}

#[sqlx_macros::test]
async fn it_continues_after_an_incomplete_result() -> anyhow::Result<()> {
    let Some(mut conn) = connect().await? else {
        return Ok(());
    };
    let table = create_table(&mut conn).await?;

    let mut tx = conn.begin().await?;
    insert(&mut tx, &table, 1).await?;
    let first = tx
        .fetch_one("SELECT number FROM numbers(5000000)")
        .await?
        .get::<u64, _>(0);
    assert_eq!(first, 0);
    let mut rows = tx.fetch("SELECT number FROM numbers(5000000)");
    assert!(rows.try_next().await?.is_some());
    drop(rows);
    insert(&mut tx, &table, 2).await?;
    tx.commit().await?;
    assert_eq!(count(&mut conn, &table).await?, 2);
    drop_table(&mut conn, &table).await
}

#[sqlx_macros::test]
async fn it_rolls_back_when_the_connection_is_dropped() -> anyhow::Result<()> {
    let Some(mut conn) = connect().await? else {
        return Ok(());
    };
    let mut observer = new::<ClickHouse>().await?;

    for sql in ["SELECT 1", "SELECT number FROM system.numbers"] {
        let mut tx = conn.begin().await?;
        let id: String = sqlx::query_scalar("SELECT toString(transactionID())")
            .fetch_one(&mut *tx)
            .await?;
        assert!(tx.fetch(sql).try_next().await?.is_some());
        // The guard of the transaction does not start the rollback.
        std::mem::forget(tx);
        drop(conn);

        let mut is_open = true;
        for _ in 0..100 {
            is_open = sqlx::query_scalar(
                "SELECT count() > 0 FROM system.transactions WHERE toString(tid) = ?",
            )
            .bind(&id)
            .fetch_one(&mut observer)
            .await?;
            if !is_open {
                break;
            }
            sqlx::__rt::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(!is_open, "{sql}");
        conn = new::<ClickHouse>().await?;
    }
    Ok(())
}
