use std::fmt::{self, Debug, Formatter};
use std::future::Future;

pub(crate) use sqlx_core::connection::*;
use sqlx_core::rt;
use sqlx_core::sql_str::SqlSafeStr;

use crate::error::Error;
use crate::transaction::{Transaction, TransactionState};
use crate::{ClickHouse, ClickHouseConnectOptions};

mod describe;
mod executor;
mod http;
#[cfg(feature = "offline")]
mod origin;
mod request;
mod response;
mod tls;

pub(crate) use http::BodySender;
pub(crate) use request::Query;

use http::HttpStream;

/// A connection to a ClickHouse server, through its HTTP interface.
///
/// The driver connects again if the server closes an idle HTTP connection. The state of a session
/// stays available, because the server keeps it apart from the HTTP connection.
pub struct ClickHouseConnection {
    pub(crate) inner: Box<ConnectionInner>,
}

pub(crate) struct ConnectionInner {
    pub(crate) options: ClickHouseConnectOptions,
    http: Option<HttpStream>,
    server: Server,
    session_id: Option<String>,
    /// The query that uses `http`.
    running: Option<RunningQuery>,
    pub(crate) transaction: TransactionState,
    /// Holds the lock while migrations run.
    #[cfg(feature = "migrate")]
    pub(crate) migration_lock: Option<crate::migrate::MigrationLock>,
}

struct RunningQuery {
    id: String,
    is_read_only: bool,
    is_upload: bool,
}

/// The properties of the server and the user that change how the driver works.
#[derive(Debug, Clone, Copy, Default)]
struct Server {
    version: (u32, u32),
    /// The user cannot change settings.
    is_locked: bool,
}

impl ConnectionInner {
    fn new(options: ClickHouseConnectOptions) -> Self {
        Self {
            options,
            http: None,
            server: Server::default(),
            session_id: None,
            running: None,
            transaction: TransactionState::default(),
            #[cfg(feature = "migrate")]
            migration_lock: None,
        }
    }
}

impl ClickHouseConnection {
    pub(crate) async fn establish(options: &ClickHouseConnectOptions) -> Result<Self, Error> {
        let mut inner = ConnectionInner::new(options.clone());
        inner.server = inner.identify_server().await?;
        Ok(Self {
            inner: Box::new(inner),
        })
    }

    /// The major and minor version of the server.
    pub fn server_version(&self) -> (u32, u32) {
        self.inner.server.version
    }
}

/// Rolls back the transaction and closes the session, if there is a runtime for this work.
impl Drop for ClickHouseConnection {
    fn drop(&mut self) {
        if self.inner.session_id.is_none() {
            return;
        }
        let options = self.inner.options.clone();
        let mut inner = std::mem::replace(&mut *self.inner, ConnectionInner::new(options));
        #[cfg(feature = "migrate")]
        drop(inner.migration_lock.take());
        inner.transaction.abandon();

        rt::try_spawn(async move {
            let result = async {
                inner.flush().await?;
                inner.close_session().await
            };
            if let Err(error) = result.await {
                tracing::debug!("could not close the session of a dropped connection: {error}");
            }
        });
    }
}

impl Debug for ClickHouseConnection {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClickHouseConnection").finish()
    }
}

impl Connection for ClickHouseConnection {
    type Database = ClickHouse;

    type Options = ClickHouseConnectOptions;

    async fn close(mut self) -> Result<(), Error> {
        self.inner.flush().await?;
        self.inner.close_session().await?;
        if let Some(http) = self.inner.http.take() {
            http.close().await;
        }
        Ok(())
    }

    async fn close_hard(self) -> Result<(), Error> {
        drop(self);
        Ok(())
    }

    fn ping(&mut self) -> impl Future<Output = Result<(), Error>> + Send + '_ {
        self.inner.ping()
    }

    fn begin(
        &mut self,
    ) -> impl Future<Output = Result<Transaction<'_, Self::Database>, Error>> + Send + '_ {
        Transaction::begin(self, None)
    }

    fn begin_with(
        &mut self,
        statement: impl SqlSafeStr,
    ) -> impl Future<Output = Result<Transaction<'_, Self::Database>, Error>> + Send + '_
    where
        Self: Sized,
    {
        Transaction::begin(self, Some(statement.into_sql_str()))
    }

    fn shrink_buffers(&mut self) {}

    #[doc(hidden)]
    fn flush(&mut self) -> impl Future<Output = Result<(), Error>> + Send + '_ {
        self.inner.flush()
    }

    #[doc(hidden)]
    fn should_flush(&self) -> bool {
        self.inner.running.is_some() || self.inner.transaction.needs_rollback()
    }
}
