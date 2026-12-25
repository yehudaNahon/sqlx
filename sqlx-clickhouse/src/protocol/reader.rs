use std::borrow::Cow;

use crate::protocol::binary_type;
use crate::protocol::type_parser::MAX_TYPE_DEPTH;
use crate::type_info::{ClickHouseTypeInfo, TypeKind};
use crate::value::ClickHouseValueRef;

/// `Incomplete` has the minimum number of bytes that are missing at the end of the buffer.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ReadError {
    #[error("unexpected end of data; at least {0} more bytes are necessary")]
    Incomplete(usize),

    #[error("{0}")]
    Invalid(String),
}

pub(crate) type ReadResult<T> = Result<T, ReadError>;

pub(crate) const JSON_ERROR: &str = "the server sends `JSON` values in a format without \
    documentation, because it is too old or the user cannot change settings; use `toString()` or \
    `toJSONString()` in the query";

/// The largest number of elements that have no data, such as `Tuple()`. The size of the data limits
/// the number of the other elements.
const MAX_EMPTY_ELEMENTS: usize = 1 << 20;

/// Reads values in the `RowBinary` format.
pub(crate) struct Reader<'r> {
    buf: &'r [u8],
    depth: usize,
    pub(crate) json_is_text: bool,
}

impl<'r> Reader<'r> {
    pub(crate) fn new(buf: &'r [u8]) -> Self {
        Self {
            buf,
            depth: 0,
            json_is_text: true,
        }
    }

    pub(crate) fn remaining(&self) -> usize {
        self.buf.len()
    }

    pub(crate) fn take(&mut self, len: usize) -> ReadResult<&'r [u8]> {
        let (head, tail) = self
            .buf
            .split_at_checked(len)
            .ok_or_else(|| ReadError::Incomplete(len - self.buf.len()))?;
        self.buf = tail;
        Ok(head)
    }

    pub(crate) fn array<const N: usize>(&mut self) -> ReadResult<[u8; N]> {
        let (head, tail) = self
            .buf
            .split_first_chunk()
            .ok_or_else(|| ReadError::Incomplete(N - self.buf.len()))?;
        self.buf = tail;
        Ok(*head)
    }

    pub(crate) fn byte(&mut self) -> ReadResult<u8> {
        self.array::<1>().map(|[byte]| byte)
    }

    pub(crate) fn varint(&mut self) -> ReadResult<usize> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = self.byte()?;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return usize::try_from(value)
                    .map_err(|_| ReadError::Invalid(format!("length {value} is too large")));
            }
        }
        Err(ReadError::Invalid(
            "malformed variable-length integer".into(),
        ))
    }

    pub(crate) fn bytes(&mut self) -> ReadResult<&'r [u8]> {
        let len = self.varint()?;
        self.take(len)
    }

    pub(crate) fn string(&mut self) -> ReadResult<String> {
        String::from_utf8(self.bytes()?.to_vec()).map_err(|e| ReadError::Invalid(e.to_string()))
    }

    fn skip_many(&mut self, types: &[&ClickHouseTypeInfo], count: usize) -> ReadResult<()> {
        let fixed = types
            .iter()
            .try_fold(0usize, |sum, ty| sum.checked_add(ty.fixed_size()?));

        if let Some(size) = fixed {
            let len = size
                .checked_mul(count)
                .filter(|_| size > 0 || count <= MAX_EMPTY_ELEMENTS)
                .ok_or_else(|| ReadError::Invalid(format!("length {count} is too large")))?;
            return self.take(len).map(|_| ());
        }

        for _ in 0..count {
            for ty in types {
                self.skip(ty)?;
            }
        }
        Ok(())
    }

    /// Move past one value of type `ty`.
    pub(crate) fn skip(&mut self, ty: &ClickHouseTypeInfo) -> ReadResult<()> {
        if let Some(size) = ty.fixed_size() {
            return self.take(size).map(|_| ());
        }

        self.depth += 1;
        if self.depth > MAX_TYPE_DEPTH {
            return Err(ReadError::Invalid("the value is nested too deeply".into()));
        }

        match ty.kind() {
            TypeKind::Json if !self.json_is_text => {
                return Err(ReadError::Invalid(JSON_ERROR.into()));
            }
            TypeKind::String | TypeKind::Json => {
                self.bytes()?;
            }
            TypeKind::Nullable(inner) => {
                if self.byte()? == 0 {
                    self.skip(inner)?;
                }
            }
            TypeKind::Array(element) => {
                let count = self.varint()?;
                self.skip_many(&[element], count)?;
            }
            TypeKind::Map(key, value) => {
                let count = self.varint()?;
                self.skip_many(&[key, value], count)?;
            }
            TypeKind::Tuple(fields) => {
                for (_, ty) in fields {
                    self.skip(ty)?;
                }
            }
            TypeKind::Variant(types) => {
                if let Some(ty) = self.variant(types)? {
                    self.skip(ty)?;
                }
            }
            TypeKind::Dynamic => {
                let ty = binary_type::read(self)?;
                self.skip(&ty)?;
            }
            _ => {
                return Err(ReadError::Invalid(format!(
                    "values of type `{ty}` do not have a documented binary format; \
                     convert the value in the query, for example with `finalizeAggregation()` \
                     or `toString()`"
                )))
            }
        }

        self.depth -= 1;
        Ok(())
    }

    fn variant<'t>(
        &mut self,
        types: &'t [ClickHouseTypeInfo],
    ) -> ReadResult<Option<&'t ClickHouseTypeInfo>> {
        match self.byte()? {
            u8::MAX => Ok(None),
            index => types
                .get(usize::from(index))
                .map(Some)
                .ok_or_else(|| ReadError::Invalid(format!("unknown variant type {index}"))),
        }
    }

    /// Read one value of type `ty`.
    pub(crate) fn value(
        &mut self,
        ty: Cow<'r, ClickHouseTypeInfo>,
    ) -> ReadResult<ClickHouseValueRef<'r>> {
        let start = self.buf;
        self.skip(&ty)?;
        let end = start.len() - self.buf.len();
        Reader::new(&start[..end]).resolve(ty)
    }

    /// Read a value of type `ty` that uses the full buffer.
    ///
    /// The type of the result is the actual type of the value: never `Nullable`, and `Variant` or
    /// `Dynamic` only for `NULL`.
    pub(crate) fn resolve(
        mut self,
        ty: Cow<'r, ClickHouseTypeInfo>,
    ) -> ReadResult<ClickHouseValueRef<'r>> {
        let inner = project(&ty, |ty| match ty.kind() {
            TypeKind::Nullable(inner) => Some(inner),
            _ => None,
        });
        if let Some(inner) = inner {
            return match self.byte()? {
                0 => self.resolve(inner),
                _ => Ok(ClickHouseValueRef::null(inner)),
            };
        }

        let resolved = match ty.kind() {
            TypeKind::Variant(types) => match self.variant(types)? {
                None => return Ok(ClickHouseValueRef::null(ty)),
                Some(variant) => Cow::Owned(variant.clone()),
            },
            TypeKind::Dynamic => {
                let actual = binary_type::read(&mut self)?;
                if matches!(actual.kind(), TypeKind::Nothing) {
                    return Ok(ClickHouseValueRef::null(ty));
                }
                Cow::Owned(actual)
            }
            TypeKind::String | TypeKind::Json => {
                return Ok(ClickHouseValueRef::new(self.bytes()?, ty));
            }
            _ => return Ok(ClickHouseValueRef::new(self.buf, ty)),
        };
        self.resolve(resolved)
    }
}

/// Get a type that is a part of `ty`, without a clone if `ty` is borrowed.
pub(crate) fn project<'r>(
    ty: &Cow<'r, ClickHouseTypeInfo>,
    part: impl for<'t> FnOnce(&'t ClickHouseTypeInfo) -> Option<&'t ClickHouseTypeInfo>,
) -> Option<Cow<'r, ClickHouseTypeInfo>> {
    match ty {
        Cow::Borrowed(ty) => part(ty).map(Cow::Borrowed),
        Cow::Owned(ty) => part(ty).cloned().map(Cow::Owned),
    }
}

pub(crate) fn write_varint(out: &mut Vec<u8>, value: usize) {
    let mut value = value as u64;
    while value >= 0x80 {
        out.push(value.to_le_bytes()[0] | 0x80);
        value >>= 7;
    }
    out.push(value.to_le_bytes()[0]);
}

pub(crate) fn write_bytes(out: &mut Vec<u8>, value: &[u8]) {
    write_varint(out, value.len());
    out.extend_from_slice(value);
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx_core::value::ValueRef;

    fn ty(name: &str) -> ClickHouseTypeInfo {
        name.parse().unwrap()
    }

    #[test]
    fn round_trips_varints() {
        for value in [0, 1, 127, 128, 300, 16_384, usize::MAX] {
            let mut out = Vec::new();
            write_varint(&mut out, value);
            let mut reader = Reader::new(&out);
            assert_eq!(reader.varint().unwrap(), value);
            assert_eq!(reader.remaining(), 0);
        }
        assert!(matches!(
            Reader::new(&[0xff; 11]).varint(),
            Err(ReadError::Invalid(_))
        ));
    }

    #[test]
    fn reports_how_many_bytes_are_missing() {
        let error = Reader::new(&[10, b'a', b'b']).skip(&ty("String"));
        assert!(matches!(error, Err(ReadError::Incomplete(8))));

        let error = Reader::new(&[3, 0, 0]).skip(&ty("Array(UInt32)"));
        assert!(matches!(error, Err(ReadError::Incomplete(10))));
    }

    #[test]
    fn does_not_loop_over_zero_sized_elements() {
        Reader::new(&[3]).skip(&ty("Array(Tuple())")).unwrap();

        let mut data = Vec::new();
        write_varint(&mut data, usize::MAX);
        for name in [
            "Array(Tuple())",
            "Map(Tuple(), Tuple(Nothing))",
            "Array(UInt64)",
        ] {
            let error = Reader::new(&data).skip(&ty(name));
            assert!(matches!(error, Err(ReadError::Invalid(_))), "{name}");
        }
    }

    #[test]
    fn resolves_the_actual_type() {
        let nullable = ty("Nullable(UInt8)");
        let value = Reader::new(&[1]).value(Cow::Borrowed(&nullable)).unwrap();
        assert!(value.is_null());
        assert_eq!(*value.type_info(), ty("UInt8"));

        let variant = ty("Variant(Array(UInt8), Nullable(String))");
        let value = Reader::new(&[1, 0, 1, b'x'])
            .value(Cow::Borrowed(&variant))
            .unwrap();
        assert_eq!(*value.type_info(), ty("String"));
        assert_eq!(value.as_bytes().unwrap(), b"x");

        let dynamic = ty("Dynamic");
        let value = Reader::new(&[0x23, 0x09, 0, 5, 0, 0, 0])
            .value(Cow::Borrowed(&dynamic))
            .unwrap();
        assert_eq!(*value.type_info(), ty("Int32"));
        assert_eq!(value.as_bytes().unwrap(), [5, 0, 0, 0]);
        assert!(Reader::new(&[0])
            .value(Cow::Borrowed(&dynamic))
            .unwrap()
            .is_null());
    }

    #[test]
    fn limits_the_depth_of_dynamic_values() {
        let arrays_of_dynamic = [0x1e, 0x2b, 0x20, 0x01].repeat(10_000);
        assert!(matches!(
            Reader::new(&arrays_of_dynamic).skip(&ty("Dynamic")),
            Err(ReadError::Invalid(_))
        ));
    }

    #[test]
    fn rejects_json_in_an_unknown_format() {
        let data = [0x30, 0, 0, 0, 0, 0, 0, 0, 2, b'{', b'}'];
        let mut reader = Reader::new(&data);
        reader.skip(&ty("Dynamic")).unwrap();

        let mut reader = Reader::new(&data);
        reader.json_is_text = false;
        let error = reader.skip(&ty("Dynamic")).unwrap_err().to_string();
        assert!(error.contains("toJSONString()"), "{error}");
    }

    #[test]
    fn explains_opaque_types() {
        let error = Reader::new(&[0; 8])
            .skip(&ty("AggregateFunction(sum, UInt64)"))
            .unwrap_err();
        assert!(error.to_string().contains("finalizeAggregation()"));
    }
}
