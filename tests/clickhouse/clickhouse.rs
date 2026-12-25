use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::TryStreamExt;
use sqlx::clickhouse::{
    ClickHouse, ClickHouseArguments, ClickHouseConnectOptions, ClickHousePool,
    ClickHousePoolOptions, ClickHouseRow, ClickHouseSslMode,
};
use sqlx::{
    AssertSqlSafe, Column, ConnectOptions, Connection, Either, Executor, FromRow, QueryBuilder,
    Row, SqlSafeStr, Statement, TypeInfo,
};
use sqlx_test::{new, pool, setup_if_needed};

fn options() -> ClickHouseConnectOptions {
    setup_if_needed();
    ClickHouseConnectOptions::from_str(&std::env::var("DATABASE_URL").unwrap()).unwrap()
}

#[sqlx_macros::test]
async fn it_connects() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    conn.ping().await?;

    let (database, one): (String, u8) = sqlx::query_as("SELECT currentDatabase(), 1")
        .fetch_one(&mut conn)
        .await?;
    assert_eq!((database.as_str(), one), ("sqlx", 1));
    assert!(conn.server_version() >= (24, 8));

    conn.close().await?;
    Ok(())
}

#[sqlx_macros::test]
async fn it_reports_connection_errors() -> anyhow::Result<()> {
    let error = options()
        .password("wrong")
        .connect()
        .await
        .unwrap_err()
        .into_database_error()
        .unwrap();
    // `AUTHENTICATION_FAILED` or `REQUIRED_PASSWORD`
    assert!(
        matches!(error.code().as_deref(), Some("516" | "194")),
        "{error}"
    );

    let error = options()
        .database("no_such_database")
        .connect()
        .await
        .unwrap_err()
        .into_database_error()
        .unwrap();
    assert_eq!(error.code().as_deref(), Some("81"));

    let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let error = options().port(port).connect().await.unwrap_err();
    assert!(matches!(error, sqlx::Error::Io(_)), "{error:?}");
    Ok(())
}

#[sqlx_macros::test]
async fn it_explains_that_the_port_is_not_the_http_port() -> anyhow::Result<()> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let _ = socket.read(&mut [0; 1024]);
        let _ = socket.write_all(b"\x02\x65\0\0\0\x0dDB::Exception");
    });

    let error = options()
        .ssl_mode(ClickHouseSslMode::Disabled)
        .host("127.0.0.1")
        .port(port)
        .connect()
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("must be the HTTP port"), "{error}");
    Ok(())
}

#[sqlx_macros::test]
async fn it_connects_with_restricted_users() -> anyhow::Result<()> {
    let mut conn = options().username("read_only").connect().await?;
    let row = sqlx::query("SELECT id, text, ?, ? FROM tweet WHERE id = {id:UInt64}")
        .bind(0.5_f64)
        .bind("a\\b")
        .bind(1_i32)
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(row.try_get::<u64, _>("id")?, 1);
    assert_eq!(row.try_get::<f64, _>(2)?, 0.5);
    assert_eq!(row.try_get::<&str, _>(3)?, "a\\b");

    // Dropping a result works without the permission to change settings.
    let mut rows = conn.fetch("SELECT number FROM numbers(10000000)");
    assert!(rows.try_next().await?.is_some());
    drop(rows);
    conn.ping().await?;

    let error = conn
        .execute("INSERT INTO tweet (id, text) VALUES (2, 'x')")
        .await
        .unwrap_err();
    assert!(error.as_database_error().is_some(), "{error:?}");
    conn.close().await?;

    let mut url = url::Url::parse(&std::env::var("DATABASE_URL")?)?;
    url.set_username("no_password").unwrap();
    url.set_password(None).unwrap();
    let mut conn = ClickHouseConnectOptions::from_url(&url)?.connect().await?;
    let user: String = sqlx::query_scalar("SELECT currentUser()")
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(user, "no_password");
    Ok(())
}

#[derive(FromRow, Debug, PartialEq)]
struct Numbered {
    #[sqlx(rename = "number")]
    id: u64,
    label: Option<String>,
}

/// This test needs a `DATABASE_URL` with TLS and the certificates of `tests/certs`.
#[sqlx_macros::test]
async fn it_connects_with_tls() -> anyhow::Result<()> {
    if options().get_ssl_mode() == ClickHouseSslMode::Disabled {
        return Ok(());
    }

    let verify_identity = options()
        .ssl_mode(ClickHouseSslMode::VerifyIdentity)
        .ssl_ca("tests/certs/ca.crt");
    let error = verify_identity.connect().await.unwrap_err();
    assert!(
        matches!(error, sqlx::Error::Tls(_) | sqlx::Error::Io(_)),
        "{error:?}"
    );
    let verify_identity = verify_identity.tls_sni_servername("sqlx.test");
    verify_identity.connect().await?.close().await?;

    let mut conn = ClickHouseConnectOptions::new()
        .host(options().get_host())
        .port(options().get_port())
        .ssl_mode(ClickHouseSslMode::VerifyCa)
        .ssl_ca("tests/certs/ca.crt")
        .ssl_client_cert("tests/certs/client.crt")
        .ssl_client_key("tests/certs/keys/client.key")
        .username("client_certificate")
        .connect()
        .await?;
    let user: String = sqlx::query_scalar("SELECT currentUser()")
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(user, "client_certificate");
    Ok(())
}

#[sqlx_macros::test]
async fn it_maps_rows() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let rows: Vec<Numbered> = sqlx::query_as(
        "SELECT number, if(number % 2 = 0, NULL, concat('n', toString(number))) AS label \
         FROM numbers(?, ?)",
    )
    .bind(5)
    .bind(2)
    .fetch_all(&mut conn)
    .await?;

    assert_eq!(
        rows,
        [
            Numbered {
                id: 5,
                label: Some("n5".into())
            },
            Numbered { id: 6, label: None },
        ]
    );
    Ok(())
}

#[sqlx_macros::test]
async fn it_describes_columns() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let row = conn
        .fetch_one("SELECT id, owner_id AS `the owner`, created_at FROM tweet")
        .await?;
    let columns: Vec<_> = row
        .columns()
        .iter()
        .map(|column| (column.name(), column.type_info().name()))
        .collect();
    assert_eq!(
        columns,
        [
            ("id", "UInt64"),
            ("the owner", "Nullable(UInt64)"),
            ("created_at", "DateTime"),
        ]
    );
    assert!(matches!(
        row.try_get::<u64, _>("missing"),
        Err(sqlx::Error::ColumnNotFound(_))
    ));
    Ok(())
}

#[sqlx_macros::test]
async fn it_uses_all_kinds_of_placeholders() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;

    let row: (i32, String, String, u8) =
        sqlx::query_as("SELECT ?, /* ? */ '?', {name:String}, {name:String} = 'x' ?? 1 : 2 -- ?")
            .bind(7)
            .bind("x")
            .fetch_one(&mut conn)
            .await?;
    assert_eq!(row, (7, "?".into(), "x".into(), 1));

    let mut arguments = ClickHouseArguments::default();
    arguments.add_named("table", "tweet").unwrap();
    arguments.add_named("id", 1).unwrap();
    let text: String = sqlx::query_scalar_with(
        "SELECT text FROM {table:Identifier} WHERE id = {id:UInt64}",
        arguments,
    )
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(text, "#sqlx is pretty cool!");

    let error = sqlx::query("SELECT ?, ?")
        .bind(1)
        .fetch_one(&mut conn)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("2 positional parameters but 1 arguments"),
        "{error}"
    );
    Ok(())
}

#[sqlx_macros::test]
async fn it_binds_in_every_clause() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let numbers: Vec<u64> = sqlx::query_scalar(
        "WITH ? AS step \
         SELECT number * step AS n FROM numbers(?) \
         WHERE number IN ? OR number IN (?, ?) \
         GROUP BY n HAVING n > ? ORDER BY n DESC LIMIT ? OFFSET ?",
    )
    .bind(10_u8)
    .bind(100)
    .bind(vec![1_u64, 2, 3])
    .bind(50)
    .bind(60)
    .bind(10)
    .bind(2)
    .bind(1)
    .fetch_all(&mut conn)
    .await?;
    assert_eq!(numbers, [500, 30]);
    Ok(())
}

#[sqlx_macros::test]
async fn it_prepares_statements() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let statement = (&mut conn)
        .prepare("SELECT id, text FROM tweet WHERE id = {id:UInt64}".into_sql_str())
        .await?;

    assert_eq!(statement.columns()[1].name(), "text");
    assert_eq!(statement.columns()[1].type_info().name(), "String");
    match statement.parameters() {
        Some(Either::Left(types)) => assert_eq!(types[0].name(), "UInt64"),
        other => panic!("unexpected parameters: {other:?}"),
    }

    for _ in 0..2 {
        let row = statement.query().bind(1_u64).fetch_one(&mut conn).await?;
        assert_eq!(row.try_get::<u64, _>("id")?, 1);
    }

    let error = (&mut conn)
        .prepare("SELECT missing FROM tweet".into_sql_str())
        .await
        .unwrap_err();
    assert!(error.as_database_error().is_some(), "{error:?}");
    Ok(())
}

#[sqlx_macros::test]
async fn it_executes_scripts() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let results: Vec<_> = conn
        .fetch_many(
            "CREATE TEMPORARY TABLE script (a Int32, b String); -- comment;\n\
             INSERT INTO script VALUES (1, 'x;y'), (2, 'it''s');\n\
             SELECT b FROM script ORDER BY a; /* ; */ SELECT count() FROM script;\n\
             INSERT INTO script FORMAT CSV\n3,\"z;\"\n",
        )
        .try_collect()
        .await?;

    let mut rows = Vec::new();
    let mut affected = Vec::new();
    for item in results {
        match item {
            Either::Left(result) => affected.push(result.rows_affected()),
            Either::Right(row) => rows.push(row),
        }
    }
    assert_eq!(affected, [0, 2, 0, 0, 1]);
    let text: Vec<String> = rows[..2].iter().map(|row| row.get(0)).collect();
    assert_eq!(text, ["x;y", "it's"]);
    assert_eq!(rows[2].get::<u64, _>(0), 2);

    let last: String = sqlx::query_scalar("SELECT b FROM script WHERE a = 3")
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(last, "z;");
    Ok(())
}

#[sqlx_macros::test]
async fn it_keeps_session_state() -> anyhow::Result<()> {
    let mut conn = options()
        .setting("max_block_size", "1234")
        .connect()
        .await?;
    let block_size = "SELECT getSetting('max_block_size')::UInt64";
    let get = |row: ClickHouseRow| row.get::<u64, _>(0);

    assert_eq!(get(conn.fetch_one(block_size).await?), 1234);
    conn.execute("CREATE TEMPORARY TABLE session_test (a UInt8)")
        .await?;
    assert_eq!(get(conn.fetch_one(block_size).await?), 1234);
    conn.execute("SET max_block_size = 4321").await?;
    assert_eq!(get(conn.fetch_one(block_size).await?), 4321);

    let result = sqlx::query("INSERT INTO session_test VALUES (?), (?)")
        .bind(1)
        .bind(2)
        .execute(&mut conn)
        .await?;
    assert_eq!(result.rows_affected(), 2);
    conn.execute("USE system").await?;
    let (database, sum): (String, u64) =
        sqlx::query_as("SELECT currentDatabase(), sum(a) FROM session_test")
            .fetch_one(&mut conn)
            .await?;
    assert_eq!((database.as_str(), sum), ("system", 3));

    // The session is not visible to other connections.
    let mut other = new::<ClickHouse>().await?;
    assert!(other.execute("SELECT * FROM session_test").await.is_err());
    conn.ping().await?;
    conn.close().await?;
    Ok(())
}

#[sqlx_macros::test]
async fn it_cancels_queries_when_dropped() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let mut observer = new::<ClickHouse>().await?;

    for in_session in [false, true] {
        if in_session {
            conn.execute("CREATE TEMPORARY TABLE marker (a UInt8)")
                .await?;
        }
        let tag = format!("sqlx_dropped_{}", rand::random::<u64>());

        let start = Instant::now();
        // The older servers send the result after the end of the query.
        if conn.server_version() >= (25, 8) {
            let mut rows = conn.fetch(AssertSqlSafe(format!(
                "SELECT number, '{tag}' FROM system.numbers"
            )));
            for expected in 0..10_u64 {
                let row = rows.try_next().await?.unwrap();
                assert_eq!(row.get::<u64, _>(0), expected);
            }
        }

        // This query does not send any data before it is dropped.
        let slow = AssertSqlSafe(format!(
            "SELECT '{tag}', max(cityHash64(number)) FROM system.numbers"
        ));
        let result = sqlx::__rt::timeout(Duration::from_millis(300), conn.fetch_one(slow)).await;
        assert!(result.is_err());

        let one: u8 = sqlx::query_scalar("SELECT 1").fetch_one(&mut conn).await?;
        assert_eq!(one, 1);
        assert!(start.elapsed() < Duration::from_secs(10));

        let mut running = u64::MAX;
        while running > 0 && start.elapsed() < Duration::from_secs(20) {
            running = sqlx::query_scalar(
                "SELECT count() FROM system.processes \
                 WHERE position(query, ?) > 0 AND query NOT LIKE '%system.processes%'",
            )
            .bind(&tag)
            .fetch_one(&mut observer)
            .await?;
            sqlx::__rt::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(running, 0, "in_session: {in_session}");
    }
    Ok(())
}

#[sqlx_macros::test]
async fn it_reports_errors_after_the_first_rows() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let mut count = 0;
    let error = {
        let mut rows = conn.fetch(
            "SELECT number, throwIf(number = 3000000, 'too large') FROM system.numbers \
             SETTINGS max_block_size = 1000, max_threads = 1",
        );
        loop {
            match rows.try_next().await {
                Ok(Some(_)) => count += 1,
                Ok(None) => panic!("the result is complete after {count} rows"),
                Err(error) => break error,
            }
        }
    };
    let error = error.into_database_error().unwrap();
    assert_eq!(error.code().as_deref(), Some("395"));
    assert!(error.message().contains("too large"), "{error}");
    assert!(count <= 3_000_000);

    let one: u8 = sqlx::query_scalar("SELECT 1").fetch_one(&mut conn).await?;
    assert_eq!(one, 1);
    Ok(())
}

#[sqlx_macros::test]
async fn it_does_not_change_the_result_of_fetch_one() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    for (sql, expected) in [
        ("SELECT count() FROM numbers(10)", 10),
        (
            "SELECT sum(n) FROM (SELECT number AS n FROM numbers(5))",
            10,
        ),
        ("SELECT number FROM numbers(10) ORDER BY number DESC", 9),
        ("SELECT number FROM numbers(10) LIMIT 5 OFFSET 3", 3),
        (
            "SELECT count() FROM numbers(3) UNION ALL SELECT 3 LIMIT 1",
            3,
        ),
        (
            "SELECT number FROM numbers(10) WHERE number IN (SELECT number FROM numbers(4, 5)) \
             ORDER BY number DESC",
            8,
        ),
        (
            "WITH a AS (SELECT number FROM numbers(6)) SELECT max(number) FROM a",
            5,
        ),
        ("(SELECT 4::UInt64)", 4),
        (
            "SELECT number FROM numbers(3) EXCEPT SELECT number FROM numbers(2)",
            2,
        ),
        (
            "SELECT number FROM numbers(3) INTERSECT SELECT number FROM numbers(2, 9)",
            2,
        ),
        (
            "SELECT count() FROM numbers(4) LIMIT 1 SETTINGS max_threads = 1",
            4,
        ),
    ] {
        let value: u64 = sqlx::query_scalar(sql).fetch_one(&mut conn).await?;
        assert_eq!(value, expected, "{sql}");
    }
    let none = conn.fetch_optional("SELECT 1 WHERE false").await?;
    assert!(none.is_none());
    Ok(())
}

#[sqlx_macros::test]
async fn it_reads_the_results_of_other_statements() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let ty: String = conn.fetch_one("DESCRIBE TABLE tweet").await?.get("type");
    assert_eq!(ty, "UInt64");
    let exists: u8 = conn.fetch_one("EXISTS TABLE tweet").await?.get(0);
    assert_eq!(exists, 1);
    let tables: Vec<String> = sqlx::query_scalar("SHOW TABLES LIKE 'tweet'")
        .fetch_all(&mut conn)
        .await?;
    assert_eq!(tables, ["tweet"]);
    assert!(!conn.fetch_all("EXPLAIN SELECT 1").await?.is_empty());

    let error = conn
        .fetch_one("SELECT 1 FORMAT JSON")
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("copy_out_raw()"), "{error}");
    conn.ping().await?;
    Ok(())
}

#[sqlx_macros::test]
async fn it_counts_inserted_rows() -> anyhow::Result<()> {
    for async_insert in ["0", "1"] {
        let mut conn = options()
            .setting("async_insert", async_insert)
            .setting("wait_for_async_insert", "1")
            .connect()
            .await?;
        // An asynchronous insert with parameters fails on the older servers.
        if async_insert == "1" && conn.server_version() < (25, 8) {
            continue;
        }
        let table = format!("counted_{}", rand::random::<u64>());
        conn.execute(AssertSqlSafe(format!(
            "CREATE TABLE {table} (a UInt64, b String) ENGINE = MergeTree ORDER BY a"
        )))
        .await?;

        let mut builder: QueryBuilder<ClickHouse> =
            QueryBuilder::new(format!("INSERT INTO {table} (a, b) "));
        builder.push_values(0..400_u64, |mut row, id| {
            row.push_bind(id).push_bind(format!("name '{id}'"));
        });
        let result = builder.build().execute(&mut conn).await?;
        // The older servers do not count the rows of an asynchronous insert.
        if async_insert == "0" || conn.server_version() >= (26, 3) {
            assert_eq!(result.rows_affected(), 400, "async_insert = {async_insert}");
        }
        assert!(result.query_id().is_some());

        let result = conn
            .execute(AssertSqlSafe(format!(
                "INSERT INTO {table} SELECT a + 400, b FROM {table}"
            )))
            .await?;
        assert_eq!(result.rows_affected(), 400);

        let (count, last): (u64, String) = sqlx::query_as(AssertSqlSafe(format!(
            "SELECT count(), argMax(b, a) FROM {table}"
        )))
        .fetch_one(&mut conn)
        .await?;
        assert_eq!((count, last.as_str()), (800, "name '399'"));
        conn.execute(AssertSqlSafe(format!("DROP TABLE {table}")))
            .await?;
    }
    Ok(())
}

#[sqlx_macros::test]
async fn it_inserts_parameters_into_dynamic_columns() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    if conn.server_version() < (25, 8) {
        return Ok(());
    }
    conn.execute("CREATE TEMPORARY TABLE dynamic_test (a UInt8, b Dynamic, c JSON)")
        .await?;
    sqlx::query("INSERT INTO dynamic_test VALUES (?, ?, ?), (?, {text:Dynamic}, ?)")
        .bind(1)
        .bind(42_u16)
        .bind(sqlx::types::Json(serde_json::json!({ "k": [1, 2] })))
        .bind(2)
        .bind("43")
        .bind(r#"{"k": "'\\"}"#)
        .execute(&mut conn)
        .await?;

    let rows: Vec<(String, serde_json::Value)> =
        sqlx::query_as("SELECT dynamicType(b), c FROM dynamic_test ORDER BY a")
            .fetch_all(&mut conn)
            .await?;
    assert_eq!(rows[0].0, "UInt16");
    assert_eq!(rows[1].0, "String");
    assert_eq!(rows[1].1, serde_json::json!({ "k": "'\\" }));
    Ok(())
}

#[sqlx_macros::test]
async fn it_binds_long_values() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    for len in [1_000_usize, 200_000, 3_000_000] {
        let text = "ab'\\\n😎".repeat(len / 9);
        let list: Vec<u64> = (0..u64::try_from(len / 20)?).collect();
        let row = sqlx::query(
            "SELECT ?, length({list:Array(UInt64)}), ? AS small, ?::Map(String, UInt8)",
        )
        .bind(&text)
        .bind(&list)
        .bind(1.5_f64)
        .bind(std::collections::HashMap::from([("k", 1_u8)]))
        .fetch_one(&mut conn)
        .await?;
        assert!(row.try_get::<&str, _>(0)? == text);
        assert_eq!(row.try_get::<u64, _>(1)?, u64::try_from(list.len())?);
        assert_eq!(row.try_get::<f64, _>(2)?, 1.5);
    }
    Ok(())
}

#[sqlx_macros::test]
async fn it_binds_many_values() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    conn.execute("CREATE TEMPORARY TABLE many (a UInt64, b String, c Nullable(Float64))")
        .await?;
    let mut builder: QueryBuilder<ClickHouse> = QueryBuilder::new("INSERT INTO many ");
    builder.push_values(0..10_000_u64, |mut row, id| {
        row.push_bind(id)
            .push_bind(format!("{id}\\'?"))
            .push_bind((id % 2 == 0).then_some(0.1));
    });
    let result = builder.build().execute(&mut conn).await?;
    assert_eq!(result.rows_affected(), 10_000);

    let mut builder: QueryBuilder<ClickHouse> =
        QueryBuilder::new("SELECT count(), max(c), max(b) FROM many WHERE a IN (");
    let mut ids = builder.separated(", ");
    for id in 0..5_000_u64 {
        ids.push_bind(id * 2);
    }
    builder.push(")");
    let row: (u64, Option<f64>, String) = builder.build_query_as().fetch_one(&mut conn).await?;
    assert_eq!(row, (5000, Some(0.1), "9998\\'?".to_owned()));
    Ok(())
}

#[sqlx_macros::test]
async fn it_works_in_a_pool() -> anyhow::Result<()> {
    let pool = pool::<ClickHouse>().await?;
    let tasks: Vec<_> = (0..20_u64)
        .map(|id| {
            let pool = pool.clone();
            sqlx::__rt::spawn(async move {
                let sum: u64 = sqlx::query_scalar("SELECT sum(number) + ? FROM numbers(1000)")
                    .bind(id)
                    .fetch_one(&pool)
                    .await?;
                // A stream that is not read to the end returns to the pool.
                let mut rows = pool.fetch("SELECT number FROM numbers(1000000)");
                rows.try_next().await?;
                Ok::<_, sqlx::Error>(sum - id)
            })
        })
        .collect();
    for task in tasks {
        assert_eq!(task.await?, 499_500);
    }
    pool.close().await;

    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<ClickHousePool>();
    assert_send_sync::<sqlx::ClickHouseConnection>();
    Ok(())
}

/// Starts a proxy that closes a connection when it is idle for the time `keep_alive`.
fn start_proxy(target: String, keep_alive: Duration) -> std::io::Result<(u16, Arc<AtomicUsize>)> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    let connections = Arc::new(AtomicUsize::new(0));
    let count = connections.clone();
    std::thread::spawn(move || {
        for client in listener.incoming() {
            count.fetch_add(1, Ordering::SeqCst);
            let mut client = client.unwrap();
            let mut server = TcpStream::connect(&target).unwrap();
            client.set_read_timeout(Some(keep_alive)).unwrap();
            std::thread::spawn({
                let mut client = client.try_clone().unwrap();
                let mut server = server.try_clone().unwrap();
                move || std::io::copy(&mut server, &mut client)
            });
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut client, &mut server);
                let _ = client.shutdown(Shutdown::Both);
                let _ = server.shutdown(Shutdown::Both);
            });
        }
    });
    Ok((port, connections))
}

#[sqlx_macros::test]
async fn it_calls_the_pool_callbacks() -> anyhow::Result<()> {
    const COUNT: &str = "SELECT countIf(event = 'acquire'), countIf(event = 'release') FROM events";

    let pool = ClickHousePoolOptions::new()
        .max_connections(1)
        .after_connect(|conn, _| {
            Box::pin(async move {
                conn.execute("CREATE TEMPORARY TABLE events (event String)")
                    .await?;
                Ok(())
            })
        })
        .before_acquire(|conn, _| {
            Box::pin(async move {
                conn.execute("INSERT INTO events VALUES ('acquire')")
                    .await?;
                let (acquired, _): (u64, u64) = sqlx::query_as(COUNT).fetch_one(conn).await?;
                Ok(acquired < 3)
            })
        })
        .after_release(|conn, _| {
            Box::pin(async move {
                conn.execute("INSERT INTO events VALUES ('release')")
                    .await?;
                Ok(true)
            })
        })
        .connect_lazy_with(options());

    for expected in [(0, 0), (1, 1), (2, 2), (0, 0), (1, 1)] {
        let counts: (u64, u64) = sqlx::query_as(COUNT).fetch_one(&pool).await?;
        assert_eq!(counts, expected);
    }
    Ok(())
}

#[sqlx_macros::test]
async fn it_reconnects_when_the_server_closes_the_connection() -> anyhow::Result<()> {
    let options = options();
    let target = format!("{}:{}", options.get_host(), options.get_port());
    let (port, connections) = start_proxy(target, Duration::from_millis(500))?;
    let mut conn = options.host("127.0.0.1").port(port).connect().await?;

    conn.execute("CREATE TEMPORARY TABLE survives (a UInt8)")
        .await?;
    for i in 0..5_u8 {
        if i % 2 == 0 {
            sqlx::__rt::sleep(Duration::from_millis(700)).await;
        }
        sqlx::query("INSERT INTO survives VALUES (?)")
            .bind(i)
            .execute(&mut conn)
            .await?;
    }
    let sum: u64 = sqlx::query_scalar("SELECT sum(a) FROM survives")
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(sum, 10);
    assert_eq!(connections.load(Ordering::SeqCst), 4);
    Ok(())
}

#[sqlx_macros::test]
async fn it_applies_url_settings() -> anyhow::Result<()> {
    let mut url = url::Url::parse(&std::env::var("DATABASE_URL")?)?;
    url.query_pairs_mut()
        .append_pair("max_threads", "3")
        .append_pair("log_comment", "a+b c");
    let pool = ClickHousePoolOptions::new()
        .max_connections(1)
        .connect(url.as_str())
        .await?;
    let (threads, comment): (u64, String) = sqlx::query_as(
        "SELECT getSetting('max_threads')::UInt64, getSetting('log_comment')::String",
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((threads, comment.as_str()), (3, "a+b c"));
    Ok(())
}

#[sqlx_macros::test]
async fn it_rejects_values_that_a_parameter_cannot_hold() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let query = sqlx::query;
    for (query, expected) in [
        (query("SELECT {x:UInt8}").bind(300), "out of range"),
        (query("SELECT {x:UInt64}").bind(-1), "out of range"),
        (
            query("SELECT {x:Array(UInt8)}").bind(vec![1, 256]),
            "out of range",
        ),
        (query("SELECT {x:Bool}").bind(None::<bool>), "NULL"),
        (query("SELECT {x:String}").bind(None::<&str>), "NULL"),
        (
            query("SELECT {x:FixedString(2)}").bind("abc"),
            "out of range",
        ),
        (query("SELECT {x:Enum8('a' = 1)}").bind("b"), "variant"),
        (
            query("SELECT {x:Tuple(Date, UInt8)}").bind(("2024-01-02", 256)),
            "out of range",
        ),
    ] {
        let error = conn.fetch_one(query).await.unwrap_err();
        assert!(matches!(error, sqlx::Error::Encode(_)), "{error:?}");
        assert!(error.to_string().contains(expected), "{error}");
    }

    // The server converts the text of the other values.
    let values: (String, u8, Option<String>, String) = sqlx::query_as(
        "SELECT toString({a:Date}), {b:UInt8}, {c:Nullable(String)}, toString({d:Decimal(9, 2)})",
    )
    .bind("2024-01-02")
    .bind("5")
    .bind(None::<String>)
    .bind(1.5_f64)
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(values, ("2024-01-02".into(), 5, None, "1.5".into()));
    Ok(())
}

#[sqlx_macros::test]
async fn it_works_after_the_permissions_change() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    conn.execute("SET readonly = 1").await?;
    let value: f64 = sqlx::query_scalar("SELECT ?")
        .bind(0.1_f64)
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(value, 0.1);
    conn.ping().await?;
    conn.close().await?;
    Ok(())
}

#[sqlx_macros::test]
async fn it_inserts_from_a_column_that_has_the_name_of_a_clause() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    conn.execute("CREATE TEMPORARY TABLE clauses (id UInt8, format String, values String)")
        .await?;
    sqlx::query("INSERT INTO clauses VALUES (?, ?, ?)")
        .bind(1)
        .bind("csv")
        .bind("a")
        .execute(&mut conn)
        .await?;
    sqlx::query(
        "INSERT INTO clauses SELECT id + ?, format, values FROM clauses WHERE format = ? AND ‘?’ != values",
    )
    .bind(1)
    .bind("csv")
    .execute(&mut conn)
    .await?;
    let rows: Vec<(u8, String, String)> = sqlx::query_as("SELECT * FROM clauses ORDER BY id")
        .fetch_all(&mut conn)
        .await?;
    assert_eq!(
        rows,
        [1, 2].map(|id| (id, "csv".to_owned(), "a".to_owned()))
    );
    Ok(())
}

#[sqlx_macros::test]
async fn it_rejects_rows_without_data() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let error = conn.fetch_all("SELECT tuple()").await.unwrap_err();
    assert!(error.to_string().contains("empty tuples"), "{error}");

    let row = conn.fetch_one("SELECT tuple(), 1").await?;
    assert_eq!(row.try_get::<u8, _>(1)?, 1);
    Ok(())
}

#[sqlx_macros::test]
async fn it_reports_json_that_it_cannot_decode() -> anyhow::Result<()> {
    let mut conn = options().username("read_only").connect().await?;
    if conn.server_version() < (25, 8) {
        return Ok(());
    }
    for ty in ["JSON", "Dynamic", "Array(Dynamic)"] {
        let value = match ty {
            "Array(Dynamic)" => "[CAST('{\"a\": 1}', 'JSON')::Dynamic]",
            _ => "CAST('{\"a\": 1}', 'JSON')",
        };
        let error = conn
            .fetch_all(AssertSqlSafe(format!("SELECT {value}::{ty}, 1")))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("toJSONString()"), "{error}");
    }
    conn.ping().await?;
    Ok(())
}
