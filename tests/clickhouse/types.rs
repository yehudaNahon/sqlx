extern crate time_ as time;

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use sqlx::clickhouse::types::{ClickHouseInterval, ClickHouseIntervalUnit};
use sqlx::clickhouse::{ClickHouse, ClickHouseRow, ClickHouseValueRef};

use sqlx::types::Text;
use sqlx::{AssertSqlSafe, ClickHouseConnection, Executor, Row, TypeInfo, ValueRef};
use sqlx_test::{new, test_decode_type, test_prepared_type, test_type};

test_type!(null<Option<i16>>(ClickHouse,
    "CAST(NULL, 'Nullable(Int16)')" == None::<i16>
));

test_type!(bool(ClickHouse, "false" == false, "true" == true));

test_type!(u8(ClickHouse, "253::UInt8" == 253_u8));
test_type!(u16(ClickHouse, "21415::UInt16" == 21415_u16));
test_type!(u32(ClickHouse, "2141512::UInt32" == 2141512_u32));
test_type!(u64(
    ClickHouse,
    "18446744073709551615" == u64::MAX,
    "0::UInt64" == 0_u64,
));
test_type!(u128(
    ClickHouse,
    "340282366920938463463374607431768211455::UInt128" == u128::MAX,
    "'18446744073709551616'::UInt128" == u128::from(u64::MAX) + 1,
));

test_type!(i8(ClickHouse, "5::Int8" == 5_i8, "-128::Int8" == i8::MIN));
test_type!(i16(
    ClickHouse,
    "21415::Int16" == 21415_i16,
    "-32768::Int16" == i16::MIN
));
test_type!(i32(
    ClickHouse,
    "2141512::Int32" == 2141512_i32,
    "-2141512::Int32" == -2141512_i32
));
test_type!(i64(
    ClickHouse,
    "9223372036854775807::Int64" == i64::MAX,
    "-9223372036854775808::Int64" == i64::MIN,
));
test_type!(i128(
    ClickHouse,
    "'-170141183460469231731687303715884105728'::Int128" == i128::MIN,
    "'170141183460469231731687303715884105727'::Int128" == i128::MAX,
));

test_type!(f32(
    ClickHouse,
    "2.5999999046325684::Float32" == 2.6_f32,
    "'3.4028235e38'::Float32" == f32::MAX,
    "'1e-45'::Float32" == 1e-45_f32,
));
test_type!(f64(
    ClickHouse,
    "939399419.1225182" == 939399419.1225182_f64,
    "0.1" == 0.1_f64,
    "-inf" == f64::NEG_INFINITY,
    "inf" == f64::INFINITY,
));

test_type!(string<String>(ClickHouse,
    "'this is foo'" == "this is foo",
    r"'line\nbreak\ttab \\ quote \' \0 end'" == "line\nbreak\ttab \\ quote ' \0 end",
    "''" == "",
    "'😎 שלום'" == "😎 שלום",
));

test_type!(bytes<Vec<u8>>(ClickHouse,
    "unhex('DEADBEEF')" == vec![0xDE_u8, 0xAD, 0xBE, 0xEF],
    "unhex('')" == Vec::<u8>::new(),
    "unhex('0000000052')" == vec![0_u8, 0, 0, 0, 0x52],
));

test_type!(ipv4<Ipv4Addr>(ClickHouse,
    "'127.0.0.1'::IPv4" == Ipv4Addr::LOCALHOST,
    "'8.8.4.4'::IPv4" == Ipv4Addr::new(8, 8, 4, 4),
));
test_type!(ipv6<Ipv6Addr>(ClickHouse,
    "'::1'::IPv6" == Ipv6Addr::LOCALHOST,
    "'2001:db8::ff00:42:8329'::IPv6" == "2001:db8::ff00:42:8329".parse::<Ipv6Addr>()?,
));

test_type!(string_array<Vec<String>>(ClickHouse,
    "['a', 'b\\'c', '']" == vec!["a", "b'c", ""],
    "[]::Array(String)" == Vec::<String>::new(),
));
test_type!(nested_array<Vec<Vec<i32>>>(ClickHouse,
    "[[1, -2], [], [3]]::Array(Array(Int32))" == vec![vec![1, -2], vec![], vec![3]],
));
test_type!(nullable_array<Vec<Option<i64>>>(ClickHouse,
    "[1, NULL, 3]::Array(Nullable(Int64))" == vec![Some(1_i64), None, Some(3)],
));

test_type!(tuple<(i32, String, Option<f64>)>(ClickHouse,
    "(1, 'two', 3.5)::Tuple(Int32, String, Nullable(Float64))" == (1, "two".to_string(), Some(3.5)),
));

test_type!(map<HashMap<String, u64>>(ClickHouse,
    "map('b\\'', 2::UInt64)" == HashMap::from([("b'".to_string(), 2_u64)]),
));
test_type!(sorted_map<BTreeMap<i32, Vec<String>>>(ClickHouse,
    "CAST(map(1, ['x'], 2, []), 'Map(Int32, Array(String))')"
        == BTreeMap::from([(1, vec!["x".to_string()]), (2, vec![])]),
));

test_decode_type!(interval<ClickHouseInterval>(ClickHouse,
    "INTERVAL 5 MINUTE" == ClickHouseInterval { value: 5, unit: ClickHouseIntervalUnit::Minute },
    "INTERVAL -3 YEAR" == ClickHouseInterval { value: -3, unit: ClickHouseIntervalUnit::Year },
));
test_prepared_type!(interval_parameter<ClickHouseInterval>(ClickHouse,
    "INTERVAL 5 MINUTE" == ClickHouseInterval { value: 5, unit: ClickHouseIntervalUnit::Minute },
    "INTERVAL 7 YEAR" == ClickHouseInterval { value: 7, unit: ClickHouseIntervalUnit::Year },
));

test_type!(text<Text<IpAddr>>(ClickHouse,
    "'127.0.0.1'" == Text("127.0.0.1".parse::<IpAddr>()?),
));

test_type!(uuid<sqlx::types::Uuid>(ClickHouse,
    "'b731678f-636f-4135-bc6f-19440c13bd19'::UUID"
        == sqlx::types::Uuid::parse_str("b731678f-636f-4135-bc6f-19440c13bd19")?,
    "toUUID('00000000-0000-0000-0000-000000000000')" == sqlx::types::Uuid::nil(),
));
test_type!(uuid_hyphenated<sqlx::types::uuid::fmt::Hyphenated>(ClickHouse,
    "'b731678f-636f-4135-bc6f-19440c13bd19'"
        == sqlx::types::Uuid::parse_str("b731678f-636f-4135-bc6f-19440c13bd19")?.hyphenated(),
));
test_type!(uuid_simple<sqlx::types::uuid::fmt::Simple>(ClickHouse,
    "'b731678f636f4135bc6f19440c13bd19'"
        == sqlx::types::Uuid::parse_str("b731678f636f4135bc6f19440c13bd19")?.simple(),
));

test_type!(bigdecimal<sqlx::types::BigDecimal>(ClickHouse,
    "1::Decimal(10, 0)" == "1".parse::<sqlx::types::BigDecimal>()?,
    "-1.05::Decimal(18, 2)" == "-1.05".parse::<sqlx::types::BigDecimal>()?,
    "'12345678901234567890123456789012345.678'::Decimal(76, 3)"
        == "12345678901234567890123456789012345.678".parse::<sqlx::types::BigDecimal>()?,
    "'0.000000000000000000000000000001'::Decimal(38, 30)"
        == "0.000000000000000000000000000001".parse::<sqlx::types::BigDecimal>()?,
));
test_type!(decimal<sqlx::types::Decimal>(ClickHouse,
    "1::Decimal(10, 0)" == "1".parse::<sqlx::types::Decimal>()?,
    "-1.05::Decimal(18, 2)" == "-1.05".parse::<sqlx::types::Decimal>()?,
    "'7922816251426433759354395.0335'::Decimal(38, 4)"
        == "7922816251426433759354395.0335".parse::<sqlx::types::Decimal>()?,
));

test_type!(json<serde_json::Value>(ClickHouse,
    "'{\"a\":[1,\"x\",null]}'" == serde_json::json!({ "a": [1, "x", null] }),
));

mod chrono {
    use sqlx::types::chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Utc};

    use super::*;

    test_type!(chrono_date<NaiveDate>(ClickHouse,
        "'2001-01-05'::Date32" == NaiveDate::from_ymd_opt(2001, 1, 5).unwrap(),
        "'1900-01-01'::Date32" == NaiveDate::from_ymd_opt(1900, 1, 1).unwrap(),
        "'2299-12-31'::Date32" == NaiveDate::from_ymd_opt(2299, 12, 31).unwrap(),
    ));
    test_decode_type!(chrono_date16<NaiveDate>(ClickHouse,
        "'2149-06-06'::Date" == NaiveDate::from_ymd_opt(2149, 6, 6).unwrap(),
    ));
    test_type!(chrono_datetime_utc<DateTime<Utc>>(ClickHouse,
        "toDateTime64('2020-01-02 03:04:05.123456789', 9, 'UTC')"
            == "2020-01-02T03:04:05.123456789Z".parse::<DateTime<Utc>>()?,
        "toDateTime64('1969-12-31 23:59:59.5', 9, 'UTC')"
            == "1969-12-31T23:59:59.5Z".parse::<DateTime<Utc>>()?,
        "toDateTime64('1900-01-01 00:00:00.25', 9, 'UTC')"
            == "1900-01-01T00:00:00.25Z".parse::<DateTime<Utc>>()?,
        "toDateTime64('2299-12-31 23:59:59.999999', 6, 'UTC')"
            == "2299-12-31T23:59:59.999999Z".parse::<DateTime<Utc>>()?,
    ));
    test_decode_type!(chrono_datetime32<DateTime<Utc>>(ClickHouse,
        "toDateTime('2019-01-02 05:10:20', 'UTC')" == "2019-01-02T05:10:20Z".parse::<DateTime<Utc>>()?,
        "toDateTime('2019-01-02 05:10:20', 'Asia/Jerusalem')"
            == "2019-01-02T03:10:20Z".parse::<DateTime<Utc>>()?,
    ));
    test_type!(chrono_datetime_fixed<DateTime<FixedOffset>>(ClickHouse,
        "toDateTime64('2020-01-02 03:04:05', 3, 'UTC')"
            == "2020-01-02T05:04:05+02:00".parse::<DateTime<FixedOffset>>()?,
    ));
    test_type!(chrono_naive_datetime<NaiveDateTime>(ClickHouse,
        "toDateTime64('2019-01-02 05:10:20.115100', 6, 'UTC')"
            == NaiveDate::from_ymd_opt(2019, 1, 2).unwrap().and_hms_micro_opt(5, 10, 20, 115100).unwrap(),
    ));

    #[sqlx_macros::test]
    async fn chrono_time() -> anyhow::Result<()> {
        let mut conn = new::<ClickHouse>().await?;
        if conn.server_version() < (25, 10) {
            return Ok(());
        }

        let time = NaiveTime::from_hms_nano_opt(23, 59, 58, 123_456_789).unwrap();
        let row = sqlx::query("SELECT '23:59:58.123456789'::Time64(9), '12:30:15'::Time, ?")
            .bind(time)
            .fetch_one(&mut conn)
            .await?;
        assert_eq!(row.try_get::<NaiveTime, _>(0)?, time);
        assert_eq!(
            row.try_get::<NaiveTime, _>(1)?,
            NaiveTime::from_hms_opt(12, 30, 15).unwrap()
        );
        assert_eq!(row.try_get::<NaiveTime, _>(2)?, time);
        Ok(())
    }
}

mod time_tests {
    use sqlx::types::time::{Date, OffsetDateTime, PrimitiveDateTime, Time};
    use time::macros::{date, datetime, time};

    use super::*;

    test_type!(time_date<Date>(ClickHouse,
        "'2001-01-05'::Date32" == date!(2001 - 1 - 5),
        "'1900-01-01'::Date32" == date!(1900 - 1 - 1),
    ));
    test_type!(time_offset_datetime<OffsetDateTime>(ClickHouse,
        "toDateTime64('2020-01-02 03:04:05.123456789', 9, 'UTC')"
            == datetime!(2020-01-02 03:04:05.123456789 UTC),
        "toDateTime64('1955-01-02 03:04:05.000001', 9, 'UTC')"
            == datetime!(1955-01-02 03:04:05.000001 UTC),
        "toDateTime64('2020-01-02 03:04:05', 9, 'UTC')" == datetime!(2020-01-02 06:04:05 +3),
    ));
    test_type!(time_primitive_datetime<PrimitiveDateTime>(ClickHouse,
        "toDateTime64('2019-01-02 05:10:20', 6, 'UTC')" == datetime!(2019-01-02 05:10:20),
    ));

    #[sqlx_macros::test]
    async fn time_far_dates() -> anyhow::Result<()> {
        let mut conn = new::<ClickHouse>().await?;
        let now = datetime!(2024-01-02 03:04:05 UTC);
        let far = datetime!(2299-12-31 00:00:00 UTC);

        let is_before: bool = sqlx::query_scalar(
            "SELECT toDateTime64('2299-12-31', 3, 'UTC') > ? AND toDateTime64('2299-12-31', 3, 'UTC') = ?",
        )
        .bind(now)
        .bind(far)
        .fetch_one(&mut conn)
        .await?;
        assert!(is_before);

        // No type can hold both values exactly.
        let nanos = datetime!(2024-01-02 03:04:05.123456789 UTC);
        let error = sqlx::query("SELECT ?")
            .bind(vec![nanos, far])
            .fetch_one(&mut conn)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("out of range"), "{error}");
        Ok(())
    }

    #[sqlx_macros::test]
    async fn time_inlined_dates() -> anyhow::Result<()> {
        let mut conn = new::<ClickHouse>().await?;
        let old = datetime!(1925-01-02 03:04:05.5 UTC);
        let row = sqlx::query(
            "SELECT ?, {a:DateTime64(3)}, {b:Array(Nullable(DateTime64(1, 'Asia/Tokyo')))}, length(?)",
        )
        .bind(old)
        .bind(old)
        .bind(vec![Some(old), None])
        .bind("x".repeat(200_000))
        .fetch_one(&mut conn)
        .await?;
        assert_eq!(row.try_get::<OffsetDateTime, _>(0)?, old);
        assert_eq!(row.try_get::<OffsetDateTime, _>(1)?, old);
        assert_eq!(
            row.try_get::<Vec<Option<OffsetDateTime>>, _>(2)?,
            [Some(old), None]
        );
        Ok(())
    }

    #[sqlx_macros::test]
    async fn time_time() -> anyhow::Result<()> {
        let mut conn = new::<ClickHouse>().await?;
        if conn.server_version() < (25, 10) {
            return Ok(());
        }

        let row = sqlx::query("SELECT ?, '-100:00:00.5'::Time64(3), ?")
            .bind(time!(05:10:20.1151))
            .bind(-time::Duration::hours(100))
            .fetch_one(&mut conn)
            .await?;
        assert_eq!(row.try_get::<Time, _>(0)?, time!(05:10:20.1151));
        assert_eq!(
            row.try_get::<time::Duration, _>(1)?,
            -time::Duration::milliseconds(100 * 3_600_000 + 500)
        );
        assert_eq!(
            row.try_get::<time::Duration, _>(2)?,
            -time::Duration::hours(100)
        );
        Ok(())
    }
}

async fn select(conn: &mut ClickHouseConnection, expression: &str) -> sqlx::Result<ClickHouseRow> {
    conn.fetch_one(AssertSqlSafe(format!("SELECT {expression}")))
        .await
}

#[sqlx_macros::test]
async fn it_round_trips_every_byte() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let bytes: Vec<u8> = (0..=255).chain((0..=255).rev()).collect();

    let row = sqlx::query("SELECT ?, [?], hex({named:String}), length(?)")
        .bind(&bytes)
        .bind(&bytes)
        .bind(&bytes)
        .bind(&bytes)
        .fetch_one(&mut conn)
        .await?;

    assert_eq!(row.try_get::<Vec<u8>, _>(0)?, bytes);
    assert_eq!(row.try_get::<Vec<&[u8]>, _>(1)?, [&bytes[..]]);
    assert_eq!(row.try_get::<String, _>(2)?, hex::encode_upper(&bytes));
    assert_eq!(row.try_get::<u64, _>(3)?, 512);
    Ok(())
}

#[sqlx_macros::test]
async fn it_round_trips_floats_exactly() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let mut values = vec![
        0.0,
        -0.0,
        f64::MIN_POSITIVE,
        f64::MAX,
        f64::MIN,
        f64::EPSILON,
        5e-324,
        1.0 / 3.0,
        2.0_f64.powi(63),
        1e21,
        1e-7,
        0.30000000000000004,
        8.41e21,
        9007199254740993.0,
        2.225_073_858_507_201e-308,
        123456789012345680.0,
    ];
    for i in 0..2000_u64 {
        let bits = i.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(17);
        values.extend(Some(f64::from_bits(bits)).filter(|value| value.is_finite()));
    }

    let returned: Vec<f64> = sqlx::query_scalar("SELECT ?")
        .bind(&values)
        .fetch_one(&mut conn)
        .await?;
    let to_bits = |values: &[f64]| values.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
    assert_eq!(to_bits(&returned), to_bits(&values));

    let nan: f64 = sqlx::query_scalar("SELECT ?")
        .bind(f64::NAN)
        .fetch_one(&mut conn)
        .await?;
    assert!(nan.is_nan());
    Ok(())
}

#[sqlx_macros::test]
async fn it_converts_between_integer_widths() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let row = select(&mut conn, "200::UInt8, -1::Int64, '1'::UInt256, true").await?;

    assert_eq!(row.try_get::<i64, _>(0)?, 200);
    assert_eq!(row.try_get::<u16, _>(0)?, 200);
    assert!(row.try_get::<i8, _>(0).is_err());
    assert_eq!(row.try_get::<i8, _>(1)?, -1);
    assert!(row.try_get::<u64, _>(1).is_err());
    assert_eq!(row.try_get::<i32, _>(2)?, 1);
    assert_eq!(row.try_get::<u8, _>(3)?, 1);
    Ok(())
}

#[sqlx_macros::test]
async fn it_decodes_wide_numbers() -> anyhow::Result<()> {
    use sqlx::types::BigDecimal;

    let mut conn = new::<ClickHouse>().await?;
    let max = "115792089237316195423570985008687907853269984665640564039457584007913129639935";
    let row = select(
        &mut conn,
        &format!("'{max}'::UInt256, '-{}'::Int256", &max[..77]),
    )
    .await?;

    assert_eq!(row.try_get::<BigDecimal, _>(0)?.to_string(), max);
    assert_eq!(
        row.try_get::<BigDecimal, _>(1)?.to_string(),
        format!("-{}", &max[..77])
    );
    assert!(row.try_get::<u64, _>(0).is_err());
    Ok(())
}

#[sqlx_macros::test]
async fn it_decodes_wrapped_types() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let row = select(
        &mut conn,
        "'a'::LowCardinality(String), \
         NULL::LowCardinality(Nullable(String)), \
         'b'::LowCardinality(Nullable(String)), \
         'ab'::FixedString(4), \
         'x'::Enum8('x' = 1, 'y' = -2), \
         'z'::Enum16('z' = 1000), \
         sumSimpleState(5), \
         (1.5, 2.5)::Point, \
         [(1., 2.), (3., 4.)]::Ring, \
         NULL",
    )
    .await?;

    assert_eq!(row.try_get::<&str, _>(0)?, "a");
    assert_eq!(row.try_get::<Option<&str>, _>(1)?, None);
    assert_eq!(row.try_get::<Option<&str>, _>(2)?, Some("b"));
    assert_eq!(row.try_get::<&str, _>(3)?, "ab\0\0");
    assert_eq!(row.try_get::<[u8; 4], _>(3)?, *b"ab\0\0");
    assert_eq!(row.try_get::<&str, _>(4)?, "x");
    assert_eq!(row.try_get::<i8, _>(4)?, 1);
    assert_eq!(row.try_get::<String, _>(5)?, "z");
    assert_eq!(row.try_get::<i32, _>(5)?, 1000);
    assert_eq!(row.try_get::<u64, _>(6)?, 5);
    assert_eq!(row.try_get::<(f64, f64), _>(7)?, (1.5, 2.5));
    assert_eq!(row.try_get::<Vec<(f64, f64)>, _>(8)?, [(1., 2.), (3., 4.)]);
    assert_eq!(row.try_get::<Option<i32>, _>(9)?, None);
    assert_eq!(row.try_get::<Option<String>, _>(9)?, None);
    Ok(())
}

#[sqlx_macros::test]
async fn it_rejects_incompatible_types() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let row = select(&mut conn, "'a', 1, NULL::Nullable(Int32), [1, 2], 0.5").await?;

    let error = row.try_get::<i32, _>(0).unwrap_err().to_string();
    assert!(error.contains("`String`"), "{error}");
    assert!(row.try_get::<String, _>(1).is_err());
    let error = row.try_get::<i32, _>(2).unwrap_err().to_string();
    assert!(error.contains("unexpected null"), "{error}");
    assert!(row.try_get::<Vec<String>, _>(3).is_err());
    assert!(row.try_get::<f32, _>(4).is_err());
    Ok(())
}

#[sqlx_macros::test]
async fn it_decodes_dynamic_values() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    if conn.server_version() < (25, 3) {
        return Ok(());
    }
    let rows = conn
        .fetch_all(
            "SELECT arrayJoin([1::Int64::Dynamic, 'text'::Dynamic, NULL::Dynamic, \
                               [1, 2]::Array(UInt8)::Dynamic]) AS d",
        )
        .await?;

    assert_eq!(rows[0].try_get::<i64, _>(0)?, 1);
    assert_eq!(rows[1].try_get::<&str, _>(0)?, "text");
    assert_eq!(rows[2].try_get::<Option<i64>, _>(0)?, None);
    assert_eq!(rows[3].try_get::<Vec<u8>, _>(0)?, [1, 2]);

    let value: ClickHouseValueRef<'_> = rows[1].try_get_raw(0)?;
    assert_eq!(value.type_info().name(), "String");

    let row = select(
        &mut conn,
        "[1::Variant(String, UInt64), 'a'::Variant(String, UInt64), NULL::Variant(String, UInt64)]",
    )
    .await?;
    let error = row.try_get::<Vec<u64>, _>(0).unwrap_err().to_string();
    assert!(error.contains("String"), "{error}");
    Ok(())
}

#[sqlx_macros::test]
async fn it_keeps_the_types_of_dynamic_parameters() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    if conn.server_version() < (25, 3) {
        return Ok(());
    }
    let types: (String, String, String, String, Vec<String>) = sqlx::query_as(
        "SELECT dynamicType({a:Dynamic}), dynamicType({b:Dynamic}), \
                toString(variantType({c:Variant(String, UInt64)})), \
                toString(variantType({d:Variant(String, UInt64)})), \
                arrayMap(x -> dynamicType(x), {e:Array(Dynamic)})",
    )
    .bind("5")
    .bind(2.5_f64)
    .bind("5\\")
    .bind(5_u64)
    .bind(vec![Some("1"), None])
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(
        types,
        (
            "String".into(),
            "Float64".into(),
            "String".into(),
            "UInt64".into(),
            vec!["String".into(), "None".into()]
        )
    );
    Ok(())
}

#[sqlx_macros::test]
async fn it_decodes_json_columns() -> anyhow::Result<()> {
    use sqlx::types::Json;

    #[derive(serde::Deserialize, serde::Serialize, Debug, PartialEq)]
    struct Event {
        id: u32,
        tags: Vec<String>,
    }

    let mut conn = new::<ClickHouse>().await?;
    if conn.server_version() < (25, 8) {
        return Ok(());
    }

    let event = Event {
        id: 7,
        tags: vec!["a".into(), "b\"'\\".into()],
    };
    let row = sqlx::query("SELECT ?::JSON, {event:JSON}, NULL::Nullable(JSON)")
        .bind(Json(&event))
        .bind(Json(&event))
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(row.columns_types(), ["JSON", "JSON", "Nullable(JSON)"]);

    let Json(decoded) = row.try_get::<Json<Event>, _>(0)?;
    assert_eq!(decoded.id, 7);
    assert_eq!(decoded, event);
    assert_eq!(row.try_get::<Json<Event>, _>(1)?.0, event);
    assert_eq!(row.try_get::<Option<Json<Event>>, _>(2)?, None);

    let text: &str = row.try_get(0)?;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(text)?["tags"][0],
        "a"
    );
    Ok(())
}

trait ColumnTypes {
    fn columns_types(&self) -> Vec<&str>;
}

impl ColumnTypes for ClickHouseRow {
    fn columns_types(&self) -> Vec<&str> {
        use sqlx::Column;
        self.columns()
            .iter()
            .map(|column| column.type_info().name())
            .collect()
    }
}

#[sqlx_macros::test]
async fn it_binds_maps_and_tuples_to_native_parameters() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let map = BTreeMap::from([
        ("k'1".to_string(), vec![1.5_f64, -2.0]),
        ("".into(), vec![]),
    ]);

    let row = sqlx::query(
        "SELECT {map:Map(String, Array(Float64))}, {tuple:Tuple(a UInt8, b Nullable(String))}, \
                {bytes:Array(UInt8)}, {list:Array(Tuple(String, Int32))}",
    )
    .bind(&map)
    .bind((5_u8, None::<String>))
    .bind(vec![1_u8, 2, 255])
    .bind(vec![("a\n".to_string(), 1), ("b".to_string(), -1)])
    .fetch_one(&mut conn)
    .await?;

    assert_eq!(row.try_get::<BTreeMap<String, Vec<f64>>, _>(0)?, map);
    assert_eq!(
        row.try_get::<Vec<(String, Vec<f64>)>, _>(0)?,
        map.into_iter().collect::<Vec<_>>()
    );
    assert_eq!(row.try_get::<(u8, Option<String>), _>(1)?, (5, None));
    assert_eq!(row.try_get::<Vec<u8>, _>(2)?, [1, 2, 255]);
    assert_eq!(
        row.try_get::<Vec<(String, i32)>, _>(3)?,
        [("a\n".to_string(), 1), ("b".to_string(), -1)]
    );
    Ok(())
}

#[sqlx_macros::test]
async fn it_reports_unreadable_types() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let error = conn
        .fetch_one("SELECT uniqState(1) AS state")
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("AggregateFunction"), "{error}");

    // The connection is still usable.
    let value: u8 = sqlx::query_scalar("SELECT 1").fetch_one(&mut conn).await?;
    assert_eq!(value, 1);
    Ok(())
}
