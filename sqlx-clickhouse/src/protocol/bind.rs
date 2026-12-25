use std::collections::HashMap;
use std::ops::Range;

use crate::arguments::{Argument, ClickHouseArguments};
use crate::error::Error;
use crate::protocol::sql::{self, StatementKind, Token};
use crate::protocol::value::{
    conversions, lower_precision, with_utc, without_maps, TextFormat, Value,
};
use crate::type_info::{ClickHouseTypeInfo, TypeKind};

/// The longest form field to send.
///
/// The server rejects fields that are longer than `http_max_field_value_size`, which is 128 KiB by
/// default. A query cannot change that limit.
const MAX_FIELD_LEN: usize = 100 * 1024;

/// The largest number of query parameters to send.
///
/// The server rejects forms with more fields than `http_max_fields`, which is 1000 by default. A
/// query cannot change that limit.
const MAX_PARAMETERS: usize = 900;

/// A statement together with its arguments, in the form that the server accepts.
#[derive(Debug, PartialEq)]
pub(crate) struct BoundStatement {
    pub(crate) sql: Vec<u8>,
    /// The names and the values of the query parameters.
    pub(crate) parameters: Vec<(String, Vec<u8>)>,
}

enum Segment<'a> {
    Text(Range<usize>),
    Literal(&'static str),
    Argument {
        index: usize,
        declared: Option<(&'a str, ClickHouseTypeInfo)>,
        in_values: bool,
    },
}

/// Replace the placeholders of `sql` by query parameters, or by literals if the form is too large.
///
/// For `floats_as_strings`, see [`conversions()`].
pub(crate) fn bind(
    sql: &str,
    arguments: ClickHouseArguments,
    floats_as_strings: bool,
) -> Result<BoundStatement, Error> {
    let segments = parse(sql, &arguments.values)?;
    check(&segments, &arguments.values)?;

    if arguments.values.len() <= MAX_PARAMETERS {
        let bound = render_parameters(sql, &segments, &arguments.values, floats_as_strings);
        let is_too_long = |field: &[u8]| field.len() > MAX_FIELD_LEN;
        let must_inline = !bound.parameters.is_empty()
            && (is_too_long(&bound.sql) || bound.parameters.iter().any(|(_, v)| is_too_long(v)));
        if !must_inline {
            return Ok(bound);
        }
    }
    Ok(render_literals(
        sql,
        &segments,
        &arguments.values,
        floats_as_strings,
    ))
}

fn parse<'a>(sql: &'a str, arguments: &[Argument]) -> Result<Vec<Segment<'a>>, Error> {
    let mut named: HashMap<&str, usize> = arguments
        .iter()
        .enumerate()
        .filter_map(|(index, argument)| Some((argument.name.as_deref()?, index)))
        .collect();
    let mut used = vec![false; arguments.len()];
    let positional: Vec<usize> = arguments
        .iter()
        .enumerate()
        .filter(|(_, argument)| argument.name.is_none())
        .map(|(index, _)| index)
        .collect();
    let mut positions = 0;

    let is_insert = sql::kind(sql) == StatementKind::Insert;
    let mut in_values = false;
    let mut depth = 0usize;
    let mut segments = Vec::new();
    let mut text_start = 0;

    for (range, token) in sql::tokens(sql) {
        let declared = match token {
            Token::Open => {
                depth += 1;
                continue;
            }
            Token::Close => {
                depth = depth.saturating_sub(1);
                continue;
            }
            Token::EscapedPlaceholder => {
                segments.push(Segment::Text(text_start..range.start));
                segments.push(Segment::Literal("?"));
                text_start = range.end;
                continue;
            }
            Token::Placeholder => None,
            Token::Parameter { name, ty } => Some((name, ty)),
            _ => {
                in_values |= is_insert && depth == 0 && token == Token::Values;
                continue;
            }
        };

        let known = declared.and_then(|(name, _)| named.get(name).copied());
        let index = match known {
            Some(index) => index,
            None => {
                let next = positional.get(positions).copied();
                positions += 1;
                // The lookup continues after the last argument, to report the correct count.
                let index = next.unwrap_or(arguments.len());
                if let Some((name, _)) = declared {
                    named.insert(name, index);
                }
                index
            }
        };
        if let Some(used) = used.get_mut(index) {
            *used = true;
        }

        segments.push(Segment::Text(text_start..range.start));
        text_start = range.end;
        segments.push(Segment::Argument {
            index,
            declared: match declared {
                Some((name, ty)) => Some((name, ty.parse()?)),
                None => None,
            },
            in_values,
        });
    }
    segments.push(Segment::Text(text_start..sql.len()));

    if positions != positional.len() {
        let hint = if positions > positional.len() {
            "; write `??` for a literal `?`"
        } else {
            ""
        };
        return Err(err_protocol!(
            "query has {positions} positional parameters but {} arguments were provided{hint}",
            positional.len(),
        ));
    }
    if let Some(index) = used.iter().position(|used| !used) {
        return Err(err_protocol!(
            "query does not have the parameter {:?}",
            arguments[index].name.as_deref().unwrap_or_default(),
        ));
    }

    Ok(segments)
}

/// Make sure that the parameters can hold their values, because the server does not.
fn check(segments: &[Segment<'_>], arguments: &[Argument]) -> Result<(), Error> {
    for segment in segments {
        if let Segment::Argument {
            index, declared, ..
        } = segment
        {
            let argument = &arguments[*index];
            let ty = declared.as_ref().map_or(&argument.ty, |(_, ty)| ty);
            argument.value.check(ty).map_err(|error| {
                let name = match declared {
                    Some((name, _)) => format!("`{name}`"),
                    None => format!("number {}", index + 1),
                };
                Error::Encode(format!("cannot bind the parameter {name}: {error}").into())
            })?;
        }
    }
    Ok(())
}

/// Get the type of a `?` parameter. A table with a `Dynamic` column stores the type of the value.
fn argument_type(argument: &Argument, in_values: bool) -> ClickHouseTypeInfo {
    if in_values {
        argument.ty.clone()
    } else {
        lower_precision(&argument.ty, &[&argument.value])
    }
}

fn render_parameters(
    sql: &str,
    segments: &[Segment<'_>],
    arguments: &[Argument],
    floats_as_strings: bool,
) -> BoundStatement {
    let mut bound = BoundStatement {
        sql: Vec::with_capacity(sql.len()),
        parameters: Vec::new(),
    };

    for segment in segments {
        match segment {
            Segment::Text(range) => bound.sql.extend_from_slice(sql[range.clone()].as_bytes()),
            Segment::Literal(text) => bound.sql.extend_from_slice(text.as_bytes()),
            Segment::Argument {
                index,
                declared,
                in_values,
            } => {
                let argument = &arguments[*index];
                let (name, ty) = match declared {
                    Some((name, ty)) => ((*name).to_owned(), ty.clone()),
                    None => (
                        format!("_sqlx_{}", index + 1),
                        argument_type(argument, *in_values),
                    ),
                };
                let types = conversions(&ty, &argument.value, floats_as_strings);
                write_expression(&mut bound.sql, &types, *in_values, |out, ty| {
                    out.extend_from_slice(format!("{{{name}:{ty}}}").as_bytes());
                });
                if !bound.parameters.iter().any(|(known, _)| *known == name) {
                    let text = parameter_text(&argument.value, &types[0]);
                    bound.parameters.push((name, text));
                }
            }
        }
    }
    bound
}

/// Write an expression that converts the operand from the first of `types` to the last.
///
/// The parser of `VALUES` stores the text of a bare placeholder in a `Dynamic` column. It evaluates
/// a function call, but only a constant one if there are many rows.
fn write_expression(
    out: &mut Vec<u8>,
    types: &[ClickHouseTypeInfo],
    in_values: bool,
    operand: impl FnOnce(&mut Vec<u8>, &ClickHouseTypeInfo),
) {
    let casts = match types {
        [ty] if in_values => std::slice::from_ref(ty),
        _ => &types[1..],
    };
    for _ in casts {
        out.extend_from_slice(b"CAST(");
    }
    operand(out, &types[0]);
    for ty in casts {
        write_cast_type(out, ty);
    }
}

fn parameter_text(value: &Value, ty: &ClickHouseTypeInfo) -> Vec<u8> {
    if *value == Value::Null {
        return b"\\N".to_vec();
    }
    let mut text = Vec::new();
    value.write_text(ty, TextFormat::Parameter, &mut text);
    match ty.kind() {
        // The strings inside these types have quotes and escapes.
        TypeKind::Array(_) | TypeKind::Map(..) | TypeKind::Tuple(_) => text,
        _ => sql::escape_parameter(&text),
    }
}

fn render_literals(
    sql: &str,
    segments: &[Segment<'_>],
    arguments: &[Argument],
    floats_as_strings: bool,
) -> BoundStatement {
    let mut out = Vec::with_capacity(sql.len());

    for segment in segments {
        match segment {
            Segment::Text(range) => out.extend_from_slice(sql[range.clone()].as_bytes()),
            Segment::Literal(text) => out.extend_from_slice(text.as_bytes()),
            Segment::Argument {
                index,
                declared,
                in_values,
            } => {
                let argument = &arguments[*index];
                let ty = match declared {
                    Some((_, ty)) => ty.clone(),
                    None => argument_type(argument, *in_values),
                };
                let types = conversions(&ty, &argument.value, floats_as_strings);
                write_expression(&mut out, &types, *in_values, |out, ty| {
                    write_literal(&argument.value, ty, out);
                });
            }
        }
    }

    BoundStatement {
        sql: out,
        parameters: Vec::new(),
    }
}

fn write_literal(value: &Value, ty: &ClickHouseTypeInfo, out: &mut Vec<u8>) {
    let is_identifier = *ty.kind() == TypeKind::Opaque && ty.to_string() == "Identifier";
    match value {
        Value::Bytes(name) if is_identifier => {
            let name = String::from_utf8_lossy(name);
            out.extend_from_slice(sql::quote_identifier(&name).as_bytes());
        }
        Value::Bytes(text) if *ty.kind() == TypeKind::String => {
            sql::write_string_literal(text, out)
        }
        Value::Null => write_cast(out, ty, |out| out.extend_from_slice(b"NULL")),
        _ => {
            // `CAST` does not accept a negative number for a timestamp. The text of a date depends on
            // the time zone.
            let utc = with_utc(ty, &[value]);
            let mut text = Vec::new();
            value.write_text(&utc, TextFormat::Cast, &mut text);

            let intermediate = without_maps(&utc);
            if intermediate == *ty {
                write_cast(out, ty, |out| sql::write_string_literal(&text, out));
            } else {
                write_cast(out, ty, |out| {
                    write_cast(out, &intermediate, |out| {
                        sql::write_string_literal(&text, out)
                    })
                });
            }
        }
    }
}

fn write_cast(out: &mut Vec<u8>, ty: &ClickHouseTypeInfo, operand: impl FnOnce(&mut Vec<u8>)) {
    out.extend_from_slice(b"CAST(");
    operand(out);
    write_cast_type(out, ty);
}

fn write_cast_type(out: &mut Vec<u8>, ty: &ClickHouseTypeInfo) {
    out.push(b',');
    sql::write_string_literal(ty.to_string().as_bytes(), out);
    out.push(b')');
}

/// Replace the placeholders of `sql` by example values, to let the server analyze the statement.
///
/// `types` has the types of the `?` placeholders that are known.
pub(crate) fn with_example_values(sql: &str, types: &[ClickHouseTypeInfo]) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut types = types.iter();
    let mut text_start = 0;
    let mut after_limit = false;

    for (range, token) in sql::tokens(sql) {
        let example = match token {
            Token::Placeholder => match types.next() {
                Some(ty) => default_value(ty.to_string().as_str()),
                None if after_limit => "0".to_owned(),
                None => "NULL".to_owned(),
            },
            Token::Parameter { ty, .. } => default_value(ty),
            Token::EscapedPlaceholder => "?".to_owned(),
            Token::Word(_) => {
                after_limit = token.is_word("LIMIT") || token.is_word("OFFSET");
                continue;
            }
            _ => continue,
        };
        out.push_str(&sql[text_start..range.start]);
        out.push_str(&example);
        text_start = range.end;
    }
    out.push_str(&sql[text_start..]);
    out
}

fn default_value(ty: &str) -> String {
    let mut literal = Vec::new();
    sql::write_string_literal(ty.as_bytes(), &mut literal);
    format!(
        "defaultValueOfTypeName({})",
        String::from_utf8_lossy(&literal)
    )
}

/// Get the types of the parameters, or their number if a type is not in the query.
pub(crate) fn parameters(
    sql: &str,
    types: &[ClickHouseTypeInfo],
) -> Result<either::Either<Vec<ClickHouseTypeInfo>, usize>, Error> {
    let mut known = Vec::new();
    let mut count = 0;
    let mut names = Vec::new();
    let mut types = types.iter();

    for (_, token) in sql::tokens(sql) {
        match token {
            Token::Placeholder => {
                count += 1;
                known.extend(types.next().cloned());
            }
            Token::Parameter { name, ty } if !names.contains(&name) => {
                names.push(name);
                count += 1;
                known.push(ty.parse()?);
            }
            _ => {}
        }
    }

    Ok(if known.len() == count {
        either::Either::Left(known)
    } else {
        either::Either::Right(count)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx_core::arguments::Arguments;

    macro_rules! arguments {
        ($($value:expr),* $(,)?) => {{
            #[allow(unused_mut)]
            let mut arguments = ClickHouseArguments::default();
            $(arguments.add($value).unwrap();)*
            arguments
        }};
    }

    fn bound(sql: &str, arguments: ClickHouseArguments) -> (String, Vec<(String, String)>) {
        let bound = bind(sql, arguments, false).unwrap();
        let text = |bytes| String::from_utf8(bytes).unwrap();
        let parameters = bound
            .parameters
            .into_iter()
            .map(|(name, value)| (name, text(value)))
            .collect();
        (text(bound.sql), parameters)
    }

    fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect()
    }

    #[test]
    fn binds_positional_placeholders() {
        let (sql, parameters) = bound(
            "SELECT ? AS a, '?' AS b, c ?? 1 : 2 WHERE d = ?",
            arguments![1i32, "tab\tquote'"],
        );
        assert_eq!(
            sql,
            "SELECT {_sqlx_1:Int32} AS a, '?' AS b, c ? 1 : 2 WHERE d = {_sqlx_2:String}"
        );
        assert_eq!(
            parameters,
            pairs(&[("_sqlx_1", "1"), ("_sqlx_2", "tab\\tquote'")])
        );
    }

    #[test]
    fn binds_native_parameters() {
        let (sql, parameters) = bound(
            "SELECT {id:UInt64}, {at:DateTime64(3)}, {id:UInt64}, ?",
            arguments![1i32, "x", true],
        );
        assert_eq!(
            sql,
            "SELECT {id:UInt64}, {at:DateTime64(3)}, {id:UInt64}, {_sqlx_3:Bool}"
        );
        assert_eq!(
            parameters,
            pairs(&[("id", "1"), ("at", "x"), ("_sqlx_3", "true")])
        );
    }

    #[test]
    fn binds_named_arguments_in_any_order() {
        let mut arguments = arguments![7i32];
        arguments.add_named("b", "x").unwrap();
        arguments.add_named("a", 1i8).unwrap();
        let (_, parameters) = bound("SELECT {a:Int8}, ?, {b:String}", arguments);
        assert_eq!(
            parameters,
            pairs(&[("a", "1"), ("_sqlx_1", "7"), ("b", "x")])
        );

        let mut arguments = arguments![];
        arguments.add_named("missing", 1i8).unwrap();
        let error = bind("SELECT 1", arguments, false).unwrap_err().to_string();
        assert!(error.contains("missing"), "{error}");
    }

    #[test]
    fn binds_null() {
        let (sql, parameters) = bound("SELECT ?, ?", arguments![None::<i32>, None::<Vec<String>>]);
        assert_eq!(
            sql,
            "SELECT {_sqlx_1:Nullable(Int32)}, {_sqlx_2:Nullable(Nothing)}"
        );
        assert_eq!(parameters, pairs(&[("_sqlx_1", "\\N"), ("_sqlx_2", "\\N")]));
    }

    #[test]
    fn wraps_placeholders_in_values() {
        let (sql, _) = bound("INSERT INTO t (a) VALUES (?), (?)", arguments![1i8, 2i8]);
        assert_eq!(
            sql,
            "INSERT INTO t (a) VALUES (CAST({_sqlx_1:Int8},'Int8')), (CAST({_sqlx_2:Int8},'Int8'))"
        );
        let (sql, _) = bound("INSERT INTO t (values) SELECT ?", arguments![1i8]);
        assert_eq!(sql, "INSERT INTO t (values) SELECT {_sqlx_1:Int8}");
    }

    #[test]
    fn keeps_the_types_of_dynamic_values() {
        let (sql, parameters) = bound(
            "SELECT {a:Dynamic}, {b:Variant(String, UInt64)}, {c:Array(Dynamic)}",
            arguments!["5", "6", vec![Some("x\\"), None]],
        );
        assert_eq!(
            sql,
            "SELECT CAST({a:String},'Dynamic'), \
             CAST(CAST({b:String},'Variant(String)'),'Variant(String, UInt64)'), \
             CAST({c:Array(Nullable(String))},'Array(Dynamic)')"
        );
        assert_eq!(
            parameters,
            pairs(&[("a", "5"), ("b", "6"), ("c", r"['x\\',NULL]")])
        );
    }

    #[test]
    fn sends_floats_as_strings() {
        let arguments = arguments![0.1f32, vec![1e300, f64::NEG_INFINITY]];
        let bound = bind("SELECT ?, ?", arguments, true).unwrap();
        assert_eq!(
            String::from_utf8(bound.sql).unwrap(),
            "SELECT CAST({_sqlx_1:String},'Float32'), \
             CAST({_sqlx_2:Array(String)},'Array(Float64)')"
        );
        assert_eq!(bound.parameters[0].1, b"1e-1");
        assert_eq!(bound.parameters[1].1, b"['1e300','-inf']");
    }

    #[test]
    fn reports_the_number_of_parameters() {
        for (sql, arguments, expected) in [
            (
                "SELECT ?, ?",
                arguments![1i8],
                "2 positional parameters but 1",
            ),
            ("SELECT 1", arguments![1i8], "0 positional parameters but 1"),
            ("SELECT a ? 1 : 2", arguments![], "write `??`"),
        ] {
            let error = bind(sql, arguments, false).unwrap_err().to_string();
            assert!(error.contains(expected), "{error}");
        }
    }

    #[test]
    fn inlines_long_values() {
        let long = "x".repeat(MAX_FIELD_LEN);
        let mut arguments = arguments![format!("{long}'\\"), vec![1i32, 2], None::<i8>];
        arguments.add_named("table", "a`b").unwrap();
        let (sql, parameters) = bound("SELECT ?, ?, ? FROM {table:Identifier}", arguments);
        assert_eq!(parameters, []);
        assert_eq!(
            sql,
            format!(
                r"SELECT '{long}\'\\', CAST('[1,2]','Array(Int32)'), CAST(NULL,'Nullable(Int8)') FROM `a\`b`"
            )
        );
    }

    #[test]
    fn inlines_many_values() {
        let mut arguments = ClickHouseArguments::default();
        for _ in 0..=MAX_PARAMETERS {
            arguments.add(1u8).unwrap();
        }
        let placeholders = vec!["?"; MAX_PARAMETERS + 1].join(",");
        let (sql, parameters) = bound(&format!("SELECT {placeholders}"), arguments);
        assert_eq!(parameters, []);
        assert!(sql.starts_with("SELECT CAST('1','UInt8'),"), "{sql}");
    }

    #[test]
    fn makes_example_values() {
        assert_eq!(
            with_example_values(
                "SELECT {a:Array(UInt8)}, ? FROM t WHERE b = ? LIMIT ?",
                &["UInt8".parse().unwrap()]
            ),
            "SELECT defaultValueOfTypeName('Array(UInt8)'), defaultValueOfTypeName('UInt8') \
             FROM t WHERE b = NULL LIMIT 0"
        );
    }

    #[test]
    fn gets_parameter_types() {
        assert_eq!(
            parameters("SELECT {a:UInt8}, {a:UInt8}, {b:String}", &[]).unwrap(),
            either::Either::Left(vec!["UInt8".parse().unwrap(), "String".parse().unwrap()])
        );
        assert_eq!(
            parameters("SELECT {a:UInt8}, ?", &[]).unwrap(),
            either::Either::Right(2)
        );
    }
}
