use std::fmt::Display;
use std::str::FromStr;

use sqlx_core::types::Text;

use crate::decode::Decode;
use crate::encode::{Encode, IsNull};
use crate::error::BoxDynError;
use crate::protocol::value::Value;
use crate::types::{ClickHouseHasArrayType, Type};
use crate::{ClickHouse, ClickHouseArgumentBuffer, ClickHouseTypeInfo, ClickHouseValueRef};

impl<T> ClickHouseHasArrayType for Text<T> {}

impl<T> Type<ClickHouse> for Text<T> {
    fn type_info() -> ClickHouseTypeInfo {
        <str as Type<ClickHouse>>::type_info()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        <str as Type<ClickHouse>>::compatible(ty)
    }
}

impl<T: Display> Encode<'_, ClickHouse> for Text<T> {
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        buf.put(Value::Bytes(self.0.to_string().into_bytes()))
    }
}

impl<T> Decode<'_, ClickHouse> for Text<T>
where
    T: FromStr,
    BoxDynError: From<<T as FromStr>::Err>,
{
    fn decode(value: ClickHouseValueRef<'_>) -> Result<Self, BoxDynError> {
        Ok(Self(value.text()?.parse()?))
    }
}
