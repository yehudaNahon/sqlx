use std::fmt::{self, Debug, Display, Formatter, Write};
use std::str::FromStr;
use std::sync::Arc;

pub(crate) use sqlx_core::type_info::TypeInfo;

use crate::error::Error;
use crate::protocol::type_parser;
use crate::types::ClickHouseIntervalUnit;

/// Type information for a ClickHouse type.
///
/// Parse a type name with [`FromStr`] to create an instance for a custom type:
///
/// ```rust
/// use sqlx::clickhouse::ClickHouseTypeInfo;
///
/// let ty: ClickHouseTypeInfo = "Map(String, Array(Nullable(UInt64)))".parse()?;
/// # Ok::<_, sqlx::Error>(())
/// ```
///
/// Two instances are equal if values of the types have the same representation.
/// For example, `LowCardinality(String)` is equal to `String`.
#[derive(Clone)]
pub struct ClickHouseTypeInfo(Arc<TypeInner>);

struct TypeInner {
    name: String,
    kind: TypeKind,
    fixed_size: Option<usize>,
}

/// The representation of a type, without the wrappers that do not change its binary format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TypeKind {
    Nothing,
    Bool,
    Int {
        signed: bool,
        bytes: usize,
    },
    Float {
        bytes: usize,
    },
    Decimal {
        precision: u32,
        scale: u32,
    },
    String,
    FixedString(usize),
    Uuid,
    Ipv4,
    Ipv6,
    Date,
    Date32,
    DateTime {
        timezone: Option<String>,
    },
    DateTime64 {
        precision: u32,
        timezone: Option<String>,
    },
    Time,
    Time64 {
        precision: u32,
    },
    Interval(ClickHouseIntervalUnit),
    Enum {
        bytes: usize,
        variants: Vec<(String, i16)>,
    },
    Json,
    Dynamic,
    Variant(Vec<ClickHouseTypeInfo>),
    Nullable(ClickHouseTypeInfo),
    Array(ClickHouseTypeInfo),
    Map(ClickHouseTypeInfo, ClickHouseTypeInfo),
    Tuple(Vec<(Option<String>, ClickHouseTypeInfo)>),
    Opaque,
}

impl TypeKind {
    /// Reject parameters that are out of the range of the type.
    pub(crate) fn validate(self) -> Result<Self, String> {
        let is_valid = match self {
            Self::Decimal { precision, scale } => {
                (1..=MAX_DECIMAL_PRECISION).contains(&precision) && scale <= precision
            }
            Self::DateTime64 { precision, .. } | Self::Time64 { precision } => precision <= 9,
            _ => true,
        };
        if is_valid {
            Ok(self)
        } else {
            Err(format!("the type `{self}` is not valid"))
        }
    }

    fn fixed_size(&self) -> Option<usize> {
        Some(match self {
            Self::Nothing => 0,
            Self::Bool => 1,
            Self::Int { bytes, .. } | Self::Float { bytes } | Self::Enum { bytes, .. } => *bytes,
            Self::Decimal { precision, .. } => decimal_bytes(*precision),
            Self::FixedString(len) => *len,
            Self::Uuid | Self::Ipv6 => 16,
            Self::Date => 2,
            Self::Ipv4 | Self::Date32 | Self::DateTime { .. } | Self::Time => 4,
            Self::DateTime64 { .. } | Self::Time64 { .. } | Self::Interval(_) => 8,
            Self::Tuple(fields) => {
                return fields
                    .iter()
                    .try_fold(0usize, |sum, (_, ty)| sum.checked_add(ty.fixed_size()?))
            }
            Self::String
            | Self::Json
            | Self::Dynamic
            | Self::Variant(_)
            | Self::Nullable(_)
            | Self::Array(_)
            | Self::Map(..)
            | Self::Opaque => return None,
        })
    }
}

const MAX_DECIMAL_PRECISION: u32 = 153;

/// The width of the integer that stores a decimal of this precision.
pub(crate) fn decimal_bytes(precision: u32) -> usize {
    match precision {
        0..=9 => 4,
        10..=18 => 8,
        19..=38 => 16,
        39..=76 => 32,
        _ => 64,
    }
}

impl From<TypeKind> for ClickHouseTypeInfo {
    fn from(kind: TypeKind) -> Self {
        Self::with_name(kind.to_string(), kind)
    }
}

impl ClickHouseTypeInfo {
    pub(crate) fn with_name(name: String, kind: TypeKind) -> Self {
        Self(Arc::new(TypeInner {
            fixed_size: kind.fixed_size(),
            name,
            kind,
        }))
    }

    pub(crate) fn kind(&self) -> &TypeKind {
        &self.0.kind
    }

    /// The size of every value in bytes, or `None` if the size is different for each value.
    pub(crate) fn fixed_size(&self) -> Option<usize> {
        self.0.fixed_size
    }

    pub(crate) fn int(signed: bool, bytes: usize) -> Self {
        TypeKind::Int { signed, bytes }.into()
    }

    pub(crate) fn array(element: Self) -> Self {
        TypeKind::Array(element).into()
    }

    pub(crate) fn datetime64_utc(precision: u32) -> Self {
        TypeKind::DateTime64 {
            precision,
            timezone: Some("UTC".into()),
        }
        .into()
    }

    /// Get the type that can represent `NULL` in addition to the values of this type.
    pub(crate) fn into_nullable(self) -> Self {
        match self.kind() {
            TypeKind::Nullable(_) | TypeKind::Variant(_) | TypeKind::Dynamic => self,
            // ClickHouse does not allow these types inside `Nullable()`.
            TypeKind::Array(_) | TypeKind::Map(..) | TypeKind::Tuple(_) | TypeKind::Opaque => {
                TypeKind::Nullable(TypeKind::Nothing.into()).into()
            }
            _ => TypeKind::Nullable(self).into(),
        }
    }

    pub(crate) fn is_nullable(&self) -> bool {
        matches!(
            self.kind(),
            TypeKind::Nullable(_) | TypeKind::Variant(_) | TypeKind::Dynamic
        )
    }

    /// Get the type of the values that are not `NULL`.
    pub(crate) fn non_null(&self) -> &Self {
        match self.kind() {
            TypeKind::Nullable(inner) => inner,
            _ => self,
        }
    }

    /// Returns `true` if `predicate` accepts the type of the values that are not `NULL`.
    pub(crate) fn matches(&self, predicate: impl Fn(&TypeKind) -> bool) -> bool {
        predicate(self.non_null().kind())
    }

    /// Returns `true` if `predicate` accepts this type or a type inside it.
    pub(crate) fn contains(&self, predicate: &dyn Fn(&TypeKind) -> bool) -> bool {
        predicate(self.kind())
            || match self.kind() {
                TypeKind::Nullable(inner) | TypeKind::Array(inner) => inner.contains(predicate),
                TypeKind::Map(key, value) => key.contains(predicate) || value.contains(predicate),
                TypeKind::Tuple(fields) => fields.iter().any(|(_, ty)| ty.contains(predicate)),
                TypeKind::Variant(types) => types.iter().any(|ty| ty.contains(predicate)),
                _ => false,
            }
    }

    /// Replace this type or the types inside it, where `f` returns a type.
    pub(crate) fn replace(&self, f: &dyn Fn(&Self) -> Option<Self>) -> Self {
        f(self).unwrap_or_else(|| match self.kind() {
            TypeKind::Nullable(inner) => TypeKind::Nullable(inner.replace(f)).into(),
            TypeKind::Array(element) => Self::array(element.replace(f)),
            TypeKind::Map(key, value) => TypeKind::Map(key.replace(f), value.replace(f)).into(),
            TypeKind::Tuple(fields) => TypeKind::Tuple(
                fields
                    .iter()
                    .map(|(name, ty)| (name.clone(), ty.replace(f)))
                    .collect(),
            )
            .into(),
            _ => self.clone(),
        })
    }

    #[doc(hidden)]
    pub fn __tuple(fields: Vec<(&str, ClickHouseTypeInfo)>) -> Self {
        TypeKind::Tuple(
            fields
                .into_iter()
                .map(|(name, ty)| (Some(name.to_owned()), ty))
                .collect(),
        )
        .into()
    }

    #[doc(hidden)]
    pub fn __is_tuple(&self, len: usize) -> bool {
        self.matches(|kind| matches!(kind, TypeKind::Tuple(fields) if fields.len() == len))
    }
}

impl TypeInfo for ClickHouseTypeInfo {
    fn is_null(&self) -> bool {
        matches!(self.non_null().kind(), TypeKind::Nothing)
    }

    fn name(&self) -> &str {
        &self.0.name
    }
}

impl PartialEq for ClickHouseTypeInfo {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.0.kind == other.0.kind
    }
}

impl Eq for ClickHouseTypeInfo {}

impl FromStr for ClickHouseTypeInfo {
    type Err = Error;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        type_parser::parse(name)
            .map_err(|e| err_protocol!("invalid ClickHouse type name {name:?}: {e}"))
    }
}

impl Display for ClickHouseTypeInfo {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.pad(self.name())
    }
}

impl Debug for ClickHouseTypeInfo {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "ClickHouseTypeInfo({})", self.name())
    }
}

#[cfg(feature = "offline")]
impl serde::Serialize for ClickHouseTypeInfo {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.name())
    }
}

#[cfg(feature = "offline")]
impl<'de> serde::Deserialize<'de> for ClickHouseTypeInfo {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let name = std::borrow::Cow::<str>::deserialize(deserializer)?;
        name.parse().map_err(serde::de::Error::custom)
    }
}

/// Writes `value` between `quote` characters, with backslash escapes.
pub(crate) fn write_quoted(f: &mut impl Write, quote: char, value: &str) -> fmt::Result {
    f.write_char(quote)?;
    for c in value.chars() {
        match c {
            '\0' => f.write_str("\\0")?,
            '\\' => f.write_str("\\\\")?,
            c if c == quote => {
                f.write_char('\\')?;
                f.write_char(c)?;
            }
            c => f.write_char(c)?,
        }
    }
    f.write_char(quote)
}

fn write_separated<T>(
    f: &mut Formatter<'_>,
    items: impl IntoIterator<Item = T>,
    mut write: impl FnMut(&mut Formatter<'_>, T) -> fmt::Result,
) -> fmt::Result {
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            f.write_str(", ")?;
        }
        write(f, item)?;
    }
    Ok(())
}

impl Display for TypeKind {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Nothing => f.write_str("Nothing"),
            Self::Bool => f.write_str("Bool"),
            Self::Int { signed, bytes } => {
                write!(f, "{}Int{}", if *signed { "" } else { "U" }, bytes * 8)
            }
            Self::Float { bytes: 2 } => f.write_str("BFloat16"),
            Self::Float { bytes } => write!(f, "Float{}", bytes * 8),
            Self::Decimal { precision, scale } => write!(f, "Decimal({precision}, {scale})"),
            Self::String => f.write_str("String"),
            Self::FixedString(len) => write!(f, "FixedString({len})"),
            Self::Uuid => f.write_str("UUID"),
            Self::Ipv4 => f.write_str("IPv4"),
            Self::Ipv6 => f.write_str("IPv6"),
            Self::Date => f.write_str("Date"),
            Self::Date32 => f.write_str("Date32"),
            Self::DateTime { timezone: None } => f.write_str("DateTime"),
            Self::DateTime {
                timezone: Some(timezone),
            } => {
                f.write_str("DateTime(")?;
                write_quoted(f, '\'', timezone)?;
                f.write_char(')')
            }
            Self::DateTime64 {
                precision,
                timezone: None,
            } => write!(f, "DateTime64({precision})"),
            Self::DateTime64 {
                precision,
                timezone: Some(timezone),
            } => {
                write!(f, "DateTime64({precision}, ")?;
                write_quoted(f, '\'', timezone)?;
                f.write_char(')')
            }
            Self::Time => f.write_str("Time"),
            Self::Time64 { precision } => write!(f, "Time64({precision})"),
            Self::Interval(unit) => write!(f, "Interval{unit:?}"),
            Self::Enum { bytes, variants } => {
                write!(f, "Enum{}(", bytes * 8)?;
                write_separated(f, variants, |f, (name, value)| {
                    write_quoted(f, '\'', name)?;
                    write!(f, " = {value}")
                })?;
                f.write_char(')')
            }
            Self::Json => f.write_str("JSON"),
            Self::Dynamic => f.write_str("Dynamic"),
            Self::Variant(types) => {
                f.write_str("Variant(")?;
                write_separated(f, types, |f, ty| f.write_str(ty.name()))?;
                f.write_char(')')
            }
            Self::Nullable(inner) => write!(f, "Nullable({inner})"),
            Self::Array(element) => write!(f, "Array({element})"),
            Self::Map(key, value) => write!(f, "Map({key}, {value})"),
            Self::Tuple(fields) => {
                f.write_str("Tuple(")?;
                write_separated(f, fields, |f, (name, ty)| {
                    if let Some(name) = name {
                        write_quoted(f, '`', name)?;
                        f.write_char(' ')?;
                    }
                    f.write_str(ty.name())
                })?;
                f.write_char(')')
            }
            Self::Opaque => f.write_str("Unknown"),
        }
    }
}
