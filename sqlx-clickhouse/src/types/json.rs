use serde::{Deserialize, Serialize};

use crate::decode::Decode;
use crate::encode::{Encode, IsNull};
use crate::error::BoxDynError;
use crate::protocol::value::Value;
use crate::type_info::TypeKind;
use crate::types::{ClickHouseHasArrayType, Json, JsonValue, Type};
use crate::{ClickHouse, ClickHouseArgumentBuffer, ClickHouseTypeInfo, ClickHouseValueRef};

impl<T: ?Sized> ClickHouseHasArrayType for Json<T> {}
impl ClickHouseHasArrayType for JsonValue {}

/// The driver sends JSON as a `String`, because the `JSON` type of ClickHouse changes the text: it
/// sorts the keys and removes `null`. The server converts the text for a `JSON` column.
impl<T> Type<ClickHouse> for Json<T> {
    fn type_info() -> ClickHouseTypeInfo {
        TypeKind::String.into()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        ty.matches(|kind| {
            matches!(
                kind,
                TypeKind::Json | TypeKind::String | TypeKind::FixedString(_)
            )
        })
    }
}

impl<T: Serialize> Encode<'_, ClickHouse> for Json<T> {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        buf.put(Value::Bytes(self.encode_to_string()?.into_bytes()))
    }
}

impl<'r, T> Decode<'r, ClickHouse> for Json<T>
where
    T: 'r + Deserialize<'r>,
{
    fn decode(value: ClickHouseValueRef<'r>) -> Result<Self, BoxDynError> {
        Json::decode_from_string(value.as_str()?)
    }
}
