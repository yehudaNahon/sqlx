use std::borrow::Cow;
use std::cmp;
use std::str::from_utf8;

use bytes::Bytes;

use crate::error::{BoxDynError, UnexpectedNullError};
use crate::protocol::reader::{project, Reader};
use crate::protocol::value::{nanos_per_tick, NANOS_PER_SECOND};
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

    /// Get the number of days since the Unix epoch.
    pub(crate) fn days(&self) -> Result<i32, BoxDynError> {
        match self.kind() {
            TypeKind::Date => Ok(u16::from_le_bytes(self.fixed()?).into()),
            TypeKind::Date32 => Ok(i32::from_le_bytes(self.fixed()?)),
            _ => Err(self.mismatch("a date")),
        }
    }

    /// Get the number of nanoseconds since the Unix epoch.
    pub(crate) fn timestamp_nanos(&self) -> Result<i128, BoxDynError> {
        match self.kind() {
            TypeKind::DateTime { .. } => {
                Ok(i128::from(u32::from_le_bytes(self.fixed()?)) * NANOS_PER_SECOND)
            }
            TypeKind::DateTime64 { precision, .. } => {
                Ok(i128::from(i64::from_le_bytes(self.fixed()?)) * nanos_per_tick(*precision))
            }
            _ => Err(self.mismatch("a timestamp")),
        }
    }

    /// Get the number of nanoseconds of a duration.
    pub(crate) fn time_nanos(&self) -> Result<i128, BoxDynError> {
        match self.kind() {
            TypeKind::Time => Ok(i128::from(i32::from_le_bytes(self.fixed()?)) * NANOS_PER_SECOND),
            TypeKind::Time64 { precision } => {
                Ok(i128::from(i64::from_le_bytes(self.fixed()?)) * nanos_per_tick(*precision))
            }
            _ => Err(self.mismatch("a time")),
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
        let element = match self.kind() {
            TypeKind::Map(key, value) => Some(Cow::Owned(ClickHouseTypeInfo::tuple([
                key.clone(),
                value.clone(),
            ]))),
            _ => project(&self.type_info, |ty| match ty.kind() {
                TypeKind::Array(element) => Some(element),
                _ => None,
            }),
        };
        let element = element.ok_or_else(|| self.mismatch("an array"))?;
        Elements::new(self.as_bytes()?, [element])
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
        let part = |index: usize| {
            project(&self.type_info, |ty| parts(ty).map(|parts| parts[index]))
                .ok_or_else(|| self.mismatch("a map"))
        };
        Elements::new(self.as_bytes()?, [part(0)?, part(1)?])
    }

    /// Get the fields of a tuple.
    pub(crate) fn fields(&self) -> Result<Vec<ClickHouseValueRef<'r>>, BoxDynError> {
        let TypeKind::Tuple(fields) = self.kind() else {
            return Err(self.mismatch("a tuple"));
        };
        let mut reader = Reader::new(self.as_bytes()?);
        (0..fields.len())
            .filter_map(|index| {
                project(&self.type_info, |ty| match ty.kind() {
                    TypeKind::Tuple(fields) => Some(&fields[index].1),
                    _ => None,
                })
            })
            .map(|ty| Ok(reader.value(ty)?))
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

    /// The size of the data limits the lower bound, so that a malformed length does not cause a large
    /// allocation.
    fn size_hint(&self) -> (usize, Option<usize>) {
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
