use std::path::{Path, PathBuf};
#[cfg(feature = "_tls-rustls")]
use std::sync::Arc;

use sqlx_core::net::tls::{CertificateInput, WithCachedTlsConnector};
use sqlx_core::net::UrlHost;

use crate::connection::LogSettings;

mod connect;
mod parse;
mod ssl_mode;

pub use ssl_mode::ClickHouseSslMode;

const HTTP_PORT: u16 = 8123;
const HTTPS_PORT: u16 = 8443;

/// Options and flags which can be used to configure a ClickHouse connection.
///
/// The driver uses the HTTP interface of ClickHouse, so the port must be the HTTP or HTTPS port,
/// not the port of the native protocol.
///
/// A value of `ClickHouseConnectOptions` can be parsed from a connection URL:
///
/// ```text
/// clickhouse://[user[:password]@][host][:port][/database][?properties]
/// ```
///
/// This type also implements [`FromStr`][std::str::FromStr] so you can parse it from a string
/// containing a connection URL and then further adjust options if necessary (see example below).
///
/// ## Properties
///
/// |Parameter|Default|Description|
/// |---------|-------|-----------|
/// | `ssl-mode` | `disabled`; `verify_identity` for port 8443 | Determines if the connection uses TLS. See [`ClickHouseSslMode`]. |
/// | `secure` | `None` | `true` is the same as `ssl-mode=verify_identity`, and `false` as `ssl-mode=disabled`. |
/// | `ssl-ca` | `None` | Sets the name of a file containing a list of trusted SSL Certificate Authorities. |
/// | `ssl-cert` | `None` | Sets the name of a file containing the SSL client certificate. Without a password, it is also the login. |
/// | `ssl-key` | `None` | Sets the name of a file containing the SSL client key. |
/// | `tls-sni-servername` | the host | Overrides the server name for SNI and certificate verification. |
/// | `socket` | `None` | Path to a unix domain socket, which will be used instead of TCP if set. |
/// | `access-token` | `None` | A JSON Web Token, which will be used instead of the username and password. |
///
/// The driver sends all other properties to the server as [settings] for each query, for example
/// `max_execution_time=60` or `role=analyst`.
///
/// The default port is 8123, or 8443 if the connection uses TLS.
///
/// [settings]: https://clickhouse.com/docs/operations/settings/settings
///
/// # Example
///
/// ```rust,no_run
/// # async fn example() -> sqlx::Result<()> {
/// use sqlx::{Connection, ConnectOptions};
/// use sqlx::clickhouse::{ClickHouseConnectOptions, ClickHouseConnection, ClickHousePool, ClickHouseSslMode};
///
/// // URL connection string
/// let conn = ClickHouseConnection::connect("clickhouse://default:password@localhost/db").await?;
///
/// // Manually-constructed options
/// let conn = ClickHouseConnectOptions::new()
///     .host("clickhouse.example.com")
///     .username("default")
///     .password("password")
///     .ssl_mode(ClickHouseSslMode::VerifyIdentity)
///     .connect().await?;
///
/// // Modifying options parsed from a string
/// let mut opts: ClickHouseConnectOptions = "clickhouse://default:password@localhost/db".parse()?;
///
/// // Limit the execution time of each query
/// opts = opts.setting("max_execution_time", "60");
///
/// let pool = ClickHousePool::connect_with(opts).await?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct ClickHouseConnectOptions {
    pub(crate) host: UrlHost,
    pub(crate) port: Option<u16>,
    pub(crate) socket: Option<PathBuf>,
    pub(crate) username: String,
    pub(crate) password: Option<String>,
    pub(crate) access_token: Option<String>,
    pub(crate) database: Option<String>,
    pub(crate) tls_sni_servername: Option<String>,
    pub(crate) ssl: WithCachedTlsConnector<SslOptions>,
    pub(crate) settings: Vec<(String, String)>,
    pub(crate) log_settings: LogSettings,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct SslOptions {
    pub(crate) ssl_mode: Option<ClickHouseSslMode>,
    pub(crate) ssl_ca: Option<CertificateInput>,
    pub(crate) ssl_client_cert: Option<CertificateInput>,
    pub(crate) ssl_client_key: Option<CertificateInput>,
    pub(crate) include_builtin_roots: Option<bool>,
    pub(crate) danger_custom_rustls_config: bool,

    #[cfg(feature = "_tls-rustls")]
    pub(crate) rustls_crypto_provider: Option<Arc<rustls::crypto::CryptoProvider>>,
    #[cfg(feature = "_tls-rustls")]
    pub(crate) rustls_config: Option<Arc<rustls::ClientConfig>>,
}

impl Default for ClickHouseConnectOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl ClickHouseConnectOptions {
    /// Creates a new, default set of options ready for configuration.
    pub fn new() -> Self {
        Self {
            host: UrlHost::localhost(),
            port: None,
            socket: None,
            username: "default".to_owned(),
            password: None,
            access_token: None,
            database: None,
            tls_sni_servername: None,
            ssl: WithCachedTlsConnector::new(SslOptions::default()),
            settings: Vec::new(),
            log_settings: LogSettings::default(),
        }
    }

    pub(crate) fn effective_port(&self) -> u16 {
        self.port.unwrap_or(match self.ssl.options().ssl_mode {
            None | Some(ClickHouseSslMode::Disabled) => HTTP_PORT,
            Some(_) => HTTPS_PORT,
        })
    }

    pub(crate) fn effective_ssl_mode(&self) -> ClickHouseSslMode {
        self.ssl.options().ssl_mode.unwrap_or(match self.port {
            Some(HTTPS_PORT) if self.socket.is_none() => ClickHouseSslMode::VerifyIdentity,
            _ => ClickHouseSslMode::Disabled,
        })
    }

    pub(crate) fn uses_certificate_login(&self) -> bool {
        self.ssl.options().ssl_client_cert.is_some()
            && self.effective_ssl_mode() != ClickHouseSslMode::Disabled
    }

    /// Sets the name of the host to connect to.
    ///
    /// The default behavior when the host is not specified,
    /// is to connect to localhost.
    pub fn host(mut self, host: &str) -> Self {
        self.host.set(host);
        self
    }

    /// Sets the HTTP or HTTPS port to connect to at the server host.
    ///
    /// The default port is `8123`, or `8443` if [`ssl_mode`][Self::ssl_mode] enables TLS.
    pub fn port(mut self, port: u16) -> Self {
        self.port = Some(port);
        self
    }

    /// Pass a path to a Unix socket. This changes the connection stream from
    /// TCP to UDS.
    ///
    /// By default set to `None`.
    pub fn socket(mut self, path: impl AsRef<Path>) -> Self {
        self.socket = Some(path.as_ref().to_path_buf());
        self
    }

    /// Sets the username to connect as. The default is `default`.
    pub fn username(mut self, username: &str) -> Self {
        username.clone_into(&mut self.username);
        self
    }

    /// Sets the password to connect with.
    pub fn password(mut self, password: &str) -> Self {
        self.password = Some(password.to_owned());
        self
    }

    /// Sets a JSON Web Token to connect with, instead of the username and password.
    pub fn access_token(mut self, token: &str) -> Self {
        self.access_token = Some(token.to_owned());
        self
    }

    /// Sets the database name.
    pub fn database(mut self, database: &str) -> Self {
        self.database = Some(database.to_owned());
        self
    }

    /// Sets the value of a ClickHouse [setting] for each query, such as `max_execution_time`.
    ///
    /// The parameters of the HTTP interface are also available. For `role`, each call adds a role.
    /// For other names, the last value applies.
    ///
    /// [setting]: https://clickhouse.com/docs/operations/settings/settings
    ///
    /// # Example
    ///
    /// ```rust
    /// # use sqlx_clickhouse::ClickHouseConnectOptions;
    /// let options = ClickHouseConnectOptions::new()
    ///     .setting("max_execution_time", "60")
    ///     .setting("async_insert", "0");
    /// ```
    pub fn setting(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        let name = name.into();
        if name != "role" {
            self.settings.retain(|(known, _)| *known != name);
        }
        self.settings.push((name, value.into()));
        self
    }

    /// Sets if the connection uses TLS, and how the driver verifies the certificate of the server.
    ///
    /// The default is [`VerifyIdentity`][ClickHouseSslMode::VerifyIdentity] for port 8443, and
    /// [`Disabled`][ClickHouseSslMode::Disabled] for other ports.
    ///
    /// # Example
    ///
    /// ```rust
    /// # use sqlx_clickhouse::{ClickHouseSslMode, ClickHouseConnectOptions};
    /// let options = ClickHouseConnectOptions::new()
    ///     .ssl_mode(ClickHouseSslMode::VerifyIdentity);
    /// ```
    pub fn ssl_mode(mut self, mode: ClickHouseSslMode) -> Self {
        self.ssl.options_mut().ssl_mode = Some(mode);
        self
    }

    /// Overrides the TLS server name used for SNI and hostname verification.
    ///
    /// By default, the host from `ClickHouseConnectOptions` is used.
    pub fn tls_sni_servername(mut self, server_name: &str) -> Self {
        self.tls_sni_servername = Some(server_name.to_owned());
        self
    }

    /// Sets the name of a file containing a list of trusted SSL Certificate Authorities.
    pub fn ssl_ca(mut self, file_name: impl AsRef<Path>) -> Self {
        self.ssl.options_mut().ssl_ca = Some(CertificateInput::File(file_name.as_ref().to_owned()));
        self
    }

    /// Sets PEM encoded list of trusted SSL Certificate Authorities.
    pub fn ssl_ca_from_pem(mut self, pem_certificate: Vec<u8>) -> Self {
        self.ssl.options_mut().ssl_ca = Some(CertificateInput::Inline(pem_certificate));
        self
    }

    /// Sets the name of a file containing SSL client certificate.
    ///
    /// If there is no password, the driver also uses the certificate to log in. Then the user must
    /// have the authentication type `ssl_certificate`.
    pub fn ssl_client_cert(mut self, cert: impl AsRef<Path>) -> Self {
        self.ssl.options_mut().ssl_client_cert =
            Some(CertificateInput::File(cert.as_ref().to_path_buf()));
        self
    }

    /// Sets the SSL client certificate as a PEM-encoded byte slice.
    ///
    /// See [`ssl_client_cert()`][Self::ssl_client_cert]. This should be an ASCII-encoded blob that starts with `-----BEGIN CERTIFICATE-----`.
    pub fn ssl_client_cert_from_pem(mut self, cert: impl AsRef<[u8]>) -> Self {
        self.ssl.options_mut().ssl_client_cert =
            Some(CertificateInput::Inline(cert.as_ref().to_vec()));
        self
    }

    /// Sets the name of a file containing SSL client key.
    pub fn ssl_client_key(mut self, key: impl AsRef<Path>) -> Self {
        self.ssl.options_mut().ssl_client_key =
            Some(CertificateInput::File(key.as_ref().to_path_buf()));
        self
    }

    /// Sets the SSL client key as a PEM-encoded byte slice.
    ///
    /// This should be an ASCII-encoded blob that starts with `-----BEGIN PRIVATE KEY-----`.
    pub fn ssl_client_key_from_pem(mut self, key: impl AsRef<[u8]>) -> Self {
        self.ssl.options_mut().ssl_client_key =
            Some(CertificateInput::Inline(key.as_ref().to_vec()));
        self
    }

    /// Control the use of built-in TLS roots (a.k.a. CA certificates or trust anchors).
    ///
    /// By default, the driver uses the built-in roots only if [`ssl_ca`][Self::ssl_ca] is not set.
    /// Set this option to `true` to use the built-in roots together with `ssl_ca`, or to `false` to
    /// never use them.
    ///
    /// The Cargo features `tls-native-tls`, `tls-rustls-native-roots` and
    /// `tls-rustls-webpki-roots` supply the built-in roots.
    pub fn ssl_include_builtin_roots(mut self, flag: bool) -> Self {
        self.ssl.options_mut().include_builtin_roots = Some(flag);
        self
    }

    /// Set a custom [`CryptoProvider`][rustls::crypto::CryptoProvider] for RusTLS.
    ///
    /// Must be set if a default crypto provider feature is not enabled (`tls-rustls-aws-lc-rs` or
    /// `tls-rustls-ring`). Overrides the default crypto provider features if they are enabled.
    ///
    /// This is a no-op if the `tls-native-tls` feature is also enabled,
    /// or an explicit `rustls::ClientConfig` is set (with [`Self::rustls_config()`]).
    #[cfg(feature = "_tls-rustls")]
    pub fn rustls_crypto_provider(
        mut self,
        provider: impl Into<Arc<rustls::crypto::CryptoProvider>>,
    ) -> Self {
        self.ssl.options_mut().rustls_crypto_provider = Some(provider.into());
        self
    }

    /// Set a custom [`ClientConfig`][rustls::ClientConfig] for RusTLS.
    ///
    /// The `ClientConfig` replaces all other SSL options, except that
    /// [`ssl_mode`][Self::ssl_mode] still determines if the connection uses TLS.
    ///
    /// This takes precedent **even if the `tls-native-tls` feature is enabled**.
    ///
    /// Consider if your infrastructure supports TLS session resumption between connections. SQLx
    /// disables it when it creates its own `ClientConfig`:
    ///
    /// ```ignore
    /// client_config.resumption = rustls::client::Resumption::disabled();
    /// ```
    #[cfg(feature = "_tls-rustls")]
    pub fn rustls_config(mut self, config: impl Into<Arc<rustls::ClientConfig>>) -> Self {
        let options = self.ssl.options_mut();
        options.danger_custom_rustls_config = true;
        options.rustls_config = Some(config.into());
        self
    }

    /// Get the current host.
    pub fn get_host(&self) -> &str {
        self.host.original()
    }

    /// Get the server's port.
    pub fn get_port(&self) -> u16 {
        self.effective_port()
    }

    /// Get the current Unix socket path, if set.
    pub fn get_socket(&self) -> Option<&PathBuf> {
        self.socket.as_ref()
    }

    /// Get the server's username.
    pub fn get_username(&self) -> &str {
        &self.username
    }

    /// Get the current database name, if set.
    pub fn get_database(&self) -> Option<&str> {
        self.database.as_deref()
    }

    /// Get the SSL mode that the connection uses.
    pub fn get_ssl_mode(&self) -> ClickHouseSslMode {
        self.effective_ssl_mode()
    }
}
