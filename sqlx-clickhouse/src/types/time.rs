use time::{Date, Duration, OffsetDateTime, PrimitiveDateTime, Time};

use crate::decode::Decode;
use crate::encode::{Encode, IsNull};
use crate::error::BoxDynError;
use crate::types::datetime::*;
use crate::types::{ClickHouseHasArrayType, Type};
use crate::{ClickHouse, ClickHouseArgumentBuffer, ClickHouseTypeInfo, ClickHouseValueRef};

const EPOCH: Date = OffsetDateTime::UNIX_EPOCH.date();

impl ClickHouseHasArrayType for Date {}
impl ClickHouseHasArrayType for Duration {}
impl ClickHouseHasArrayType for OffsetDateTime {}
impl ClickHouseHasArrayType for PrimitiveDateTime {}
impl ClickHouseHasArrayType for Time {}

impl Type<ClickHouse> for OffsetDateTime {
    fn type_info() -> ClickHouseTypeInfo {
        datetime_type()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        is_datetime(ty)
    }
}

impl Encode<'_, ClickHouse> for OffsetDateTime {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        encode_datetime(self.unix_timestamp_nanos(), buf)
    }
}

impl Decode<'_, ClickHouse> for OffsetDateTime {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        let nanos = value.timestamp_nanos()?;
        Ok(OffsetDateTime::from_unix_timestamp_nanos(nanos)?)
    }
}

impl Type<ClickHouse> for PrimitiveDateTime {
    fn type_info() -> ClickHouseTypeInfo {
        datetime_type()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        is_datetime(ty)
    }
}

impl Encode<'_, ClickHouse> for PrimitiveDateTime {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        self.assume_utc().encode_by_ref(buf)
    }
}

impl Decode<'_, ClickHouse> for PrimitiveDateTime {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        let value = <OffsetDateTime as Decode<ClickHouse>>::decode(value)?;
        Ok(PrimitiveDateTime::new(value.date(), value.time()))
    }
}

impl Type<ClickHouse> for Date {
    fn type_info() -> ClickHouseTypeInfo {
        date_type()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        is_date(ty)
    }
}

impl Encode<'_, ClickHouse> for Date {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        encode_date((*self - EPOCH).whole_days(), buf)
    }
}

impl Decode<'_, ClickHouse> for Date {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        EPOCH
            .checked_add(Duration::days(value.days()?.into()))
            .ok_or_else(|| "the date is out of range for `time::Date`".into())
    }
}

impl Type<ClickHouse> for Time {
    fn type_info() -> ClickHouseTypeInfo {
        time_type()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        is_time(ty)
    }
}

impl Encode<'_, ClickHouse> for Time {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        (*self - Time::MIDNIGHT).encode_by_ref(buf)
    }
}

impl Decode<'_, ClickHouse> for Time {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        let duration = <Duration as Decode<ClickHouse>>::decode(value)?;
        if duration.is_negative() || duration >= Duration::DAY {
            return Err("the value is not a time of day; use `time::Duration`".into());
        }
        Ok(Time::MIDNIGHT + duration)
    }
}

impl Type<ClickHouse> for Duration {
    fn type_info() -> ClickHouseTypeInfo {
        time_type()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        is_time(ty)
    }
}

impl Encode<'_, ClickHouse> for Duration {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        encode_time(self.whole_nanoseconds(), buf)
    }
}

impl Decode<'_, ClickHouse> for Duration {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        Ok(Duration::nanoseconds(value.time_nanos()?.try_into()?))
    }
}
