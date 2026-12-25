use sqlx::any::{AnyConnectOptions, AnyPoolOptions, AnyRow};
use sqlx::{Any, Column, Connection, Executor, Row, SqlSafeStr, TypeInfo, ValueRef};
use sqlx_test::new;

#[sqlx_macros::test]
async fn it_works_through_any() -> anyhow::Result<()> {
    sqlx::any::install_default_drivers();

    let mut conn = new::<Any>().await?;
    assert_eq!(conn.backend_name(), "ClickHouse");

    conn.execute(
        "CREATE TEMPORARY TABLE any_types \
         (a Int32, b Nullable(String), c Float64, d Bool, e Int64, f Int16)",
    )
    .await?;
    let result =
        sqlx::query("INSERT INTO any_types VALUES (?, ?, ?, ?, ?, ?), (2, NULL, 0, 0, 0, 0)")
            .bind(1_i32)
            .bind("it's")
            .bind(0.1_f64)
            .bind(true)
            .bind(i64::MIN)
            .bind(-3_i16)
            .execute(&mut conn)
            .await?;
    assert_eq!(result.rows_affected(), 2);
    assert_eq!(result.last_insert_id(), None);

    let rows: Vec<AnyRow> = sqlx::query("SELECT * FROM any_types ORDER BY a")
        .fetch_all(&mut conn)
        .await?;
    assert_eq!(rows[0].get::<i32, _>("a"), 1);
    assert_eq!(rows[0].get::<String, _>("b"), "it's");
    assert_eq!(rows[0].get::<f64, _>("c"), 0.1);
    assert!(rows[0].get::<bool, _>("d"));
    assert_eq!(rows[0].get::<i64, _>("e"), i64::MIN);
    assert_eq!(rows[0].get::<i16, _>("f"), -3);
    assert_eq!(rows[1].get::<Option<String>, _>("b"), None);
    assert!(rows[1].try_get_raw("b")?.is_null());
    Ok(())
}

#[sqlx_macros::test]
async fn it_converts_the_types_of_functions() -> anyhow::Result<()> {
    sqlx::any::install_default_drivers();
    let mut conn = new::<Any>().await?;

    // The results of many functions are unsigned.
    let count: i64 = sqlx::query_scalar("SELECT count() FROM tweet")
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(count, 1);
    let bytes: Vec<u8> = sqlx::query_scalar("SELECT toFixedString('ab', 2)")
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(bytes, b"ab");

    let error = sqlx::query("SELECT today()")
        .execute(&mut conn)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Date"), "{error}");
    conn.ping().await?;
    Ok(())
}

#[sqlx_macros::test]
async fn it_describes_through_any() -> anyhow::Result<()> {
    sqlx::any::install_default_drivers();
    let mut conn = new::<Any>().await?;

    let statement = conn
        .prepare("SELECT id, text FROM tweet WHERE id = ?".into_sql_str())
        .await?;
    let columns = sqlx::Statement::columns(&statement);
    assert_eq!(columns[0].name(), "id");
    assert_eq!(columns[1].type_info().name(), "TEXT");
    Ok(())
}

#[sqlx_macros::test]
async fn it_works_in_an_any_pool() -> anyhow::Result<()> {
    sqlx::any::install_default_drivers();
    let options: AnyConnectOptions = dotenvy::var("DATABASE_URL")?.parse()?;
    let pool = AnyPoolOptions::new()
        .max_connections(2)
        .connect_with(options)
        .await?;
    for id in 0..5_i64 {
        let value: i64 = sqlx::query_scalar("SELECT ? + 1")
            .bind(id)
            .fetch_one(&pool)
            .await?;
        assert_eq!(value, id + 1);
    }
    pool.close().await;
    Ok(())
}
