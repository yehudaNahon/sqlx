use std::str::FromStr;
use std::time::{Duration, Instant};

use futures_core::future::BoxFuture;
pub(crate) use sqlx_core::migrate::*;
use sqlx_core::rt;
use sqlx_core::sql_str::AssertSqlSafe;

use crate::connection::{ConnectOptions, Connection, Query};
use crate::error::{error_codes, Error};
use crate::executor::Executor;
use crate::protocol::sql::{self, StatementKind};
use crate::query::query;
use crate::query_as::query_as;
use crate::query_scalar::query_scalar;
use crate::{ClickHouse, ClickHouseConnectOptions, ClickHouseConnection, ClickHouseDatabaseError};

const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(250);

/// A query that runs until it is cancelled, and starts its response immediately.
///
/// The server sees that the client is gone only when it sends data, so the query makes a row for
/// each block.
const LOCK_QUERY: &str = "SELECT sleepEachRow(0.1) FROM system.numbers \
                          SETTINGS max_block_size = 1, max_threads = 1, max_execution_time = 0";

/// Prevents that two migrators run at the same time.
///
/// ClickHouse does not have locks, but a query ID can be in use only one time. A query that does
/// not end holds the lock. It ends when this connection closes.
pub(crate) struct MigrationLock {
    query_id: String,
    _connection: ClickHouseConnection,
}

fn parse_for_maintenance(url: &str) -> Result<(ClickHouseConnectOptions, String), Error> {
    let mut options = ClickHouseConnectOptions::from_str(url)?;
    let database = options
        .database
        .take()
        .ok_or_else(|| Error::Configuration("DATABASE_URL does not specify a database".into()))?;
    Ok((options, database))
}

impl MigrateDatabase for ClickHouse {
    async fn create_database(url: &str) -> Result<(), Error> {
        let (options, database) = parse_for_maintenance(url)?;
        let mut conn = options.connect().await?;
        let database = sql::quote_identifier(&database);

        conn.execute(AssertSqlSafe(format!("CREATE DATABASE {database}")))
            .await?;
        conn.close().await
    }

    async fn database_exists(url: &str) -> Result<bool, Error> {
        let (options, database) = parse_for_maintenance(url)?;
        let mut conn = options.connect().await?;

        let exists = query_scalar("SELECT count() > 0 FROM system.databases WHERE name = ?")
            .bind(database)
            .fetch_one(&mut conn)
            .await?;
        conn.close().await?;
        Ok(exists)
    }

    async fn drop_database(url: &str) -> Result<(), Error> {
        let (options, database) = parse_for_maintenance(url)?;
        let mut conn = options.connect().await?;
        let database = sql::quote_identifier(&database);

        conn.execute(AssertSqlSafe(format!("DROP DATABASE IF EXISTS {database}")))
            .await?;
        conn.close().await
    }
}

impl Migrate for ClickHouseConnection {
    fn create_schema_if_not_exists<'e>(
        &'e mut self,
        schema_name: &'e str,
    ) -> BoxFuture<'e, Result<(), MigrateError>> {
        Box::pin(async move {
            self.execute(AssertSqlSafe(format!(
                "CREATE DATABASE IF NOT EXISTS {schema_name}"
            )))
            .await?;
            Ok(())
        })
    }

    fn ensure_migrations_table<'e>(
        &'e mut self,
        table_name: &'e str,
    ) -> BoxFuture<'e, Result<(), MigrateError>> {
        Box::pin(async move {
            // An update of a row is not immediate in ClickHouse. Each change adds a row instead,
            // and the row with the highest revision is the current state of a migration.
            self.execute(AssertSqlSafe(format!(
                r#"
CREATE TABLE IF NOT EXISTS {table_name} (
    version Int64,
    description String,
    installed_on DateTime DEFAULT now(),
    success Bool,
    checksum String,
    execution_time Int64,
    revision UInt64,
    is_reverted Bool
)
ENGINE = ReplacingMergeTree(revision)
ORDER BY version
                "#
            )))
            .await?;
            Ok(())
        })
    }

    fn dirty_version<'e>(
        &'e mut self,
        table_name: &'e str,
    ) -> BoxFuture<'e, Result<Option<i64>, MigrateError>> {
        Box::pin(async move {
            Ok(query_scalar(AssertSqlSafe(format!(
                "SELECT version FROM {table_name} FINAL \
                 WHERE NOT success AND NOT is_reverted ORDER BY version LIMIT 1"
            )))
            .fetch_optional(self)
            .await?)
        })
    }

    fn list_applied_migrations<'e>(
        &'e mut self,
        table_name: &'e str,
    ) -> BoxFuture<'e, Result<Vec<AppliedMigration>, MigrateError>> {
        Box::pin(async move {
            let rows: Vec<(i64, Vec<u8>)> = query_as(AssertSqlSafe(format!(
                "SELECT version, checksum FROM {table_name} FINAL \
                 WHERE NOT is_reverted ORDER BY version"
            )))
            .fetch_all(self)
            .await?;

            Ok(rows
                .into_iter()
                .map(|(version, checksum)| AppliedMigration {
                    version,
                    checksum: checksum.into(),
                })
                .collect())
        })
    }

    fn lock(&mut self) -> BoxFuture<'_, Result<(), MigrateError>> {
        Box::pin(async move {
            if self.inner.migration_lock.is_some() {
                return Ok(());
            }

            let database: String = query_scalar("SELECT currentDatabase()")
                .fetch_one(&mut *self)
                .await?;
            let query_id = format!("sqlx-migrate-{database}");
            let mut connection = self.inner.options.connect().await?;

            loop {
                let query = Query::new(LOCK_QUERY, StatementKind::Select).id(query_id.clone());
                match connection.inner.execute(query).await {
                    Ok(_) => break,
                    Err(error) if is_running(&error) => rt::sleep(LOCK_RETRY_INTERVAL).await,
                    Err(error) => return Err(error.into()),
                }
            }
            self.inner.migration_lock = Some(MigrationLock {
                query_id,
                _connection: connection,
            });
            Ok(())
        })
    }

    fn unlock(&mut self) -> BoxFuture<'_, Result<(), MigrateError>> {
        Box::pin(async move {
            if let Some(lock) = self.inner.migration_lock.take() {
                self.inner.kill(&lock.query_id).await?;
            }
            Ok(())
        })
    }

    fn apply<'e>(
        &'e mut self,
        table_name: &'e str,
        migration: &'e Migration,
    ) -> BoxFuture<'e, Result<Duration, MigrateError>> {
        Box::pin(async move {
            // ClickHouse cannot change tables in a transaction. If the migration fails, its row
            // stays in the table and `dirty_version()` reports it.
            let start = Instant::now();
            record(self, table_name, migration, State::Failed).await?;

            self.execute(migration.sql.clone())
                .await
                .map_err(|e| MigrateError::ExecuteMigration(e, migration.version))?;

            let elapsed = start.elapsed();
            record(self, table_name, migration, State::Applied(Some(elapsed))).await?;
            Ok(elapsed)
        })
    }

    fn revert<'e>(
        &'e mut self,
        table_name: &'e str,
        migration: &'e Migration,
    ) -> BoxFuture<'e, Result<Duration, MigrateError>> {
        Box::pin(async move {
            let start = Instant::now();
            record(self, table_name, migration, State::Failed).await?;

            self.execute(migration.sql.clone())
                .await
                .map_err(|e| MigrateError::ExecuteMigration(e, migration.version))?;

            record(self, table_name, migration, State::Reverted).await?;
            Ok(start.elapsed())
        })
    }

    fn skip<'e>(
        &'e mut self,
        table_name: &'e str,
        migration: &'e Migration,
    ) -> BoxFuture<'e, Result<(), MigrateError>> {
        Box::pin(async move {
            record(self, table_name, migration, State::Applied(None)).await?;
            Ok(())
        })
    }
}

enum State {
    Failed,
    Applied(Option<Duration>),
    Reverted,
}

/// Add a row with the new state of `migration`.
async fn record(
    conn: &mut ClickHouseConnection,
    table_name: &str,
    migration: &Migration,
    state: State,
) -> Result<(), Error> {
    let execution_time = match state {
        State::Applied(Some(elapsed)) => i64::try_from(elapsed.as_nanos()).unwrap_or(i64::MAX),
        _ => -1,
    };

    query(AssertSqlSafe(format!(
        r#"
INSERT INTO {table_name}
    (version, description, success, checksum, execution_time, is_reverted, revision)
SELECT ?, ?, ?, ?, ?, ?, (SELECT max(revision) FROM {table_name} WHERE version = ?) + 1
        "#
    )))
    .bind(migration.version)
    .bind(&*migration.description)
    .bind(matches!(state, State::Applied(_)))
    .bind(&*migration.checksum)
    .bind(execution_time)
    .bind(matches!(state, State::Reverted))
    .bind(migration.version)
    .execute(conn)
    .await?;
    Ok(())
}

fn is_running(error: &Error) -> bool {
    error
        .as_database_error()
        .and_then(|error| error.try_downcast_ref::<ClickHouseDatabaseError>())
        .is_some_and(|error| error.number() == error_codes::QUERY_WITH_SAME_ID_IS_ALREADY_RUNNING)
}
