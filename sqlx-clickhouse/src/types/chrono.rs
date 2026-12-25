use chrono::{
    DateTime, FixedOffset, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta, TimeZone, Utc,
};

use crate::decode::Decode;
use crate::encode::{Encode, IsNull};
use crate::error::BoxDynError;
use crate::types::datetime::*;
use crate::types::{ClickHouseHasArrayType, Type};
use crate::{ClickHouse, ClickHouseArgumentBuffer, ClickHouseTypeInfo, ClickHouseValueRef};

const EPOCH: NaiveDate = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();

impl ClickHouseHasArrayType for NaiveDate {}
impl ClickHouseHasArrayType for NaiveDateTime {}
impl ClickHouseHasArrayType for NaiveTime {}
impl ClickHouseHasArrayType for TimeDelta {}
impl<Tz: TimeZone> ClickHouseHasArrayType for DateTime<Tz> {}

impl<Tz: TimeZone> Type<ClickHouse> for DateTime<Tz> {
    fn type_info() -> ClickHouseTypeInfo {
        datetime_type()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        is_datetime(ty)
    }
}

impl<Tz: TimeZone> Encode<'_, ClickHouse> for DateTime<Tz> {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        let nanos = i128::from(self.timestamp()) * NANOS_PER_SECOND;
        encode_datetime(nanos + i128::from(self.timestamp_subsec_nanos()), buf)
    }
}

impl Decode<'_, ClickHouse> for DateTime<Utc> {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        let nanos = decode_datetime(&value)?;
        let seconds = i64::try_from(nanos.div_euclid(NANOS_PER_SECOND))?;
        let fraction = u32::try_from(nanos.rem_euclid(NANOS_PER_SECOND))?;
        DateTime::from_timestamp(seconds, fraction)
            .ok_or_else(|| "the timestamp is out of range for `chrono::DateTime`".into())
    }
}

impl Decode<'_, ClickHouse> for DateTime<Local> {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        <DateTime<Utc> as Decode<ClickHouse>>::decode(value).map(Into::into)
    }
}

impl Decode<'_, ClickHouse> for DateTime<FixedOffset> {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        <DateTime<Utc> as Decode<ClickHouse>>::decode(value).map(Into::into)
    }
}

impl Type<ClickHouse> for NaiveDateTime {
    fn type_info() -> ClickHouseTypeInfo {
        datetime_type()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        is_datetime(ty)
    }
}

impl Encode<'_, ClickHouse> for NaiveDateTime {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        self.and_utc().encode_by_ref(buf)
    }
}

impl Decode<'_, ClickHouse> for NaiveDateTime {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        <DateTime<Utc> as Decode<ClickHouse>>::decode(value).map(|value| value.naive_utc())
    }
}

impl Type<ClickHouse> for NaiveDate {
    fn type_info() -> ClickHouseTypeInfo {
        date_type()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        is_date(ty)
    }
}

impl Encode<'_, ClickHouse> for NaiveDate {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        encode_date((*self - EPOCH).num_days(), buf)
    }
}

impl Decode<'_, ClickHouse> for NaiveDate {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        EPOCH
            .checked_add_signed(TimeDelta::days(decode_date(&value)?.into()))
            .ok_or_else(|| "the date is out of range for `chrono::NaiveDate`".into())
    }
}

impl Type<ClickHouse> for NaiveTime {
    fn type_info() -> ClickHouseTypeInfo {
        time_type()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        is_time(ty)
    }
}

impl Encode<'_, ClickHouse> for NaiveTime {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        (*self - NaiveTime::MIN).encode_by_ref(buf)
    }
}

impl Decode<'_, ClickHouse> for NaiveTime {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        let nanos = u64::try_from(decode_time(&value)?).ok();
        nanos
            .and_then(|nanos| {
                NaiveTime::from_num_seconds_from_midnight_opt(
                    u32::try_from(nanos / 1_000_000_000).ok()?,
                    u32::try_from(nanos % 1_000_000_000).ok()?,
                )
            })
            .ok_or_else(|| "the value is not a time of day; use `chrono::TimeDelta`".into())
    }
}

impl Type<ClickHouse> for TimeDelta {
    fn type_info() -> ClickHouseTypeInfo {
        time_type()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        is_time(ty)
    }
}

impl Encode<'_, ClickHouse> for TimeDelta {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        let nanos = i128::from(self.num_seconds()) * NANOS_PER_SECOND;
        encode_time(nanos + i128::from(self.subsec_nanos()), buf)
    }
}

impl Decode<'_, ClickHouse> for TimeDelta {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        decode_time(&value).map(TimeDelta::nanoseconds)
    }
}
