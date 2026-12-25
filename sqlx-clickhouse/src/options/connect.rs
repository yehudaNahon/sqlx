use std::time::Duration;

use log::LevelFilter;
use sqlx_core::Url;

use crate::connection::ConnectOptions;
use crate::error::Error;
use crate::{ClickHouseConnectOptions, ClickHouseConnection};

impl ConnectOptions for ClickHouseConnectOptions {
    type Connection = ClickHouseConnection;

    fn from_url(url: &Url) -> Result<Self, Error> {
        Self::parse_from_url(url)
    }

    fn to_url_lossy(&self) -> Url {
        self.build_url()
    }

    async fn connect(&self) -> Result<Self::Connection, Error>
    where
        Self::Connection: Sized,
    {
        ClickHouseConnection::establish(self).await
    }

    fn log_statements(mut self, level: LevelFilter) -> Self {
        self.log_settings.log_statements(level);
        self
    }

    fn log_slow_statements(mut self, level: LevelFilter, duration: Duration) -> Self {
        self.log_settings.log_slow_statements(level, duration);
        self
    }
}
