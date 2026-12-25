use std::pin::pin;

use either::Either;
use futures_core::future::BoxFuture;
use futures_core::stream::BoxStream;
use futures_core::Stream;
use futures_util::TryStreamExt;
use sqlx_core::sql_str::SqlStr;

use super::request::Query;
use crate::error::Error;
use crate::executor::{Execute, Executor};
use crate::logger::{InstrumentedStream, QueryLogger};
use crate::protocol::bind::{bind, BoundStatement};
use crate::protocol::sql::{self, StatementKind};
use crate::{
    ClickHouse, ClickHouseArguments, ClickHouseConnection, ClickHouseQueryResult, ClickHouseRow,
    ClickHouseStatement, ClickHouseTypeInfo,
};

type StreamItem = Either<ClickHouseQueryResult, ClickHouseRow>;

impl ClickHouseConnection {
    /// Run a statement with arguments, or a script of statements without arguments.
    ///
    /// `only_first` tells the server that the caller needs only the first row of the result.
    pub(crate) fn run(
        &mut self,
        sql: SqlStr,
        arguments: Result<Option<ClickHouseArguments>, Error>,
        only_first: bool,
    ) -> impl Stream<Item = Result<StreamItem, Error>> + Send + '_ {
        let mut logger = QueryLogger::new(sql, self.inner.options.log_settings.clone())
            .with_db_system_name("clickhouse");
        let span = logger.span();

        let stream = try_stream! {
            let sql = logger.sql().clone();
            let sql = sql.as_str();

            let queries: Vec<_> = match arguments? {
                Some(arguments) => {
                    let kind = sql::kind(sql);
                    let floats_as_strings = !self.inner.server.parses_floats_exactly();
                    let BoundStatement { sql, parameters } =
                        bind(sql, arguments, floats_as_strings)?;
                    vec![Query::new(sql, kind).parameters(parameters)]
                }
                None => sql::split(sql)
                    .into_iter()
                    .map(|statement| Query::new(statement, sql::kind(statement)))
                    .collect(),
            };

            let can_limit = only_first && !self.inner.server.is_locked;
            for query in queries {
                let query = if can_limit && query.kind() == StatementKind::Select {
                    query.setting("limit", 1)
                } else {
                    query
                };

                let response = self.inner.execute(query).await?;
                if let Some(mut rows) = self.inner.rows(&response).await? {
                    while let Some(row) = self.inner.next_row(&mut rows).await? {
                        logger.increment_rows_returned();
                        r#yield!(Either::Right(row));
                    }
                }

                logger.increase_rows_affected(response.result.rows_affected);
                r#yield!(Either::Left(response.result));
            }

            Ok(())
        };

        InstrumentedStream::new(stream, span)
    }
}

impl<'c> Executor<'c> for &'c mut ClickHouseConnection {
    type Database = ClickHouse;

    fn fetch_many<'e, 'q, E>(self, mut query: E) -> BoxStream<'e, Result<StreamItem, Error>>
    where
        'c: 'e,
        E: Execute<'q, Self::Database>,
        'q: 'e,
        E: 'q,
    {
        let arguments = query.take_arguments().map_err(Error::Encode);
        Box::pin(self.run(query.sql(), arguments, false))
    }

    fn fetch_optional<'e, 'q, E>(
        self,
        mut query: E,
    ) -> BoxFuture<'e, Result<Option<ClickHouseRow>, Error>>
    where
        'c: 'e,
        E: Execute<'q, Self::Database>,
        'q: 'e,
        E: 'q,
    {
        let arguments = query.take_arguments().map_err(Error::Encode);
        let sql = query.sql();

        Box::pin(async move {
            let mut stream = pin!(self.run(sql, arguments, true));
            while let Some(item) = stream.try_next().await? {
                if let Either::Right(row) = item {
                    return Ok(Some(row));
                }
            }
            Ok(None)
        })
    }

    fn prepare_with<'e>(
        self,
        sql: SqlStr,
        parameters: &'e [ClickHouseTypeInfo],
    ) -> BoxFuture<'e, Result<ClickHouseStatement, Error>>
    where
        'c: 'e,
    {
        Box::pin(self.analyze(sql, parameters))
    }

    #[doc(hidden)]
    #[cfg(feature = "offline")]
    fn describe<'e>(
        self,
        sql: SqlStr,
    ) -> BoxFuture<'e, Result<crate::describe::Describe<ClickHouse>, Error>>
    where
        'c: 'e,
    {
        Box::pin(async move {
            let statement = self.analyze(sql, &[]).await?;
            let mut columns = statement.columns.columns.to_vec();
            self.resolve_origins(statement.sql.as_str(), &mut columns)
                .await?;
            Ok(crate::describe::Describe {
                nullable: columns
                    .iter()
                    .map(|column| Some(column.type_info.is_nullable()))
                    .collect(),
                columns,
                parameters: Some(statement.parameters),
            })
        })
    }
}
