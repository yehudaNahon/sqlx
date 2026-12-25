use std::collections::{BTreeMap, HashMap};
use std::hash::{BuildHasher, Hash};

use crate::decode::Decode;
use crate::encode::{Encode, IsNull};
use crate::error::BoxDynError;
use crate::protocol::value::Value;
use crate::type_info::TypeKind;
use crate::types::array::{decode_nested, element_compatible};
use crate::types::{ClickHouseHasArrayType, Type};
use crate::{ClickHouse, ClickHouseArgumentBuffer, ClickHouseTypeInfo, ClickHouseValueRef};

fn type_info<K: Type<ClickHouse>, V: Type<ClickHouse>>() -> ClickHouseTypeInfo {
    TypeKind::Map(K::type_info(), V::type_info()).into()
}

fn compatible<K: Type<ClickHouse>, V: Type<ClickHouse>>(ty: &ClickHouseTypeInfo) -> bool {
    ty.matches(|kind| match kind {
        TypeKind::Map(key, value) => element_compatible::<K>(key) && element_compatible::<V>(value),
        _ => false,
    })
}

fn encode<'q, 'a, K, V>(
    entries: impl Iterator<Item = (&'a K, &'a V)>,
    buf: &mut ClickHouseArgumentBuffer,
) -> Result<IsNull, BoxDynError>
where
    K: Encode<'q, ClickHouse> + 'a,
    V: Encode<'q, ClickHouse> + 'a,
{
    let entries: Result<_, BoxDynError> = entries
        .map(|(key, value)| {
            Ok((
                ClickHouseArgumentBuffer::encode(key)?,
                ClickHouseArgumentBuffer::encode(value)?,
            ))
        })
        .collect();
    buf.put(Value::Map(entries?))
}

fn decode<'r, K, V, M>(value: &ClickHouseValueRef<'r>) -> Result<M, BoxDynError>
where
    K: Decode<'r, ClickHouse> + Type<ClickHouse>,
    V: Decode<'r, ClickHouse> + Type<ClickHouse>,
    M: FromIterator<(K, V)>,
{
    value
        .entries()?
        .map(|entry| {
            let [key, value] = entry?;
            Ok((decode_nested(key)?, decode_nested(value)?))
        })
        .collect()
}

impl<K, V, S> ClickHouseHasArrayType for HashMap<K, V, S> {}
impl<K, V> ClickHouseHasArrayType for BTreeMap<K, V> {}

impl<K, V, S> Type<ClickHouse> for HashMap<K, V, S>
where
    K: Type<ClickHouse>,
    V: Type<ClickHouse>,
{
    fn type_info() -> ClickHouseTypeInfo {
        type_info::<K, V>()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        compatible::<K, V>(ty)
    }
}

impl<'q, K, V, S> Encode<'q, ClickHouse> for HashMap<K, V, S>
where
    K: Encode<'q, ClickHouse>,
    V: Encode<'q, ClickHouse>,
{
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        encode(self.iter(), buf)
    }
}

impl<'r, K, V, S> Decode<'r, ClickHouse> for HashMap<K, V, S>
where
    K: Decode<'r, ClickHouse> + Type<ClickHouse> + Eq + Hash,
    V: Decode<'r, ClickHouse> + Type<ClickHouse>,
    S: BuildHasher + Default,
{
    fn decode(value: ClickHouseValueRef<'r>) -> Result<Self, BoxDynError> {
        decode(&value)
    }
}

impl<K, V> Type<ClickHouse> for BTreeMap<K, V>
where
    K: Type<ClickHouse>,
    V: Type<ClickHouse>,
{
    fn type_info() -> ClickHouseTypeInfo {
        type_info::<K, V>()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        compatible::<K, V>(ty)
    }
}

impl<'q, K, V> Encode<'q, ClickHouse> for BTreeMap<K, V>
where
    K: Encode<'q, ClickHouse>,
    V: Encode<'q, ClickHouse>,
{
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        encode(self.iter(), buf)
    }
}

impl<'r, K, V> Decode<'r, ClickHouse> for BTreeMap<K, V>
where
    K: Decode<'r, ClickHouse> + Type<ClickHouse> + Ord,
    V: Decode<'r, ClickHouse> + Type<ClickHouse>,
{
    fn decode(value: ClickHouseValueRef<'r>) -> Result<Self, BoxDynError> {
        decode(&value)
    }
}
