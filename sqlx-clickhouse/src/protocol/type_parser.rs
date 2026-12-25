use crate::type_info::{ClickHouseTypeInfo, TypeKind};
use crate::types::ClickHouseIntervalUnit;

/// The deepest nesting of types that the driver accepts.
pub(crate) const MAX_TYPE_DEPTH: usize = 100;

type Result<T> = std::result::Result<T, String>;

/// Parse a type name, such as `Array(Nullable(DateTime64(3, 'UTC')))`.
pub(crate) fn parse(name: &str) -> Result<ClickHouseTypeInfo> {
    let mut parser = Parser {
        src: name,
        pos: 0,
        depth: 0,
    };
    let ty = parser.parse_type()?;
    parser.skip_whitespace();
    if parser.pos < name.len() {
        return Err(format!("unexpected text at byte {}", parser.pos));
    }
    Ok(ty)
}

/// Get the representation of a geometric type, which is an alias for a composite type.
pub(crate) fn geometric_type(name: &str) -> Option<ClickHouseTypeInfo> {
    let array = |name: &str| {
        Some(TypeKind::Array(
            geometric_type(name).expect("BUG: unknown geometric type"),
        ))
    };
    let kind = match name {
        "Point" => {
            let coordinate = ClickHouseTypeInfo::from(TypeKind::Float { bytes: 8 });
            Some(TypeKind::Tuple(vec![
                (None, coordinate.clone()),
                (None, coordinate),
            ]))
        }
        "Ring" | "LineString" | "MultiPoint" => array("Point"),
        "Polygon" => array("Ring"),
        "MultiLineString" => array("LineString"),
        "MultiPolygon" => array("Polygon"),
        "Geometry" => Some(TypeKind::Variant(
            [
                "LineString",
                "MultiLineString",
                "MultiPolygon",
                "Point",
                "Polygon",
                "Ring",
                "MultiPoint",
            ]
            .into_iter()
            .filter_map(geometric_type)
            .collect(),
        )),
        _ => None,
    }?;
    Some(ClickHouseTypeInfo::with_name(name.to_owned(), kind))
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.src.as_bytes().get(self.pos).copied()
    }

    fn skip_whitespace(&mut self) {
        while self.peek().is_some_and(|b| b.is_ascii_whitespace()) {
            self.pos += 1;
        }
    }

    fn eat(&mut self, byte: u8) -> bool {
        self.skip_whitespace();
        let found = self.peek() == Some(byte);
        if found {
            self.pos += 1;
        }
        found
    }

    fn expect(&mut self, byte: u8) -> Result<()> {
        if self.eat(byte) {
            Ok(())
        } else {
            Err(format!("expected {:?} at byte {}", byte as char, self.pos))
        }
    }

    fn identifier(&mut self) -> Result<&'a str> {
        self.skip_whitespace();
        let start = self.pos;
        while self
            .peek()
            .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_' || !b.is_ascii())
        {
            self.pos += 1;
        }
        if start == self.pos {
            return Err(format!("expected an identifier at byte {start}"));
        }
        Ok(&self.src[start..self.pos])
    }

    fn quoted(&mut self) -> Result<String> {
        self.skip_whitespace();
        let (value, len) = unquote(&self.src[self.pos..])
            .ok_or_else(|| format!("expected a quoted string at byte {}", self.pos))?;
        self.pos += len;
        Ok(value)
    }

    fn number<T: std::str::FromStr>(&mut self) -> Result<T> {
        self.skip_whitespace();
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while self.peek().is_some_and(|b| b.is_ascii_digit()) {
            self.pos += 1;
        }
        self.src[start..self.pos]
            .parse()
            .map_err(|_| format!("expected a number at byte {start}"))
    }

    /// Skips one argument, up to the comma or the parenthesis that ends it.
    fn skip_argument(&mut self) -> Result<()> {
        let mut depth = 0usize;
        while let Some(byte) = self.peek() {
            match byte {
                b'(' => depth += 1,
                b')' | b',' if depth == 0 => return Ok(()),
                b')' => depth -= 1,
                b'\'' | b'`' | b'"' => {
                    self.quoted()?;
                    continue;
                }
                _ => {}
            }
            self.pos += 1;
        }
        Err("unbalanced parentheses".into())
    }

    fn skip_arguments(&mut self) -> Result<()> {
        loop {
            self.skip_argument()?;
            if !self.eat(b',') {
                return Ok(());
            }
        }
    }

    fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        let mut items = Vec::new();
        self.skip_whitespace();
        if self.peek() == Some(b')') {
            return Ok(items);
        }
        loop {
            items.push(item(self)?);
            if !self.eat(b',') {
                return Ok(items);
            }
        }
    }

    fn field(&mut self) -> Result<(Option<String>, ClickHouseTypeInfo)> {
        self.skip_whitespace();
        if matches!(self.peek(), Some(b'`' | b'"')) {
            return Ok((Some(self.quoted()?), self.parse_type()?));
        }

        let start = self.pos;
        let name = self.identifier()?;
        self.skip_whitespace();
        if matches!(self.peek(), None | Some(b'(' | b')' | b',')) {
            self.pos = start;
            Ok((None, self.parse_type()?))
        } else {
            Ok((Some(name.to_owned()), self.parse_type()?))
        }
    }

    fn enum_variants(&mut self) -> Result<Vec<(String, i16)>> {
        let mut next = 1i16;
        self.list(|p| {
            let name = p.quoted()?;
            let value = if p.eat(b'=') { p.number()? } else { next };
            next = value.wrapping_add(1);
            Ok((name, value))
        })
    }

    fn parse_type(&mut self) -> Result<ClickHouseTypeInfo> {
        self.depth += 1;
        if self.depth > MAX_TYPE_DEPTH {
            return Err("the type is nested too deeply".into());
        }

        self.skip_whitespace();
        let start = self.pos;
        let name = self.identifier()?;
        let end = self.pos;
        let has_arguments = self.eat(b'(');

        let kind = if has_arguments {
            let kind = self.parse_arguments(name)?.validate()?;
            self.expect(b')')?;
            kind
        } else {
            self.pos = end;
            simple_kind(name).unwrap_or(TypeKind::Opaque)
        };

        self.depth -= 1;
        Ok(ClickHouseTypeInfo::with_name(
            self.src[start..self.pos].to_owned(),
            kind,
        ))
    }

    fn parse_arguments(&mut self, name: &str) -> Result<TypeKind> {
        Ok(match name {
            "Nullable" => TypeKind::Nullable(self.parse_type()?),
            "LowCardinality" => self.parse_type()?.kind().clone(),
            "Array" => TypeKind::Array(self.parse_type()?),
            "Map" => {
                let key = self.parse_type()?;
                self.expect(b',')?;
                TypeKind::Map(key, self.parse_type()?)
            }
            "Tuple" => TypeKind::Tuple(self.list(Self::field)?),
            "Nested" => TypeKind::Array(TypeKind::Tuple(self.list(Self::field)?).into()),
            "Variant" => TypeKind::Variant(self.list(Self::parse_type)?),
            "SimpleAggregateFunction" => {
                self.skip_argument()?;
                self.expect(b',')?;
                let kind = self.parse_type()?.kind().clone();
                if self.eat(b',') {
                    self.skip_arguments()?;
                }
                kind
            }
            "QBit" => {
                let element = self.parse_type()?;
                self.expect(b',')?;
                self.skip_arguments()?;
                TypeKind::Array(element)
            }
            "FixedString" => TypeKind::FixedString(self.number()?),
            "Decimal" => {
                let precision = self.number()?;
                let scale = if self.eat(b',') { self.number()? } else { 0 };
                TypeKind::Decimal { precision, scale }
            }
            "Decimal32" | "Decimal64" | "Decimal128" | "Decimal256" | "Decimal512" => {
                TypeKind::Decimal {
                    precision: match name {
                        "Decimal32" => 9,
                        "Decimal64" => 18,
                        "Decimal128" => 38,
                        "Decimal256" => 76,
                        _ => 153,
                    },
                    scale: self.number()?,
                }
            }
            "DateTime" | "DateTime32" => TypeKind::DateTime {
                timezone: Some(self.quoted()?),
            },
            "DateTime64" => TypeKind::DateTime64 {
                precision: self.number()?,
                timezone: if self.eat(b',') {
                    Some(self.quoted()?)
                } else {
                    None
                },
            },
            "Time64" => TypeKind::Time64 {
                precision: self.number()?,
            },
            "Enum8" => TypeKind::Enum {
                bytes: 1,
                variants: self.enum_variants()?,
            },
            "Enum16" => TypeKind::Enum {
                bytes: 2,
                variants: self.enum_variants()?,
            },
            "Enum" => {
                let variants = self.enum_variants()?;
                let small = variants.iter().all(|(_, v)| i8::try_from(*v).is_ok());
                TypeKind::Enum {
                    bytes: if small { 1 } else { 2 },
                    variants,
                }
            }
            "JSON" | "Object" => {
                self.skip_arguments()?;
                TypeKind::Json
            }
            "Dynamic" => {
                self.skip_arguments()?;
                TypeKind::Dynamic
            }
            _ => {
                self.skip_arguments()?;
                TypeKind::Opaque
            }
        })
    }
}

fn simple_kind(name: &str) -> Option<TypeKind> {
    let int = |signed: bool, bits: &str| {
        let bits: usize = bits.parse().ok()?;
        (bits.is_power_of_two() && (8..=512).contains(&bits)).then_some(TypeKind::Int {
            signed,
            bytes: bits / 8,
        })
    };

    Some(match name {
        "Nothing" => TypeKind::Nothing,
        "Bool" => TypeKind::Bool,
        "BFloat16" => TypeKind::Float { bytes: 2 },
        "Float32" => TypeKind::Float { bytes: 4 },
        "Float64" => TypeKind::Float { bytes: 8 },
        "String" => TypeKind::String,
        "UUID" => TypeKind::Uuid,
        "IPv4" => TypeKind::Ipv4,
        "IPv6" => TypeKind::Ipv6,
        "Date" => TypeKind::Date,
        "Date32" => TypeKind::Date32,
        "DateTime" | "DateTime32" => TypeKind::DateTime { timezone: None },
        "DateTime64" => TypeKind::DateTime64 {
            precision: 3,
            timezone: None,
        },
        "Time" => TypeKind::Time,
        "Time64" => TypeKind::Time64 { precision: 3 },
        "JSON" => TypeKind::Json,
        "Dynamic" => TypeKind::Dynamic,
        "Tuple" => TypeKind::Tuple(Vec::new()),
        _ => {
            if let Some(unit) = name.strip_prefix("Interval") {
                TypeKind::Interval(ClickHouseIntervalUnit::from_name(unit)?)
            } else if let Some(bits) = name.strip_prefix("UInt") {
                int(false, bits)?
            } else if let Some(bits) = name.strip_prefix("Int") {
                int(true, bits)?
            } else {
                geometric_type(name)?.kind().clone()
            }
        }
    })
}

/// Reads the quoted string at the start of `src`. Returns its value and its length in `src`.
pub(crate) fn unquote(src: &str) -> Option<(String, usize)> {
    let mut chars = src.char_indices().peekable();
    let (_, quote) = chars
        .next()
        .filter(|(_, c)| matches!(c, '\'' | '"' | '`'))?;

    let mut value = String::new();
    while let Some((index, c)) = chars.next() {
        if c == quote {
            if chars.next_if(|(_, c)| *c == quote).is_none() {
                return Some((value, index + 1));
            }
            value.push(quote);
        } else if c == '\\' {
            value.push(match chars.next()?.1 {
                '0' => '\0',
                'a' => '\x07',
                'b' => '\x08',
                'e' => '\x1b',
                'f' => '\x0c',
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'v' => '\x0b',
                other => other,
            });
        } else {
            value.push(c);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::type_info::TypeInfo;

    #[track_caller]
    fn kind(name: &str) -> TypeKind {
        let ty = parse(name).unwrap();
        assert_eq!(ty.name(), name);
        ty.kind().clone()
    }

    #[test]
    fn round_trips_canonical_names() {
        for name in [
            "UInt8",
            "Int512",
            "BFloat16",
            "Decimal(76, 3)",
            "FixedString(16)",
            "DateTime('Asia/Tokyo')",
            "DateTime64(9, 'UTC')",
            "Time64(6)",
            "IntervalQuarter",
            "Enum8('a' = 1, 'it\\'s' = -2)",
            "Enum16('x' = 1000)",
            "Map(String, Array(Nullable(UInt64)))",
            "Tuple(`a` Int32, `b c` String)",
            "Tuple(Int32, String)",
            "Variant(Array(UInt8), String)",
            "Nullable(Nothing)",
        ] {
            assert_eq!(kind(name).to_string(), name);
        }
    }

    #[test]
    fn unwraps_types_with_the_same_representation() {
        assert_eq!(kind("LowCardinality(String)"), TypeKind::String);
        assert_eq!(
            kind("LowCardinality(Nullable(String))"),
            kind("Nullable(String)")
        );
        assert_eq!(
            kind("SimpleAggregateFunction(groupArrayArray(10), Array(UInt8))"),
            kind("Array(UInt8)")
        );
        assert_eq!(kind("Point"), kind("Tuple(Float64, Float64)"));
        assert_eq!(kind("MultiPolygon"), kind("Array(Array(Array(Point)))"));
        assert_eq!(kind("QBit(Float32, 8)"), kind("Array(Float32)"));
        assert_eq!(
            kind("Nested(a UInt8, b String)"),
            kind("Array(Tuple(a UInt8, b String))")
        );
        assert_eq!(kind("Decimal64(4)"), kind("Decimal(18, 4)"));
    }

    #[test]
    fn accepts_names_that_span_lines() {
        assert_eq!(
            kind("Tuple(\n    a UInt8,\n    b Tuple(\n        c String))"),
            kind("Tuple(a UInt8, b Tuple(c String))")
        );
    }

    #[test]
    fn keeps_unknown_types() {
        for name in [
            "AggregateFunction(quantiles(0.5, 0.9), UInt64)",
            "AggregateFunction(argMax, String, DateTime('a)b'))",
            "SomeFutureType",
            "SomeFutureType(1, 'x', Array(UInt8))",
        ] {
            assert_eq!(kind(name), TypeKind::Opaque);
        }
        assert_eq!(
            kind("JSON(max_dynamic_paths=8, a.b UInt32, SKIP c, SKIP REGEXP 'x\\')')"),
            TypeKind::Json
        );
        assert_eq!(kind("Dynamic(max_types=3)"), TypeKind::Dynamic);
    }

    #[test]
    fn rejects_malformed_names() {
        for name in [
            "",
            "Array(",
            "Array()",
            "Array(UInt8))",
            "Map(String)",
            "FixedString(x)",
            "Enum8('a = 1)",
            "Tuple(a",
            "Decimal(9, 10)",
            "Decimal(154, 0)",
            "Decimal64(4000000000)",
            "DateTime64(10)",
        ] {
            assert!(parse(name).is_err(), "{name}");
        }
        let deep = format!("{}UInt8{}", "Array(".repeat(5000), ")".repeat(5000));
        assert!(parse(&deep).is_err());
    }

    #[test]
    fn computes_fixed_sizes() {
        let size = |name| parse(name).unwrap().fixed_size();
        assert_eq!(size("Tuple(UInt8, Decimal(38, 2), UUID)"), Some(33));
        assert_eq!(size("Tuple(UInt8, String)"), None);
        assert_eq!(size("Decimal(153, 3)"), Some(64));
        assert_eq!(size("Tuple()"), Some(0));
    }
}
