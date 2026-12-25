use crate::decode::Decode;
use crate::encode::{Encode, IsNull};
use crate::error::BoxDynError;
use crate::protocol::value::Value;
use crate::type_info::TypeKind;
use crate::types::Type;
use crate::{ClickHouse, ClickHouseArgumentBuffer, ClickHouseTypeInfo, ClickHouseValueRef};

impl Type<ClickHouse> for f32 {
    fn type_info() -> ClickHouseTypeInfo {
        TypeKind::Float { bytes: 4 }.into()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        ty.matches(|kind| matches!(kind, TypeKind::Float { bytes: 2 | 4 }))
    }
}

impl Encode<'_, ClickHouse> for f32 {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        buf.put(Value::Float32(*self))
    }
}

impl Decode<'_, ClickHouse> for f32 {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        match value.kind() {
            TypeKind::Float { bytes: 2 } => {
                // `BFloat16` is the upper half of a `Float32`.
                let [low, high] = value.fixed()?;
                Ok(f32::from_le_bytes([0, 0, low, high]))
            }
            TypeKind::Float { bytes: 4 } => Ok(f32::from_le_bytes(value.fixed()?)),
            _ => Err(value.mismatch("`f32`")),
        }
    }
}

impl Type<ClickHouse> for f64 {
    fn type_info() -> ClickHouseTypeInfo {
        TypeKind::Float { bytes: 8 }.into()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        ty.matches(|kind| matches!(kind, TypeKind::Float { .. }))
    }
}

impl Encode<'_, ClickHouse> for f64 {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        buf.put(Value::Float64(*self))
    }
}

impl Decode<'_, ClickHouse> for f64 {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        match value.kind() {
            TypeKind::Float { bytes: 8 } => Ok(f64::from_le_bytes(value.fixed()?)),
            TypeKind::Float { .. } => <f32 as Decode<ClickHouse>>::decode(value).map(f64::from),
            _ => Err(value.mismatch("`f64`")),
        }
    }
}
