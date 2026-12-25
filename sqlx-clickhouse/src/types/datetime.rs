//! Conversions that `chrono` and `time` share.

use crate::encode::IsNull;
use crate::error::BoxDynError;
use crate::protocol::value::{nanos_per_tick, Value};
use crate::type_info::TypeKind;
use crate::{ClickHouseArgumentBuffer, ClickHouseTypeInfo, ClickHouseValueRef};

pub(crate) const NANOS_PER_SECOND: i128 = 1_000_000_000;

/// The range of `Date32`, from 1900-01-01 to 2299-12-31.
const DAYS: std::ops::RangeInclusive<i64> = -25_567..=120_529;

pub(crate) fn date_type() -> ClickHouseTypeInfo {
    TypeKind::Date32.into()
}

pub(crate) fn is_date(ty: &ClickHouseTypeInfo) -> bool {
    ty.matches(|kind| matches!(kind, TypeKind::Date | TypeKind::Date32))
}

/// Encode the number of days since the Unix epoch.
pub(crate) fn encode_date(
    days: i64,
    buf: &mut ClickHouseArgumentBuffer,
) -> Result<IsNull, BoxDynError> {
    if !DAYS.contains(&days) {
        return Err("the date is out of the range of ClickHouse, 1900-01-01 to 2299-12-31".into());
    }
    buf.put(Value::Date(i32::try_from(days)?))
}

pub(crate) fn decode_date(value: &ClickHouseValueRef<'_>) -> Result<i32, BoxDynError> {
    match value.kind() {
        TypeKind::Date => Ok(u16::from_le_bytes(value.fixed()?).into()),
        TypeKind::Date32 => Ok(i32::from_le_bytes(value.fixed()?)),
        _ => Err(value.mismatch("a date")),
    }
}

pub(crate) fn datetime_type() -> ClickHouseTypeInfo {
    ClickHouseTypeInfo::datetime64_utc(9)
}

pub(crate) fn is_datetime(ty: &ClickHouseTypeInfo) -> bool {
    ty.matches(|kind| {
        matches!(
            kind,
            TypeKind::DateTime { .. } | TypeKind::DateTime64 { .. }
        )
    })
}

/// Encode the number of nanoseconds since the Unix epoch.
pub(crate) fn encode_datetime(
    nanos: i128,
    buf: &mut ClickHouseArgumentBuffer,
) -> Result<IsNull, BoxDynError> {
    let days = i64::try_from(nanos.div_euclid(86_400 * NANOS_PER_SECOND))?;
    if !DAYS.contains(&days) {
        return Err("the timestamp is out of the range of ClickHouse, 1900 to 2299".into());
    }
    if i64::try_from(nanos).is_err() && nanos % 1000 != 0 {
        return Err("ClickHouse cannot store nanoseconds after 2262-04-11".into());
    }
    buf.put(Value::DateTime(nanos))
}

pub(crate) fn decode_datetime(value: &ClickHouseValueRef<'_>) -> Result<i128, BoxDynError> {
    match value.kind() {
        TypeKind::DateTime { .. } => {
            Ok(i128::from(u32::from_le_bytes(value.fixed()?)) * NANOS_PER_SECOND)
        }
        TypeKind::DateTime64 { precision, .. } => {
            Ok(i128::from(i64::from_le_bytes(value.fixed()?)) * nanos_per_tick(*precision))
        }
        _ => Err(value.mismatch("a timestamp")),
    }
}

pub(crate) fn time_type() -> ClickHouseTypeInfo {
    TypeKind::Time64 { precision: 9 }.into()
}

pub(crate) fn is_time(ty: &ClickHouseTypeInfo) -> bool {
    ty.matches(|kind| matches!(kind, TypeKind::Time | TypeKind::Time64 { .. }))
}

/// Encode a duration in nanoseconds.
pub(crate) fn encode_time(
    nanos: i128,
    buf: &mut ClickHouseArgumentBuffer,
) -> Result<IsNull, BoxDynError> {
    if nanos.abs() >= 1000 * 3600 * NANOS_PER_SECOND {
        return Err("the duration is out of the range of ClickHouse, 999:59:59".into());
    }
    buf.put(Value::Time(nanos))
}

pub(crate) fn decode_time(value: &ClickHouseValueRef<'_>) -> Result<i64, BoxDynError> {
    let nanos = match value.kind() {
        TypeKind::Time => i128::from(i32::from_le_bytes(value.fixed()?)) * NANOS_PER_SECOND,
        TypeKind::Time64 { precision } => {
            i128::from(i64::from_le_bytes(value.fixed()?)) * nanos_per_tick(*precision)
        }
        _ => return Err(value.mismatch("a time")),
    };
    Ok(i64::try_from(nanos)?)
}
