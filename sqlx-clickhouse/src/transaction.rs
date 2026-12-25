use sqlx_core::sql_str::{SqlSafeStr, SqlStr};

use crate::connection::Query;
use crate::error::Error;
use crate::executor::Executor;
use crate::protocol::sql::StatementKind;
use crate::{ClickHouse, ClickHouseConnection};

pub(crate) use sqlx_core::transaction::*;

/// Implementation of [`TransactionManager`] for ClickHouse.
///
/// Transactions need a server with `allow_experimental_transactions`. ClickHouse does not have
/// savepoints, so `begin()` in a transaction causes an error.
pub struct ClickHouseTransactionManager;

/// The state of the transaction of a connection.
#[derive(Debug, Default)]
pub(crate) struct TransactionState {
    is_open: bool,
    needs_rollback: bool,
    /// The number of nested transactions that `begin()` rejected. The guard of a rejected
    /// transaction also calls `start_rollback()`, which must not stop the outer transaction.
    rejected: usize,
}

impl TransactionState {
    pub(crate) fn is_open(&self) -> bool {
        self.is_open
    }

    pub(crate) fn needs_rollback(&self) -> bool {
        self.needs_rollback
    }

    /// Returns `true` if the caller can still commit the transaction.
    pub(crate) fn is_active(&self) -> bool {
        self.is_open && !self.needs_rollback
    }

    /// Let the next `flush()` roll back the transaction, if there is one.
    pub(crate) fn abandon(&mut self) {
        self.needs_rollback = self.is_open;
    }

    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

impl TransactionManager for ClickHouseTransactionManager {
    type Database = ClickHouse;

    async fn begin(
        conn: &mut ClickHouseConnection,
        statement: Option<SqlStr>,
    ) -> Result<(), Error> {
        if Self::get_transaction_depth(conn) > 0 {
            conn.inner.transaction.rejected += 1;
            return Err(match statement {
                Some(_) => Error::InvalidSavePointStatement,
                None => err_protocol!("ClickHouse does not support nested transactions"),
            });
        }
        // A previous transaction can still need its rollback.
        conn.inner.flush().await?;

        // Set before the request, so that a rollback occurs if the caller drops this future.
        conn.inner.transaction.is_open = true;
        begin(conn, statement).await
    }

    async fn commit(conn: &mut ClickHouseConnection) -> Result<(), Error> {
        if Self::get_transaction_depth(conn) > 0 {
            end(conn, "COMMIT").await?;
        }
        Ok(())
    }

    async fn rollback(conn: &mut ClickHouseConnection) -> Result<(), Error> {
        if Self::get_transaction_depth(conn) > 0 {
            end(conn, "ROLLBACK").await?;
        }
        Ok(())
    }

    fn start_rollback(conn: &mut ClickHouseConnection) {
        let state = &mut conn.inner.transaction;
        if state.rejected > 0 {
            state.rejected -= 1;
        } else {
            state.abandon();
        }
    }

    fn get_transaction_depth(conn: &ClickHouseConnection) -> usize {
        usize::from(conn.inner.transaction.is_active())
    }
}

async fn begin(conn: &mut ClickHouseConnection, statement: Option<SqlStr>) -> Result<(), Error> {
    let is_custom = statement.is_some();
    let statement = statement.unwrap_or_else(|| "BEGIN TRANSACTION".into_sql_str());
    conn.execute(statement).await?;

    if is_custom {
        let is_open: bool = crate::query_scalar::query_scalar(
            "SELECT transactionID() != defaultValueOfArgumentType(transactionID())",
        )
        .fetch_one(conn)
        .await?;
        if !is_open {
            return Err(Error::BeginFailed);
        }
    }
    Ok(())
}

async fn end(conn: &mut ClickHouseConnection, statement: &str) -> Result<(), Error> {
    conn.inner
        .execute(Query::new(statement, StatementKind::Session))
        .await?;
    conn.inner.transaction.reset();
    Ok(())
}
