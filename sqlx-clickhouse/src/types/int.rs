use std::any::type_name;
use std::cmp;

use crate::decode::Decode;
use crate::encode::{Encode, IsNull};
use crate::error::BoxDynError;
use crate::protocol::integer::format_le;
use crate::protocol::value::Value;
use crate::type_info::TypeKind;
use crate::types::Type;
use crate::{ClickHouse, ClickHouseArgumentBuffer, ClickHouseTypeInfo, ClickHouseValueRef};

macro_rules! impl_int {
    ($signed:literal, $variant:ident: $($ty:ty),*) => {
        $(
            impl Type<ClickHouse> for $ty {
                fn type_info() -> ClickHouseTypeInfo {
                    ClickHouseTypeInfo::int($signed, size_of::<$ty>())
                }

                fn compatible(ty: &ClickHouseTypeInfo) -> bool {
                    ty.matches(|kind| {
                        matches!(kind, TypeKind::Int { .. } | TypeKind::Enum { .. } | TypeKind::Bool)
                    })
                }
            }

            impl Encode<'_, ClickHouse> for $ty {
                fn encode_by_ref(
                    &self,
                    buf: &mut ClickHouseArgumentBuffer,
                ) -> Result<IsNull, BoxDynError> {
                    buf.put(Value::$variant {
                        value: (*self).into(),
                        bytes: size_of::<$ty>(),
                    })
                }
            }

            impl Decode<'_, ClickHouse> for $ty {
                fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
                    read_int(&value)
                }
            }
        )*
    };
}

impl_int!(true, Int: i8, i16, i32, i64, i128);
impl_int!(false, UInt: u8, u16, u32, u64, u128);

/// Read an integer of any width, with a range check.
fn read_int<T>(value: &ClickHouseValueRef<'_>) -> Result<T, BoxDynError>
where
    T: TryFrom<i128> + TryFrom<u128>,
{
    let signed = match value.kind() {
        TypeKind::Int { signed, .. } => *signed,
        TypeKind::Enum { .. } => true,
        TypeKind::Bool => false,
        _ => return Err(value.mismatch(&format!("`{}`", type_name::<T>()))),
    };
    let bytes = value.as_bytes()?;
    let result = if signed {
        read_i128(bytes).and_then(|value| T::try_from(value).ok())
    } else {
        let (low, high) = bytes.split_at(cmp::min(bytes.len(), 16));
        let mut wide = [0; 16];
        wide[..low.len()].copy_from_slice(low);
        high.iter()
            .all(|byte| *byte == 0)
            .then(|| T::try_from(u128::from_le_bytes(wide)).ok())
            .flatten()
    };
    result.ok_or_else(|| {
        format!(
            "the value {} is out of range for `{}`",
            format_le(bytes, signed),
            type_name::<T>()
        )
        .into()
    })
}

/// Read a signed little-endian integer. Returns `None` if the value does not fit.
pub(crate) fn read_i128(bytes: &[u8]) -> Option<i128> {
    let is_negative = bytes.last().is_some_and(|byte| byte & 0x80 != 0);
    let fill = if is_negative { 0xff } else { 0 };
    let (low, high) = bytes.split_at(cmp::min(bytes.len(), 16));
    let mut wide = [fill; 16];
    wide[..low.len()].copy_from_slice(low);
    let value = i128::from_le_bytes(wide);
    (high.iter().all(|byte| *byte == fill) && (value < 0) == is_negative).then_some(value)
}
