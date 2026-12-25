use uuid::fmt::{Hyphenated, Simple};
use uuid::Uuid;

use crate::decode::Decode;
use crate::encode::{Encode, IsNull};
use crate::error::BoxDynError;
use crate::protocol::value::Value;
use crate::type_info::TypeKind;
use crate::types::{ClickHouseHasArrayType, Type};
use crate::{ClickHouse, ClickHouseArgumentBuffer, ClickHouseTypeInfo, ClickHouseValueRef};

impl ClickHouseHasArrayType for Uuid {}

impl Type<ClickHouse> for Uuid {
    fn type_info() -> ClickHouseTypeInfo {
        TypeKind::Uuid.into()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        ty.matches(|kind| *kind == TypeKind::Uuid)
    }
}

impl Encode<'_, ClickHouse> for Uuid {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        buf.put(Value::Uuid(self.as_u128()))
    }
}

impl Decode<'_, ClickHouse> for Uuid {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        match value.kind() {
            // The format has two little-endian integers, and the first has the upper 64 bits.
            TypeKind::Uuid => Ok(Uuid::from_u128(
                u128::from_le_bytes(value.fixed()?).rotate_right(64),
            )),
            _ => Err(value
                .mismatch("`Uuid`; use `uuid::fmt::Hyphenated` or `uuid::fmt::Simple` for text")),
        }
    }
}

macro_rules! impl_text_format {
    ($($ty:ident: $method:ident),*) => {
        $(
            impl ClickHouseHasArrayType for $ty {}

            impl Type<ClickHouse> for $ty {
                fn type_info() -> ClickHouseTypeInfo {
                    <str as Type<ClickHouse>>::type_info()
                }

                fn compatible(ty: &ClickHouseTypeInfo) -> bool {
                    <str as Type<ClickHouse>>::compatible(ty)
                }
            }

            impl Encode<'_, ClickHouse> for $ty {
                fn encode_by_ref(
                    &self,
                    buf: &mut ClickHouseArgumentBuffer,
                ) -> Result<IsNull, BoxDynError> {
                    buf.put(Value::Bytes(self.to_string().into_bytes()))
                }
            }

            impl Decode<'_, ClickHouse> for $ty {
                fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
                    Ok(Uuid::parse_str(value.as_str()?)?.$method())
                }
            }
        )*
    };
}

impl_text_format!(Hyphenated: hyphenated, Simple: simple);
