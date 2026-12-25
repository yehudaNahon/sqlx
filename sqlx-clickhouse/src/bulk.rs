use std::future::Future;
use std::io;
use std::ops::DerefMut;

use bytes::Bytes;
use futures_core::stream::BoxStream;

use crate::arguments::ClickHouseArgumentBuffer;
use crate::connection::{BodySender, Query};
use crate::encode::Encode;
use crate::error::{Error, Result};
use crate::ext::async_stream::TryAsyncStream;
use crate::io::{AsyncRead, AsyncReadExt};
use crate::pool::{Pool, PoolConnection};
use crate::protocol::sql::{self, StatementKind};
use crate::protocol::value::Value;
use crate::types::Type;
use crate::{ClickHouse, ClickHouseConnection, ClickHouseQueryResult, ClickHouseTypeInfo};

/// The size of a part of the data that the driver sends.
const CHUNK_SIZE: usize = 256 * 1024;

impl ClickHouseConnection {
    /// Start to insert many rows into `table` in one statement.
    ///
    /// This is the most efficient way to insert rows: the driver sends them in a binary format as a
    /// stream, so the number of rows has no limit.
    ///
    /// `table` can have a database name: `database.table`. The driver quotes the names, so they
    /// need no quotes. If `columns` is empty, the insert uses all columns of the table that accept
    /// data.
    ///
    /// The server writes the data in blocks of approximately one million rows. Each block is
    /// atomic. If an insert with more rows fails, the server keeps the blocks that it wrote.
    ///
    /// ```rust,no_run
    /// # async fn example(conn: &mut sqlx::ClickHouseConnection) -> sqlx::Result<()> {
    /// let mut insert = conn.bulk_insert("events", &["id", "name"]).await?;
    /// for id in 0..1_000_000_u64 {
    ///     insert
    ///         .push_row(|row| {
    ///             row.push_bind(id).push_bind(format!("event {id}"));
    ///         })
    ///         .await?;
    /// }
    /// let result = insert.finish().await?;
    /// assert_eq!(result.rows_affected(), 1_000_000);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn bulk_insert(
        &mut self,
        table: &str,
        columns: &[&str],
    ) -> Result<ClickHouseBulkInsert<&mut Self>> {
        ClickHouseBulkInsert::begin(self, table, columns).await
    }

    /// Run an `INSERT … FORMAT <format>` statement and stream its data to the server.
    ///
    /// Use this to insert data that is already in one of the [formats] of ClickHouse, such as `CSV`
    /// or `Parquet`. For rows from Rust values, use [`bulk_insert()`][Self::bulk_insert].
    ///
    /// ```rust,no_run
    /// # async fn example(conn: &mut sqlx::ClickHouseConnection) -> sqlx::Result<()> {
    /// let mut copy = conn.copy_in_raw("INSERT INTO users FORMAT CSV").await?;
    /// copy.send("1,alice\n2,bob\n").await?;
    /// copy.finish().await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// [formats]: https://clickhouse.com/docs/interfaces/formats
    pub async fn copy_in_raw(&mut self, statement: &str) -> Result<ClickHouseCopyIn<&mut Self>> {
        ClickHouseCopyIn::begin(self, statement).await
    }

    /// Run a query and get its result as a stream of bytes.
    ///
    /// Use a `FORMAT` clause to select one of the [formats] of ClickHouse, such as `CSV` or
    /// `Parquet`.
    ///
    /// [formats]: https://clickhouse.com/docs/interfaces/formats
    pub async fn copy_out_raw<'c>(
        &'c mut self,
        statement: &str,
    ) -> Result<BoxStream<'c, Result<Bytes>>> {
        copy_out(self, statement).await
    }
}

/// Adds the bulk methods of [`ClickHouseConnection`] to [`ClickHousePool`][crate::ClickHousePool].
///
/// Each method uses one connection of the pool until the operation is complete.
pub trait ClickHousePoolExt {
    /// See [`ClickHouseConnection::bulk_insert()`].
    fn bulk_insert<'a>(
        &'a self,
        table: &'a str,
        columns: &'a [&'a str],
    ) -> impl Future<Output = Result<ClickHouseBulkInsert<PoolConnection<ClickHouse>>>> + Send + 'a;

    /// See [`ClickHouseConnection::copy_in_raw()`].
    fn copy_in_raw<'a>(
        &'a self,
        statement: &'a str,
    ) -> impl Future<Output = Result<ClickHouseCopyIn<PoolConnection<ClickHouse>>>> + Send + 'a;

    /// See [`ClickHouseConnection::copy_out_raw()`].
    fn copy_out_raw<'a>(
        &'a self,
        statement: &'a str,
    ) -> impl Future<Output = Result<BoxStream<'static, Result<Bytes>>>> + Send + 'a;
}

impl ClickHousePoolExt for Pool<ClickHouse> {
    async fn bulk_insert<'a>(
        &'a self,
        table: &'a str,
        columns: &'a [&'a str],
    ) -> Result<ClickHouseBulkInsert<PoolConnection<ClickHouse>>> {
        ClickHouseBulkInsert::begin(self.acquire().await?, table, columns).await
    }

    async fn copy_in_raw<'a>(
        &'a self,
        statement: &'a str,
    ) -> Result<ClickHouseCopyIn<PoolConnection<ClickHouse>>> {
        ClickHouseCopyIn::begin(self.acquire().await?, statement).await
    }

    async fn copy_out_raw<'a>(
        &'a self,
        statement: &'a str,
    ) -> Result<BoxStream<'static, Result<Bytes>>> {
        copy_out(self.acquire().await?, statement).await
    }
}

/// An `INSERT` statement that receives its data as a stream.
///
/// Created by [`ClickHouseConnection::copy_in_raw()`].
///
/// If this value is dropped before [`finish()`][Self::finish], the statement fails, and the server
/// discards the block of data that is not complete.
#[must_use = "the server does not insert the data if `.finish()` is not called"]
pub struct ClickHouseCopyIn<C: DerefMut<Target = ClickHouseConnection>> {
    conn: C,
    /// `None` if the statement failed, or if the caller dropped the future of `send()`.
    body: Option<UploadBody>,
}

/// Makes the statement fail if the data is not complete when this value is dropped.
struct UploadBody(Option<BodySender>);

impl UploadBody {
    fn complete(mut self) {
        self.0 = None;
    }
}

impl Drop for UploadBody {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            sender.abort(io::Error::other("the `INSERT` statement was aborted"));
        }
    }
}

impl<C: DerefMut<Target = ClickHouseConnection>> ClickHouseCopyIn<C> {
    async fn begin(conn: C, statement: &str) -> Result<Self> {
        if sql::kind(statement) != StatementKind::Insert {
            return Err(err_protocol!("expected an `INSERT … FORMAT` statement"));
        }
        Self::start(conn, Query::new(statement, StatementKind::Insert)).await
    }

    async fn start(mut conn: C, query: Query) -> Result<Self> {
        let (query, body) = query.upload();
        conn.inner.start(query).await?;
        Ok(Self {
            conn,
            body: Some(UploadBody(Some(body))),
        })
    }

    /// Send a part of the data. A part can start and end at any byte.
    ///
    /// If this future is dropped before it is complete, the statement fails.
    pub async fn send(&mut self, data: impl Into<Bytes>) -> Result<&mut Self> {
        let data = data.into();
        let mut body = self.body.take().ok_or_else(already_failed)?;

        if let (Some(sender), false) = (&mut body.0, data.is_empty()) {
            if !self.conn.inner.send_data(sender, data).await? {
                return Err(match self.conn.inner.response().await {
                    Err(error) => error,
                    Ok(_) => err_protocol!("the server did not read all data of the `INSERT`"),
                });
            }
        }
        self.body = Some(body);
        Ok(self)
    }

    /// Send all data from `source`.
    ///
    /// This method uses the `AsyncRead` trait which is re-exported from either Tokio or
    /// `futures-io` depending on which runtime feature is used.
    pub async fn read_from(&mut self, mut source: impl AsyncRead + Unpin) -> Result<&mut Self> {
        let mut buf = vec![0; CHUNK_SIZE];
        loop {
            let len = source.read(&mut buf).await?;
            if len == 0 {
                return Ok(self);
            }
            self.send(Bytes::copy_from_slice(&buf[..len])).await?;
        }
    }

    /// Complete the data and wait until the server inserted it.
    pub async fn finish(mut self) -> Result<ClickHouseQueryResult> {
        self.body.take().ok_or_else(already_failed)?.complete();
        Ok(self.conn.inner.response().await?.result)
    }

    /// Stop the statement, so that the server discards the data.
    ///
    /// The server keeps the blocks that it already wrote, if the data has more than one block.
    pub async fn abort(mut self) -> Result<()> {
        self.body = None;
        self.conn.inner.flush().await
    }
}

fn already_failed() -> Error {
    err_protocol!("the `INSERT` statement already failed")
}

/// An `INSERT` statement that receives rows as a stream.
///
/// Created by [`ClickHouseConnection::bulk_insert()`].
///
/// If this value is dropped before [`finish()`][Self::finish], the statement fails, and the server
/// discards the block of data that is not complete.
#[must_use = "the server does not insert the rows if `.finish()` is not called"]
pub struct ClickHouseBulkInsert<C: DerefMut<Target = ClickHouseConnection>> {
    copy: ClickHouseCopyIn<C>,
    columns: Vec<(String, ClickHouseTypeInfo)>,
    buf: Vec<u8>,
}

impl<C: DerefMut<Target = ClickHouseConnection>> ClickHouseBulkInsert<C> {
    async fn begin(mut conn: C, table: &str, columns: &[&str]) -> Result<Self> {
        let table = sql::quote_table_name(table);
        let known = conn.describe_table(&table).await?;

        let columns: Vec<_> = if columns.is_empty() {
            known
                .into_iter()
                .filter(|column| matches!(&*column.default_kind, "" | "DEFAULT"))
                .map(|column| (column.name, column.ty))
                .collect()
        } else {
            columns
                .iter()
                .map(|name| {
                    known
                        .iter()
                        .find(|column| column.name == *name)
                        .map(|column| (column.name.clone(), column.ty.clone()))
                        .ok_or_else(|| Error::ColumnNotFound((*name).to_owned()))
                })
                .collect::<Result<_>>()?
        };

        let names: Vec<_> = columns
            .iter()
            .map(|(name, _)| sql::quote_identifier(name))
            .collect();
        let statement = format!(
            "INSERT INTO {table} ({}) FORMAT RowBinary",
            names.join(", ")
        );
        // The server must not collect the rows in memory for an asynchronous insert.
        let query = Query::new(statement, StatementKind::Insert).setting("async_insert", 0);

        Ok(Self {
            copy: ClickHouseCopyIn::start(conn, query).await?,
            columns,
            buf: Vec::new(),
        })
    }

    /// Add a row. `write` must push one value for each column of the insert.
    ///
    /// If a value is not valid for its column, this method returns an error and does not add the
    /// row. The insert can continue with the next row.
    pub async fn push_row(
        &mut self,
        write: impl FnOnce(&mut ClickHouseRowWriter<'_>),
    ) -> Result<&mut Self> {
        let start = self.buf.len();
        let mut writer = ClickHouseRowWriter {
            columns: &self.columns,
            buf: &mut self.buf,
            len: 0,
            error: None,
        };
        write(&mut writer);

        let ClickHouseRowWriter { len, error, .. } = writer;
        let error = error.or_else(|| {
            (len != self.columns.len()).then(|| {
                Error::Encode(
                    format!(
                        "the row has {len} values but the insert has {} columns",
                        self.columns.len()
                    )
                    .into(),
                )
            })
        });
        if let Some(error) = error {
            self.buf.truncate(start);
            return Err(error);
        }

        if self.buf.len() >= CHUNK_SIZE {
            self.flush().await?;
        }
        Ok(self)
    }

    async fn flush(&mut self) -> Result<()> {
        let data = std::mem::replace(&mut self.buf, Vec::with_capacity(CHUNK_SIZE));
        self.copy.send(data).await?;
        Ok(())
    }

    /// Complete the insert and wait until the server wrote all rows.
    pub async fn finish(mut self) -> Result<ClickHouseQueryResult> {
        self.flush().await?;
        self.copy.finish().await
    }

    /// Stop the insert, so that the server discards the rows.
    ///
    /// The server keeps the blocks that it already wrote, if the insert has more than one block.
    pub async fn abort(self) -> Result<()> {
        self.copy.abort().await
    }
}

/// Writes the values of one row of a [`ClickHouseBulkInsert`].
pub struct ClickHouseRowWriter<'a> {
    columns: &'a [(String, ClickHouseTypeInfo)],
    buf: &'a mut Vec<u8>,
    len: usize,
    error: Option<Error>,
}

impl ClickHouseRowWriter<'_> {
    /// Add the value of the next column.
    ///
    /// [`push_row()`][ClickHouseBulkInsert::push_row] returns the first error that occurs.
    pub fn push_bind<'t, T>(&mut self, value: T) -> &mut Self
    where
        T: Encode<'t, ClickHouse> + Type<ClickHouse>,
    {
        let index = self.len;
        self.len += 1;
        if self.error.is_some() {
            return self;
        }
        // `push_row()` reports the incorrect number of values.
        if let Some((name, ty)) = self.columns.get(index) {
            let result = ClickHouseArgumentBuffer::encode(value)
                .and_then(|value: Value| Ok(value.write_binary(ty, self.buf)?));
            if let Err(source) = result {
                self.error = Some(Error::Encode(
                    format!("cannot insert the value of the column {name:?}: {source}").into(),
                ));
            }
        }
        self
    }
}

async fn copy_out<'c, C>(mut conn: C, statement: &str) -> Result<BoxStream<'c, Result<Bytes>>>
where
    C: DerefMut<Target = ClickHouseConnection> + Send + 'c,
{
    let query = Query::new(statement, sql::kind(statement));
    let response = conn.inner.execute(query).await?;
    let mut body = conn.inner.body(&response);

    let stream: TryAsyncStream<'c, Bytes> = try_stream! {
        while let Some(chunk) = conn.inner.next_chunk(&mut body).await? {
            r#yield!(chunk);
        }
        Ok(())
    };
    Ok(Box::pin(stream))
}
