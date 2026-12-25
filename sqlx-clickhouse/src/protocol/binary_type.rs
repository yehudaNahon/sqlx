//! The binary encoding of types, which precedes each value of a `Dynamic` column.
//!
//! <https://clickhouse.com/docs/sql-reference/data-types/data-types-binary-encoding>

use crate::error::BoxDynError;
use crate::protocol::reader::{write_bytes, write_varint, ReadError, ReadResult, Reader};
use crate::protocol::type_parser::{self, MAX_TYPE_DEPTH};
use crate::type_info::{decimal_bytes, ClickHouseTypeInfo, TypeKind};
use crate::types::ClickHouseIntervalUnit;

const INTERVAL_UNITS: [(u8, ClickHouseIntervalUnit); 11] = [
    (0x00, ClickHouseIntervalUnit::Nanosecond),
    (0x01, ClickHouseIntervalUnit::Microsecond),
    (0x02, ClickHouseIntervalUnit::Millisecond),
    (0x03, ClickHouseIntervalUnit::Second),
    (0x04, ClickHouseIntervalUnit::Minute),
    (0x05, ClickHouseIntervalUnit::Hour),
    (0x06, ClickHouseIntervalUnit::Day),
    (0x07, ClickHouseIntervalUnit::Week),
    (0x08, ClickHouseIntervalUnit::Month),
    (0x09, ClickHouseIntervalUnit::Quarter),
    (0x0A, ClickHouseIntervalUnit::Year),
];

pub(crate) fn read(reader: &mut Reader<'_>) -> ReadResult<ClickHouseTypeInfo> {
    read_nested(reader, 0)
}

fn read_nested(reader: &mut Reader<'_>, depth: usize) -> ReadResult<ClickHouseTypeInfo> {
    if depth > MAX_TYPE_DEPTH {
        return Err(ReadError::Invalid("the type is nested too deeply".into()));
    }
    let nested = |reader: &mut Reader<'_>| read_nested(reader, depth + 1);
    let int = |signed, bytes| TypeKind::Int { signed, bytes };

    let kind = match reader.byte()? {
        0x00 => TypeKind::Nothing,
        0x01 => int(false, 1),
        0x02 => int(false, 2),
        0x03 => int(false, 4),
        0x04 => int(false, 8),
        0x05 => int(false, 16),
        0x06 => int(false, 32),
        0x07 => int(true, 1),
        0x08 => int(true, 2),
        0x09 => int(true, 4),
        0x0A => int(true, 8),
        0x0B => int(true, 16),
        0x0C => int(true, 32),
        0x0D => TypeKind::Float { bytes: 4 },
        0x0E => TypeKind::Float { bytes: 8 },
        0x0F => TypeKind::Date,
        0x10 => TypeKind::Date32,
        0x11 => TypeKind::DateTime { timezone: None },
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
        0x15 => TypeKind::String,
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
        0x1D => TypeKind::Uuid,
        0x1E => TypeKind::Array(nested(reader)?),
        0x1F => TypeKind::Tuple(read_list(reader, |r| Ok((None, nested(r)?)))?),
        0x20 => TypeKind::Tuple(read_named_fields(reader, nested)?),
        0x22 => {
            let code = reader.byte()?;
            let unit = INTERVAL_UNITS.iter().find(|(c, _)| *c == code);
            let (_, unit) =
                unit.ok_or_else(|| ReadError::Invalid(format!("unknown interval kind {code}")))?;
            TypeKind::Interval(*unit)
        }
        0x23 => TypeKind::Nullable(nested(reader)?),
        0x26 => return nested(reader),
        0x27 => {
            let key = nested(reader)?;
            TypeKind::Map(key, nested(reader)?)
        }
        0x28 => TypeKind::Ipv4,
        0x29 => TypeKind::Ipv6,
        0x2A => TypeKind::Variant(read_list(reader, nested)?),
        0x2B => {
            reader.byte()?;
            TypeKind::Dynamic
        }
        0x2C => {
            let name = reader.string()?;
            return type_parser::parse(&name).map_err(ReadError::Invalid);
        }
        0x2D => TypeKind::Bool,
        0x2F => TypeKind::Array(TypeKind::Tuple(read_named_fields(reader, nested)?).into()),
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
        0x31 => TypeKind::Float { bytes: 2 },
        0x32 => TypeKind::Time,
        0x34 => TypeKind::Time64 {
            precision: reader.byte()?.into(),
        },
        code @ (0x36 | 0x37) => {
            let element = nested(reader)?;
            reader.varint()?;
            if code == 0x37 {
                reader.varint()?;
            }
            TypeKind::Array(element)
        }
        0x38 => int(false, 64),
        0x39 => int(true, 64),
        code => {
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

fn read_named_fields(
    reader: &mut Reader<'_>,
    mut nested: impl FnMut(&mut Reader<'_>) -> ReadResult<ClickHouseTypeInfo>,
) -> ReadResult<Vec<(Option<String>, ClickHouseTypeInfo)>> {
    let count = reader.varint()?;
    let mut fields = Vec::new();
    for _ in 0..count {
        fields.push((Some(reader.string()?), nested(reader)?));
    }
    Ok(fields)
}

pub(crate) fn write(out: &mut Vec<u8>, ty: &ClickHouseTypeInfo) -> Result<(), BoxDynError> {
    match ty.kind() {
        TypeKind::Nothing => out.push(0x00),
        TypeKind::Int { signed, bytes } => out.push(match (signed, bytes) {
            (false, 1) => 0x01,
            (false, 2) => 0x02,
            (false, 4) => 0x03,
            (false, 8) => 0x04,
            (false, 16) => 0x05,
            (false, 32) => 0x06,
            (true, 1) => 0x07,
            (true, 2) => 0x08,
            (true, 4) => 0x09,
            (true, 8) => 0x0A,
            (true, 16) => 0x0B,
            (true, 32) => 0x0C,
            (false, _) => 0x38,
            (true, _) => 0x39,
        }),
        TypeKind::Float { bytes } => out.push(match bytes {
            2 => 0x31,
            4 => 0x0D,
            _ => 0x0E,
        }),
        TypeKind::Date => out.push(0x0F),
        TypeKind::Date32 => out.push(0x10),
        TypeKind::DateTime { timezone: None } => out.push(0x11),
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
        TypeKind::String => out.push(0x15),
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
        TypeKind::Uuid => out.push(0x1D),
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
            let code = INTERVAL_UNITS.iter().find(|(_, u)| u == unit);
            out.extend([0x22, code.map_or(0, |(code, _)| *code)]);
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
        TypeKind::Ipv4 => out.push(0x28),
        TypeKind::Ipv6 => out.push(0x29),
        TypeKind::Bool => out.push(0x2D),
        TypeKind::Time => out.push(0x32),
        TypeKind::Time64 { precision } => out.extend([0x34, u8::try_from(*precision)?]),
        TypeKind::Enum { .. }
        | TypeKind::Json
        | TypeKind::Dynamic
        | TypeKind::Variant(_)
        | TypeKind::Opaque => {
            return Err(format!("cannot insert a value of type `{ty}` into `Dynamic`").into())
        }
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
        // `JSON(max_dynamic_paths=1024, a UInt32, SKIP b)`
        let mut out = vec![
            0x30, 0x00, 0x80, 0x08, 0x20, 0x01, 1, b'a', 0x03, 1, 1, b'b', 0,
        ];
        assert_eq!(
            *read(&mut Reader::new(&out)).unwrap().kind(),
            TypeKind::Json
        );

        out.clear();
        out.push(0x2C);
        write_bytes(&mut out, b"Point");
        assert_eq!(read(&mut Reader::new(&out)).unwrap().to_string(), "Point");
    }

    #[test]
    fn limits_depth() {
        assert!(matches!(
            read(&mut Reader::new(&[0x1E; 100_000])),
            Err(ReadError::Invalid(_))
        ));
    }
}
