use sqlx_core::net::tls::{self, TlsConfig, TlsConnector};
use sqlx_core::net::{Socket, SocketIntoBox, WithSocket};

use crate::error::Error;
use crate::options::SslOptions;
use crate::{ClickHouseConnectOptions, ClickHouseSslMode};

pub(super) struct MaybeUpgradeTls<'a>(pub(super) &'a ClickHouseConnectOptions);

impl WithSocket for MaybeUpgradeTls<'_> {
    type Output = Result<Box<dyn Socket>, Error>;

    async fn with_socket<S: Socket>(self, socket: S) -> Self::Output {
        maybe_upgrade(socket, self.0).await
    }
}

async fn maybe_upgrade<S: Socket>(
    socket: S,
    options: &ClickHouseConnectOptions,
) -> Result<Box<dyn Socket>, Error> {
    let ssl_mode = options.effective_ssl_mode();
    if ssl_mode == ClickHouseSslMode::Disabled {
        return Ok(Box::new(socket));
    }
    tls::error_if_unavailable()?;

    let connector = options
        .ssl
        .get_connector_or_try_init(async |ssl: &SslOptions| connector(ssl_mode, ssl).await)
        .await?;

    let server_name = options
        .tls_sni_servername
        .as_deref()
        .unwrap_or_else(|| options.host.stripped());

    tls::handshake(socket, server_name, connector, SocketIntoBox).await
}

async fn connector(
    ssl_mode: ClickHouseSslMode,
    options: &SslOptions,
) -> Result<TlsConnector, Error> {
    #[cfg(feature = "_tls-rustls")]
    if let Some(config) = options.rustls_config.clone() {
        return Ok(tls::RustlsConnector { config }.into());
    }

    tls::connector(TlsConfig {
        accept_invalid_certs: ssl_mode == ClickHouseSslMode::Required && options.ssl_ca.is_none(),
        accept_invalid_hostnames: ssl_mode != ClickHouseSslMode::VerifyIdentity,
        root_cert_path: options.ssl_ca.as_ref(),
        client_cert_path: options.ssl_client_cert.as_ref(),
        client_key_path: options.ssl_client_key.as_ref(),
        include_builtin_roots: options.include_builtin_roots,

        #[cfg(feature = "_tls-rustls")]
        rustls_crypto_provider: options.rustls_crypto_provider.as_ref(),
    })
    .await
}
