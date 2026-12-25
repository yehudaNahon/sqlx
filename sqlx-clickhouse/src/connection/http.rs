//! An HTTP/1.1 client that does not need a background task.

use std::cmp;
use std::error::Error as _;
use std::future::{poll_fn, Future};
use std::io;
use std::pin::{pin, Pin};
use std::task::{ready, Context, Poll};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::channel::{Channel, Sender};
use http_body_util::{Either, Full};
use hyper::body::{Body as _, Incoming};
use hyper::client::conn::http1::{self, Connection, SendRequest};
use hyper::client::conn::TrySendError;
use hyper::header::{HeaderMap, HeaderValue};
use hyper::http::response::Parts;
use hyper::rt::ReadBufCursor;
use hyper::{Request, Response};
use sqlx_core::net::{self, Socket};

use super::tls::MaybeUpgradeTls;
use crate::error::Error;
use crate::ClickHouseConnectOptions;

const READ_BUFFER_SIZE: usize = 64 * 1024;

/// The driver does not use a connection in the last part of the keep-alive time, because a request
/// could then arrive after the server closed the connection.
const KEEP_ALIVE_MARGIN: Duration = Duration::from_secs(2);

pub(super) type Body = Either<Full<Bytes>, Channel<Bytes, io::Error>>;
pub(crate) type BodySender = Sender<Bytes, io::Error>;

type SendResult = Result<Response<Incoming>, TrySendError<Request<Body>>>;

enum Exchange {
    Idle,
    Sent(Pin<Box<dyn Future<Output = SendResult> + Send + Sync>>),
    /// The server responded before the end of an upload.
    Responded(Box<SendResult>),
    Receiving(Incoming),
}

/// One HTTP connection. Its methods also drive the I/O.
///
/// All methods are cancel-safe: the state of the exchange stays in this struct.
pub(super) struct HttpStream {
    sender: SendRequest<Body>,
    /// `None` after the connection is closed.
    driver: Option<Connection<SocketIo, Body>>,
    exchange: Exchange,
    idle_since: Instant,
    keep_alive: Option<Duration>,
}

impl HttpStream {
    pub(super) async fn connect(options: &ClickHouseConnectOptions) -> Result<Self, Error> {
        let socket = match &options.socket {
            Some(path) => net::connect_uds(path, MaybeUpgradeTls(options)).await??,
            None => {
                let port = options.effective_port();
                net::connect_tcp((&options.host).into(), port, MaybeUpgradeTls(options)).await??
            }
        };
        let io = SocketIo {
            socket,
            scratch: vec![0; READ_BUFFER_SIZE].into(),
        };
        let (sender, driver) = http1::handshake(io).await.map_err(into_error)?;
        Ok(Self {
            sender,
            driver: Some(driver),
            exchange: Exchange::Idle,
            idle_since: Instant::now(),
            keep_alive: None,
        })
    }

    fn poll_driver(&mut self, cx: &mut Context<'_>) {
        if let Some(driver) = &mut self.driver {
            // `hyper` reports an I/O error also to the current exchange.
            if Pin::new(driver).poll(cx).is_ready() {
                self.driver = None;
            }
        }
    }

    pub(super) fn is_idle(&self) -> bool {
        matches!(self.exchange, Exchange::Idle)
    }

    /// Wait until the connection can send a request. Returns `false` if it is closed.
    pub(super) async fn ready(&mut self) -> bool {
        if self
            .keep_alive
            .is_some_and(|limit| self.idle_since.elapsed() >= limit)
        {
            return false;
        }
        poll_fn(|cx| {
            self.poll_driver(cx);
            self.sender.poll_ready(cx).map(|result| result.is_ok())
        })
        .await
    }

    /// Start to send `request`. The connection must be [ready][Self::ready].
    pub(super) fn send(&mut self, request: Request<Body>) {
        self.exchange = Exchange::Sent(Box::pin(self.sender.try_send_request(request)));
    }

    /// Send a part of the request body.
    ///
    /// Returns `false` if the server does not accept more data. Then the response has the reason.
    pub(super) async fn send_data(&mut self, body: &mut BodySender, data: Bytes) -> bool {
        let mut sending = pin!(body.send_data(data));
        poll_fn(|cx| {
            self.poll_driver(cx);
            if let Exchange::Sent(response) = &mut self.exchange {
                if let Poll::Ready(result) = response.as_mut().poll(cx) {
                    self.exchange = Exchange::Responded(Box::new(result));
                    return Poll::Ready(false);
                }
            }
            sending.as_mut().poll(cx).map(|result| result.is_ok())
        })
        .await
    }

    /// Wait for the head of the response.
    ///
    /// If the request was not sent because the connection is closed, the error returns the request.
    pub(super) async fn response(&mut self) -> Result<Parts, Box<TrySendError<Request<Body>>>> {
        let result = poll_fn(|cx| {
            self.poll_driver(cx);
            match &mut self.exchange {
                Exchange::Sent(response) => response.as_mut().poll(cx),
                _ => match std::mem::replace(&mut self.exchange, Exchange::Idle) {
                    Exchange::Responded(result) => Poll::Ready(*result),
                    _ => unreachable!("BUG: there is no request"),
                },
            }
        })
        .await;

        match result {
            Ok(response) => {
                let (parts, body) = response.into_parts();
                self.keep_alive = keep_alive(&parts.headers);
                self.exchange = Exchange::Receiving(body);
                Ok(parts)
            }
            Err(error) => {
                self.exchange = Exchange::Idle;
                self.driver = None;
                Err(Box::new(error))
            }
        }
    }

    /// Get the next part of the response body, or `None` at the end.
    pub(super) async fn data(&mut self) -> Result<Option<Bytes>, hyper::Error> {
        let result = poll_fn(|cx| loop {
            let Exchange::Receiving(body) = &mut self.exchange else {
                return Poll::Ready(Ok(None));
            };
            let frame = match Pin::new(body).poll_frame(cx) {
                Poll::Ready(frame) => frame,
                Poll::Pending => {
                    self.poll_driver(cx);
                    let Exchange::Receiving(body) = &mut self.exchange else {
                        return Poll::Ready(Ok(None));
                    };
                    ready!(Pin::new(body).poll_frame(cx))
                }
            };
            match frame.transpose() {
                Ok(Some(frame)) => {
                    if let Ok(data) = frame.into_data() {
                        return Poll::Ready(Ok(Some(data)));
                    }
                }
                Ok(None) => return Poll::Ready(Ok(None)),
                Err(error) => return Poll::Ready(Err(error)),
            }
        })
        .await;

        match &result {
            Ok(Some(_)) => {}
            Ok(None) => {
                self.exchange = Exchange::Idle;
                self.idle_since = Instant::now();
            }
            Err(_) => {
                self.exchange = Exchange::Idle;
                self.driver = None;
            }
        }
        result
    }

    /// Discard the current exchange.
    ///
    /// Returns `false` if the connection is not usable for a new exchange, or if the response is
    /// longer than `limit`.
    pub(super) async fn drain(&mut self, limit: usize) -> bool {
        if matches!(self.exchange, Exchange::Sent(_) | Exchange::Responded(_))
            && self.response().await.is_err()
        {
            return false;
        }
        let mut len = 0;
        while let Ok(Some(data)) = self.data().await {
            len += data.len();
            if len > limit {
                return false;
            }
        }
        self.driver.is_some()
    }

    pub(super) async fn close(self) {
        drop((self.sender, self.exchange));
        if let Some(driver) = self.driver {
            let _ = driver.await;
        }
    }
}

fn keep_alive(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get("keep-alive").map(HeaderValue::to_str)?.ok()?;
    let seconds = value
        .split(',')
        .find_map(|part| part.trim().strip_prefix("timeout="))?;
    Some(Duration::from_secs(seconds.parse().ok()?).saturating_sub(KEEP_ALIVE_MARGIN))
}

pub(super) fn into_error(error: hyper::Error) -> Error {
    if error.is_parse() {
        return err_protocol!(
            "the server did not respond with HTTP ({error}); the port must be the HTTP port of \
             ClickHouse"
        );
    }
    let source = error
        .source()
        .and_then(|source| source.downcast_ref::<io::Error>());
    let kind = match source {
        Some(source) => source.kind(),
        None if error.is_incomplete_message() || error.is_closed() => io::ErrorKind::UnexpectedEof,
        None => io::ErrorKind::Other,
    };
    Error::Io(io::Error::new(kind, error))
}

struct SocketIo {
    socket: Box<dyn Socket>,
    scratch: Box<[u8]>,
}

impl hyper::rt::Read for SocketIo {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        mut buf: ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let len = cmp::min(buf.remaining(), this.scratch.len());
        loop {
            match this.socket.try_read(&mut &mut this.scratch[..len]) {
                Ok(read) => {
                    buf.put_slice(&this.scratch[..read]);
                    return Poll::Ready(Ok(()));
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    ready!(this.socket.poll_read_ready(cx))?;
                }
                Err(e) => return Poll::Ready(Err(e)),
            }
        }
    }
}

impl hyper::rt::Write for SocketIo {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        loop {
            match this.socket.try_write(buf) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    ready!(this.socket.poll_write_ready(cx))?;
                }
                result => return Poll::Ready(result),
            }
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.get_mut().socket.poll_flush(cx)
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.get_mut().socket.poll_shutdown(cx)
    }
}
