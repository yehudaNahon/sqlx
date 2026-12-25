use std::future::Future;
use std::ops::Deref;
use std::str::FromStr;
use std::sync::OnceLock;
use std::time::Duration;

use sqlx_core::connection::Connection;
use sqlx_core::query_scalar::query_scalar;
use sqlx_core::sql_str::AssertSqlSafe;

use crate::error::Error;
use crate::executor::Executor;
use crate::pool::{Pool, PoolOptions};
use crate::protocol::sql;
use crate::{ClickHouse, ClickHouseConnectOptions, ClickHouseConnection};

pub(crate) use sqlx_core::testing::*;

// Using a blocking `OnceLock` here because the critical sections are short.
static MASTER_POOL: OnceLock<Pool<ClickHouse>> = OnceLock::new();

impl TestSupport for ClickHouse {
    fn test_context(
        args: &TestArgs,
    ) -> impl Future<Output = Result<TestContext<Self>, Error>> + Send + '_ {
        test_context(args)
    }

    async fn cleanup_test(db_name: &str) -> Result<(), Error> {
        let mut conn = MASTER_POOL
            .get()
            .expect("cleanup_test() invoked outside `#[sqlx::test]`")
            .acquire()
            .await?;

        drop_database(&mut conn, db_name).await
    }

    async fn cleanup_test_dbs() -> Result<Option<usize>, Error> {
        let url = dotenvy::var("DATABASE_URL").expect("DATABASE_URL must be set");
        let mut conn = ClickHouseConnection::connect(&url).await?;

        let comment = comment_prefix(&mut conn).await?;
        let names: Vec<String> =
            query_scalar("SELECT name FROM system.databases WHERE startsWith(comment, ?)")
                .bind(comment)
                .fetch_all(&mut conn)
                .await?;

        let mut deleted = 0;
        for name in &names {
            match drop_database(&mut conn, name).await {
                Ok(()) => deleted += 1,
                // Assume a database error just means the DB is still in use.
                Err(Error::Database(dbe)) => {
                    eprintln!("could not clean test database {name:?}: {dbe}")
                }
                Err(e) => return Err(e),
            }
        }

        conn.close().await?;
        Ok((deleted > 0).then_some(deleted))
    }

    async fn snapshot(_conn: &mut Self::Connection) -> Result<FixtureSnapshot<Self>, Error> {
        Err(Error::Configuration(
            "snapshots are not supported for ClickHouse".into(),
        ))
    }
}

async fn test_context(args: &TestArgs) -> Result<TestContext<ClickHouse>, Error> {
    let url = dotenvy::var("DATABASE_URL").expect("DATABASE_URL must be set");
    let master_opts =
        ClickHouseConnectOptions::from_str(&url).expect("failed to parse DATABASE_URL");

    let master_pool = MASTER_POOL.get_or_init(|| {
        PoolOptions::new()
            // ClickHouse runs a maximum of 100 `SELECT` queries at the same time by default in
            // older versions.
            .max_connections(20)
            // Immediately close master connections. Tokio's I/O streams don't like hopping runtimes.
            .after_release(|_conn, _| Box::pin(async move { Ok(false) }))
            .connect_lazy_with(master_opts.clone())
    });

    // Sanity checks.
    assert_eq!(
        master_pool.connect_options().host,
        master_opts.host,
        "DATABASE_URL changed at runtime, host differs"
    );
    assert_eq!(
        master_pool.connect_options().database,
        master_opts.database,
        "DATABASE_URL changed at runtime, database differs"
    );

    let mut conn = master_pool.acquire().await?;
    let db_name = ClickHouse::db_name(args);
    drop_database(&mut conn, &db_name).await?;

    // The comment identifies the database for `cleanup_test_dbs()`.
    let comment = comment_prefix(&mut conn).await? + args.test_path;
    let mut comment_literal = Vec::new();
    sql::write_string_literal(comment.as_bytes(), &mut comment_literal);
    conn.execute(AssertSqlSafe(format!(
        "CREATE DATABASE {} COMMENT {}",
        sql::quote_identifier(&db_name),
        String::from_utf8_lossy(&comment_literal),
    )))
    .await?;

    eprintln!("created database {db_name}");

    Ok(TestContext {
        pool_opts: PoolOptions::new()
            // Don't allow a single test to take all the connections.
            // Most tests shouldn't require more than 5 connections concurrently,
            // or else they're likely doing too much in one test.
            .max_connections(5)
            // Close connections ASAP if left in the idle queue.
            .idle_timeout(Some(Duration::from_secs(1)))
            .parent(master_pool.clone()),
        connect_opts: master_pool
            .connect_options()
            .deref()
            .clone()
            .database(&db_name),
        db_name,
    })
}

/// Get the start of the comment of all test databases that belong to the master database.
async fn comment_prefix(conn: &mut ClickHouseConnection) -> Result<String, Error> {
    let master: String = query_scalar("SELECT currentDatabase()")
        .fetch_one(conn)
        .await?;
    Ok(format!("sqlx::test in {master}: "))
}

async fn drop_database(conn: &mut ClickHouseConnection, db_name: &str) -> Result<(), Error> {
    let db_name = sql::quote_identifier(db_name);
    conn.execute(AssertSqlSafe(format!("DROP DATABASE IF EXISTS {db_name}")))
        .await?;
    Ok(())
}
