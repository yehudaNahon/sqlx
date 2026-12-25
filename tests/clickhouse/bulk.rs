use std::time::Duration;

use futures_util::TryStreamExt;
use sqlx::clickhouse::{ClickHouse, ClickHouseConnection, ClickHousePoolExt};
use sqlx::types::Json;
use sqlx::{AssertSqlSafe, Connection, Error, Executor, Row};
use sqlx_test::{new, pool};

async fn create_table(conn: &mut ClickHouseConnection, columns: &str) -> anyhow::Result<String> {
    let table = format!("bulk_{}", rand::random::<u64>());
    conn.execute(AssertSqlSafe(format!(
        "CREATE TABLE {table} ({columns}) ENGINE = MergeTree ORDER BY tuple()"
    )))
    .await?;
    Ok(table)
}

async fn count(conn: &mut ClickHouseConnection, table: &str) -> anyhow::Result<u64> {
    let sql = format!("SELECT count() FROM {table}");
    Ok(sqlx::query_scalar(AssertSqlSafe(sql))
        .fetch_one(conn)
        .await?)
}

async fn drop_table(conn: &mut ClickHouseConnection, table: &str) -> anyhow::Result<()> {
    conn.execute(AssertSqlSafe(format!("DROP TABLE {table}")))
        .await?;
    Ok(())
}

#[sqlx_macros::test]
async fn it_inserts_many_rows() -> anyhow::Result<()> {
    const ROWS: u64 = 300_000;
    let mut conn = new::<ClickHouse>().await?;
    let table = create_table(&mut conn, "id UInt64, name String, score Nullable(Float64)").await?;

    let mut insert = conn.bulk_insert(&table, &["name", "id", "score"]).await?;
    for id in 0..ROWS {
        insert
            .push_row(|row| {
                row.push_bind(format!("name {id}"))
                    .push_bind(id)
                    .push_bind((id % 2 == 0).then_some(id as f64 / 2.0));
            })
            .await?;
    }
    let result = insert.finish().await?;
    assert_eq!(result.rows_affected(), ROWS);

    let row: (u64, u64, f64, String) = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT count(score), sum(id), max(score), argMax(name, id) FROM {table}"
    )))
    .fetch_one(&mut conn)
    .await?;
    let last = ROWS - 1;
    let max_score = (ROWS - 2) as f64 / 2.0;
    let expected = (ROWS / 2, ROWS * last / 2, max_score, format!("name {last}"));
    assert_eq!(row, expected);
    drop_table(&mut conn, &table).await
}

#[sqlx_macros::test]
async fn it_uses_the_types_of_the_columns() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let table = create_table(
        &mut conn,
        "a Decimal(10, 2), b LowCardinality(String), c Array(Nullable(Int16)), \
         d Map(String, UInt8), e Enum8('x' = 1, 'y' = 2), f FixedString(3), \
         g DateTime64(3, 'UTC'), h UInt8 DEFAULT 7, i UInt8 MATERIALIZED h + 1, \
         j UInt8 ALIAS h + 2",
    )
    .await?;

    let time: sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc> =
        "2024-02-29T01:02:03.456789Z".parse()?;
    let mut insert = conn.bulk_insert(&table, &[]).await?;
    insert
        .push_row(|row| {
            row.push_bind(12)
                .push_bind("low")
                .push_bind(vec![Some(1_i64), None])
                .push_bind(std::collections::BTreeMap::from([("k".to_owned(), 5)]))
                .push_bind("y")
                .push_bind("ab")
                .push_bind(time)
                .push_bind(8);
        })
        .await?;
    insert.finish().await?;

    let text: String = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT toString((a, b, c, d, e, f, g, h, i, j)) FROM {table}"
    )))
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(
        text,
        "(12,'low',[1,NULL],{'k':5},'y','ab\\0','2024-02-29 01:02:03.456',8,9,10)"
    );
    drop_table(&mut conn, &table).await
}

#[sqlx_macros::test]
async fn it_inserts_semi_structured_values() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    if conn.server_version() < (25, 8) {
        return Ok(());
    }
    let table = create_table(
        &mut conn,
        "id UInt8, a Dynamic, b JSON, c Variant(String, UInt64)",
    )
    .await?;

    let mut insert = conn.bulk_insert(&table, &[]).await?;
    let json = serde_json::json!({"a": {"b": [1, 2]}, "c": "it's"});
    insert
        .push_row(|row| {
            row.push_bind(0).push_bind("5");
            row.push_bind(Json(&json)).push_bind("7");
        })
        .await?;
    insert
        .push_row(|row| {
            row.push_bind(1).push_bind(5_u16);
            row.push_bind(Json(&json)).push_bind(7_u64);
        })
        .await?;
    insert
        .push_row(|row| {
            row.push_bind(2).push_bind(vec![Some(1.5_f64), None]);
            row.push_bind(json.to_string()).push_bind(None::<String>);
        })
        .await?;
    insert
        .push_row(|row| {
            row.push_bind(3).push_bind(None::<bool>);
            row.push_bind(Json(&json)).push_bind(8_u64);
        })
        .await?;
    insert.finish().await?;

    let types: Vec<(String, String)> = sqlx::query_as(AssertSqlSafe(format!(
        "SELECT dynamicType(a), toString(variantType(c)) FROM {table} ORDER BY id"
    )))
    .fetch_all(&mut conn)
    .await?;
    let types: Vec<_> = types.iter().map(|(a, c)| (&**a, &**c)).collect();
    assert_eq!(
        types,
        [
            ("String", "String"),
            ("UInt16", "UInt64"),
            ("Array(Nullable(Float64))", "None"),
            ("None", "UInt64"),
        ]
    );
    let rows = conn
        .fetch_all(AssertSqlSafe(format!("SELECT b FROM {table}")))
        .await?;
    for row in rows {
        assert_eq!(row.get::<Json<serde_json::Value>, _>(0).0, json);
    }
    drop_table(&mut conn, &table).await
}

#[sqlx_macros::test]
async fn it_rejects_invalid_rows_and_continues() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let table = create_table(&mut conn, "a UInt8, b String").await?;

    let mut insert = conn.bulk_insert(&table, &[]).await?;
    for (index, value) in [1, 300, 2].into_iter().enumerate() {
        let result = insert
            .push_row(|row| {
                row.push_bind(value).push_bind("x");
            })
            .await;
        match result {
            Ok(_) => assert_ne!(index, 1),
            Err(error) => {
                assert_eq!(index, 1);
                assert!(matches!(error, Error::Encode(_)), "{error}");
                assert!(error.to_string().contains("\"a\""), "{error}");
            }
        }
    }
    let Err(error) = insert
        .push_row(|row| {
            row.push_bind(1);
        })
        .await
    else {
        panic!("the row is not complete");
    };
    assert!(error.to_string().contains("1 values"), "{error}");
    let Err(error) = insert
        .push_row(|row| {
            row.push_bind(None::<u8>).push_bind("x");
        })
        .await
    else {
        panic!("the column is not nullable");
    };
    assert!(matches!(error, Error::Encode(_)), "{error}");
    assert_eq!(insert.finish().await?.rows_affected(), 2);
    assert_eq!(count(&mut conn, &table).await?, 2);

    let Err(error) = conn.bulk_insert(&table, &["a", "c"]).await else {
        panic!("the column does not exist");
    };
    assert!(matches!(error, Error::ColumnNotFound(name) if name == "c"));
    assert!(conn.bulk_insert("no_such_table", &[]).await.is_err());
    conn.ping().await?;
    drop_table(&mut conn, &table).await
}

#[sqlx_macros::test]
async fn it_discards_an_insert_that_is_not_complete() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let table = create_table(&mut conn, "id UInt64, name String").await?;

    for (is_dropped, rows) in [(true, 10), (false, 10), (true, 100_000), (false, 100_000)] {
        let mut insert = conn.bulk_insert(&table, &[]).await?;
        for id in 0..rows {
            insert
                .push_row(|row| {
                    row.push_bind(id).push_bind("some text");
                })
                .await?;
        }
        if is_dropped {
            drop(insert);
        } else {
            insert.abort().await?;
        }
        assert_eq!(count(&mut conn, &table).await?, 0, "{is_dropped} {rows}");
    }

    // The same for a connection that is dropped together with the insert.
    let mut other = new::<ClickHouse>().await?;
    let mut copy = other
        .copy_in_raw(&format!("INSERT INTO {table} FORMAT CSV"))
        .await?;
    copy.send("1,a\n2,b\n").await?;
    drop(copy);
    drop(other);
    sqlx::__rt::sleep(Duration::from_millis(300)).await;
    assert_eq!(count(&mut conn, &table).await?, 0);
    drop_table(&mut conn, &table).await
}

#[sqlx_macros::test]
async fn it_inserts_in_a_session() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    conn.execute("CREATE TEMPORARY TABLE bulk_session (id UInt64)")
        .await?;

    let mut insert = conn.bulk_insert("bulk_session", &["id"]).await?;
    insert
        .push_row(|row| {
            row.push_bind(1);
        })
        .await?;
    drop(insert);
    assert_eq!(count(&mut conn, "bulk_session").await?, 0);

    let mut insert = conn.bulk_insert("bulk_session", &["id"]).await?;
    for id in 0..10 {
        insert
            .push_row(|row| {
                row.push_bind(id);
            })
            .await?;
    }
    insert.finish().await?;
    assert_eq!(count(&mut conn, "bulk_session").await?, 10);
    Ok(())
}

#[sqlx_macros::test]
async fn it_copies_data_in() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let table = create_table(&mut conn, "id UInt64, name String").await?;
    let statement = format!("INSERT INTO {table} FORMAT CSV");

    let mut copy = conn.copy_in_raw(&statement).await?;
    copy.send("1,\"a").await?.send("\"\n2,b\n").await?;
    copy.read_from(&b"3,c\n"[..]).await?;
    assert_eq!(copy.finish().await?.rows_affected(), 3);

    // The server stops at the first error, long before the end of the data.
    let mut copy = conn.copy_in_raw(&statement).await?;
    let mut data = "not a number,x\n".repeat(10_000);
    data.push_str(&"4,d\n".repeat(100_000));
    let mut result = Ok(());
    for _ in 0..200 {
        result = copy.send(data.clone()).await.map(drop);
        if result.is_err() {
            break;
        }
    }
    let result = match result {
        Ok(()) => copy.finish().await.map(drop),
        Err(error) => {
            assert!(copy.send("5,e\n").await.is_err());
            drop(copy);
            Err(error)
        }
    };
    let error = result.unwrap_err();
    assert!(error.as_database_error().is_some(), "{error:?}");
    assert_eq!(count(&mut conn, &table).await?, 3);

    let Err(error) = conn.copy_in_raw("SELECT 1").await else {
        panic!("this statement is not an insert");
    };
    assert!(matches!(error, Error::Protocol(_)));
    drop_table(&mut conn, &table).await
}

#[sqlx_macros::test]
async fn it_copies_data_out() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;

    let chunks: Vec<_> = conn
        .copy_out_raw("SELECT number, 'a,b' FROM numbers(3) FORMAT CSV")
        .await?
        .try_collect()
        .await?;
    assert_eq!(chunks.concat(), b"0,\"a,b\"\n1,\"a,b\"\n2,\"a,b\"\n");

    // An error after the start of the result is not a part of the data.
    for format in ["CSV", "JSONEachRow", "JSON", "Parquet"] {
        let sql = format!(
            "SELECT throwIf(number = 3000000, 'too large') AS a, number FROM numbers(5000000) \
             SETTINGS max_threads = 1 FORMAT {format}"
        );
        let result: Result<Vec<_>, _> = match conn.copy_out_raw(&sql).await {
            Ok(stream) => stream.try_collect().await,
            Err(error) => Err(error),
        };
        let error = result.unwrap_err();
        assert!(error.to_string().contains("too large"), "{format}: {error}");
        conn.ping().await?;
    }

    // The connection is available if the stream is dropped.
    let mut stream = conn
        .copy_out_raw("SELECT number FROM numbers(100000000) FORMAT CSV")
        .await?;
    assert!(stream.try_next().await?.is_some());
    drop(stream);
    conn.ping().await?;
    Ok(())
}

#[sqlx_macros::test]
async fn it_copies_through_a_pool() -> anyhow::Result<()> {
    let pool = pool::<ClickHouse>().await?;
    let mut conn = pool.acquire().await?;
    let table = create_table(&mut conn, "id UInt64").await?;
    drop(conn);

    let mut insert = pool.bulk_insert(&table, &["id"]).await?;
    for id in 0..5_u64 {
        insert
            .push_row(|row| {
                row.push_bind(id);
            })
            .await?;
    }
    insert.finish().await?;
    let mut copy = pool
        .copy_in_raw(&format!("INSERT INTO {table} FORMAT TSV"))
        .await?;
    copy.send("5\n").await?;
    copy.finish().await?;
    let mut insert = pool.bulk_insert(&table, &["id"]).await?;
    insert
        .push_row(|row| {
            row.push_bind(6);
        })
        .await?;
    drop(insert);

    let chunks: Vec<_> = pool
        .copy_out_raw(&format!("SELECT sum(id), count() FROM {table} FORMAT TSV"))
        .await?
        .try_collect()
        .await?;
    assert_eq!(chunks.concat(), b"15\t6\n");

    pool.execute(AssertSqlSafe(format!("DROP TABLE {table}")))
        .await?;
    Ok(())
}
