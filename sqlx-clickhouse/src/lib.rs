//! **ClickHouse** database driver.
//!
//! The driver uses the [HTTP interface][http] of ClickHouse. It is tested with ClickHouse 25.8 and
//! later.
//!
//! [http]: https://clickhouse.com/docs/interfaces/http
//!
//! ### Placeholders
//! Use `?` for a parameter whose type comes from the Rust value, or the native
//! `{name:Type}` syntax for a parameter with an explicit type:
//!
//! ```rust,no_run
//! # async fn example(conn: &mut sqlx::ClickHouseConnection) -> sqlx::Result<()> {
//! sqlx::query("SELECT name FROM users WHERE id = ? AND created >= {since:Date}")
//!     .bind(42_u64)
//!     .bind("2025-01-01")
//!     .fetch_all(&mut *conn)
//!     .await?;
//! # Ok(())
//! # }
//! ```
//!
//! A native parameter that occurs more than one time takes one argument. An argument that the
//! explicit type cannot hold, such as `300` for `{x:UInt8}`, causes an error. Write `??` for the
//! ternary operator of ClickHouse in a query that you run with [`query()`][crate::query::query].
//!
//! The arguments are server-side parameters. ClickHouse limits their number and size, so the driver
//! writes more than 900 arguments, or a very long argument, into the query as escaped literals.
//!
//! ### Inserts
//! To insert many rows, use [`ClickHouseConnection::bulk_insert()`]. ClickHouse creates a data part
//! for each `INSERT` statement, so many small statements make a table slow.
//!
//! ### Sessions
//! The connection creates a server session for the first statement that needs one, such as `SET`,
//! `USE` or `CREATE TEMPORARY TABLE`. If the server drops the session, later queries fail instead of
//! running without the session state. The server keeps an idle session for one hour, or for the
//! number of seconds in the `session_timeout` parameter of the URL.
//!
//! ### Transactions
//! [`Connection::begin()`][crate::connection::Connection::begin] needs a server with
//! `allow_experimental_transactions`. ClickHouse does not have savepoints, so transactions cannot be
//! nested.
//!
//! ClickHouse ends a transaction if a query in it is cancelled. Thus the driver reads each result in
//! a transaction to its end, even if you need only the first row. Use `LIMIT` for large tables.
//!
//! If you drop a connection that has an open transaction, a background task rolls it back. If the
//! runtime stops before that, the transaction stays open until the session times out.
#![deny(clippy::cast_possible_truncation)]
#![deny(clippy::cast_possible_wrap)]
#![deny(clippy::cast_sign_loss)]

#[macro_use]
extern crate sqlx_core;

use crate::executor::Executor;

pub(crate) use sqlx_core::driver_prelude::*;

#[cfg(feature = "any")]
pub mod any;

mod arguments;
mod bulk;
mod column;
mod connection;
mod database;
mod error;
mod options;
mod protocol;
mod query_result;
mod row;
mod statement;
mod transaction;
mod type_checking;
mod type_info;
pub mod types;
mod value;

#[cfg(feature = "migrate")]
mod migrate;

#[cfg(feature = "migrate")]
mod testing;

pub use arguments::{ClickHouseArgumentBuffer, ClickHouseArguments};
pub use bulk::{ClickHouseBulkInsert, ClickHouseCopyIn, ClickHousePoolExt, ClickHouseRowWriter};
pub use column::ClickHouseColumn;
pub use connection::ClickHouseConnection;
pub use database::ClickHouse;
pub use error::ClickHouseDatabaseError;
pub use options::{ClickHouseConnectOptions, ClickHouseSslMode};
pub use query_result::ClickHouseQueryResult;
pub use row::ClickHouseRow;
pub use statement::ClickHouseStatement;
pub use transaction::ClickHouseTransactionManager;
pub use type_info::ClickHouseTypeInfo;
pub use value::{ClickHouseValue, ClickHouseValueRef};

/// An alias for [`Pool`][crate::pool::Pool], specialized for ClickHouse.
pub type ClickHousePool = crate::pool::Pool<ClickHouse>;

/// An alias for [`PoolOptions`][crate::pool::PoolOptions], specialized for ClickHouse.
pub type ClickHousePoolOptions = crate::pool::PoolOptions<ClickHouse>;

/// An alias for [`Executor<'_, Database = ClickHouse>`][Executor].
pub trait ClickHouseExecutor<'c>: Executor<'c, Database = ClickHouse> {}
impl<'c, T: Executor<'c, Database = ClickHouse>> ClickHouseExecutor<'c> for T {}

/// An alias for [`Transaction`][crate::transaction::Transaction], specialized for ClickHouse.
pub type ClickHouseTransaction<'c> = crate::transaction::Transaction<'c, ClickHouse>;

// NOTE: required due to the lack of lazy normalization
impl_into_arguments_for_arguments!(ClickHouseArguments);
impl_acquire!(ClickHouse, ClickHouseConnection);
impl_column_index_for_row!(ClickHouseRow);
impl_column_index_for_statement!(ClickHouseStatement);

// required because some databases have a different handling of NULL
impl_encode_for_option!(ClickHouse);
