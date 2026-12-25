use std::str::FromStr;

use crate::error::Error;

/// Options for controlling the desired security state of the connection to the ClickHouse server.
///
/// ClickHouse has different ports for HTTP and HTTPS, so there is no mode that tries TLS first and
/// then connects without encryption.
///
/// It is used by the [`ssl_mode`](super::ClickHouseConnectOptions::ssl_mode) method.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClickHouseSslMode {
    /// Establish an unencrypted connection.
    Disabled,

    /// Establish an encrypted connection. The driver verifies the certificate of the server only if
    /// a CA certificate is set.
    Required,

    /// Like `Required`, but always verify that a trusted Certificate Authority (CA) signed the
    /// certificate of the server.
    VerifyCa,

    /// Like `VerifyCa`, but also verify that the certificate matches the host name.
    VerifyIdentity,
}

impl ClickHouseSslMode {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Required => "required",
            Self::VerifyCa => "verify_ca",
            Self::VerifyIdentity => "verify_identity",
        }
    }
}

impl FromStr for ClickHouseSslMode {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Error> {
        Ok(match &*s.to_ascii_lowercase().replace('-', "_") {
            "disabled" => Self::Disabled,
            "required" => Self::Required,
            "verify_ca" => Self::VerifyCa,
            "verify_identity" => Self::VerifyIdentity,
            _ => {
                return Err(Error::Configuration(
                    format!("unknown value {s:?} for `ssl_mode`").into(),
                ))
            }
        })
    }
}
