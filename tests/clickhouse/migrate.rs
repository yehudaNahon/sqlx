use sqlx::clickhouse::ClickHouse;
use sqlx::migrate::{Migrate, MigrateDatabase, MigrateError, Migration, MigrationType, Migrator};
use sqlx::pool::PoolConnection;
use sqlx::{ClickHousePool, Connection, Executor, Row, SqlSafeStr};
use std::path::Path;
use std::time::{Duration, Instant};

#[sqlx::test(migrations = false)]
async fn simple(mut conn: PoolConnection<ClickHouse>) -> anyhow::Result<()> {
    let migrator = Migrator::new(Path::new("tests/clickhouse/migrations_simple")).await?;

    // run migration
    migrator.run(&mut conn).await?;

    // check outcome
    let res: String = conn
        .fetch_one("SELECT some_payload FROM migrations_simple_test")
        .await?
        .get(0);
    assert_eq!(res, "110_suffix");

    // running it a 2nd time should still work
    migrator.run(&mut conn).await?;

    Ok(())
}

#[sqlx::test(migrations = false)]
async fn reversible(mut conn: PoolConnection<ClickHouse>) -> anyhow::Result<()> {
    let migrator = Migrator::new(Path::new("tests/clickhouse/migrations_reversible")).await?;

    // run migration
    migrator.run(&mut conn).await?;

    // check outcome
    let res: i64 = conn
        .fetch_one("SELECT some_payload FROM migrations_reversible_test")
        .await?
        .get(0);
    assert_eq!(res, 101);

    // roll back nothing (last version)
    migrator.undo(&mut conn, 20220721125033).await?;

    // check outcome
    let res: i64 = conn
        .fetch_one("SELECT some_payload FROM migrations_reversible_test")
        .await?
        .get(0);
    assert_eq!(res, 101);

    // roll back one version
    migrator.undo(&mut conn, 20220721124650).await?;

    // check outcome
    let res: i64 = conn
        .fetch_one("SELECT some_payload FROM migrations_reversible_test")
        .await?
        .get(0);
    assert_eq!(res, 100);

    Ok(())
}

#[sqlx::test(migrations = false)]
async fn skip(mut conn: PoolConnection<ClickHouse>) -> anyhow::Result<()> {
    let migrator = Migrator::new(Path::new("tests/clickhouse/migrations_reversible")).await?;

    // get to the state of after the first migration manually
    let sql = include_str!("migrations_reversible/20220721124650_add_table.up.sql");
    conn.execute(sql).await?;

    // skip first migration
    migrator.skip(&mut conn, Some(20220721124650)).await?;

    // check outcome
    let res: i64 = conn
        .fetch_one("SELECT some_payload FROM migrations_reversible_test")
        .await?
        .get(0);
    assert_eq!(res, 100);

    // run remaining migration
    migrator.run(&mut conn).await?;

    // check outcome
    let res: i64 = conn
        .fetch_one("SELECT some_payload FROM migrations_reversible_test")
        .await?
        .get(0);
    assert_eq!(res, 101);

    // roll back one version
    migrator.undo(&mut conn, 20220721124650).await?;

    // check outcome
    let res: i64 = conn
        .fetch_one("SELECT some_payload FROM migrations_reversible_test")
        .await?
        .get(0);
    assert_eq!(res, 100);

    Ok(())
}

fn migrator(sql: &[&'static str]) -> Migrator {
    let migrations = (1..)
        .zip(sql)
        .map(|(version, sql)| {
            Migration::new(
                version,
                "test".into(),
                MigrationType::Simple,
                sql.into_sql_str(),
                false,
            )
        })
        .collect();
    Migrator::with_migrations(migrations)
}

#[sqlx::test(migrations = false)]
async fn it_reports_a_failed_migration(mut conn: PoolConnection<ClickHouse>) -> anyhow::Result<()> {
    let create = "CREATE TABLE a (id UInt8) ENGINE = Memory";
    let error = migrator(&[
        create,
        "INSERT INTO a VALUES (1); SELECT * FROM no_such_table",
    ])
    .run(&mut conn)
    .await
    .unwrap_err();
    assert!(
        matches!(error, MigrateError::ExecuteMigration(_, 2)),
        "{error:?}"
    );

    // ClickHouse cannot roll back the first statement, so the user must repair the database.
    let fixed = migrator(&[create, "INSERT INTO a VALUES (2)"]);
    let error = fixed.run(&mut conn).await.unwrap_err();
    assert!(matches!(error, MigrateError::Dirty(2)), "{error:?}");

    conn.execute("DELETE FROM _sqlx_migrations WHERE version = 2")
        .await?;
    fixed.run(&mut conn).await?;

    let ids: Vec<u8> = sqlx::query_scalar("SELECT id FROM a ORDER BY id")
        .fetch_all(&mut *conn)
        .await?;
    assert_eq!(ids, [1, 2]);

    let error = migrator(&[create, "INSERT INTO a VALUES (3)"])
        .run(&mut conn)
        .await
        .unwrap_err();
    assert!(
        matches!(error, MigrateError::VersionMismatch(2)),
        "{error:?}"
    );
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn it_runs_migrations_one_at_a_time(pool: ClickHousePool) -> anyhow::Result<()> {
    let migrator = migrator(&[
        "CREATE TABLE a (id UInt8) ENGINE = Memory",
        "INSERT INTO a SELECT sleep(0.5)",
    ]);
    let results = futures_util::future::join_all((0..4).map(|_| migrator.run(&pool))).await;
    for result in results {
        result?;
    }
    let count: u64 = sqlx::query_scalar("SELECT count() FROM a")
        .fetch_one(&pool)
        .await?;
    assert_eq!(count, 1);
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn it_releases_the_lock(pool: ClickHousePool) -> anyhow::Result<()> {
    let mut first = pool.acquire().await?;
    let mut second = pool.acquire().await?;

    first.lock().await?;
    first.lock().await?;
    let is_locked = sqlx::__rt::timeout(Duration::from_millis(600), second.lock()).await;
    assert!(is_locked.is_err());

    // The connection can run statements while it has the lock.
    first.execute("SELECT 1").await?;
    first.unlock().await?;
    let start = Instant::now();
    second.lock().await?;

    // The lock ends together with the connection.
    second.close().await?;
    first.lock().await?;
    first.unlock().await?;
    assert!(start.elapsed() < Duration::from_secs(5));
    first.ping().await?;
    Ok(())
}

#[sqlx::test(migrations = false)]
async fn it_uses_a_different_table(mut conn: PoolConnection<ClickHouse>) -> anyhow::Result<()> {
    let migrator = migrator(&["CREATE TABLE a (id UInt8) ENGINE = Memory"]);
    conn.ensure_migrations_table("`other migrations`").await?;
    for migration in migrator.iter() {
        conn.apply("`other migrations`", migration).await?;
    }
    let applied = conn.list_applied_migrations("`other migrations`").await?;
    assert_eq!(applied.len(), 1);
    assert_eq!(applied[0].version, 1);
    assert_eq!(
        applied[0].checksum,
        migrator.iter().next().unwrap().checksum
    );
    Ok(())
}

#[sqlx_macros::test]
async fn it_creates_and_drops_databases() -> anyhow::Result<()> {
    let url = dotenvy::var("DATABASE_URL")?;
    let (server, _) = url.rsplit_once('/').unwrap();
    let url = &format!("{server}/created%20{}", rand::random::<u64>());

    assert!(!ClickHouse::database_exists(url).await?);
    ClickHouse::create_database(url).await?;
    assert!(ClickHouse::database_exists(url).await?);
    assert!(ClickHouse::create_database(url).await.is_err());
    sqlx::ClickHouseConnection::connect(url)
        .await?
        .close()
        .await?;
    ClickHouse::drop_database(url).await?;
    assert!(!ClickHouse::database_exists(url).await?);
    ClickHouse::drop_database(url).await?;
    Ok(())
}
