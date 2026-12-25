use std::borrow::Cow;
use std::rc::Rc;
use std::sync::Arc;

use crate::decode::Decode;
use crate::encode::{Encode, IsNull};
use crate::error::BoxDynError;
use crate::protocol::value::Value;
use crate::type_info::TypeKind;
use crate::types::Type;
use crate::{ClickHouse, ClickHouseArgumentBuffer, ClickHouseTypeInfo, ClickHouseValueRef};

impl Type<ClickHouse> for str {
    fn type_info() -> ClickHouseTypeInfo {
        TypeKind::String.into()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        ty.matches(|kind| {
            matches!(
                kind,
                TypeKind::String
                    | TypeKind::FixedString(_)
                    | TypeKind::Enum { .. }
                    | TypeKind::Json
            )
        })
    }
}

impl Encode<'_, ClickHouse> for &'_ str {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        buf.put(Value::Bytes(self.as_bytes().to_vec()))
    }
}

impl<'r> Decode<'r, ClickHouse> for &'r str {
    fn decode(value: ClickHouseValueRef<'r>) -> Result<Self, BoxDynError> {
        value.as_str()
    }
}

impl Type<ClickHouse> for String {
    fn type_info() -> ClickHouseTypeInfo {
        <str as Type<ClickHouse>>::type_info()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        <str as Type<ClickHouse>>::compatible(ty)
    }
}

impl Encode<'_, ClickHouse> for String {
    fn encode(self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        buf.put(Value::Bytes(self.into_bytes()))
    }

    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        buf.put(Value::Bytes(self.as_bytes().to_vec()))
    }
}

impl Decode<'_, ClickHouse> for String {
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        value.text().map(Cow::into_owned)
    }
}

forward_encode_impl!(Arc<str>, &str, ClickHouse);
forward_encode_impl!(Rc<str>, &str, ClickHouse);
forward_encode_impl!(Cow<'_, str>, &str, ClickHouse);
forward_encode_impl!(Box<str>, &str, ClickHouse);
