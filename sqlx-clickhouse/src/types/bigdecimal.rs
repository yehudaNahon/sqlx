use bigdecimal::num_bigint::{BigInt, Sign};
use bigdecimal::BigDecimal;

use crate::decode::Decode;
use crate::encode::{Encode, IsNull};
use crate::error::BoxDynError;
use crate::protocol::value::{DecimalText, Value};
use crate::type_info::TypeKind;
use crate::types::{ClickHouseHasArrayType, Type};
use crate::{ClickHouse, ClickHouseArgumentBuffer, ClickHouseTypeInfo, ClickHouseValueRef};

/// The precision of `Decimal512`, the widest decimal of ClickHouse.
const MAX_PRECISION: i64 = 153;

impl ClickHouseHasArrayType for BigDecimal {}

impl Type<ClickHouse> for BigDecimal {
    fn type_info() -> ClickHouseTypeInfo {
        TypeKind::Decimal {
            precision: 76,
            scale: 38,
        }
        .into()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        ty.matches(|kind| matches!(kind, TypeKind::Decimal { .. } | TypeKind::Int { .. }))
    }
}

impl Encode<'_, ClickHouse> for BigDecimal {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        let normalized = self.normalized();
        let (_, scale) = normalized.as_bigint_and_exponent();
        if !(-MAX_PRECISION..=MAX_PRECISION).contains(&scale) {
            return Err("the number is out of range for a ClickHouse `Decimal`".into());
        }
        let scale = u32::try_from(scale).unwrap_or(0);
        let (digits, _) = normalized
            .with_scale(scale.into())
            .into_bigint_and_exponent();
        buf.put(Value::Decimal(DecimalText {
            digits: digits.to_string(),
            scale,
        }))
    }
}

impl Decode<'_, ClickHouse> for BigDecimal {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        let bytes = value.as_bytes()?;
        match value.kind() {
            TypeKind::Decimal { scale, .. } => Ok(BigDecimal::new(
                BigInt::from_signed_bytes_le(bytes),
                (*scale).into(),
            )),
            TypeKind::Int { signed: true, .. } => Ok(BigInt::from_signed_bytes_le(bytes).into()),
            TypeKind::Int { signed: false, .. } => {
                Ok(BigInt::from_bytes_le(Sign::Plus, bytes).into())
            }
            _ => Err(value.mismatch("`BigDecimal`")),
        }
    }
}
