//! Type mappings used by the macros and `Debug` impls.

use std::collections::BTreeSet;
use std::fmt::{self, Debug, Formatter};
use std::sync::{Mutex, PoisonError};

use sqlx_core::config::macros::{DateTimeCrate, NumericCrate, PreferredCrates};
use sqlx_core::type_checking::{Error, FmtValue, ParamChecking, TypeChecking};
use sqlx_core::value::{Value, ValueRef};

use crate::decode::Decode;
use crate::error::BoxDynError;
use crate::protocol::integer::{format_le, insert_point};
use crate::protocol::value::{format_date, format_time, format_utc, format_uuid, nanos_per_tick};
use crate::type_info::TypeKind;
use crate::types::ClickHouseInterval;
use crate::{ClickHouse, ClickHouseTypeInfo, ClickHouseValue, ClickHouseValueRef};

/// The longest tuple that has the traits for encoding and decoding.
const MAX_TUPLE_LEN: usize = 12;

impl TypeChecking for ClickHouse {
    const PARAM_CHECKING: ParamChecking = ParamChecking::Strong;

    fn param_type_for_id(
        ty: &ClickHouseTypeInfo,
        preferred_crates: &PreferredCrates,
    ) -> Result<&'static str, Error> {
        RustType::new(preferred_crates).resolve(|rust| match ty.non_null().kind() {
            TypeKind::String | TypeKind::Enum { .. } => Ok("&str".into()),
            TypeKind::FixedString(_) => Ok("&[u8]".into()),
            TypeKind::Array(element) => Ok(format!("&[{}]", rust.nested(element)?)),
            _ => rust.name(ty),
        })
    }

    fn return_type_for_id(
        ty: &ClickHouseTypeInfo,
        preferred_crates: &PreferredCrates,
    ) -> Result<&'static str, Error> {
        RustType::new(preferred_crates).resolve(|rust| rust.name(ty))
    }

    fn get_feature_gate(ty: &ClickHouseTypeInfo) -> Option<&'static str> {
        let missing = |is_enabled: bool, name| (!is_enabled).then_some(name);
        match ty.kind() {
            TypeKind::Date
            | TypeKind::Date32
            | TypeKind::DateTime { .. }
            | TypeKind::DateTime64 { .. }
            | TypeKind::Time
            | TypeKind::Time64 { .. } => {
                missing(cfg!(any(feature = "time", feature = "chrono")), "time")
            }
            TypeKind::Decimal { .. } => missing(
                cfg!(any(feature = "bigdecimal", feature = "rust_decimal")),
                "bigdecimal",
            ),
            TypeKind::Int { bytes, .. } if *bytes > 16 => {
                missing(cfg!(feature = "bigdecimal"), "bigdecimal")
            }
            TypeKind::Json => missing(cfg!(feature = "json"), "json"),
            TypeKind::Uuid => missing(cfg!(feature = "uuid"), "uuid"),
            TypeKind::Nullable(inner) | TypeKind::Array(inner) => Self::get_feature_gate(inner),
            TypeKind::Map(key, value) => {
                Self::get_feature_gate(key).or_else(|| Self::get_feature_gate(value))
            }
            TypeKind::Tuple(fields) => fields.iter().find_map(|(_, ty)| Self::get_feature_gate(ty)),
            _ => None,
        }
    }

    fn fmt_value_debug(value: &ClickHouseValue) -> FmtValue<'_, Self> {
        match value.as_ref().kind() {
            TypeKind::Opaque => FmtValue::unknown(value),
            _ => FmtValue::debug::<DebugText>(value),
        }
    }
}

/// Makes the path of the Rust type for a ClickHouse type.
struct RustType<'a> {
    preferred_crates: &'a PreferredCrates,
    is_datetime_ambiguous: bool,
    is_numeric_ambiguous: bool,
}

impl<'a> RustType<'a> {
    fn new(preferred_crates: &'a PreferredCrates) -> Self {
        Self {
            preferred_crates,
            is_datetime_ambiguous: false,
            is_numeric_ambiguous: false,
        }
    }

    fn resolve(
        mut self,
        name: impl FnOnce(&mut Self) -> Result<String, Error>,
    ) -> Result<&'static str, Error> {
        let name = intern(name(&mut self)?);
        if self.is_datetime_ambiguous {
            Err(Error::AmbiguousDateTimeType { fallback: name })
        } else if self.is_numeric_ambiguous {
            Err(Error::AmbiguousNumericType { fallback: name })
        } else {
            Ok(name)
        }
    }

    /// Get the type for a value that is not `NULL`.
    fn name(&mut self, ty: &ClickHouseTypeInfo) -> Result<String, Error> {
        let feature = |is_enabled: bool, name: &str| {
            if is_enabled {
                Ok(name.to_owned())
            } else {
                Err(Error::NoMappingFound)
            }
        };
        Ok(match ty.non_null().kind() {
            TypeKind::Bool => "bool".into(),
            TypeKind::Int { signed, bytes } if *bytes <= 16 => {
                format!("{}{}", if *signed { 'i' } else { 'u' }, bytes * 8)
            }
            TypeKind::Int { .. } => {
                feature(cfg!(feature = "bigdecimal"), "sqlx::types::BigDecimal")?
            }
            TypeKind::Float { bytes: 8 } => "f64".into(),
            TypeKind::Float { .. } => "f32".into(),
            TypeKind::Decimal { .. } => self.numeric()?.into(),
            TypeKind::String | TypeKind::Enum { .. } => "String".into(),
            TypeKind::FixedString(_) => "Vec<u8>".into(),
            TypeKind::Uuid => feature(cfg!(feature = "uuid"), "sqlx::types::Uuid")?,
            TypeKind::Json => feature(cfg!(feature = "json"), "sqlx::types::JsonValue")?,
            TypeKind::Ipv4 => "std::net::Ipv4Addr".into(),
            TypeKind::Ipv6 => "std::net::Ipv6Addr".into(),
            TypeKind::Date | TypeKind::Date32 => self
                .datetime("sqlx::types::time::Date", "sqlx::types::chrono::NaiveDate")?
                .into(),
            TypeKind::DateTime { .. } | TypeKind::DateTime64 { .. } => self
                .datetime(
                    "sqlx::types::time::OffsetDateTime",
                    "sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc>",
                )?
                .into(),
            TypeKind::Time | TypeKind::Time64 { .. } => self
                .datetime("sqlx::types::time::Time", "sqlx::types::chrono::NaiveTime")?
                .into(),
            TypeKind::Interval(_) => "sqlx::clickhouse::types::ClickHouseInterval".into(),
            TypeKind::Array(element) => format!("Vec<{}>", self.nested(element)?),
            TypeKind::Map(key, value) => {
                let key_name = self.nested(key)?;
                let value = self.nested(value)?;
                if is_hashable(key) {
                    format!("std::collections::HashMap<{key_name}, {value}>")
                } else {
                    format!("Vec<({key_name}, {value})>")
                }
            }
            TypeKind::Tuple(fields) if (1..=MAX_TUPLE_LEN).contains(&fields.len()) => {
                let mut name = String::from("(");
                for (_, ty) in fields {
                    name.push_str(&self.nested(ty)?);
                    name.push_str(", ");
                }
                name.push(')');
                name
            }
            TypeKind::Nothing
            | TypeKind::Tuple(_)
            | TypeKind::Dynamic
            | TypeKind::Variant(_)
            | TypeKind::Nullable(_)
            | TypeKind::Opaque => return Err(Error::NoMappingFound),
        })
    }

    fn nested(&mut self, ty: &ClickHouseTypeInfo) -> Result<String, Error> {
        let name = self.name(ty)?;
        Ok(if ty.is_nullable() {
            format!("Option<{name}>")
        } else {
            name
        })
    }

    /// `time` has priority over `chrono` if both are enabled, as for the other databases.
    fn datetime(
        &mut self,
        time: &'static str,
        chrono: &'static str,
    ) -> Result<&'static str, Error> {
        match self.preferred_crates.date_time {
            DateTimeCrate::Time if cfg!(feature = "time") => Ok(time),
            DateTimeCrate::Chrono if cfg!(feature = "chrono") => Ok(chrono),
            DateTimeCrate::Time | DateTimeCrate::Chrono => {
                Err(Error::DateTimeCrateFeatureNotEnabled)
            }
            DateTimeCrate::Inferred if cfg!(feature = "time") => {
                self.is_datetime_ambiguous |= cfg!(feature = "chrono");
                Ok(time)
            }
            DateTimeCrate::Inferred if cfg!(feature = "chrono") => Ok(chrono),
            DateTimeCrate::Inferred => Err(Error::NoMappingFound),
        }
    }

    /// `bigdecimal` has priority over `rust_decimal` if both are enabled, as for the other databases.
    fn numeric(&mut self) -> Result<&'static str, Error> {
        const BIG_DECIMAL: &str = "sqlx::types::BigDecimal";
        const RUST_DECIMAL: &str = "sqlx::types::Decimal";

        match self.preferred_crates.numeric {
            NumericCrate::BigDecimal if cfg!(feature = "bigdecimal") => Ok(BIG_DECIMAL),
            NumericCrate::RustDecimal if cfg!(feature = "rust_decimal") => Ok(RUST_DECIMAL),
            NumericCrate::BigDecimal | NumericCrate::RustDecimal => {
                Err(Error::NumericCrateFeatureNotEnabled)
            }
            NumericCrate::Inferred if cfg!(feature = "bigdecimal") => {
                self.is_numeric_ambiguous |= cfg!(feature = "rust_decimal");
                Ok(BIG_DECIMAL)
            }
            NumericCrate::Inferred if cfg!(feature = "rust_decimal") => Ok(RUST_DECIMAL),
            NumericCrate::Inferred => Err(Error::NoMappingFound),
        }
    }
}

fn is_hashable(ty: &ClickHouseTypeInfo) -> bool {
    match ty.non_null().kind() {
        TypeKind::Float { .. } | TypeKind::Map(..) | TypeKind::Json => false,
        TypeKind::Array(element) => is_hashable(element),
        TypeKind::Tuple(fields) => fields.iter().all(|(_, ty)| is_hashable(ty)),
        _ => true,
    }
}

/// Get a `'static` copy of `name`. Each different name uses memory only one time.
fn intern(name: String) -> &'static str {
    static NAMES: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());

    let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = names.get(&*name) {
        return known;
    }
    let name: &'static str = Box::leak(name.into_boxed_str());
    names.insert(name);
    name
}

/// The text of any value, for `Debug` implementations.
struct DebugText(String);

impl Debug for DebugText {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Decode<'_, ClickHouse> for DebugText {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        // Causes an `UnexpectedNullError` for `NULL`.
        value.as_bytes()?;
        debug_text(&value).map(Self)
    }
}

fn debug_text(value: &ClickHouseValueRef<'_>) -> Result<String, BoxDynError> {
    if value.is_null() {
        return Ok("NULL".into());
    }

    let bytes = value.as_bytes()?;
    let integer = || format_le(bytes, true);
    let ticks = || integer().parse::<i128>();
    let list =
        |open: &str, items: Vec<String>, close: &str| format!("{open}{}{close}", items.join(", "));

    Ok(match value.kind() {
        TypeKind::Nothing => "NULL".into(),
        TypeKind::Bool => <bool as Decode<ClickHouse>>::decode(value.clone())?.to_string(),
        TypeKind::Int { signed, .. } => format_le(bytes, *signed),
        TypeKind::Float { .. } => {
            format!("{:?}", <f64 as Decode<ClickHouse>>::decode(value.clone())?)
        }
        TypeKind::Decimal { scale, .. } => insert_point(&integer(), *scale),
        TypeKind::String | TypeKind::FixedString(_) | TypeKind::Json => {
            match std::str::from_utf8(bytes) {
                Ok(text) => format!("{text:?}"),
                Err(_) => format!("{bytes:?}"),
            }
        }
        TypeKind::Enum { .. } => format!("{:?}", value.text()?),
        TypeKind::Uuid => format_uuid(u128::from_le_bytes(value.fixed()?).rotate_right(64)),
        TypeKind::Ipv4 | TypeKind::Ipv6 => {
            format!(
                "{:?}",
                <std::net::IpAddr as Decode<ClickHouse>>::decode(value.clone())?
            )
        }
        TypeKind::Date => format_date(u16::from_le_bytes(value.fixed()?).into()),
        TypeKind::Date32 => format_date(i32::from_le_bytes(value.fixed()?).into()),
        TypeKind::DateTime { .. } => {
            let seconds = u32::from_le_bytes(value.fixed()?);
            format!(
                "{}Z",
                format_utc(i128::from(seconds) * nanos_per_tick(0), 0)
            )
        }
        TypeKind::DateTime64 { precision, .. } => {
            let nanos = ticks()? * nanos_per_tick(*precision);
            format!("{}Z", format_utc(nanos, *precision))
        }
        kind @ TypeKind::Time => format_time(ticks()? * nanos_per_tick(0), kind),
        kind @ TypeKind::Time64 { precision } => {
            format_time(ticks()? * nanos_per_tick(*precision), kind)
        }
        TypeKind::Interval(_) => {
            let ClickHouseInterval { value, unit } = Decode::<ClickHouse>::decode(value.clone())?;
            format!("{value} {unit:?}")
        }
        TypeKind::Array(_) => {
            let items: Result<_, BoxDynError> = value
                .elements()?
                .map(|item| debug_text(&item?[0]))
                .collect();
            list("[", items?, "]")
        }
        TypeKind::Map(..) => {
            let entries: Result<_, BoxDynError> = value
                .entries()?
                .map(|entry| {
                    let [key, value] = entry?;
                    Ok(format!("{}: {}", debug_text(&key)?, debug_text(&value)?))
                })
                .collect();
            list("{", entries?, "}")
        }
        TypeKind::Tuple(_) => {
            let fields: Result<_, _> = value.fields()?.iter().map(debug_text).collect();
            list("(", fields?, ")")
        }
        TypeKind::Nullable(_) | TypeKind::Variant(_) | TypeKind::Dynamic | TypeKind::Opaque => {
            return Err(value.mismatch("a known type"))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rust_type(ty: &str) -> Option<&'static str> {
        let preferred = PreferredCrates {
            date_time: if cfg!(feature = "chrono") {
                DateTimeCrate::Chrono
            } else {
                DateTimeCrate::Inferred
            },
            ..Default::default()
        };
        ClickHouse::return_type_for_id(&ty.parse().unwrap(), &preferred).ok()
    }

    #[test]
    fn maps_types() {
        assert_eq!(rust_type("UInt64"), Some("u64"));
        assert_eq!(rust_type("Nullable(Int8)"), Some("i8"));
        assert_eq!(
            rust_type("LowCardinality(Nullable(String))"),
            Some("String")
        );
        assert_eq!(rust_type("FixedString(4)"), Some("Vec<u8>"));
        assert_eq!(rust_type("Array(Nullable(UInt8))"), Some("Vec<Option<u8>>"));
        assert_eq!(
            rust_type("Map(String, Array(Float32))"),
            Some("std::collections::HashMap<String, Vec<f32>>")
        );
        assert_eq!(rust_type("Map(Float64, Bool)"), Some("Vec<(f64, bool)>"));
        assert_eq!(
            rust_type("Tuple(a Int32, b String)"),
            Some("(i32, String, )")
        );
        assert_eq!(rust_type("Tuple()"), None);
        assert_eq!(rust_type("Dynamic"), None);
        assert_eq!(rust_type("AggregateFunction(sum, UInt64)"), None);
    }

    #[test]
    #[cfg(feature = "chrono")]
    fn maps_timestamps() {
        assert_eq!(
            rust_type("DateTime64(3, 'Asia/Jerusalem')"),
            Some("sqlx::types::chrono::DateTime<sqlx::types::chrono::Utc>")
        );
    }

    #[test]
    fn maps_parameters_to_borrowed_types() {
        let param = |ty: &str| {
            ClickHouse::param_type_for_id(&ty.parse().unwrap(), &PreferredCrates::default())
                .unwrap()
        };
        assert_eq!(param("String"), "&str");
        assert_eq!(param("Array(UInt32)"), "&[u32]");
        assert_eq!(param("Nullable(Int64)"), "i64");
    }

    #[test]
    fn prints_values() {
        let text = |ty: &str, data: &[u8]| {
            let ty: ClickHouseTypeInfo = ty.parse().unwrap();
            let value = ClickHouseValueRef::new(data, std::borrow::Cow::Borrowed(&ty));
            debug_text(&value).unwrap()
        };
        assert_eq!(text("Decimal(9, 2)", &(-1234_i32).to_le_bytes()), "-12.34");
        assert_eq!(text("DateTime", &[0; 4]), "1970-01-01 00:00:00Z");
        assert_eq!(text("Array(Nullable(UInt8))", &[2, 1, 0, 7]), "[NULL, 7]");
        assert_eq!(text("Map(String, Bool)", &[1, 1, b'a', 1]), "{\"a\": true}");
        assert_eq!(text("Tuple(Int8, String)", &[255, 1, b'x']), "(-1, \"x\")");
    }
}
