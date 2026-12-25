use crate::decode::Decode;
use crate::encode::{Encode, IsNull};
use crate::error::BoxDynError;
use crate::protocol::value::Value;
use crate::type_info::TypeKind;
use crate::types::{ClickHouseHasArrayType, Type};
use crate::{ClickHouse, ClickHouseArgumentBuffer, ClickHouseTypeInfo, ClickHouseValueRef};

/// The unit of a [`ClickHouseInterval`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[allow(missing_docs)]
pub enum ClickHouseIntervalUnit {
    Nanosecond,
    Microsecond,
    Millisecond,
    Second,
    Minute,
    Hour,
    Day,
    Week,
    Month,
    Quarter,
    Year,
}

impl ClickHouseIntervalUnit {
    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "Nanosecond" => Self::Nanosecond,
            "Microsecond" => Self::Microsecond,
            "Millisecond" => Self::Millisecond,
            "Second" => Self::Second,
            "Minute" => Self::Minute,
            "Hour" => Self::Hour,
            "Day" => Self::Day,
            "Week" => Self::Week,
            "Month" => Self::Month,
            "Quarter" => Self::Quarter,
            "Year" => Self::Year,
            _ => return None,
        })
    }
}

/// A value of an [`Interval`] type, such as `IntervalDay`.
///
/// [`Interval`]: https://clickhouse.com/docs/sql-reference/data-types/special-data-types/interval
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClickHouseInterval {
    /// The number of units, which can be negative.
    pub value: i64,
    /// The unit of `value`.
    pub unit: ClickHouseIntervalUnit,
}

impl ClickHouseHasArrayType for ClickHouseInterval {}

impl Type<ClickHouse> for ClickHouseInterval {
    fn type_info() -> ClickHouseTypeInfo {
        TypeKind::Interval(ClickHouseIntervalUnit::Second).into()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        ty.matches(|kind| matches!(kind, TypeKind::Interval(_)))
    }
}

impl Encode<'_, ClickHouse> for ClickHouseInterval {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        buf.put(Value::Interval(self.value, self.unit))
    }
}

impl Decode<'_, ClickHouse> for ClickHouseInterval {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        match value.kind() {
            TypeKind::Interval(unit) => Ok(Self {
                value: i64::from_le_bytes(value.fixed()?),
                unit: *unit,
            }),
            _ => Err(value.mismatch("`ClickHouseInterval`")),
        }
    }
}
