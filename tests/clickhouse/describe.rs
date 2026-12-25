use sqlx::clickhouse::ClickHouse;
use sqlx::{Column, ColumnOrigin, Connection, Either, Executor, SqlSafeStr, TypeInfo};
use sqlx_test::new;

#[sqlx_macros::test]
async fn it_describes_simple() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;

    let d = conn.describe("SELECT * FROM tweet".into_sql_str()).await?;
    let columns: Vec<_> = d
        .columns()
        .iter()
        .enumerate()
        .map(|(i, column)| (column.name(), column.type_info().to_string(), d.nullable(i)))
        .collect();
    assert_eq!(
        columns,
        [
            ("id", "UInt64".to_owned(), Some(false)),
            ("created_at", "DateTime".to_owned(), Some(false)),
            ("text", "String".to_owned(), Some(false)),
            ("owner_id", "Nullable(UInt64)".to_owned(), Some(true)),
        ]
    );
    Ok(())
}

#[sqlx_macros::test]
async fn it_describes_expressions() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;

    let d = conn
        .describe(
            "WITH owners AS (SELECT owner_id FROM tweet) \
             SELECT text AS tweet_text, upper(text), [id] AS ids, \
                    (SELECT max(owner_id) FROM owners) AS last \
             FROM tweet"
                .into_sql_str(),
        )
        .await?;

    let names: Vec<_> = d.columns().iter().map(|column| column.name()).collect();
    assert_eq!(names, ["tweet_text", "upper(text)", "ids", "last"]);
    assert_eq!(d.column(2).type_info().name(), "Array(UInt64)");
    assert_eq!(d.nullable(1), Some(false));
    assert_eq!(d.nullable(3), Some(true));
    Ok(())
}

#[sqlx_macros::test]
async fn it_describes_the_origin_of_columns() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;

    let d = conn
        .describe(
            "WITH authors AS (SELECT id, owner_id AS author FROM tweet WHERE id > ?) \
             SELECT t.id AS tweet_id, author, upper(text), o.dummy \
             FROM tweet AS t JOIN authors AS a ON a.id = t.id CROSS JOIN system.one AS o"
                .into_sql_str(),
        )
        .await?;
    let origins: Vec<_> = d
        .columns()
        .iter()
        .map(|column| match column.origin() {
            ColumnOrigin::Table(origin) => format!("{} / {}", origin.table, origin.name),
            origin => format!("{origin:?}"),
        })
        .collect();
    assert_eq!(
        origins,
        [
            "tweet / id",
            "tweet / owner_id",
            "Expression",
            "system.one / dummy"
        ]
    );
    Ok(())
}

#[sqlx_macros::test]
async fn it_describes_parameters() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;

    // The type of a `?` is known only if the statement gives it.
    let d = conn
        .describe("SELECT id FROM tweet WHERE id = ? AND text = ? LIMIT ?".into_sql_str())
        .await?;
    assert_eq!(d.parameters(), Some(Either::Right(3)));
    assert_eq!(d.columns().len(), 1);

    let d = conn
        .describe("SELECT {ids:Array(UInt64)} AS ids, {name:String} AS name".into_sql_str())
        .await?;
    let Some(Either::Left(parameters)) = d.parameters() else {
        panic!("expected the types of the parameters");
    };
    let names: Vec<_> = parameters.iter().map(|ty| ty.to_string()).collect();
    assert_eq!(names, ["Array(UInt64)", "String"]);
    Ok(())
}

#[sqlx_macros::test]
async fn it_describes_statements_without_a_result() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;

    for sql in [
        "INSERT INTO tweet (id, text) VALUES (?, ?)",
        "INSERT INTO tweet (id, text) SELECT id, text FROM tweet WHERE id = ?",
        "CREATE TABLE describe_must_not_run (a UInt8) ENGINE = Memory",
        "ALTER TABLE tweet DELETE WHERE id = ?",
        "DROP TABLE tweet",
    ] {
        let d = conn.describe(sql.into_sql_str()).await?;
        assert_eq!(d.columns().len(), 0, "{sql}");
    }

    let count: u64 = sqlx::query_scalar(
        "SELECT count() FROM system.tables \
         WHERE database = currentDatabase() AND name IN ('tweet', 'describe_must_not_run')",
    )
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(count, 1);
    Ok(())
}

#[sqlx_macros::test]
async fn it_reports_errors_in_statements() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;

    for sql in [
        "SELECT no_such_column FROM tweet",
        "SELECT * FROM no_such_table",
        "SELECT FROM WHERE",
        "INSERT INTO tweet (no_such_column) VALUES (?)",
        "INSERT INTO no_such_table VALUES (?)",
    ] {
        let error = conn.describe(sql.into_sql_str()).await.unwrap_err();
        assert!(error.as_database_error().is_some(), "{sql}: {error:?}");
    }
    conn.ping().await?;
    Ok(())
}
