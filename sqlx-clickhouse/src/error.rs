use std::error::Error as StdError;
use std::fmt::{self, Debug, Display, Formatter};

pub(crate) use sqlx_core::error::*;

/// An error returned from the ClickHouse server.
pub struct ClickHouseDatabaseError {
    code: i32,
    name: Option<String>,
    message: String,
}

impl ClickHouseDatabaseError {
    /// Parse the text of a server error:
    /// `Code: 60. DB::Exception: Unknown table t. (UNKNOWN_TABLE) (version 25.8.1.1)`.
    pub(crate) fn parse(text: &str) -> Self {
        let text = text.trim();

        let code = text.strip_prefix("Code: ").and_then(|rest| {
            let end = rest.find(|c: char| !c.is_ascii_digit())?;
            rest[..end].parse().ok()
        });

        let message = match text.split_once("DB::Exception: ") {
            Some((_, message)) if code.is_some() => message,
            _ => text,
        };
        let message = match message.rfind(" (version ") {
            Some(index) if message.ends_with(')') => &message[..index],
            _ => message,
        };
        let is_name = |name: &&str| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        };
        let (message, name) = match message
            .strip_suffix(')')
            .and_then(|rest| rest.rsplit_once(" ("))
            .filter(|(_, name)| is_name(name))
        {
            Some((message, name)) => (message, Some(name.to_owned())),
            None => (message, None),
        };

        Self {
            code: code.unwrap_or_default(),
            name,
            message: message.to_owned(),
        }
    }

    /// The [numeric code] of the error, or 0 if the server did not give one.
    ///
    /// [numeric code]: https://github.com/ClickHouse/ClickHouse/blob/master/src/Common/ErrorCodes.cpp
    pub fn number(&self) -> i32 {
        self.code
    }

    /// The name of the error code, such as `UNKNOWN_TABLE`.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }
}

impl Debug for ClickHouseDatabaseError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClickHouseDatabaseError")
            .field("code", &self.code)
            .field("name", &self.name)
            .field("message", &self.message)
            .finish()
    }
}

impl Display for ClickHouseDatabaseError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match &self.name {
            Some(name) => write!(f, "{} ({name}): {}", self.code, self.message),
            None => write!(f, "{}: {}", self.code, self.message),
        }
    }
}

impl StdError for ClickHouseDatabaseError {}

impl DatabaseError for ClickHouseDatabaseError {
    fn message(&self) -> &str {
        &self.message
    }

    fn code(&self) -> Option<std::borrow::Cow<'_, str>> {
        (self.code != 0).then(|| self.code.to_string().into())
    }

    fn as_error(&self) -> &(dyn StdError + Send + Sync + 'static) {
        self
    }

    fn as_error_mut(&mut self) -> &mut (dyn StdError + Send + Sync + 'static) {
        self
    }

    fn into_error(self: Box<Self>) -> Box<dyn StdError + Send + Sync + 'static> {
        self
    }

    fn kind(&self) -> ErrorKind {
        match self.code {
            error_codes::VIOLATED_CONSTRAINT => ErrorKind::CheckViolation,
            error_codes::CANNOT_INSERT_NULL_IN_ORDINARY_COLUMN => ErrorKind::NotNullViolation,
            _ => ErrorKind::Other,
        }
    }
}

/// Get the numeric code of an error from the server.
pub(crate) fn error_number(error: &Error) -> Option<i32> {
    error
        .as_database_error()?
        .try_downcast_ref()
        .map(ClickHouseDatabaseError::number)
}

pub(crate) mod error_codes {
    pub const NOT_IMPLEMENTED: i32 = 48;
    pub const CANNOT_INSERT_NULL_IN_ORDINARY_COLUMN: i32 = 349;
    pub const VIOLATED_CONSTRAINT: i32 = 469;
    pub const INVALID_TRANSACTION: i32 = 649;

    #[cfg(feature = "migrate")]
    pub const QUERY_WITH_SAME_ID_IS_ALREADY_RUNNING: i32 = 216;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_server_errors() {
        let error = ClickHouseDatabaseError::parse(
            "Code: 395. DB::Exception: boom (x): while executing 'f (y)'. \
             (FUNCTION_THROW_IF_VALUE_IS_NON_ZERO) (version 26.12.6.9 (official build))\n",
        );
        assert_eq!(error.number(), 395);
        assert_eq!(error.name(), Some("FUNCTION_THROW_IF_VALUE_IS_NON_ZERO"));
        assert_eq!(error.message(), "boom (x): while executing 'f (y)'.");
        assert_eq!(error.code().as_deref(), Some("395"));
    }

    #[test]
    fn keeps_unknown_text() {
        let error = ClickHouseDatabaseError::parse("502 Bad Gateway (nginx)");
        assert_eq!(error.message(), "502 Bad Gateway (nginx)");
        assert_eq!(error.code(), None);
        assert_eq!(error.name(), None);
    }
}
