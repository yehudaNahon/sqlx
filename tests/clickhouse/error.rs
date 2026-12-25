use sqlx::clickhouse::{ClickHouse, ClickHouseDatabaseError};
use sqlx::error::ErrorKind;
use sqlx::{Connection, Error};
use sqlx_test::new;

async fn error_of(sql: &'static str) -> anyhow::Result<Box<ClickHouseDatabaseError>> {
    let mut conn = new::<ClickHouse>().await?;
    let error = sqlx::query(sql).execute(&mut conn).await.unwrap_err();
    // The connection is available after an error.
    conn.ping().await?;
    Ok(error.into_database_error().unwrap().downcast())
}

#[sqlx_macros::test]
async fn it_fails_with_check_violation() -> anyhow::Result<()> {
    let error = error_of("INSERT INTO products VALUES (1, 'Product 1', 0)").await?;
    let error: &dyn sqlx::error::DatabaseError = &*error;
    assert_eq!(error.kind(), ErrorKind::CheckViolation);
    assert!(error.is_check_violation());
    Ok(())
}

#[sqlx_macros::test]
async fn it_fails_with_not_null_violation() -> anyhow::Result<()> {
    let error = error_of(
        "INSERT INTO tweet (id) SETTINGS insert_null_as_default = 0 SELECT NULL::Nullable(UInt64)",
    )
    .await?;
    let error: &dyn sqlx::error::DatabaseError = &*error;
    assert_eq!(error.kind(), ErrorKind::NotNullViolation);
    Ok(())
}

#[sqlx_macros::test]
async fn it_gives_the_details_of_an_error() -> anyhow::Result<()> {
    let error = error_of("SELECT * FROM no_such_table").await?;
    assert_eq!(error.number(), 60);
    assert_eq!(error.name(), Some("UNKNOWN_TABLE"));

    let error: &dyn sqlx::error::DatabaseError = &*error;
    assert_eq!(error.code().as_deref(), Some("60"));
    assert_eq!(error.kind(), ErrorKind::Other);
    assert!(error.message().contains("no_such_table"), "{error}");
    Ok(())
}

#[sqlx_macros::test]
async fn it_fails_with_parameter_count_mismatch() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;

    for (sql, count) in [
        ("SELECT * FROM tweet WHERE id = ? AND owner_id = ?", 1),
        ("SELECT * FROM tweet WHERE id = ?", 2),
        ("SELECT count() FROM tweet", 1),
    ] {
        let mut query = sqlx::query(sql);
        for _ in 0..count {
            query = query.bind(1_i64);
        }
        let error = query.execute(&mut conn).await.unwrap_err();
        assert!(matches!(error, Error::Protocol(_)), "{error}");
    }
    Ok(())
}

#[sqlx_macros::test]
async fn it_fails_with_mismatched_types() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;

    let error = sqlx::query_scalar::<_, i32>("SELECT 'text' AS a")
        .fetch_one(&mut conn)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::ColumnDecode { .. }), "{error}");

    let error = sqlx::query_scalar::<_, String>("SELECT NULL::Nullable(String)")
        .fetch_one(&mut conn)
        .await
        .unwrap_err();
    assert!(matches!(error, Error::ColumnDecode { .. }), "{error}");
    Ok(())
}
