use crate::decode::Decode;
use crate::encode::{Encode, IsNull};
use crate::error::BoxDynError;
use crate::protocol::value::Value;
use crate::type_info::TypeKind;
use crate::types::Type;
use crate::{ClickHouse, ClickHouseArgumentBuffer, ClickHouseTypeInfo, ClickHouseValueRef};

impl Type<ClickHouse> for bool {
    fn type_info() -> ClickHouseTypeInfo {
        TypeKind::Bool.into()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        ty.matches(|kind| matches!(kind, TypeKind::Bool | TypeKind::Int { .. }))
    }
}

impl Encode<'_, ClickHouse> for bool {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        buf.put(Value::Bool(*self))
    }
}

impl Decode<'_, ClickHouse> for bool {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        match value.kind() {
            TypeKind::Bool | TypeKind::Int { .. } => {
                Ok(value.as_bytes()?.iter().any(|byte| *byte != 0))
            }
            _ => Err(value.mismatch("`bool`")),
        }
    }
}
