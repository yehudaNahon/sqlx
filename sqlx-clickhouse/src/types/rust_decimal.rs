use rust_decimal::Decimal;

use crate::decode::Decode;
use crate::encode::{Encode, IsNull};
use crate::error::BoxDynError;
use crate::protocol::value::{DecimalText, Value};
use crate::type_info::TypeKind;
use crate::types::int::read_i128;
use crate::types::{ClickHouseHasArrayType, Type};
use crate::{ClickHouse, ClickHouseArgumentBuffer, ClickHouseTypeInfo, ClickHouseValueRef};

impl ClickHouseHasArrayType for Decimal {}

impl Type<ClickHouse> for Decimal {
    fn type_info() -> ClickHouseTypeInfo {
        TypeKind::Decimal {
            precision: 38,
            scale: 19,
        }
        .into()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        ty.matches(|kind| matches!(kind, TypeKind::Decimal { .. } | TypeKind::Int { .. }))
    }
}

impl Encode<'_, ClickHouse> for Decimal {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        buf.put(Value::Decimal(DecimalText {
            digits: self.mantissa().to_string(),
            scale: self.scale(),
        }))
    }
}

impl Decode<'_, ClickHouse> for Decimal {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        let TypeKind::Decimal { scale, .. } = value.kind() else {
            let integer = <i128 as Decode<ClickHouse>>::decode(value)?;
            return Ok(Decimal::try_from_i128_with_scale(integer, 0)?);
        };

        let mut mantissa = read_i128(value.as_bytes()?)
            .ok_or("the number has too many digits for `rust_decimal::Decimal`")?;
        let mut scale = *scale;
        while scale > 0 && mantissa % 10 == 0 {
            mantissa /= 10;
            scale -= 1;
        }
        Ok(Decimal::try_from_i128_with_scale(mantissa, scale)?)
    }
}
