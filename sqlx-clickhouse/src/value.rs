use std::borrow::Cow;
use std::cmp;
use std::str::from_utf8;

use bytes::Bytes;

use crate::error::{BoxDynError, UnexpectedNullError};
use crate::protocol::reader::{project, Reader};
use crate::type_info::TypeKind;
use crate::{ClickHouse, ClickHouseTypeInfo};

pub(crate) use sqlx_core::value::*;

/// Implementation of [`Value`] for ClickHouse.
#[derive(Clone)]
pub struct ClickHouseValue {
    data: Option<Bytes>,
    type_info: ClickHouseTypeInfo,
}

/// Implementation of [`ValueRef`] for ClickHouse.
///
/// The type of a value from a `Nullable`, `Variant` or `Dynamic` column is the type of the value
/// itself. For example, a value of a `Nullable(UInt8)` column has the type `UInt8`.
#[derive(Clone)]
pub struct ClickHouseValueRef<'r> {
    data: Option<&'r [u8]>,
    row: Option<&'r Bytes>,
    type_info: Cow<'r, ClickHouseTypeInfo>,
}

impl<'r> ClickHouseValueRef<'r> {
    pub(crate) fn new(data: &'r [u8], type_info: Cow<'r, ClickHouseTypeInfo>) -> Self {
        Self {
            data: Some(data),
            row: None,
            type_info,
        }
    }

    pub(crate) fn null(type_info: Cow<'r, ClickHouseTypeInfo>) -> Self {
        Self {
            data: None,
            row: None,
            type_info,
        }
    }

    pub(crate) fn with_row(mut self, row: &'r Bytes) -> Self {
        self.row = Some(row);
        self
    }

    pub(crate) fn kind(&self) -> &TypeKind {
        self.type_info.kind()
    }

    /// Get the value in the [`RowBinary`] format, or the content of a `String` or `JSON` value.
    ///
    /// [`RowBinary`]: https://clickhouse.com/docs/interfaces/formats/RowBinary
    pub fn as_bytes(&self) -> Result<&'r [u8], BoxDynError> {
        self.data.ok_or_else(|| UnexpectedNullError.into())
    }

    /// Get the content of a `String`, `FixedString` or `JSON` value, or the name of an enum value.
    pub fn as_str(&self) -> Result<&'r str, BoxDynError> {
        match self.text()? {
            Cow::Borrowed(text) => Ok(text),
            Cow::Owned(_) => Err(self.mismatch("a borrowed string; use `String`")),
        }
    }

    pub(crate) fn text(&self) -> Result<Cow<'r, str>, BoxDynError> {
        match self.kind() {
            TypeKind::String | TypeKind::FixedString(_) | TypeKind::Json => {
                Ok(from_utf8(self.as_bytes()?)?.into())
            }
            TypeKind::Enum { .. } => {
                let number = self.enum_number()?;
                let name = match &self.type_info {
                    Cow::Borrowed(ty) => enum_name(ty, number).map(Cow::Borrowed),
                    Cow::Owned(ty) => enum_name(ty, number).map(|name| name.to_owned().into()),
                };
                name.ok_or_else(|| {
                    format!("`{}` does not have the value {number}", self.type_info).into()
                })
            }
            _ => Err(self.mismatch("a string")),
        }
    }

    pub(crate) fn enum_number(&self) -> Result<i16, BoxDynError> {
        match (self.kind(), self.as_bytes()?) {
            (TypeKind::Enum { .. }, [value]) => Ok(i8::from_le_bytes([*value]).into()),
            (TypeKind::Enum { .. }, [a, b]) => Ok(i16::from_le_bytes([*a, *b])),
            _ => Err(self.mismatch("an enum")),
        }
    }

    pub(crate) fn fixed<const N: usize>(&self) -> Result<[u8; N], BoxDynError> {
        let bytes = self.as_bytes()?;
        bytes
            .try_into()
            .map_err(|_| format!("expected a value of {N} bytes but got {}", bytes.len()).into())
    }

    pub(crate) fn mismatch(&self, expected: &str) -> BoxDynError {
        format!("cannot decode `{}` as {expected}", self.type_info).into()
    }

    /// Get the elements of an array. A map has the format of an array of tuples.
    pub(crate) fn elements(&self) -> Result<Elements<'r, 1>, BoxDynError> {
        let ty = match self.kind() {
            TypeKind::Array(_) => project(self.type_info.clone(), |ty| match ty.kind() {
                TypeKind::Array(element) => element,
                _ => ty,
            }),
            TypeKind::Map(key, value) => {
                Cow::Owned(TypeKind::Tuple(vec![(None, key.clone()), (None, value.clone())]).into())
            }
            _ => return Err(self.mismatch("an array")),
        };
        Elements::new(self.as_bytes()?, [ty])
    }

    /// Get the entries of a map, or of an array of tuples with two fields.
    pub(crate) fn entries(&self) -> Result<Elements<'r, 2>, BoxDynError> {
        fn parts(ty: &ClickHouseTypeInfo) -> Option<[&ClickHouseTypeInfo; 2]> {
            match ty.kind() {
                TypeKind::Map(key, value) => Some([key, value]),
                TypeKind::Array(element) => match element.kind() {
                    TypeKind::Tuple(fields) => match &fields[..] {
                        [(_, key), (_, value)] => Some([key, value]),
                        _ => None,
                    },
                    _ => None,
                },
                _ => None,
            }
        }
        if parts(&self.type_info).is_none() {
            return Err(self.mismatch("a map"));
        }
        let part = |index: usize| {
            project(self.type_info.clone(), |ty| {
                parts(ty).map_or(ty, |parts| parts[index])
            })
        };
        Elements::new(self.as_bytes()?, [part(0), part(1)])
    }

    /// Get the fields of a tuple.
    pub(crate) fn fields(&self) -> Result<Vec<ClickHouseValueRef<'r>>, BoxDynError> {
        let TypeKind::Tuple(fields) = self.kind() else {
            return Err(self.mismatch("a tuple"));
        };
        let mut reader = Reader::new(self.as_bytes()?);
        (0..fields.len())
            .map(|index| {
                let ty = project(self.type_info.clone(), |ty| match ty.kind() {
                    TypeKind::Tuple(fields) => &fields[index].1,
                    _ => ty,
                });
                Ok(reader.value(ty)?)
            })
            .collect()
    }
}

fn enum_name(ty: &ClickHouseTypeInfo, number: i16) -> Option<&str> {
    match ty.kind() {
        TypeKind::Enum { variants, .. } => variants
            .iter()
            .find(|(_, value)| *value == number)
            .map(|(name, _)| name.as_str()),
        _ => None,
    }
}

/// The elements of a value that repeats `N` types.
pub(crate) struct Elements<'r, const N: usize> {
    reader: Reader<'r>,
    types: [Cow<'r, ClickHouseTypeInfo>; N],
    len: usize,
}

impl<'r, const N: usize> Elements<'r, N> {
    fn new(data: &'r [u8], types: [Cow<'r, ClickHouseTypeInfo>; N]) -> Result<Self, BoxDynError> {
        let mut reader = Reader::new(data);
        let len = reader.varint()?;
        Ok(Self { reader, types, len })
    }
}

impl<'r, const N: usize> Iterator for Elements<'r, N> {
    type Item = Result<[ClickHouseValueRef<'r>; N], BoxDynError>;

    fn next(&mut self) -> Option<Self::Item> {
        self.len = self.len.checked_sub(1)?;
        let mut values = self.types.clone().map(ClickHouseValueRef::null);
        for (value, ty) in values.iter_mut().zip(&self.types) {
            match self.reader.value(ty.clone()) {
                Ok(read) => *value = read,
                Err(error) => {
                    self.len = 0;
                    return Some(Err(error.into()));
                }
            }
        }
        Some(Ok(values))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        // A malformed length must not cause a large allocation.
        (cmp::min(self.len, self.reader.remaining()), Some(self.len))
    }
}

impl Value for ClickHouseValue {
    type Database = ClickHouse;

    fn as_ref(&self) -> ClickHouseValueRef<'_> {
        ClickHouseValueRef {
            data: self.data.as_deref(),
            row: self.data.as_ref(),
            type_info: Cow::Borrowed(&self.type_info),
        }
    }

    fn type_info(&self) -> Cow<'_, ClickHouseTypeInfo> {
        Cow::Borrowed(&self.type_info)
    }

    fn is_null(&self) -> bool {
        self.data.is_none()
    }
}

impl<'r> ValueRef<'r> for ClickHouseValueRef<'r> {
    type Database = ClickHouse;

    fn to_owned(&self) -> ClickHouseValue {
        ClickHouseValue {
            data: self.data.map(|data| match self.row {
                Some(row) => row.slice_ref(data),
                None => Bytes::copy_from_slice(data),
            }),
            type_info: self.type_info.clone().into_owned(),
        }
    }

    fn type_info(&self) -> Cow<'_, ClickHouseTypeInfo> {
        Cow::Borrowed(&self.type_info)
    }

    fn is_null(&self) -> bool {
        self.data.is_none()
    }
}
