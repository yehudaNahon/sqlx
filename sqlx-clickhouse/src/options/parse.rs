use std::str::FromStr;

use percent_encoding::{percent_decode_str, utf8_percent_encode, NON_ALPHANUMERIC};
use sqlx_core::common::is_truthy_bool;
use sqlx_core::net::tls::{self, CertificateInput};
use sqlx_core::Url;

use crate::error::Error;
use crate::{ClickHouseConnectOptions, ClickHouseSslMode};

fn decode(text: &str) -> Result<String, Error> {
    Ok(percent_decode_str(text)
        .decode_utf8()
        .map_err(Error::config)?
        .into_owned())
}

fn encode(text: &str) -> String {
    utf8_percent_encode(text, NON_ALPHANUMERIC).to_string()
}

fn certificate(input: &CertificateInput) -> String {
    match input {
        CertificateInput::Inline(pem) => String::from_utf8_lossy(pem).into_owned(),
        CertificateInput::File(path) => path.to_string_lossy().into_owned(),
    }
}

impl ClickHouseConnectOptions {
    pub(crate) fn parse_from_url(url: &Url) -> Result<Self, Error> {
        let mut options = Self::new();

        if let Some(host) = url.host_str() {
            options = options.host(host);
        }
        if let Some(port) = url.port() {
            options = options.port(port);
        }
        if !url.username().is_empty() {
            options = options.username(&decode(url.username())?);
        }
        if let Some(password) = url.password() {
            options = options.password(&decode(password)?);
        }

        let database = url.path().trim_start_matches('/');
        if !database.is_empty() {
            options = options.database(&decode(database)?);
        }

        for (key, value) in url.query_pairs() {
            options = match &*key {
                "ssl-mode" | "sslmode" => options.ssl_mode(value.parse()?),
                "secure" => options.ssl_mode(if is_truthy_bool(&value) {
                    ClickHouseSslMode::VerifyIdentity
                } else {
                    ClickHouseSslMode::Disabled
                }),
                "ssl-ca" | "sslca" => {
                    options.ssl.options_mut().ssl_ca = Some(value.into_owned().into());
                    options
                }
                "ssl-cert" | "sslcert" => {
                    options.ssl.options_mut().ssl_client_cert = Some(value.into_owned().into());
                    options
                }
                "ssl-key" | "sslkey" => {
                    options.ssl.options_mut().ssl_client_key = Some(value.into_owned().into());
                    options
                }
                tls::DANGER_CUSTOM_RUSTLS_CONFIG => {
                    options.ssl.options_mut().danger_custom_rustls_config = is_truthy_bool(&value);
                    options
                }
                "tls-sni-servername" => options.tls_sni_servername(&value),
                "socket" => options.socket(&*value),
                "access-token" => options.access_token(&value),
                _ => options.setting(&*key, &*value),
            };
        }

        Ok(options)
    }

    pub(crate) fn build_url(&self) -> Url {
        let mut url = Url::parse(&format!(
            "clickhouse://{}@{}:{}",
            encode(&self.username),
            self.host,
            self.effective_port(),
        ))
        .expect("BUG: generated un-parseable URL");

        if let Some(password) = &self.password {
            let _ = url.set_password(Some(&encode(password)));
        }
        if let Some(database) = &self.database {
            url.set_path(&encode(database));
        }

        let ssl = self.ssl.options();
        let mut query = url.query_pairs_mut();
        query.append_pair("ssl-mode", self.effective_ssl_mode().as_str());

        for (key, input) in [
            ("ssl-ca", &ssl.ssl_ca),
            ("ssl-cert", &ssl.ssl_client_cert),
            ("ssl-key", &ssl.ssl_client_key),
        ] {
            if let Some(input) = input {
                query.append_pair(key, &certificate(input));
            }
        }
        if ssl.danger_custom_rustls_config {
            query.append_pair(tls::DANGER_CUSTOM_RUSTLS_CONFIG, "true");
        }
        if let Some(name) = &self.tls_sni_servername {
            query.append_pair("tls-sni-servername", name);
        }
        if let Some(socket) = &self.socket {
            query.append_pair("socket", &socket.to_string_lossy());
        }
        if let Some(token) = &self.access_token {
            query.append_pair("access-token", token);
        }
        query.extend_pairs(&self.settings);
        drop(query);

        url
    }
}

impl FromStr for ClickHouseConnectOptions {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Error> {
        let url: Url = s.parse().map_err(Error::config)?;
        Self::parse_from_url(&url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(url: &str) -> ClickHouseConnectOptions {
        url.parse().unwrap()
    }

    #[test]
    fn has_defaults() {
        let options = parse("clickhouse://localhost");
        assert_eq!(options.username, "default");
        assert_eq!(options.password, None);
        assert_eq!(options.database, None);
        assert_eq!(options.effective_port(), 8123);
        assert_eq!(options.effective_ssl_mode(), ClickHouseSslMode::Disabled);
    }

    #[test]
    fn decodes_credentials() {
        let options = parse("clickhouse://us%40er:p%2Fa%25%3Ass@example.com:9123/my%20db");
        assert_eq!(options.username, "us@er");
        assert_eq!(options.password.as_deref(), Some("p/a%:ss"));
        assert_eq!(options.database.as_deref(), Some("my db"));
        assert_eq!(options.effective_port(), 9123);
    }

    #[test]
    fn selects_tls_from_the_port() {
        let mode = |url: &str| {
            let options = parse(url);
            (options.effective_port(), options.effective_ssl_mode())
        };
        assert_eq!(
            mode("clickhouse://h:8443"),
            (8443, ClickHouseSslMode::VerifyIdentity)
        );
        assert_eq!(
            mode("clickhouse://h?secure=true"),
            (8443, ClickHouseSslMode::VerifyIdentity)
        );
        assert_eq!(
            mode("clickhouse://h?ssl-mode=REQUIRED"),
            (8443, ClickHouseSslMode::Required)
        );
        assert_eq!(
            mode("clickhouse://h:8443?ssl-mode=disabled"),
            (8443, ClickHouseSslMode::Disabled)
        );
    }

    #[test]
    fn keeps_unknown_parameters_as_settings() {
        let options = parse("clickhouse://h?max_threads=4&role=a&role=b&max_threads=8");
        let settings: Vec<_> = options
            .settings
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(
            settings,
            [("role", "a"), ("role", "b"), ("max_threads", "8")]
        );
    }

    #[test]
    fn rejects_unknown_ssl_modes() {
        assert!("clickhouse://h?ssl-mode=maybe"
            .parse::<ClickHouseConnectOptions>()
            .is_err());
    }

    #[test]
    fn round_trips_urls() {
        let options = ClickHouseConnectOptions::new()
            .host("::1")
            .username("us@er")
            .password("p/a%41ss")
            .database("my/db?")
            .ssl_mode(ClickHouseSslMode::VerifyCa)
            .ssl_ca("/ca file.pem")
            .setting("log_comment", "a&b=c d");
        let url = options.build_url();
        let parsed = ClickHouseConnectOptions::parse_from_url(&url).unwrap();

        assert_eq!(parsed.build_url(), url);
        assert_eq!(parsed.host.stripped(), "::1");
        assert_eq!(parsed.username, "us@er");
        assert_eq!(parsed.password.as_deref(), Some("p/a%41ss"));
        assert_eq!(parsed.database.as_deref(), Some("my/db?"));
        assert_eq!(parsed.settings, options.settings);
    }
}
