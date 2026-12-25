//! Sends queries and keeps the state of the connection.

use std::time::Duration;

use bytes::Bytes;
use http_body_util::channel::Channel;
use http_body_util::{Either, Full};
use hyper::header::{HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_TYPE, HOST, USER_AGENT};
use hyper::{Method, Request};
use serde::Deserialize;
use sqlx_core::{rt, Url};

use super::http::{Body, BodySender, HttpStream};
use super::response::{BodyReader, RowReader};
use super::{ConnectionInner, RunningQuery, Server};
use crate::error::{error_codes, error_number, Error};
use crate::options::set_parameter;
use crate::protocol::sql::{self, StatementKind};
use crate::row::Row;
use crate::{ClickHouseDatabaseError, ClickHouseQueryResult};

const RESULT_FORMAT: &str = "RowBinaryWithNamesAndTypes";

/// The default of `max_query_size`.
const MAX_QUERY_SIZE: usize = 256 * 1024;

/// The longest error message to read.
const MAX_ERROR_LEN: usize = 1024 * 1024;

/// If a result is not read to the end, the driver discards the rest only if it is small and fast.
const DRAIN_LIMIT: usize = 1024 * 1024;
const DRAIN_TIMEOUT: Duration = Duration::from_millis(100);

/// The number of seconds that the server keeps an idle session. It is the largest value that a
/// server accepts by default.
const SESSION_TIMEOUT: &str = "3600";

/// Parameters of the HTTP interface that are not settings, so `SET` does not accept them.
const HTTP_PARAMETERS: &[&str] = &[
    "buffer_size",
    "quota_key",
    "role",
    "session_timeout",
    "wait_end_of_query",
];

/// A statement to send to the server.
pub(crate) struct Query {
    sql: Vec<u8>,
    pub(super) kind: StatementKind,
    parameters: Vec<(String, Vec<u8>)>,
    settings: Vec<(&'static str, String)>,
    id: String,
    upload: Option<Channel<Bytes, std::io::Error>>,
}

impl Query {
    pub(crate) fn new(sql: impl Into<Vec<u8>>, kind: StatementKind) -> Self {
        Self {
            sql: sql.into(),
            kind,
            parameters: Vec::new(),
            settings: Vec::new(),
            id: random_id(),
            upload: None,
        }
    }

    pub(crate) fn parameters(mut self, parameters: Vec<(String, Vec<u8>)>) -> Self {
        self.parameters = parameters;
        self
    }

    pub(crate) fn setting(mut self, name: &'static str, value: impl ToString) -> Self {
        self.settings.push((name, value.to_string()));
        self
    }

    #[cfg(feature = "migrate")]
    pub(crate) fn id(mut self, id: String) -> Self {
        self.id = id;
        self
    }

    /// Send data after the statement.
    pub(crate) fn upload(mut self) -> (Self, BodySender) {
        let (sender, body) = Channel::new(1);
        self.upload = Some(body);
        (self, sender)
    }
}

/// The head of a successful response. It has a format if the statement has a result set.
pub(crate) struct Response {
    pub(super) format: Option<String>,
    pub(crate) result: ClickHouseQueryResult,
    exception_tag: Option<String>,
}

impl Response {
    pub(crate) fn body(&self) -> BodyReader {
        BodyReader::new(self.exception_tag.clone())
    }
}

#[derive(Deserialize)]
struct Summary {
    written_rows: String,
}

fn random_id() -> String {
    format!("{:032x}", rand::random::<u128>())
}

fn text(headers: &HeaderMap, name: &str) -> Option<String> {
    headers.get(name)?.to_str().ok().map(ToOwned::to_owned)
}

impl ConnectionInner {
    /// Send `query` after the previous work of the connection is complete.
    pub(crate) async fn execute(&mut self, query: Query) -> Result<Response, Error> {
        self.start(query).await?;
        self.response().await
    }

    /// Send the start of `query`. Then upload its data, if any, and get the response.
    pub(crate) async fn start(&mut self, query: Query) -> Result<(), Error> {
        self.flush().await?;
        if query.kind.needs_session() {
            self.open_session().await?;
        }
        self.send(query).await
    }

    async fn send(&mut self, query: Query) -> Result<(), Error> {
        let running = RunningQuery {
            id: Some(query.id.clone()),
            is_read_only: query.kind.is_read_only(),
        };
        let request = self.request(query)?;
        self.send_request(request, running).await
    }

    async fn send_request(
        &mut self,
        request: Request<Body>,
        running: RunningQuery,
    ) -> Result<(), Error> {
        let is_open = match &mut self.http {
            Some(http) => http.ready().await,
            None => false,
        };
        if !is_open {
            self.connect().await?;
        }
        self.http_mut()?.send(request);
        self.running = Some(running);
        Ok(())
    }

    async fn connect(&mut self) -> Result<(), Error> {
        self.http = None;
        let http = self.http.insert(HttpStream::connect(&self.options).await?);
        http.ready().await;
        Ok(())
    }

    /// Close the HTTP connection if it is idle. The session stays open.
    pub(super) fn release_http(&mut self) {
        if self.http.as_ref().is_some_and(HttpStream::is_idle) {
            self.http = None;
            self.running = None;
        }
    }

    fn http_mut(&mut self) -> Result<&mut HttpStream, Error> {
        self.http
            .as_mut()
            .ok_or_else(|| err_protocol!("the HTTP connection is closed"))
    }

    /// Send a part of the data of an upload. Returns `false` if the statement failed.
    pub(crate) async fn send_data(
        &mut self,
        body: &mut BodySender,
        data: Bytes,
    ) -> Result<bool, Error> {
        Ok(self.http_mut()?.send_data(body, data).await)
    }

    /// Wait for the head of the response. If the server closed an idle connection before it received
    /// the request, this sends the request again.
    pub(crate) async fn response(&mut self) -> Result<Response, Error> {
        let parts = match self.http_mut()?.response().await {
            Ok(parts) => parts,
            Err((error, request)) => {
                let Some(request) = request.filter(|r| matches!(r.body(), Either::Left(_))) else {
                    return Err(error);
                };
                self.connect().await?;
                let http = self.http_mut()?;
                http.send(*request);
                http.response().await.map_err(|(error, _)| error)?
            }
        };

        let has_exception = parts.headers.contains_key("x-clickhouse-exception-code");
        if has_exception || !parts.status.is_success() {
            let mut body = Vec::new();
            while let Some(data) = self.http_mut()?.data().await? {
                body.extend_from_slice(&data);
                if body.len() > MAX_ERROR_LEN {
                    break;
                }
            }
            let body = String::from_utf8_lossy(&body);
            return Err(if has_exception || body.starts_with("Code: ") {
                ClickHouseDatabaseError::parse(&body).into()
            } else {
                err_protocol!(
                    "the server responded with the HTTP status {}: {}",
                    parts.status,
                    body.trim()
                )
            });
        }

        let rows_affected = parts
            .headers
            .get("x-clickhouse-summary")
            .and_then(|summary| serde_json::from_slice::<Summary>(summary.as_bytes()).ok())
            .and_then(|summary| summary.written_rows.parse().ok())
            .unwrap_or_default();
        Ok(Response {
            format: text(&parts.headers, "x-clickhouse-format"),
            result: ClickHouseQueryResult {
                rows_affected,
                query_id: text(&parts.headers, "x-clickhouse-query-id"),
            },
            exception_tag: text(&parts.headers, "x-clickhouse-exception-tag"),
        })
    }

    /// Read the header of the result set, if the statement has one.
    pub(super) async fn rows(&mut self, response: &Response) -> Result<Option<RowReader>, Error> {
        match response.format.as_deref() {
            None => return Ok(None),
            Some(RESULT_FORMAT) => {}
            Some(format) => {
                return Err(err_protocol!(
                    "cannot decode rows in the format {format}; remove the `FORMAT` clause, or \
                     use `copy_out_raw()` to get the text of the result"
                ))
            }
        }

        let json_is_text = self.server.sends_json_as_text();
        RowReader::new(response.body(), json_is_text, self.http_mut()?)
            .await
            .map(Some)
    }

    pub(super) async fn next_row(
        &mut self,
        rows: &mut RowReader,
    ) -> Result<Option<crate::ClickHouseRow>, Error> {
        rows.next(self.http_mut()?).await
    }

    pub(crate) async fn next_chunk(
        &mut self,
        body: &mut BodyReader,
    ) -> Result<Option<Bytes>, Error> {
        body.chunk(self.http_mut()?).await
    }

    fn request(&self, query: Query) -> Result<Request<Body>, Error> {
        let mut settings = self.settings(&query);
        let mut headers = self.headers()?;

        let body = match query.upload {
            Some(upload) => {
                settings.push(("query".into(), String::from_utf8_lossy(&query.sql).into()));
                Either::Right(upload)
            }
            None if query.parameters.is_empty() => Either::Left(Full::new(query.sql.into())),
            None => {
                let boundary = random_id();
                let content_type = format!("multipart/form-data; boundary={boundary}");
                headers.insert(
                    CONTENT_TYPE,
                    content_type.try_into().map_err(Error::config)?,
                );
                Either::Left(Full::new(
                    multipart(&boundary, &query.sql, &query.parameters).into(),
                ))
            }
        };

        let url = Url::parse_with_params("http://localhost/", settings).map_err(Error::config)?;
        let mut request = Request::builder()
            .method(Method::POST)
            .uri(format!("/?{}", url.query().unwrap_or_default()))
            .body(body)
            .map_err(Error::config)?;
        *request.headers_mut() = headers;
        Ok(request)
    }

    /// Get the parameters of a request. A session already has the settings of the options, and `SET`
    /// can change them. In a transaction, an asynchronous insert is not possible.
    fn settings(&self, query: &Query) -> Vec<(String, String)> {
        let mut settings = Vec::new();
        let mut set =
            |name: &str, value: &str| set_parameter(&mut settings, name.into(), value.into());

        for (name, value) in self.server.settings() {
            set(name, value);
        }
        set("session_timeout", SESSION_TIMEOUT);
        for (name, value) in &self.options.settings {
            if self.session_id.is_none() || HTTP_PARAMETERS.contains(&&**name) {
                set(name, value);
            }
        }
        if let Some(id) = &self.session_id {
            set("session_id", id);
            set("session_check", "1");
        }
        if self.transaction.is_open() {
            set("async_insert", "0");
        }
        if query.sql.len() > MAX_QUERY_SIZE && !self.server.is_locked {
            set("max_query_size", &(query.sql.len() + 1).to_string());
        }
        for (name, value) in &query.settings {
            set(name, value);
        }
        set("default_format", RESULT_FORMAT);
        set("query_id", &query.id);
        settings
    }

    /// Get the headers of a request. A session already has the database, and `USE` can change it.
    fn headers(&self) -> Result<HeaderMap, Error> {
        let options = &self.options;
        let value = |text: &str| HeaderValue::from_bytes(text.as_bytes()).map_err(Error::config);
        let secret = |text: &str| {
            value(text).map(|mut value| {
                value.set_sensitive(true);
                value
            })
        };

        let mut headers = HeaderMap::new();
        let host = format!("{}:{}", options.host, options.get_port());
        headers.insert(HOST, value(&host)?);
        headers.insert(
            USER_AGENT,
            HeaderValue::from_static(concat!("sqlx-clickhouse/", env!("CARGO_PKG_VERSION"))),
        );
        match &options.access_token {
            Some(token) => {
                headers.insert(AUTHORIZATION, secret(&format!("Bearer {token}"))?);
            }
            None => {
                headers.insert("x-clickhouse-user", value(&options.username)?);
                if let Some(password) = &options.password {
                    headers.insert("x-clickhouse-key", secret(password)?);
                } else if options.uses_certificate_login() {
                    headers.insert("x-clickhouse-ssl-certificate-auth", value("on")?);
                }
            }
        }
        if let (Some(database), None) = (&options.database, &self.session_id) {
            headers.insert("x-clickhouse-database", value(database)?);
        }
        Ok(headers)
    }

    /// Find out the version of the server, and if the user can change settings.
    ///
    /// The server rejects a query with settings if the user cannot change them.
    pub(super) async fn identify_server(&mut self) -> Result<(), Error> {
        self.server.is_locked = true;
        let query = Query::new(
            "SELECT version(), toUInt64(getSetting('readonly'))",
            StatementKind::Select,
        );
        let response = self.execute(query).await?;
        let mut rows = self
            .rows(&response)
            .await?
            .ok_or_else(|| err_protocol!("the server did not send its version"))?;
        let row = self
            .next_row(&mut rows)
            .await?
            .ok_or_else(|| err_protocol!("the server did not send its version"))?;

        let version: String = row.try_get(0)?;
        let mut parts = version.split('.').map(|part| part.parse().unwrap_or(0));
        self.server = Server {
            version: (
                parts.next().unwrap_or_default(),
                parts.next().unwrap_or_default(),
            ),
            is_locked: row.try_get::<u64, _>(1)? == 1,
        };
        Ok(())
    }

    /// Create a server session, with the database and the settings of the options.
    async fn open_session(&mut self) -> Result<(), Error> {
        if self.session_id.is_some() {
            return Ok(());
        }

        let mut statements = Vec::new();
        if let Some(database) = &self.options.database {
            statements.push(format!("USE {}", sql::quote_identifier(database)));
        }
        let settings: Vec<_> = self
            .options
            .settings
            .iter()
            .filter(|(name, _)| !HTTP_PARAMETERS.contains(&&**name))
            .map(|(name, value)| {
                format!(
                    "{} = {}",
                    sql::quote_identifier(name),
                    sql::quote_literal(value)
                )
            })
            .collect();
        if !settings.is_empty() {
            statements.push(format!("SET {}", settings.join(", ")));
        }
        if statements.is_empty() {
            statements.push("SELECT 1".into());
        }

        let id = random_id();
        for statement in statements {
            let query = Query::new(statement, StatementKind::Session).setting("session_id", &id);
            self.send(query).await?;
            self.response().await?;
            self.settle().await?;
        }
        self.session_id = Some(id);
        Ok(())
    }

    /// Close the session. A database error shows that the server already closed it.
    pub(super) async fn close_session(&mut self) -> Result<(), Error> {
        if self.session_id.is_some() {
            let query = Query::new("SELECT 1", StatementKind::Select).setting("close_session", 1);
            self.send(query).await?;
            match self.response().await {
                Ok(_) | Err(Error::Database(_)) => {}
                Err(error) => return Err(error),
            }
            self.settle().await?;
            self.session_id = None;
        }
        Ok(())
    }

    /// Complete or cancel the previous query, and roll back a transaction that was dropped.
    pub(crate) async fn flush(&mut self) -> Result<(), Error> {
        self.settle().await?;

        if self.transaction.needs_rollback() {
            self.send(Query::new("ROLLBACK", StatementKind::Session))
                .await?;
            match self.response().await {
                Ok(_) => {}
                Err(error) if has_no_transaction(&error) => {}
                Err(error) => return Err(error),
            }
            self.settle().await?;
            self.transaction.reset();
        }
        Ok(())
    }

    /// Make the connection available for the next query.
    ///
    /// Only a read-only query can stop before its end. If it has a session, the session is locked
    /// until then. In a transaction, a query must run to its end, because `KILL` is also a rollback.
    async fn settle(&mut self) -> Result<(), Error> {
        let Some(running) = &self.running else {
            return Ok(());
        };

        if let Some(http) = &mut self.http {
            let is_settled = if http.is_idle() {
                true
            } else if running.is_read_only && !self.transaction.is_active() {
                rt::timeout(DRAIN_TIMEOUT, http.drain(DRAIN_LIMIT))
                    .await
                    .unwrap_or(false)
            } else {
                http.drain(usize::MAX).await
            };
            if is_settled {
                self.running = None;
                return Ok(());
            }
            self.http = None;
        }

        if let (true, Some(id)) = (running.is_read_only, &running.id) {
            self.http = self.kill(id).await?;
        }
        self.running = None;
        Ok(())
    }

    /// Stop the query `id` and wait for its end. If the user does not have the permission, the query
    /// continues. This uses a new HTTP connection, and returns it if it is available for a new query.
    async fn kill(&self, id: &str) -> Result<Option<HttpStream>, Error> {
        let mut other = ConnectionInner::new(self.options.clone());
        other.server = self.server;
        let statement = format!("KILL QUERY WHERE query_id = '{id}' SYNC");
        other
            .send(Query::new(statement, StatementKind::Other))
            .await?;
        match other.response().await {
            Err(Error::Database(error)) => tracing::debug!("could not cancel a query: {error}"),
            Err(error) => return Err(error),
            Ok(_) => {}
        }
        Ok(match other.http {
            Some(mut http) => http.drain(usize::MAX).await.then_some(http),
            None => None,
        })
    }

    /// Make sure that the server is available, and that the session still exists.
    pub(super) async fn ping(&mut self) -> Result<(), Error> {
        self.flush().await?;

        if self.session_id.is_some() {
            self.execute(Query::new("SELECT 1", StatementKind::Select))
                .await?;
            return self.settle().await;
        }

        let mut request = Request::builder()
            .uri("/ping")
            .body(Either::Left(Full::default()))
            .map_err(Error::config)?;
        *request.headers_mut() = self.headers()?;

        let running = RunningQuery {
            id: None,
            is_read_only: true,
        };
        self.send_request(request, running).await?;
        self.response().await?;
        self.settle().await
    }
}

/// Returns `true` if `ROLLBACK` failed because the start of the transaction failed.
fn has_no_transaction(error: &Error) -> bool {
    matches!(
        error_number(error),
        Some(error_codes::INVALID_TRANSACTION | error_codes::NOT_IMPLEMENTED)
    )
}

impl Server {
    /// The older servers do not mark an exception that occurs after the start of the result.
    fn marks_exceptions(self) -> bool {
        self.version >= (25, 8)
    }

    fn sends_json_as_text(self) -> bool {
        self.version >= (25, 1) && !self.is_locked
    }

    /// The older servers change the last digit of some floating-point query parameters. They parse
    /// a string exactly, but only with the setting `precise_float_parsing`.
    pub(super) fn parses_floats_exactly(self) -> bool {
        self.version >= (26, 7) || self.is_locked
    }

    /// Get the settings that the driver needs. For example, the server must not hide an exception in
    /// the data of a JSON format.
    fn settings(self) -> impl Iterator<Item = (&'static str, &'static str)> {
        [
            (!self.marks_exceptions(), "wait_end_of_query", "1"),
            (
                !self.is_locked,
                "cancel_http_readonly_queries_on_client_close",
                "1",
            ),
            (
                !self.is_locked,
                "http_write_exception_in_output_format",
                "0",
            ),
            (!self.parses_floats_exactly(), "precise_float_parsing", "1"),
            (
                self.sends_json_as_text(),
                "output_format_binary_write_json_as_string",
                "1",
            ),
            (
                self.sends_json_as_text(),
                "input_format_binary_read_json_as_string",
                "1",
            ),
        ]
        .into_iter()
        .filter(|(is_necessary, ..)| *is_necessary)
        .map(|(_, name, value)| (name, value))
    }
}

fn multipart(boundary: &str, sql: &[u8], parameters: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut body = Vec::new();
    let mut field = |name: &str, value: &[u8]| {
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n")
                .as_bytes(),
        );
        body.extend_from_slice(value);
        body.extend_from_slice(b"\r\n");
    };
    field("query", sql);
    for (name, value) in parameters {
        field(&format!("param_{name}"), value);
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    body
}
