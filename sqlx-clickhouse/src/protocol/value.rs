use std::borrow::Cow;
use std::cmp;
use std::io::Write;
use std::net::{Ipv4Addr, Ipv6Addr};

use crate::protocol::integer;
use crate::protocol::reader::{write_bytes, write_varint};
use crate::protocol::{binary_type, sql};
use crate::type_info::{decimal_bytes, ClickHouseTypeInfo, TypeKind};
use crate::types::ClickHouseIntervalUnit;

const NANOS_PER_SECOND: i128 = 1_000_000_000;
const SECONDS_PER_DAY: i64 = 86_400;

/// A value to send to the server, independent of the type that the server expects.
#[cfg_attr(
    not(all(feature = "uuid", any(feature = "chrono", feature = "time"))),
    allow(dead_code)
)]
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Value {
    Null,
    Bool(bool),
    Int {
        value: i128,
        bytes: usize,
    },
    UInt {
        value: u128,
        bytes: usize,
    },
    Float32(f32),
    Float64(f64),
    Decimal(DecimalText),
    Bytes(Vec<u8>),
    Uuid(u128),
    Ipv4(Ipv4Addr),
    Ipv6(Ipv6Addr),
    /// Days since the Unix epoch.
    Date(i32),
    /// Nanoseconds since the Unix epoch.
    DateTime(i128),
    /// Nanoseconds.
    Time(i128),
    Interval(i64, ClickHouseIntervalUnit),
    Array(Vec<Value>),
    Map(Vec<(Value, Value)>),
    /// The names are those of the fields of a struct.
    Tuple(Vec<(Option<&'static str>, Value)>),
}

/// The reason why the driver cannot convert a value to a type.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ConvertError {
    /// The driver does not have this conversion, but the server can have it.
    #[error("{0}")]
    Mismatch(String),

    #[error("{0}")]
    Invalid(String),
}

/// A decimal number as digits without a decimal point.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct DecimalText {
    pub(crate) digits: String,
    pub(crate) scale: u32,
}

impl DecimalText {
    pub(crate) fn text(&self) -> String {
        integer::insert_point(&self.digits, self.scale)
    }

    fn whole_digits(&self) -> u32 {
        let digits = self.digits.trim_start_matches('-').len();
        u32::try_from(digits)
            .unwrap_or(u32::MAX)
            .saturating_sub(self.scale)
    }

    /// Get the digits for a different scale, without a loss of precision.
    fn rescale(&self, scale: u32) -> Option<Cow<'_, str>> {
        if self.digits.trim_start_matches(['-', '0']).is_empty() {
            return Some("0".into());
        }
        if let Some(extra) = scale.checked_sub(self.scale) {
            let zeros = usize::try_from(extra).ok()?;
            return Some(format!("{}{}", self.digits, "0".repeat(zeros)).into());
        }
        let excess = usize::try_from(self.scale - scale).ok()?;
        let (kept, dropped) = self
            .digits
            .split_at_checked(self.digits.len().checked_sub(excess)?)?;
        dropped
            .bytes()
            .all(|b| b == b'0')
            .then(|| kept.to_owned().into())
    }
}

/// How the text of a value is used in a statement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextFormat {
    /// The value of a query parameter.
    Parameter,
    /// The operand of a `CAST`, which does not accept the text of a `Map`.
    Cast,
}

impl Value {
    /// Get the most specific type that can hold this value.
    pub(crate) fn natural_type(&self) -> ClickHouseTypeInfo {
        match self {
            Self::Null => TypeKind::Nothing.into(),
            Self::Bool(_) => TypeKind::Bool.into(),
            Self::Int { bytes, .. } => ClickHouseTypeInfo::int(true, *bytes),
            Self::UInt { bytes, .. } => ClickHouseTypeInfo::int(false, *bytes),
            Self::Float32(_) => TypeKind::Float { bytes: 4 }.into(),
            Self::Float64(_) => TypeKind::Float { bytes: 8 }.into(),
            Self::Decimal(_) => refine(&decimal_type(0, 0), &[self]),
            Self::Bytes(_) => TypeKind::String.into(),
            Self::Uuid(_) => TypeKind::Uuid.into(),
            Self::Ipv4(_) => TypeKind::Ipv4.into(),
            Self::Ipv6(_) => TypeKind::Ipv6.into(),
            Self::Date(_) => TypeKind::Date32.into(),
            Self::DateTime(_) => refine(&ClickHouseTypeInfo::datetime64_utc(9), &[self]),
            Self::Time(_) => TypeKind::Time64 { precision: 9 }.into(),
            Self::Interval(_, unit) => TypeKind::Interval(*unit).into(),
            Self::Array(items) => {
                let element = items
                    .iter()
                    .find(|item| **item != Self::Null)
                    .map_or_else(|| TypeKind::Nothing.into(), Self::natural_type);
                refine(&ClickHouseTypeInfo::array(element), &[self])
            }
            Self::Map(entries) => {
                let (key, value) = entries.first().map_or_else(
                    || (TypeKind::String.into(), TypeKind::Nothing.into()),
                    |(key, value)| (key.natural_type(), value.natural_type()),
                );
                refine(&TypeKind::Map(key, value).into(), &[self])
            }
            Self::Tuple(items) => TypeKind::Tuple(
                items
                    .iter()
                    .map(|(name, item)| (name.map(str::to_owned), item.natural_type()))
                    .collect(),
            )
            .into(),
        }
    }

    /// Write the text that the server parses as a value of type `ty`.
    pub(crate) fn write_text(
        &self,
        ty: &ClickHouseTypeInfo,
        format: TextFormat,
        out: &mut Vec<u8>,
    ) {
        self.write_text_nested(ty.non_null(), format, false, out);
    }

    fn write_text_nested(
        &self,
        ty: &ClickHouseTypeInfo,
        format: TextFormat,
        nested: bool,
        out: &mut Vec<u8>,
    ) {
        let kind = ty.kind();
        let quoted = |text: &[u8], out: &mut Vec<u8>| {
            if nested {
                sql::write_string_literal(text, out);
            } else {
                out.extend_from_slice(text);
            }
        };
        let quoted_if_string = |text: &[u8], out: &mut Vec<u8>| match kind {
            TypeKind::String => quoted(text, out),
            _ => out.extend_from_slice(text),
        };
        let any = ClickHouseTypeInfo::from(TypeKind::Opaque);

        match self {
            Self::Null => out.extend_from_slice(b"NULL"),
            Self::Bool(value) => {
                let text: &str = match (kind, value) {
                    (TypeKind::Int { .. }, true) => "1",
                    (TypeKind::Int { .. }, false) => "0",
                    (_, true) => "true",
                    (_, false) => "false",
                };
                out.extend_from_slice(text.as_bytes());
            }
            Self::Int { value, .. } => quoted_if_string(value.to_string().as_bytes(), out),
            Self::UInt { value, .. } => quoted_if_string(value.to_string().as_bytes(), out),
            Self::Interval(value, unit) => match kind {
                // The server rejects this text, because the type does not have the correct unit.
                TypeKind::Interval(expected) if unit != expected => {
                    write_display(out, format_args!("{value} {unit:?}"));
                }
                _ => write_display(out, value),
            },
            Self::Float32(value) => quoted_if_string(format_float(*value).as_bytes(), out),
            Self::Float64(value) => quoted_if_string(format_float(*value).as_bytes(), out),
            Self::Decimal(value) => quoted_if_string(value.text().to_string().as_bytes(), out),
            Self::Bytes(value) => match kind {
                TypeKind::Array(_) => write_list(out, "[]", value, write_display),
                _ => quoted(value, out),
            },
            Self::Uuid(value) => quoted(format_uuid(*value).as_bytes(), out),
            Self::Ipv4(value) => quoted(value.to_string().as_bytes(), out),
            Self::Ipv6(value) => quoted(value.to_string().as_bytes(), out),
            Self::Date(days) => quoted(format_date(i64::from(*days)).as_bytes(), out),
            Self::DateTime(nanos) => quoted(format_datetime(*nanos, kind).as_bytes(), out),
            Self::Time(nanos) => quoted(format_time(*nanos, kind).as_bytes(), out),
            Self::Array(items) => {
                if let TypeKind::Map(..) = kind {
                    if let Some(entries) = pairs(items) {
                        return write_map(&entries, ty, format, out);
                    }
                }
                let element = match kind {
                    TypeKind::Array(element) => element,
                    _ => &any,
                };
                write_list(out, "[]", items, |out, item| {
                    item.write_text_nested(element.non_null(), format, true, out)
                });
            }
            Self::Map(entries) => {
                let entries: Vec<_> = entries.iter().map(|(k, v)| (k, v)).collect();
                write_map(&entries, ty, format, out)
            }
            Self::Tuple(items) => {
                let fields: &[_] = match kind {
                    TypeKind::Tuple(fields) => fields,
                    _ => &[],
                };
                write_list(out, "()", 0..items.len(), |out, i| {
                    let ty = fields.get(i).map_or(&any, |(_, ty)| ty);
                    let item = tuple_item(items, fields, i).unwrap_or(&Self::Null);
                    item.write_text_nested(ty.non_null(), format, true, out)
                });
            }
        }
    }

    /// Make sure that the server does not change the value when it converts the text to `ty`.
    pub(crate) fn check(&self, ty: &ClickHouseTypeInfo) -> Result<(), ConvertError> {
        match self.write_binary(ty, &mut Vec::new()) {
            Err(error @ ConvertError::Invalid(_)) => Err(error),
            Ok(()) | Err(ConvertError::Mismatch(_)) => Ok(()),
        }
    }

    /// Write the value in the `RowBinary` format of type `ty`.
    pub(crate) fn write_binary(
        &self,
        ty: &ClickHouseTypeInfo,
        out: &mut Vec<u8>,
    ) -> Result<(), ConvertError> {
        let mismatch = || {
            ConvertError::Mismatch(format!(
                "cannot convert a value of type `{}` to `{ty}`",
                self.natural_type()
            ))
        };
        let overflow = || ConvertError::Invalid(format!("the value is out of range for `{ty}`"));

        match (self, ty.kind()) {
            (Self::Null, TypeKind::Nullable(_)) => out.push(1),
            (Self::Null, TypeKind::Variant(_)) => out.push(u8::MAX),
            (Self::Null, TypeKind::Dynamic | TypeKind::Nothing) => out.push(0),
            (Self::Null, TypeKind::Opaque) => return Err(mismatch()),
            (Self::Null, _) => {
                return Err(ConvertError::Invalid(format!("`{ty}` cannot hold `NULL`")));
            }
            (_, TypeKind::Nullable(inner)) => {
                out.push(0);
                self.write_binary(inner, out)?;
            }
            (_, TypeKind::Dynamic) => {
                let ty = self.natural_type();
                binary_type::write(out, &ty)
                    .map_err(|error| ConvertError::Invalid(error.to_string()))?;
                self.write_binary(&ty, out)?;
            }
            (_, TypeKind::Variant(types)) => self.write_variant(types, out).ok_or_else(mismatch)?,

            (Self::Bool(value), TypeKind::Bool) => out.push(u8::from(*value)),
            (Self::Bool(value), TypeKind::Int { signed, bytes }) => {
                write_int(out, &u8::from(*value).to_string(), *signed, *bytes)
                    .ok_or_else(overflow)?;
            }
            (Self::Int { .. } | Self::UInt { .. }, kind) => {
                let digits = match self {
                    Self::Int { value, .. } => value.to_string(),
                    Self::UInt { value, .. } => value.to_string(),
                    _ => unreachable!(),
                };
                match kind {
                    TypeKind::Int { signed, bytes } => {
                        write_int(out, &digits, *signed, *bytes).ok_or_else(overflow)?;
                    }
                    TypeKind::Bool if matches!(&*digits, "0" | "1") => {
                        out.extend(digits.bytes().map(|b| b - b'0'));
                    }
                    TypeKind::Enum { bytes, variants } => {
                        let known = variants
                            .iter()
                            .any(|(_, value)| value.to_string() == digits);
                        if !known {
                            return Err(ConvertError::Invalid(format!(
                                "`{ty}` does not have the value {digits}"
                            )));
                        }
                        write_int(out, &digits, true, *bytes).ok_or_else(overflow)?;
                    }
                    TypeKind::Decimal { .. } => {
                        let value = DecimalText { digits, scale: 0 };
                        Self::Decimal(value).write_binary(ty, out)?;
                    }
                    TypeKind::Interval(_) => {
                        write_int(out, &digits, true, 8).ok_or_else(overflow)?;
                    }
                    _ => return Err(mismatch()),
                }
            }
            (Self::Float32(value), TypeKind::Float { bytes }) => {
                write_binary_float(out, f64::from(*value), *bytes);
            }
            (Self::Float64(value), TypeKind::Float { bytes }) => {
                write_binary_float(out, *value, *bytes);
            }
            (Self::Decimal(value), TypeKind::Decimal { precision, scale }) => {
                let digits = value.rescale(*scale).ok_or_else(|| {
                    ConvertError::Invalid(format!(
                        "`{ty}` cannot hold {} without rounding",
                        value.text()
                    ))
                })?;
                let max_len = usize::try_from(*precision).unwrap_or(usize::MAX);
                if digits.trim_start_matches(['-', '0']).len() > max_len {
                    return Err(overflow());
                }
                write_int(out, &digits, true, decimal_bytes(*precision)).ok_or_else(overflow)?;
            }
            (Self::Decimal(value), TypeKind::Int { signed, bytes }) => {
                let digits = value.rescale(0).ok_or_else(mismatch)?;
                write_int(out, &digits, *signed, *bytes).ok_or_else(overflow)?;
            }
            (Self::Bytes(value), kind) => match kind {
                TypeKind::String | TypeKind::Json => write_bytes(out, value),
                TypeKind::FixedString(len) => {
                    let padding = len.checked_sub(value.len()).ok_or_else(overflow)?;
                    out.extend_from_slice(value);
                    out.resize(out.len() + padding, 0);
                }
                TypeKind::Enum { bytes, variants } => {
                    let (_, value) = variants
                        .iter()
                        .find(|(name, _)| name.as_bytes() == value)
                        .ok_or_else(|| {
                            let name = String::from_utf8_lossy(value);
                            ConvertError::Invalid(format!(
                                "`{ty}` does not have the variant {name:?}"
                            ))
                        })?;
                    out.extend_from_slice(&value.to_le_bytes()[..*bytes]);
                }
                TypeKind::Array(element)
                    if matches!(element.kind(), TypeKind::Int { bytes: 1, .. }) =>
                {
                    write_bytes(out, value)
                }
                _ => return Err(mismatch()),
            },
            (Self::Uuid(value), TypeKind::Uuid) => {
                out.extend_from_slice(&value.rotate_right(64).to_le_bytes());
            }
            (Self::Ipv4(value), TypeKind::Ipv4) => {
                out.extend_from_slice(&value.to_bits().to_le_bytes());
            }
            (Self::Ipv4(value), TypeKind::Ipv6) => {
                out.extend_from_slice(&value.to_ipv6_mapped().octets());
            }
            (Self::Ipv6(value), TypeKind::Ipv6) => out.extend_from_slice(&value.octets()),
            (Self::Date(days), TypeKind::Date) => {
                let days = u16::try_from(*days).map_err(|_| overflow())?;
                out.extend_from_slice(&days.to_le_bytes());
            }
            (Self::Date(days), TypeKind::Date32) => out.extend_from_slice(&days.to_le_bytes()),
            (Self::DateTime(nanos), TypeKind::DateTime { .. }) => {
                let seconds = u32::try_from(nanos.div_euclid(NANOS_PER_SECOND));
                out.extend_from_slice(&seconds.map_err(|_| overflow())?.to_le_bytes());
            }
            (Self::DateTime(nanos), TypeKind::DateTime64 { precision, .. }) => {
                let ticks = i64::try_from(nanos.div_euclid(nanos_per_tick(*precision)));
                out.extend_from_slice(&ticks.map_err(|_| overflow())?.to_le_bytes());
            }
            (Self::Time(nanos), TypeKind::Time) => {
                let seconds = i32::try_from(nanos / NANOS_PER_SECOND).map_err(|_| overflow())?;
                out.extend_from_slice(&seconds.to_le_bytes());
            }
            (Self::Time(nanos), TypeKind::Time64 { precision }) => {
                let ticks = i64::try_from(nanos / nanos_per_tick(*precision));
                out.extend_from_slice(&ticks.map_err(|_| overflow())?.to_le_bytes());
            }
            (Self::Interval(value, unit), TypeKind::Interval(expected)) if unit == expected => {
                out.extend_from_slice(&value.to_le_bytes());
            }
            (Self::Array(items), TypeKind::Array(element)) => {
                write_varint(out, items.len());
                write_binary_items(items.iter().map(|item| (item, element)), out)?;
            }
            (Self::Array(items), TypeKind::Map(..)) => {
                let entries = pairs(items).ok_or_else(mismatch)?;
                write_binary_map(&entries, ty, out)?;
            }
            (Self::Map(entries), TypeKind::Map(..)) => {
                let entries: Vec<_> = entries.iter().map(|(k, v)| (k, v)).collect();
                write_binary_map(&entries, ty, out)?;
            }
            (Self::Tuple(items), TypeKind::Tuple(fields)) if items.len() == fields.len() => {
                let items = fields
                    .iter()
                    .enumerate()
                    .map(|(i, (name, ty))| {
                        let item = tuple_item(items, fields, i).ok_or_else(|| {
                            let name = name.as_deref().unwrap_or_default();
                            ConvertError::Invalid(format!("no value for the field {name:?}"))
                        })?;
                        Ok((item, ty))
                    })
                    .collect::<Result<Vec<_>, ConvertError>>()?;
                write_binary_items(items, out)?;
            }
            _ => return Err(mismatch()),
        }
        Ok(())
    }

    /// Write the discriminant and the value of the first variant that can hold this value.
    fn write_variant(&self, types: &[ClickHouseTypeInfo], out: &mut Vec<u8>) -> Option<()> {
        let natural = self.natural_type();
        let exact = types.iter().position(|ty| *ty == natural);
        let start = out.len();
        for index in exact.into_iter().chain(0..types.len()) {
            out.push(u8::try_from(index).ok()?);
            if self.write_binary(&types[index], out).is_ok() {
                return Some(());
            }
            out.truncate(start);
        }
        None
    }

    /// Get the type of `types` that [`write_variant()`][Self::write_variant] selects.
    fn select_variant<'a>(
        &self,
        types: &'a [ClickHouseTypeInfo],
    ) -> Option<&'a ClickHouseTypeInfo> {
        let mut data = Vec::new();
        self.write_variant(types, &mut data)?;
        types.get(usize::from(*data.first()?))
    }
}

/// Adjust `ty` so that it can hold all of `values`.
///
/// The Rust type does not determine the scale of a decimal, the precision of a timestamp that is
/// out of the range of nanoseconds, or if there is a `NULL`.
pub(crate) fn refine(ty: &ClickHouseTypeInfo, values: &[&Value]) -> ClickHouseTypeInfo {
    let refined = match ty.kind() {
        TypeKind::Decimal { .. } => {
            let decimals = values.iter().filter_map(|value| match value {
                Value::Decimal(value) => Some(value),
                _ => None,
            });
            let (whole, scale) = decimals.fold((0, 0), |(whole, scale), value| {
                (
                    cmp::max(whole, value.whole_digits()),
                    cmp::max(scale, value.scale),
                )
            });
            decimal_type(whole, scale)
        }
        TypeKind::DateTime64 { precision: 9, .. } => {
            if timestamps(values).all(|nanos| i64::try_from(nanos).is_ok()) {
                ty.clone()
            } else {
                exact_datetime_type(values)
            }
        }
        TypeKind::Interval(_) => values
            .iter()
            .find_map(|value| match value {
                Value::Interval(_, unit) => Some(TypeKind::Interval(*unit).into()),
                _ => None,
            })
            .unwrap_or_else(|| ty.clone()),
        TypeKind::Nullable(inner) => {
            return TypeKind::Nullable(refine_non_null(inner, values)).into()
        }
        _ => map_elements(ty, values, &refine),
    };

    if values.iter().any(|value| **value == Value::Null) {
        refined.into_nullable()
    } else {
        refined
    }
}

/// Replace the types inside a composite type by the results of `f`, which also gets the values
/// that have the type.
fn map_elements(
    ty: &ClickHouseTypeInfo,
    values: &[&Value],
    f: &dyn Fn(&ClickHouseTypeInfo, &[&Value]) -> ClickHouseTypeInfo,
) -> ClickHouseTypeInfo {
    match ty.kind() {
        TypeKind::Array(element) => {
            let items: Vec<_> = values
                .iter()
                .filter_map(|value| match value {
                    Value::Array(items) => Some(items),
                    _ => None,
                })
                .flatten()
                .collect();
            ClickHouseTypeInfo::array(f(element, &items))
        }
        TypeKind::Map(key, value) => {
            let (keys, items): (Vec<_>, Vec<_>) = values
                .iter()
                .filter_map(|value| match value {
                    Value::Map(entries) => Some(entries.iter().map(|(k, v)| (k, v))),
                    _ => None,
                })
                .flatten()
                .unzip();
            TypeKind::Map(f(key, &keys), f(value, &items)).into()
        }
        TypeKind::Tuple(fields) => TypeKind::Tuple(
            fields
                .iter()
                .enumerate()
                .map(|(i, (name, ty))| {
                    let items: Vec<_> = values
                        .iter()
                        .filter_map(|value| match value {
                            Value::Tuple(items) => tuple_item(items, fields, i),
                            _ => None,
                        })
                        .collect();
                    (name.clone(), f(ty, &items))
                })
                .collect(),
        )
        .into(),
        _ => ty.clone(),
    }
}

fn timestamps<'a>(values: &'a [&Value]) -> impl Iterator<Item = i128> + 'a {
    values.iter().filter_map(|value| match value {
        Value::DateTime(nanos) => Some(*nanos),
        _ => None,
    })
}

fn exact_datetime_type(values: &[&Value]) -> ClickHouseTypeInfo {
    let is_exact =
        |precision: &u32| timestamps(values).all(|nanos| nanos % nanos_per_tick(*precision) == 0);
    ClickHouseTypeInfo::datetime64_utc([0, 3, 6].into_iter().find(is_exact).unwrap_or(9))
}

/// Give each timestamp the lowest precision that holds its value.
///
/// The older servers cannot compare a timestamp that has nanoseconds with one after 2262.
pub(crate) fn lower_precision(ty: &ClickHouseTypeInfo, values: &[&Value]) -> ClickHouseTypeInfo {
    match ty.kind() {
        TypeKind::DateTime64 { precision: 9, .. } => exact_datetime_type(values),
        TypeKind::Nullable(inner) => TypeKind::Nullable(lower_precision(inner, values)).into(),
        _ => map_elements(ty, values, &lower_precision),
    }
}

/// Replace the time zone of each type that receives a timestamp by UTC.
pub(crate) fn with_utc(ty: &ClickHouseTypeInfo, values: &[&Value]) -> ClickHouseTypeInfo {
    let timezone = Some("UTC".to_owned());
    match ty.kind() {
        TypeKind::DateTime { .. } if timestamps(values).next().is_some() => {
            TypeKind::DateTime { timezone }.into()
        }
        TypeKind::DateTime64 { precision, .. } if timestamps(values).next().is_some() => {
            ClickHouseTypeInfo::datetime64_utc(*precision)
        }
        TypeKind::Nullable(inner) => TypeKind::Nullable(with_utc(inner, values)).into(),
        _ => map_elements(ty, values, &with_utc),
    }
}

/// Get the types of the conversions from the text of `value` to `ty`.
///
/// If `floats_as_strings` is set, the text of a floating-point number has the type `String` first.
pub(crate) fn conversions(
    ty: &ClickHouseTypeInfo,
    value: &Value,
    floats_as_strings: bool,
) -> Vec<ClickHouseTypeInfo> {
    let mut types = vec![ty.clone()];

    // The server infers a type from the text of a `Dynamic` or `Variant` value, so that the string
    // `"5"` would become a number. To prevent this, the text has the actual type of the value.
    if ty.contains(&|kind| matches!(kind, TypeKind::Dynamic | TypeKind::Variant(_))) {
        // `CAST` from a string also infers the type, except if the `Variant` has only one type.
        types.push(actual_type(ty, &[value], &|ty| {
            TypeKind::Variant(vec![ty.clone()]).into()
        }));
        types.push(actual_type(ty, &[value], &ClickHouseTypeInfo::clone));
    }
    if floats_as_strings {
        types.push(types[types.len() - 1].replace(&|ty| match ty.kind() {
            TypeKind::Float { .. } => Some(TypeKind::String.into()),
            _ => None,
        }));
    }

    types.dedup();
    types.reverse();
    types
}

/// Replace each `Dynamic` and `Variant` by the type of its values, if they all have the same type.
fn actual_type(
    ty: &ClickHouseTypeInfo,
    values: &[&Value],
    wrap_variant: &dyn Fn(&ClickHouseTypeInfo) -> ClickHouseTypeInfo,
) -> ClickHouseTypeInfo {
    let select = |value: &Value| match ty.kind() {
        TypeKind::Variant(types) => value.select_variant(types).map(wrap_variant),
        _ => Some(value.natural_type()),
    };
    match ty.kind() {
        TypeKind::Dynamic | TypeKind::Variant(_) => {
            let has_null = values.iter().any(|value| **value == Value::Null);
            let mut types = values
                .iter()
                .filter(|value| ***value != Value::Null)
                .map(|value| select(value).unwrap_or_else(|| ty.clone()));
            let first = types.next().unwrap_or_else(|| TypeKind::Nothing.into());
            if !types.all(|ty| ty == first) {
                ty.clone()
            } else if has_null {
                first.into_nullable()
            } else {
                first
            }
        }
        _ => map_elements(ty, values, &|ty, values| {
            actual_type(ty, values, wrap_variant)
        }),
    }
}

fn refine_non_null(ty: &ClickHouseTypeInfo, values: &[&Value]) -> ClickHouseTypeInfo {
    let values: Vec<_> = values
        .iter()
        .copied()
        .filter(|value| **value != Value::Null)
        .collect();
    refine(ty, &values)
}

fn decimal_type(whole: u32, scale: u32) -> ClickHouseTypeInfo {
    let precision = match whole.saturating_add(scale) {
        0..=38 => 38,
        39..=76 => 76,
        _ => 153,
    };
    TypeKind::Decimal { precision, scale }.into()
}

pub(crate) fn nanos_per_tick(precision: u32) -> i128 {
    10i128.pow(9u32.saturating_sub(precision))
}

/// Get the item for a field of a tuple type. A struct can have its fields in a different order.
fn tuple_item<'a>(
    items: &'a [(Option<&'static str>, Value)],
    fields: &[(Option<String>, ClickHouseTypeInfo)],
    index: usize,
) -> Option<&'a Value> {
    let have_names = items.len() == fields.len()
        && items.iter().all(|(name, _)| name.is_some())
        && fields.iter().all(|(name, _)| name.is_some());
    let item = if have_names {
        let name = fields[index].0.as_deref();
        items.iter().find(|(known, _)| *known == name)
    } else {
        items.get(index)
    };
    item.map(|(_, value)| value)
}

fn pairs(items: &[Value]) -> Option<Vec<(&Value, &Value)>> {
    items
        .iter()
        .map(|item| match item {
            Value::Tuple(pair) => match &pair[..] {
                [(_, key), (_, value)] => Some((key, value)),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn write_display(out: &mut Vec<u8>, value: impl std::fmt::Display) {
    write!(out, "{value}").expect("BUG: writing to a `Vec` does not fail");
}

fn write_list<T>(
    out: &mut Vec<u8>,
    brackets: &str,
    items: impl IntoIterator<Item = T>,
    mut write: impl FnMut(&mut Vec<u8>, T),
) {
    let (open, close) = brackets.split_at(1);
    out.extend_from_slice(open.as_bytes());
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            out.push(b',');
        }
        write(out, item);
    }
    out.extend_from_slice(close.as_bytes());
}

fn write_map(
    entries: &[(&Value, &Value)],
    ty: &ClickHouseTypeInfo,
    format: TextFormat,
    out: &mut Vec<u8>,
) {
    let any = ClickHouseTypeInfo::from(TypeKind::Opaque);
    let (key_type, value_type) = match ty.kind() {
        TypeKind::Map(key, value) => (key.non_null(), value.non_null()),
        _ => (&any, &any),
    };
    match format {
        TextFormat::Parameter => write_list(out, "{}", entries, |out, (key, value)| {
            key.write_text_nested(key_type, format, true, out);
            out.push(b':');
            value.write_text_nested(value_type, format, true, out);
        }),
        TextFormat::Cast => {
            out.push(b'(');
            write_list(out, "[]", entries, |out, (key, _)| {
                key.write_text_nested(key_type, format, true, out)
            });
            out.push(b',');
            write_list(out, "[]", entries, |out, (_, value)| {
                value.write_text_nested(value_type, format, true, out)
            });
            out.push(b')');
        }
    }
}

fn write_binary_map(
    entries: &[(&Value, &Value)],
    ty: &ClickHouseTypeInfo,
    out: &mut Vec<u8>,
) -> Result<(), ConvertError> {
    let TypeKind::Map(key_type, value_type) = ty.kind() else {
        return Err(ConvertError::Mismatch(format!("`{ty}` is not a map")));
    };
    write_varint(out, entries.len());
    let items = entries
        .iter()
        .flat_map(|(key, value)| [(*key, key_type), (*value, value_type)]);
    write_binary_items(items, out)
}

/// Write the items of a composite value. An invalid item has priority over a mismatch.
fn write_binary_items<'a>(
    items: impl IntoIterator<Item = (&'a Value, &'a ClickHouseTypeInfo)>,
    out: &mut Vec<u8>,
) -> Result<(), ConvertError> {
    let mut result = Ok(());
    for (item, ty) in items {
        match item.write_binary(ty, out) {
            Err(error @ ConvertError::Mismatch(_)) => result = Err(error),
            other => other?,
        }
    }
    result
}

/// Replace each `Map` by a tuple of arrays, which `CAST` can parse from text and convert to a map.
pub(crate) fn without_maps(ty: &ClickHouseTypeInfo) -> ClickHouseTypeInfo {
    ty.replace(&|ty| match ty.kind() {
        TypeKind::Map(key, value) => {
            let fields = [key, value].map(|ty| (None, ClickHouseTypeInfo::array(without_maps(ty))));
            Some(TypeKind::Tuple(fields.into()).into())
        }
        _ => None,
    })
}

/// Get the shortest text that has exactly this value.
fn format_float(value: impl std::fmt::LowerExp) -> String {
    format!("{value:e}").to_ascii_lowercase()
}

#[allow(clippy::cast_possible_truncation)]
fn write_binary_float(out: &mut Vec<u8>, value: f64, bytes: usize) {
    match bytes {
        2 => out.extend_from_slice(&(value as f32).to_le_bytes()[2..]),
        4 => out.extend_from_slice(&(value as f32).to_le_bytes()),
        _ => out.extend_from_slice(&value.to_le_bytes()),
    }
}

fn write_int(out: &mut Vec<u8>, digits: &str, signed: bool, bytes: usize) -> Option<()> {
    out.extend(integer::parse_le(digits, signed, bytes)?);
    Some(())
}

pub(crate) fn format_uuid(value: u128) -> String {
    let hex = format!("{value:032x}");
    let parts = [
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..],
    ];
    parts.join("-")
}

/// Convert days since the Unix epoch to a year, a month and a day.
///
/// <https://howardhinnant.github.io/date_algorithms.html#civil_from_days>
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

pub(crate) fn format_date(days: i64) -> String {
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

fn format_fraction(nanos: i128, precision: u32) -> String {
    let digits = usize::try_from(cmp::min(precision, 9)).unwrap_or_default();
    if digits == 0 {
        return String::new();
    }
    format!(".{}", &format!("{nanos:09}")[..digits])
}

/// Format a timestamp so that the time zones of the server and the session do not change it.
fn format_datetime(nanos: i128, target: &TypeKind) -> String {
    let (precision, timezone) = match target {
        TypeKind::DateTime { timezone } => (0, timezone.as_deref()),
        TypeKind::DateTime64 {
            precision,
            timezone,
        } => (*precision, timezone.as_deref()),
        _ => (9, Some("UTC")),
    };

    if timezone == Some("UTC") {
        return format_utc(nanos, precision);
    }

    // Truncate before the split into a sign and a magnitude, because the text of a negative
    // timestamp has a negative fraction.
    let tick = nanos_per_tick(precision);
    let nanos = nanos.div_euclid(tick) * tick;
    let sign = if nanos < 0 { "-" } else { "" };
    let magnitude = nanos.abs();
    // The server reads fewer than 10 digits as a year or a compact date.
    let width = if nanos < 0 { 1 } else { 10 };
    format!(
        "{sign}{:0width$}{}",
        magnitude / NANOS_PER_SECOND,
        format_fraction(magnitude % NANOS_PER_SECOND, precision)
    )
}

pub(crate) fn format_utc(nanos: i128, precision: u32) -> String {
    let seconds = i64::try_from(nanos.div_euclid(NANOS_PER_SECOND)).unwrap_or(i64::MAX);
    let time = seconds.rem_euclid(SECONDS_PER_DAY);
    format!(
        "{} {:02}:{:02}:{:02}{}",
        format_date(seconds.div_euclid(SECONDS_PER_DAY)),
        time / 3600,
        time / 60 % 60,
        time % 60,
        format_fraction(nanos.rem_euclid(NANOS_PER_SECOND), precision)
    )
}

pub(crate) fn format_time(nanos: i128, target: &TypeKind) -> String {
    let precision = match target {
        TypeKind::Time => 0,
        TypeKind::Time64 { precision } => *precision,
        _ => 9,
    };
    let magnitude = nanos.abs();
    let seconds = magnitude / NANOS_PER_SECOND;
    format!(
        "{}{:02}:{:02}:{:02}{}",
        if nanos < 0 { "-" } else { "" },
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        format_fraction(magnitude % NANOS_PER_SECOND, precision)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: Value, ty: &str, format: TextFormat) -> String {
        let mut out = Vec::new();
        value.write_text(&ty.parse().unwrap(), format, &mut out);
        String::from_utf8(out).unwrap()
    }

    fn parameter(value: Value, ty: &str) -> String {
        text(value, ty, TextFormat::Parameter)
    }

    fn binary(value: Value, ty: &str) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        value
            .write_binary(&ty.parse().unwrap(), &mut out)
            .map_err(|e| e.to_string())?;
        Ok(out)
    }

    fn int(value: i128) -> Value {
        Value::Int { value, bytes: 4 }
    }

    fn bytes(value: &str) -> Value {
        Value::Bytes(value.into())
    }

    fn decimal(digits: &str, scale: u32) -> Value {
        Value::Decimal(DecimalText {
            digits: digits.into(),
            scale,
        })
    }

    #[test]
    fn finds_the_fields_of_a_struct_by_name() {
        let pair = || Value::Tuple(vec![(Some("a"), int(1)), (Some("b"), int(2))]);
        assert_eq!(parameter(pair(), "Tuple(b UInt8, a UInt8)"), "(2,1)");
        assert_eq!(binary(pair(), "Tuple(b UInt8, a UInt8)").unwrap(), [2, 1]);
        assert_eq!(binary(pair(), "Tuple(UInt8, UInt8)").unwrap(), [1, 2]);
        assert!(binary(pair(), "Tuple(a UInt8, c UInt8)")
            .unwrap_err()
            .contains("\"c\""));
    }

    #[test]
    fn checks_values_that_the_server_converts() {
        let check = |value: Value, ty: &str| value.check(&ty.parse().unwrap()).is_ok();
        assert!(check(bytes("2024-01-02"), "Date"));
        assert!(check(int(255), "UInt8"));
        assert!(!check(int(256), "UInt8"));
        assert!(!check(Value::Null, "String"));

        // An item that the server must convert does not hide one that is out of range.
        let items = Value::Array(vec![bytes("1"), int(-1)]);
        assert!(!check(items, "Array(UInt8)"));
    }

    #[test]
    fn lowers_the_precision_of_timestamps() {
        let nanoseconds = ClickHouseTypeInfo::datetime64_utc(9);
        for (nanos, expected) in [
            (1_000_000_000, "DateTime64(0, 'UTC')"),
            (1_000_000, "DateTime64(3, 'UTC')"),
            (1_000, "DateTime64(6, 'UTC')"),
            (1, "DateTime64(9, 'UTC')"),
        ] {
            let ty = lower_precision(&nanoseconds, &[&Value::DateTime(nanos)]);
            assert_eq!(ty, expected.parse().unwrap());
        }
    }

    #[test]
    fn formats_timestamps() {
        let nanos = 1_704_067_200_123_456_789;
        let format = |nanos, ty| parameter(Value::DateTime(nanos), ty);
        assert_eq!(
            format(nanos, "DateTime64(9, 'UTC')"),
            "2024-01-01 00:00:00.123456789"
        );
        assert_eq!(format(nanos, "DateTime('UTC')"), "2024-01-01 00:00:00");
        assert_eq!(format(nanos, "DateTime64(3)"), "1704067200.123");
        assert_eq!(format(nanos, "DateTime"), "1704067200");
        assert_eq!(format(5_000_000_000, "DateTime"), "0000000005");
        assert_eq!(format(-1_500_000_000, "DateTime64(3)"), "-1.500");
        assert_eq!(format(-1_500_000_001, "DateTime64(3)"), "-1.501");
        assert_eq!(
            format(-631_151_999_750_000_000, "DateTime64(3, 'UTC')"),
            "1950-01-01 00:00:00.250"
        );
    }

    #[test]
    fn formats_dates_and_times() {
        assert_eq!(format_date(0), "1970-01-01");
        assert_eq!(format_date(-1), "1969-12-31");
        assert_eq!(format_date(11_016), "2000-02-29");
        assert_eq!(format_date(120_529), "2299-12-31");
        assert_eq!(
            parameter(Value::Time(-3_600_500_000_000), "Time64(3)"),
            "-01:00:00.500"
        );
        assert_eq!(
            parameter(Value::Time(3_599_999_000_000_000), "Time"),
            "999:59:59"
        );
    }

    #[test]
    fn formats_nested_values() {
        let map = || {
            Value::Map(vec![(
                bytes("it's\\"),
                Value::Array(vec![int(1), Value::Null]),
            )])
        };
        let ty = "Map(String, Array(Nullable(Int32)))";
        assert_eq!(parameter(map(), ty), r"{'it\'s\\':[1,NULL]}");
        assert_eq!(
            text(map(), ty, TextFormat::Cast),
            r"(['it\'s\\'],[[1,NULL]])"
        );
        assert_eq!(
            without_maps(&ty.parse().unwrap()).to_string(),
            "Tuple(Array(String), Array(Array(Nullable(Int32))))"
        );

        let pairs = Value::Array(vec![Value::Tuple(vec![(None, bytes("a")), (None, int(1))])]);
        assert_eq!(
            parameter(pairs.clone(), "Array(Tuple(String, Int32))"),
            "[('a',1)]"
        );
        assert_eq!(parameter(pairs, "Map(String, Int32)"), "{'a':1}");
        assert_eq!(parameter(bytes("ab"), "Array(UInt8)"), "[97,98]");
        assert_eq!(
            parameter(Value::Array(vec![Value::DateTime(0)]), "Array(DateTime)"),
            "['0000000000']"
        );
    }

    #[test]
    fn formats_floats() {
        for (value, expected) in [
            (1.5, "1.5e0"),
            (1e300, "1e300"),
            (f64::NAN, "nan"),
            (f64::NEG_INFINITY, "-inf"),
        ] {
            assert_eq!(parameter(Value::Float64(value), "Float64"), expected);
        }
        assert_eq!(parameter(Value::Float32(0.1), "Float32"), "1e-1");
    }

    #[test]
    fn infers_decimal_types() {
        let array: ClickHouseTypeInfo = "Array(Nullable(Decimal(38, 0)))".parse().unwrap();
        let values = Value::Array(vec![
            decimal("125", 2),
            Value::Null,
            decimal(&"9".repeat(50), 0),
        ]);
        assert_eq!(
            refine(&array, &[&values]).to_string(),
            "Array(Nullable(Decimal(76, 2)))"
        );
        assert_eq!(decimal("5", 3).natural_type().to_string(), "Decimal(38, 3)");
    }

    #[test]
    fn writes_binary_integers_with_a_range_check() {
        assert_eq!(binary(int(-2), "Int8"), Ok(vec![0xfe]));
        assert_eq!(binary(int(300), "UInt16"), Ok(vec![44, 1]));
        assert_eq!(binary(int(5), "Decimal(9, 2)"), Ok(vec![0xf4, 1, 0, 0]));
        assert!(binary(int(300), "UInt8").unwrap_err().contains("range"));
        assert!(binary(int(-1), "UInt64").is_err());
        assert!(binary(int(1), "String").unwrap_err().contains("convert"));
    }

    #[test]
    fn writes_binary_decimals_without_rounding() {
        assert_eq!(
            binary(decimal("1250", 3), "Decimal(9, 2)"),
            Ok(vec![125, 0, 0, 0])
        );
        assert!(binary(decimal("1251", 3), "Decimal(9, 2)")
            .unwrap_err()
            .contains("rounding"));
        assert!(binary(decimal("9999999999", 0), "Decimal(9, 0)").is_err());
        assert_eq!(binary(decimal("0", 5), "Decimal(9, 0)"), Ok(vec![0; 4]));
        assert_eq!(
            binary(decimal("-0005", 3), "Decimal(9, 3)").unwrap()[0],
            0xfb
        );
    }

    #[test]
    fn writes_binary_strings() {
        assert_eq!(binary(bytes("ab"), "FixedString(3)"), Ok(b"ab\0".to_vec()));
        assert!(binary(bytes("abcd"), "FixedString(3)").is_err());
        assert_eq!(
            binary(bytes("b"), "Enum16('a' = 1, 'b' = 300)"),
            Ok(vec![44, 1])
        );
        assert!(binary(bytes("c"), "Enum8('a' = 1)").is_err());
        assert_eq!(binary(bytes("ab"), "Array(UInt8)"), Ok(vec![2, b'a', b'b']));
    }

    #[test]
    fn writes_binary_null() {
        assert_eq!(binary(Value::Null, "Nullable(UInt8)"), Ok(vec![1]));
        assert_eq!(binary(Value::Null, "Variant(String)"), Ok(vec![255]));
        assert_eq!(binary(Value::Null, "Dynamic"), Ok(vec![0]));
        assert!(binary(Value::Null, "UInt8").is_err());
    }

    #[test]
    fn selects_the_matching_variant() {
        let ty = "Variant(Array(UInt8), Int32, String, UInt64)";
        assert_eq!(binary(bytes("x"), ty), Ok(vec![2, 1, b'x']));
        assert_eq!(binary(int(1), ty), Ok(vec![1, 1, 0, 0, 0]));
        let wide = Value::Int {
            value: 1 << 40,
            bytes: 8,
        };
        assert_eq!(binary(wide, ty).unwrap()[0], 3);
        assert!(binary(Value::Date(1), ty).is_err());
    }

    #[test]
    fn writes_the_type_of_dynamic_values() {
        assert_eq!(binary(int(1), "Dynamic"), Ok(vec![0x09, 1, 0, 0, 0]));
        let array = Value::Array(vec![Value::Null, bytes("a")]);
        assert_eq!(
            binary(array, "Dynamic"),
            Ok(vec![0x1e, 0x23, 0x15, 2, 1, 0, 1, b'a'])
        );
    }
}
