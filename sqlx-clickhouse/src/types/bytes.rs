use std::borrow::Cow;
use std::rc::Rc;
use std::sync::Arc;

use crate::decode::Decode;
use crate::encode::{Encode, IsNull};
use crate::error::BoxDynError;
use crate::protocol::reader::Reader;
use crate::protocol::value::Value;
use crate::type_info::TypeKind;
use crate::types::Type;
use crate::{ClickHouse, ClickHouseArgumentBuffer, ClickHouseTypeInfo, ClickHouseValueRef};

fn is_byte(ty: &ClickHouseTypeInfo) -> bool {
    matches!(
        ty.kind(),
        TypeKind::Int {
            signed: false,
            bytes: 1
        }
    )
}

impl Type<ClickHouse> for [u8] {
    fn type_info() -> ClickHouseTypeInfo {
        TypeKind::String.into()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        ty.matches(|kind| match kind {
            TypeKind::String | TypeKind::FixedString(_) | TypeKind::Json => true,
            TypeKind::Array(element) => is_byte(element),
            _ => false,
        })
    }
}

impl Encode<'_, ClickHouse> for &'_ [u8] {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        buf.put(Value::Bytes(self.to_vec()))
    }
}

impl<'r> Decode<'r, ClickHouse> for &'r [u8] {
    fn decode(value: ClickHouseValueRef<'r>) -> Result<Self, BoxDynError> {
        match value.kind() {
            TypeKind::String | TypeKind::FixedString(_) | TypeKind::Json => value.as_bytes(),
            TypeKind::Array(element) if is_byte(element) => {
                Ok(Reader::new(value.as_bytes()?).bytes()?)
            }
            _ => Err(value.mismatch("bytes")),
        }
    }
}

impl Type<ClickHouse> for Vec<u8> {
    fn type_info() -> ClickHouseTypeInfo {
        <[u8] as Type<ClickHouse>>::type_info()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        <[u8] as Type<ClickHouse>>::compatible(ty)
    }
}

impl Encode<'_, ClickHouse> for Vec<u8> {
    fn encode(self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        buf.put(Value::Bytes(self))
    }

    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        buf.put(Value::Bytes(self.clone()))
    }
}

impl Decode<'_, ClickHouse> for Vec<u8> {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        <&[u8] as Decode<ClickHouse>>::decode(value).map(ToOwned::to_owned)
    }
}

impl<const N: usize> Type<ClickHouse> for [u8; N] {
    fn type_info() -> ClickHouseTypeInfo {
        <[u8] as Type<ClickHouse>>::type_info()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        <[u8] as Type<ClickHouse>>::compatible(ty)
    }
}

impl<const N: usize> Encode<'_, ClickHouse> for [u8; N] {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        <&[u8] as Encode<ClickHouse>>::encode(self, buf)
    }
}

impl<const N: usize> Decode<'_, ClickHouse> for [u8; N] {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        let bytes = <&[u8] as Decode<ClickHouse>>::decode(value)?;
        Ok(bytes.try_into()?)
    }
}

forward_encode_impl!(Arc<[u8]>, &[u8], ClickHouse);
forward_encode_impl!(Rc<[u8]>, &[u8], ClickHouse);
forward_encode_impl!(Box<[u8]>, &[u8], ClickHouse);
forward_encode_impl!(Cow<'_, [u8]>, &[u8], ClickHouse);
