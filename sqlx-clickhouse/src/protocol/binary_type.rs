//! The binary encoding of types, which precedes each value of a `Dynamic` column.
//!
//! <https://clickhouse.com/docs/sql-reference/data-types/data-types-binary-encoding>

use std::sync::LazyLock;

use crate::error::BoxDynError;
use crate::protocol::reader::{write_bytes, write_varint, ReadError, ReadResult, Reader};
use crate::protocol::type_parser::{self, MAX_TYPE_DEPTH};
use crate::type_info::{decimal_bytes, ClickHouseTypeInfo, TypeKind};
use crate::types::ClickHouseIntervalUnit;

fn int(signed: bool, bytes: usize) -> TypeKind {
    TypeKind::Int { signed, bytes }
}

/// The types that have only a code.
static SIMPLE_TYPES: LazyLock<[(u8, ClickHouseTypeInfo); 27]> = LazyLock::new(|| {
    [
        (0x00, TypeKind::Nothing),
        (0x01, int(false, 1)),
        (0x02, int(false, 2)),
        (0x03, int(false, 4)),
        (0x04, int(false, 8)),
        (0x05, int(false, 16)),
        (0x06, int(false, 32)),
        (0x07, int(true, 1)),
        (0x08, int(true, 2)),
        (0x09, int(true, 4)),
        (0x0A, int(true, 8)),
        (0x0B, int(true, 16)),
        (0x0C, int(true, 32)),
        (0x0D, TypeKind::Float { bytes: 4 }),
        (0x0E, TypeKind::Float { bytes: 8 }),
        (0x0F, TypeKind::Date),
        (0x10, TypeKind::Date32),
        (0x11, TypeKind::DateTime { timezone: None }),
        (0x15, TypeKind::String),
        (0x1D, TypeKind::Uuid),
        (0x28, TypeKind::Ipv4),
        (0x29, TypeKind::Ipv6),
        (0x2D, TypeKind::Bool),
        (0x31, TypeKind::Float { bytes: 2 }),
        (0x32, TypeKind::Time),
        (0x38, int(false, 64)),
        (0x39, int(true, 64)),
    ]
    .map(|(code, kind)| (code, kind.into()))
});

pub(crate) fn read(reader: &mut Reader<'_>) -> ReadResult<ClickHouseTypeInfo> {
    read_nested(reader, 0)
}

fn read_nested(reader: &mut Reader<'_>, depth: usize) -> ReadResult<ClickHouseTypeInfo> {
    if depth > MAX_TYPE_DEPTH {
        return Err(ReadError::Invalid("the type is nested too deeply".into()));
    }
    let nested = |reader: &mut Reader<'_>| read_nested(reader, depth + 1);
    let named_field = |reader: &mut Reader<'_>| Ok((Some(reader.string()?), nested(reader)?));

    let code = reader.byte()?;
    if let Some((_, ty)) = SIMPLE_TYPES.iter().find(|(known, _)| *known == code) {
        return Ok(ty.clone());
    }
    let kind = match code {
        0x12 => TypeKind::DateTime {
            timezone: Some(reader.string()?),
        },
        0x13 => TypeKind::DateTime64 {
            precision: reader.byte()?.into(),
            timezone: None,
        },
        0x14 => TypeKind::DateTime64 {
            precision: reader.byte()?.into(),
            timezone: Some(reader.string()?),
        },
        0x16 => TypeKind::FixedString(reader.varint()?),
        0x17 => TypeKind::Enum {
            bytes: 1,
            variants: read_list(reader, |r| {
                Ok((r.string()?, i8::from_le_bytes(r.array()?).into()))
            })?,
        },
        0x18 => TypeKind::Enum {
            bytes: 2,
            variants: read_list(reader, |r| {
                Ok((r.string()?, i16::from_le_bytes(r.array()?)))
            })?,
        },
        0x19..=0x1C | 0x3A => TypeKind::Decimal {
            precision: reader.byte()?.into(),
            scale: reader.byte()?.into(),
        },
        0x1E => TypeKind::Array(nested(reader)?),
        0x1F => TypeKind::Tuple(read_list(reader, |r| Ok((None, nested(r)?)))?),
        0x20 => TypeKind::Tuple(read_list(reader, named_field)?),
        0x22 => {
            let code = reader.byte()?;
            let unit = ClickHouseIntervalUnit::ALL.get(usize::from(code));
            TypeKind::Interval(
                *unit.ok_or_else(|| ReadError::Invalid(format!("unknown interval kind {code}")))?,
            )
        }
        0x23 => TypeKind::Nullable(nested(reader)?),
        0x26 => return nested(reader),
        0x27 => {
            let key = nested(reader)?;
            TypeKind::Map(key, nested(reader)?)
        }
        0x2A => TypeKind::Variant(read_list(reader, nested)?),
        0x2B => {
            reader.byte()?;
            TypeKind::Dynamic
        }
        0x2C => {
            let name = reader.string()?;
            return type_parser::parse(&name).map_err(ReadError::Invalid);
        }
        0x2F => TypeKind::Array(TypeKind::Tuple(read_list(reader, named_field)?).into()),
        0x30 => {
            let version = reader.byte()?;
            reader.varint()?;
            reader.byte()?;
            read_list(reader, |r| {
                r.bytes()?;
                if version > 0 {
                    r.byte()?;
                }
                nested(r)
            })?;
            read_list(reader, Reader::bytes)?;
            read_list(reader, Reader::bytes)?;
            TypeKind::Json
        }
        0x34 => TypeKind::Time64 {
            precision: reader.byte()?.into(),
        },
        0x36 | 0x37 => {
            let element = nested(reader)?;
            reader.varint()?;
            if code == 0x37 {
                reader.varint()?;
            }
            TypeKind::Array(element)
        }
        _ => {
            return Err(ReadError::Invalid(format!(
                "a `Dynamic` value has the unsupported type code {code:#04x}"
            )))
        }
    };
    kind.validate()
        .map(ClickHouseTypeInfo::from)
        .map_err(ReadError::Invalid)
}

fn read_list<'r, T>(
    reader: &mut Reader<'r>,
    mut item: impl FnMut(&mut Reader<'r>) -> ReadResult<T>,
) -> ReadResult<Vec<T>> {
    let count = reader.varint()?;
    let mut items = Vec::new();
    for _ in 0..count {
        items.push(item(reader)?);
    }
    Ok(items)
}

pub(crate) fn write(out: &mut Vec<u8>, ty: &ClickHouseTypeInfo) -> Result<(), BoxDynError> {
    if let Some((code, _)) = SIMPLE_TYPES.iter().find(|(_, known)| known == ty) {
        out.push(*code);
        return Ok(());
    }
    match ty.kind() {
        TypeKind::DateTime {
            timezone: Some(timezone),
        } => {
            out.push(0x12);
            write_bytes(out, timezone.as_bytes());
        }
        TypeKind::DateTime64 {
            precision,
            timezone,
        } => {
            out.push(if timezone.is_some() { 0x14 } else { 0x13 });
            out.push(u8::try_from(*precision)?);
            if let Some(timezone) = timezone {
                write_bytes(out, timezone.as_bytes());
            }
        }
        TypeKind::FixedString(len) => {
            out.push(0x16);
            write_varint(out, *len);
        }
        TypeKind::Decimal { precision, scale } => {
            out.push(match decimal_bytes(*precision) {
                4 => 0x19,
                8 => 0x1A,
                16 => 0x1B,
                32 => 0x1C,
                _ => 0x3A,
            });
            out.push(u8::try_from(*precision)?);
            out.push(u8::try_from(*scale)?);
        }
        TypeKind::Array(element) => {
            out.push(0x1E);
            write(out, element)?;
        }
        TypeKind::Tuple(fields) => {
            let named = !fields.is_empty() && fields.iter().all(|(name, _)| name.is_some());
            out.push(if named { 0x20 } else { 0x1F });
            write_varint(out, fields.len());
            for (name, ty) in fields {
                if let Some(name) = name.as_ref().filter(|_| named) {
                    write_bytes(out, name.as_bytes());
                }
                write(out, ty)?;
            }
        }
        TypeKind::Interval(unit) => {
            out.extend([0x22, *unit as u8]);
        }
        TypeKind::Nullable(inner) => {
            out.push(0x23);
            write(out, inner)?;
        }
        TypeKind::Map(key, value) => {
            out.push(0x27);
            write(out, key)?;
            write(out, value)?;
        }
        TypeKind::Time64 { precision } => out.extend([0x34, u8::try_from(*precision)?]),
        _ => return Err(format!("cannot insert a value of type `{ty}` into `Dynamic`").into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_types() {
        for name in [
            "UInt8",
            "Int512",
            "BFloat16",
            "Decimal(76, 3)",
            "Decimal(153, 3)",
            "FixedString(300)",
            "DateTime('Asia/Tokyo')",
            "DateTime64(9, 'UTC')",
            "DateTime64(3)",
            "Time64(6)",
            "IntervalNanosecond",
            "IntervalMinute",
            "IntervalYear",
            "Map(String, Array(Nullable(UInt64)))",
            "Tuple(`a` Int32, `b c` String)",
            "Tuple(Int32, String)",
            "Nullable(IPv6)",
        ] {
            let ty: ClickHouseTypeInfo = name.parse().unwrap();
            let mut out = Vec::new();
            write(&mut out, &ty).unwrap();
            let mut reader = Reader::new(&out);
            let read = read(&mut reader).unwrap();
            assert_eq!(read, ty);
            assert_eq!(read.to_string(), name);
            assert_eq!(reader.remaining(), 0);
        }
    }

    #[test]
    fn reads_json_and_custom_types() {
        let json_with_typed_and_skipped_paths = [
            0x30, 0x00, 0x80, 0x08, 0x20, 0x01, 1, b'a', 0x03, 1, 1, b'b', 0,
        ];
        let ty = read(&mut Reader::new(&json_with_typed_and_skipped_paths)).unwrap();
        assert_eq!(*ty.kind(), TypeKind::Json);

        let ty = read(&mut Reader::new(b"\x2C\x05Point")).unwrap();
        assert_eq!(ty.to_string(), "Point");
    }

    #[test]
    fn limits_depth() {
        assert!(matches!(
            read(&mut Reader::new(&[0x1E; 100_000])),
            Err(ReadError::Invalid(_))
        ));
    }
}
