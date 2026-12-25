use crate::decode::Decode;
use crate::encode::{Encode, IsNull};
use crate::error::BoxDynError;
use crate::protocol::value::Value;
use crate::type_info::TypeKind;
use crate::types::array::{decode_nested, element_compatible};
use crate::types::{ClickHouseHasArrayType, Type};
use crate::{ClickHouse, ClickHouseArgumentBuffer, ClickHouseTypeInfo, ClickHouseValueRef};

/// Encodes the fields of a tuple, for `#[derive(sqlx::Encode)]`.
#[doc(hidden)]
#[derive(Default)]
pub struct ClickHouseTupleEncoder {
    items: Vec<(Option<&'static str>, Value)>,
}

impl ClickHouseTupleEncoder {
    #[doc(hidden)]
    pub fn encode<'q, T>(&mut self, value: T) -> Result<&mut Self, BoxDynError>
    where
        T: Encode<'q, ClickHouse>,
    {
        self.push(None, value)
    }

    #[doc(hidden)]
    pub fn encode_field<'q, T>(
        &mut self,
        name: &'static str,
        value: T,
    ) -> Result<&mut Self, BoxDynError>
    where
        T: Encode<'q, ClickHouse>,
    {
        self.push(Some(name), value)
    }

    fn push<'q, T>(
        &mut self,
        name: Option<&'static str>,
        value: T,
    ) -> Result<&mut Self, BoxDynError>
    where
        T: Encode<'q, ClickHouse>,
    {
        self.items
            .push((name, ClickHouseArgumentBuffer::encode(value)?));
        Ok(self)
    }

    #[doc(hidden)]
    pub fn finish(self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        buf.put(Value::Tuple(self.items))
    }
}

/// Decodes the fields of a tuple, for `#[derive(sqlx::Decode)]`.
#[doc(hidden)]
pub struct ClickHouseTupleDecoder<'r> {
    fields: Vec<ClickHouseValueRef<'r>>,
    names: Vec<Option<String>>,
    index: usize,
}

impl<'r> ClickHouseTupleDecoder<'r> {
    #[doc(hidden)]
    pub fn new(value: ClickHouseValueRef<'r>) -> Result<Self, BoxDynError> {
        let names = match value.kind() {
            TypeKind::Tuple(fields) => fields.iter().map(|(name, _)| name.clone()).collect(),
            _ => Vec::new(),
        };
        Ok(Self {
            fields: value.fields()?,
            names,
            index: 0,
        })
    }

    /// Decode the field `name`, or the next field if the tuple does not have names.
    #[doc(hidden)]
    pub fn try_decode<T>(&mut self, name: &str) -> Result<T, BoxDynError>
    where
        T: Decode<'r, ClickHouse> + Type<ClickHouse>,
    {
        let index = if self.names.iter().all(Option::is_some) {
            self.names.iter().position(|n| n.as_deref() == Some(name))
        } else {
            Some(self.index)
        };
        self.index += 1;

        let field = index
            .and_then(|index| self.fields.get(index))
            .ok_or_else(|| format!("the tuple does not have the field `{name}`"))?;
        decode_nested(field.clone())
            .map_err(|e| format!("error occurred while decoding the field `{name}`: {e}").into())
    }
}

macro_rules! impl_tuple {
    ($len:literal: $($ty:ident $index:tt),+) => {
        impl<$($ty),+> ClickHouseHasArrayType for ($($ty,)+) {}

        impl<$($ty: Type<ClickHouse>),+> Type<ClickHouse> for ($($ty,)+) {
            fn type_info() -> ClickHouseTypeInfo {
                TypeKind::Tuple(vec![$((None, $ty::type_info())),+]).into()
            }

            fn compatible(ty: &ClickHouseTypeInfo) -> bool {
                ty.matches(|kind| match kind {
                    TypeKind::Tuple(fields) => {
                        fields.len() == $len $(&& element_compatible::<$ty>(&fields[$index].1))+
                    }
                    _ => false,
                })
            }
        }

        impl<'q, $($ty: Encode<'q, ClickHouse>),+> Encode<'q, ClickHouse> for ($($ty,)+) {
            fn encode_by_ref(
                &self,
                buf: &mut ClickHouseArgumentBuffer,
            ) -> Result<IsNull, BoxDynError> {
                let mut encoder = ClickHouseTupleEncoder::default();
                $(encoder.encode(&self.$index)?;)+
                encoder.finish(buf)
            }
        }

        impl<'r, $($ty),+> Decode<'r, ClickHouse> for ($($ty,)+)
        where
            $($ty: Decode<'r, ClickHouse> + Type<ClickHouse>,)+
        {
            fn decode(value: ClickHouseValueRef<'r>) -> Result<Self, BoxDynError> {
                let fields = value.fields()?;
                if fields.len() != $len {
                    return Err(value.mismatch(concat!("a tuple with length ", $len)));
                }
                Ok(($(decode_nested::<$ty>(fields[$index].clone())?,)+))
            }
        }
    };
}

impl_tuple!(1: A 0);
impl_tuple!(2: A 0, B 1);
impl_tuple!(3: A 0, B 1, C 2);
impl_tuple!(4: A 0, B 1, C 2, D 3);
impl_tuple!(5: A 0, B 1, C 2, D 3, E 4);
impl_tuple!(6: A 0, B 1, C 2, D 3, E 4, F 5);
impl_tuple!(7: A 0, B 1, C 2, D 3, E 4, F 5, G 6);
impl_tuple!(8: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7);
impl_tuple!(9: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8);
impl_tuple!(10: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9);
impl_tuple!(11: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10);
impl_tuple!(12: A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7, I 8, J 9, K 10, L 11);
