//! Sends queries and keeps the state of the connection.

use std::time::Duration;

use bytes::Bytes;
use http_body_util::channel::Channel;
use http_body_util::{Either, Full};
use hyper::header::{HeaderMap, HeaderValue, AUTHORIZATION, CONTENT_TYPE, HOST, USER_AGENT};
use hyper::{Method, Request};
use serde::Deserialize;
use sqlx_core::{rt, Url};

use super::http::{self, Body, BodySender, HttpStream};
use super::response::{BodyReader, RowReader};
use super::{ConnectionInner, RunningQuery, Server};
use crate::error::{error_codes, Error};
use crate::protocol::sql::{self, StatementKind, Token};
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
    kind: StatementKind,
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

    /// Returns `true` if the statement can change whether the user can change settings.
    pub(super) fn changes_permissions(&self) -> bool {
        let is_related = |token: Token<'_>| {
            ["execute", "profile", "readonly", "role"]
                .iter()
                .any(|word| token.is_word(word))
        };
        self.kind == StatementKind::Session
            && sql::tokens(&String::from_utf8_lossy(&self.sql)).any(|(_, token)| is_related(token))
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

/// The head of a successful response.
pub(crate) struct Response {
    /// The format of the result set, if the statement has one.
    pub(super) format: Option<String>,
    pub(crate) result: ClickHouseQueryResult,
    exception_tag: Option<String>,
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
        if query.kind == StatementKind::Session {
            self.open_session().await?;
        }
        self.send(query).await
    }

    async fn send(&mut self, query: Query) -> Result<(), Error> {
        let is_open = match &mut self.http {
            Some(http) => http.ready().await,
            None => false,
        };
        if !is_open {
            self.connect().await?;
        }

        let running = RunningQuery {
            id: query.id.clone(),
            is_read_only: query.kind.is_read_only(),
            is_upload: query.upload.is_some(),
        };
        let request = self.request(query)?;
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

    pub(crate) async fn response(&mut self) -> Result<Response, Error> {
        let is_upload = self.running.as_ref().is_some_and(|query| query.is_upload);
        let parts = match self.http_mut()?.response().await {
            Ok(parts) => parts,
            Err(mut error) => {
                // The server closed the idle connection before it received this request.
                let Some(request) = error.take_message().filter(|_| !is_upload) else {
                    return Err(http::into_error(error.into_error()));
                };
                self.connect().await?;
                let http = self.http_mut()?;
                http.send(request);
                http.response()
                    .await
                    .map_err(|error| http::into_error(error.into_error()))?
            }
        };

        let has_exception = parts.headers.contains_key("x-clickhouse-exception-code");
        if has_exception || !parts.status.is_success() {
            let mut body = Vec::new();
            while let Some(data) = self.http_mut()?.data().await.map_err(http::into_error)? {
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

        let body = self.body(response);
        let json_is_text = self.server.sends_json_as_text();
        RowReader::new(body, json_is_text, self.http_mut()?)
            .await
            .map(Some)
    }

    pub(crate) fn body(&self, response: &Response) -> BodyReader {
        BodyReader::new(response.exception_tag.clone())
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

        // Only the path and the query of this URL are in use.
        let url = Url::parse_with_params("http://localhost/", settings).map_err(Error::config)?;
        let mut request = Request::builder()
            .method(Method::POST)
            .uri(format!("/?{}", url.query().unwrap_or_default()))
            .body(body)
            .map_err(Error::config)?;
        *request.headers_mut() = headers;
        Ok(request)
    }

    fn settings(&self, query: &Query) -> Vec<(String, String)> {
        let mut settings: Vec<(String, String)> = Vec::new();
        let mut set = |name: &str, value: &str| {
            if name != "role" {
                settings.retain(|(known, _)| known != name);
            }
            settings.push((name.to_owned(), value.to_owned()));
        };

        for (name, value) in self.server.settings() {
            set(name, value);
        }
        if self.session_id.is_some() {
            set("session_timeout", SESSION_TIMEOUT);
        }
        for (name, value) in &self.options.settings {
            // The session has the settings, and `SET` can change them.
            if self.session_id.is_none() || HTTP_PARAMETERS.contains(&&**name) {
                set(name, value);
            }
        }
        if let Some(id) = &self.session_id {
            set("session_id", id);
            set("session_check", "1");
        }
        if self.transaction.is_open() {
            // An asynchronous insert is not possible in a transaction.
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
        let host = format!("{}:{}", options.host, options.effective_port());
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
        // The session has the database, and `USE` can change it.
        if let (Some(database), None) = (&options.database, &self.session_id) {
            headers.insert("x-clickhouse-database", value(database)?);
        }
        Ok(headers)
    }

    pub(super) async fn identify_server(&mut self) -> Result<Server, Error> {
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
        Ok(Server {
            version: (
                parts.next().unwrap_or_default(),
                parts.next().unwrap_or_default(),
            ),
            is_locked: row.try_get::<u64, _>(1)? == 1,
        })
    }

    /// Find out if the user can still change settings, after a statement that can change that.
    pub(super) async fn identify_server_again(&mut self) -> Result<(), Error> {
        // The server rejects a query with settings if the user cannot change them.
        self.server.is_locked = true;
        self.server = self.identify_server().await?;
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
                let mut literal = Vec::new();
                sql::write_string_literal(value.as_bytes(), &mut literal);
                format!(
                    "{} = {}",
                    sql::quote_identifier(name),
                    String::from_utf8_lossy(&literal)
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
            let query = Query::new(statement, StatementKind::Session)
                .setting("session_id", &id)
                .setting("session_timeout", SESSION_TIMEOUT);
            self.send(query).await?;
            self.response().await?;
            self.settle().await?;
        }
        self.session_id = Some(id);
        Ok(())
    }

    pub(super) async fn close_session(&mut self) -> Result<(), Error> {
        if self.session_id.is_some() {
            let query = Query::new("SELECT 1", StatementKind::Select).setting("close_session", 1);
            self.send(query).await?;
            match self.response().await {
                // The session is already closed.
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
                // The statement can change data, or its end would also end the transaction. So it
                // must run to its end.
                http.drain(usize::MAX).await
            };
            if is_settled {
                self.running = None;
                return Ok(());
            }
            self.http = None;
        }

        // Only a read-only query can stop before its end. If the query has a session, the session
        // is locked until then.
        if running.is_read_only && !running.id.is_empty() {
            self.http = self.kill(&running.id).await?;
        }
        self.running = None;
        Ok(())
    }

    /// Stop the query `id` and wait for its end.
    ///
    /// This uses a new HTTP connection. Returns that connection if it is available for a new query.
    async fn kill(&self, id: &str) -> Result<Option<HttpStream>, Error> {
        let mut other = ConnectionInner::new(self.options.clone());
        other.server = self.server;
        let statement = format!("KILL QUERY WHERE query_id = '{id}' SYNC");
        other
            .send(Query::new(statement, StatementKind::Other))
            .await?;
        match other.response().await {
            // The user does not have the permission. The query continues to its end.
            Err(Error::Database(error)) => tracing::debug!("could not cancel a query: {error}"),
            Err(error) => return Err(error),
            Ok(_) => {}
        }
        Ok(match other.http {
            Some(mut http) => http.drain(usize::MAX).await.then_some(http),
            None => None,
        })
    }

    pub(super) async fn ping(&mut self) -> Result<(), Error> {
        self.flush().await?;

        if self.session_id.is_some() {
            // This also makes sure that the session exists.
            self.execute(Query::new("SELECT 1", StatementKind::Select))
                .await?;
            return self.settle().await;
        }

        let mut request = Request::builder()
            .uri("/ping")
            .body(Either::Left(Full::default()))
            .map_err(Error::config)?;
        *request.headers_mut() = self.headers()?;

        let is_open = match &mut self.http {
            Some(http) => http.ready().await,
            None => false,
        };
        if !is_open {
            self.connect().await?;
        }
        self.http_mut()?.send(request);
        self.running = Some(RunningQuery {
            id: String::new(),
            is_read_only: true,
            is_upload: false,
        });
        self.response().await?;
        self.settle().await
    }
}

/// Returns `true` if `ROLLBACK` failed because the start of the transaction failed.
fn has_no_transaction(error: &Error) -> bool {
    let code = error
        .as_database_error()
        .and_then(|error| error.try_downcast_ref::<ClickHouseDatabaseError>())
        .map(ClickHouseDatabaseError::number);
    matches!(
        code,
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

    fn settings(self) -> impl Iterator<Item = (&'static str, &'static str)> {
        // The first query finds out if the user can change settings.
        let can_set = !self.is_locked && self.version != (0, 0);
        [
            (!self.marks_exceptions(), "wait_end_of_query", "1"),
            (can_set, "cancel_http_readonly_queries_on_client_close", "1"),
            // The server must not hide an exception in the data of a JSON format.
            (can_set, "http_write_exception_in_output_format", "0"),
            (
                can_set && !self.parses_floats_exactly(),
                "precise_float_parsing",
                "1",
            ),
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
