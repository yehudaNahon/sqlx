use std::borrow::Cow;
use std::rc::Rc;
use std::sync::Arc;

use sqlx_core::error::mismatched_types;
use sqlx_core::type_info::TypeInfo;
use sqlx_core::value::ValueRef;

use crate::arguments::ClickHouseArgumentBuffer;
use crate::decode::Decode;
use crate::encode::{Encode, IsNull};
use crate::error::BoxDynError;
use crate::protocol::value::Value;
use crate::type_info::TypeKind;
use crate::types::Type;
use crate::{ClickHouse, ClickHouseTypeInfo, ClickHouseValueRef};

/// Marks the types that can be the element type of an `Array`.
///
/// This trait enables the [`Type`], [`Encode`] and [`Decode`] implementations of `Vec<T>`, `&[T]`
/// and `[T; N]`. `u8` does not implement it, because `Vec<u8>` is for a `String`. For an
/// `Array(UInt8)`, decode a `Vec<u8>` or bind one to `{name:Array(UInt8)}`.
///
/// `#[derive(sqlx::Type)]` also implements this trait.
pub trait ClickHouseHasArrayType {}

macro_rules! impl_has_array_type {
    ($($ty:ty),* $(,)?) => {
        $(impl ClickHouseHasArrayType for $ty {})*
    };
}

impl_has_array_type!(
    bool,
    i8,
    i16,
    i32,
    i64,
    i128,
    u16,
    u32,
    u64,
    u128,
    f32,
    f64,
    str,
    String,
    std::num::NonZeroI8,
    std::num::NonZeroI16,
    std::num::NonZeroI32,
    std::num::NonZeroI64,
    std::num::NonZeroU8,
    std::num::NonZeroU16,
    std::num::NonZeroU32,
    std::num::NonZeroU64,
);

impl<T: ?Sized> ClickHouseHasArrayType for &'_ T {}
impl<T: ?Sized> ClickHouseHasArrayType for Arc<T> {}
impl<T: ?Sized> ClickHouseHasArrayType for Box<T> {}
impl<T: ?Sized> ClickHouseHasArrayType for Rc<T> {}
impl<T: ToOwned + ?Sized> ClickHouseHasArrayType for Cow<'_, T> {}
impl<T> ClickHouseHasArrayType for Option<T> {}
impl<T> ClickHouseHasArrayType for Vec<T> {}
impl<T> ClickHouseHasArrayType for [T] {}
impl<T, const N: usize> ClickHouseHasArrayType for [T; N] {}

/// Check the type of a nested value and decode it.
pub(crate) fn decode_nested<'r, T>(value: ClickHouseValueRef<'r>) -> Result<T, BoxDynError>
where
    T: Decode<'r, ClickHouse> + Type<ClickHouse>,
{
    if !value.is_null() {
        let ty = value.type_info();
        if !ty.is_null() && !T::compatible(&ty) {
            return Err(mismatched_types::<ClickHouse, T>(&ty));
        }
    }
    T::decode(value)
}

/// Returns `true` if `T` can decode the elements of type `ty`.
///
/// The type of a `Variant` or `Dynamic` element is not known before the element is decoded.
pub(crate) fn element_compatible<T: Type<ClickHouse>>(ty: &ClickHouseTypeInfo) -> bool {
    matches!(ty.kind(), TypeKind::Dynamic | TypeKind::Variant(_))
        || ty.is_null()
        || T::compatible(ty)
}

impl<T> Type<ClickHouse> for [T]
where
    T: ClickHouseHasArrayType + Type<ClickHouse>,
{
    fn type_info() -> ClickHouseTypeInfo {
        ClickHouseTypeInfo::array(T::type_info())
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        ty.matches(|kind| match kind {
            TypeKind::Array(element) => element_compatible::<T>(element),
            TypeKind::Map(key, value) => {
                T::compatible(&ClickHouseTypeInfo::tuple([key.clone(), value.clone()]))
            }
            _ => false,
        })
    }
}

impl<T> Type<ClickHouse> for Vec<T>
where
    T: ClickHouseHasArrayType + Type<ClickHouse>,
{
    fn type_info() -> ClickHouseTypeInfo {
        <[T] as Type<ClickHouse>>::type_info()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        <[T] as Type<ClickHouse>>::compatible(ty)
    }
}

impl<T, const N: usize> Type<ClickHouse> for [T; N]
where
    T: ClickHouseHasArrayType + Type<ClickHouse>,
{
    fn type_info() -> ClickHouseTypeInfo {
        <[T] as Type<ClickHouse>>::type_info()
    }

    fn compatible(ty: &ClickHouseTypeInfo) -> bool {
        <[T] as Type<ClickHouse>>::compatible(ty)
    }
}

impl<'q, T> Encode<'q, ClickHouse> for &'_ [T]
where
    T: ClickHouseHasArrayType + Encode<'q, ClickHouse>,
{
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        let mut items = Vec::with_capacity(self.len());
        for item in *self {
            items.push(ClickHouseArgumentBuffer::encode(item)?);
        }
        buf.put(Value::Array(items))
    }
}

impl<'q, T> Encode<'q, ClickHouse> for Vec<T>
where
    T: ClickHouseHasArrayType + Encode<'q, ClickHouse>,
{
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        self.as_slice().encode_by_ref(buf)
    }
}

impl<'q, T> Encode<'q, ClickHouse> for Box<[T]>
where
    T: ClickHouseHasArrayType + Encode<'q, ClickHouse>,
{
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        self.as_ref().encode_by_ref(buf)
    }
}

impl<'q, T, const N: usize> Encode<'q, ClickHouse> for [T; N]
where
    T: ClickHouseHasArrayType + Encode<'q, ClickHouse>,
{
    fn encode_by_ref(&self, buf: &mut ClickHouseArgumentBuffer) -> Result<IsNull, BoxDynError> {
        self.as_slice().encode_by_ref(buf)
    }
}

impl<'r, T> Decode<'r, ClickHouse> for Vec<T>
where
    T: ClickHouseHasArrayType + Decode<'r, ClickHouse> + Type<ClickHouse>,
{
    fn decode(value: ClickHouseValueRef<'r>) -> Result<Self, BoxDynError> {
        let elements = value.elements()?;
        let mut items = Vec::with_capacity(elements.size_hint().0);
        for element in elements {
            let [element] = element?;
            items.push(decode_nested(element)?);
        }
        Ok(items)
    }
}

impl<'r, T, const N: usize> Decode<'r, ClickHouse> for [T; N]
where
    T: ClickHouseHasArrayType + Decode<'r, ClickHouse> + Type<ClickHouse>,
{
    fn decode(value: ClickHouseValueRef<'r>) -> Result<Self, BoxDynError> {
        let vec: Vec<T> = Decode::<ClickHouse>::decode(value)?;
        vec.try_into()
            .map_err(|vec: Vec<T>| format!("expected {N} elements but got {}", vec.len()).into())
    }
}
