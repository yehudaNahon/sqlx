use std::collections::HashMap;

use futures_util::TryStreamExt;
use sqlx::clickhouse::ClickHouse;
use sqlx_test::new;

#[sqlx_macros::test]
async fn test_query() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;

    let account = sqlx::query!(
        "SELECT * FROM (SELECT 1 AS id, 'Herp Derpinson' AS name, NULL::Nullable(String) AS email) \
         WHERE id = ?",
        1i32
    )
    .fetch_one(&mut conn)
    .await?;
    let id: u8 = account.id;
    let name: String = account.name;
    let email: Option<String> = account.email;
    assert_eq!((id, &*name, email), (1, "Herp Derpinson", None));

    let tweet = sqlx::query!("SELECT id, text, owner_id FROM tweet WHERE id = ?", 1_u64)
        .fetch_optional(&mut conn)
        .await?
        .unwrap();
    assert_eq!(tweet.id, 1);
    assert_eq!(tweet.text, "#sqlx is pretty cool!");
    assert_eq!(tweet.owner_id, Some(1));
    Ok(())
}

#[sqlx_macros::test]
async fn test_types() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;

    let row = sqlx::query!(
        "SELECT toInt64(-1) AS a, 1.5::Float32 AS b, true AS c, [1, NULL]::Array(Nullable(Int16)) AS d, \
                map('k', 1::UInt32) AS e, (1::UInt8, 'x') AS f, 'low'::LowCardinality(String) AS g, \
                toIPv4('127.0.0.1') AS h, 'y'::Enum('x', 'y') AS i, count() AS total \
         FROM tweet WHERE id = 1"
    )
    .fetch_one(&mut conn)
    .await?;
    let a: i64 = row.a;
    let b: f32 = row.b;
    let c: bool = row.c;
    let d: Vec<Option<i16>> = row.d;
    let e: HashMap<String, u32> = row.e.into_iter().collect();
    let f: (u8, String) = row.f;
    let g: String = row.g;
    let h: std::net::Ipv4Addr = row.h;
    let i: String = row.i;
    let total: u64 = row.total;
    assert_eq!((a, b, c), (-1, 1.5, true));
    assert_eq!(d, [Some(1), None]);
    assert_eq!(e, HashMap::from([("k".to_owned(), 1)]));
    assert_eq!(f, (1, "x".to_owned()));
    assert_eq!((&*g, &*i), ("low", "y"));
    assert_eq!(h, std::net::Ipv4Addr::LOCALHOST);
    assert_eq!(total, 1);
    Ok(())
}

#[sqlx_macros::test]
async fn test_typed_parameters() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;

    // The macro checks the types of the parameters that have a type.
    let ids = vec![1_u64, 2];
    let text = "cool";
    let rows: Vec<_> = sqlx::query!(
        "SELECT id FROM tweet WHERE has({ids:Array(UInt64)}, id) AND position(text, {text:String}) > 0",
        &ids,
        text
    )
    .fetch(&mut conn)
    .try_collect()
    .await?;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, 1);
    Ok(())
}

#[sqlx_macros::test]
async fn test_statements_without_a_result() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let id = rand::random::<u64>();

    let result = sqlx::query!(
        "INSERT INTO tweet (id, text, owner_id) VALUES (?, ?, ?)",
        id,
        "from a macro",
        None::<u64>
    )
    .execute(&mut conn)
    .await?;
    assert_eq!(result.rows_affected(), 1);

    let text = sqlx::query_scalar!("SELECT text FROM tweet WHERE id = ?", id)
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(text, "from a macro");

    sqlx::query!("DELETE FROM tweet WHERE id = ?", id)
        .execute(&mut conn)
        .await?;
    let count = sqlx::query_scalar!("SELECT count() FROM tweet WHERE id = ?", id)
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(count, 0);
    Ok(())
}

#[sqlx_macros::test]
async fn test_query_file() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let row = sqlx::query_file!("tests/clickhouse/test-query.sql", "sqlx")
        .fetch_one(&mut conn)
        .await?;
    assert_eq!((row.id, &*row.name), (1, "sqlx"));

    #[derive(Debug)]
    struct Named {
        id: u8,
        name: String,
    }
    let row = sqlx::query_file_as!(Named, "tests/clickhouse/test-query.sql", "sqlx")
        .fetch_one(&mut conn)
        .await?;
    assert_eq!((row.id, &*row.name), (1, "sqlx"));
    Ok(())
}

#[derive(Debug)]
struct RawAccount {
    r#type: u8,
    name: Option<String>,
}

#[sqlx_macros::test]
async fn test_query_as() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;

    let account = sqlx::query_as!(
        RawAccount,
        "SELECT 1 AS type, NULL::Nullable(String) AS name"
    )
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(account.name, None);
    assert_eq!(account.r#type, 1);
    Ok(())
}

#[sqlx_macros::test]
async fn test_query_as_unchecked() -> anyhow::Result<()> {
    struct Article {
        id: i32,
        deleted: bool,
    }
    let mut conn = new::<ClickHouse>().await?;

    let article = sqlx::query_as_unchecked!(Article, "SELECT 51 AS id, 1 AS deleted")
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(article.id, 51);
    assert!(article.deleted);
    Ok(())
}

#[derive(PartialEq, Eq, Debug, sqlx::Type)]
#[sqlx(transparent)]
struct MyInt(i64);

#[sqlx_macros::test]
async fn test_query_scalar() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;

    let id: u8 = sqlx::query_scalar!("SELECT 1").fetch_one(&mut conn).await?;
    assert_eq!(id, 1);

    // The macro ignores a column name that is not valid.
    let id = sqlx::query_scalar!(r#"SELECT 1 AS `&foo`"#)
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(id, 1);

    let id = sqlx::query_scalar!(r#"SELECT 1 AS "foo!""#)
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(id, 1);

    let id = sqlx::query_scalar!(r#"SELECT 1 AS "foo?""#)
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(id, Some(1));

    let id = sqlx::query_scalar!(r#"SELECT 1 AS "foo: MyInt""#)
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(id, MyInt(1));

    let id = sqlx::query_scalar!(r#"SELECT 1 AS "foo?: MyInt""#)
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(id, Some(MyInt(1)));

    let id = sqlx::query_scalar!(r#"SELECT 1::Nullable(UInt8) AS "foo!: MyInt""#)
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(id, MyInt(1));

    let id: MyInt = sqlx::query_scalar!(r#"SELECT 1 AS "foo: _""#)
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(id, MyInt(1));

    let id: Option<MyInt> = sqlx::query_scalar!(r#"SELECT NULL::Nullable(Int64) AS "foo: _""#)
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(id, None);
    Ok(())
}

struct Record {
    id: MyInt,
}

struct OptionalRecord {
    id: Option<MyInt>,
}

#[sqlx_macros::test]
async fn test_column_overrides() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;

    let record = sqlx::query_as!(Record, r#"SELECT id AS "id: _" FROM tweet WHERE id = 1"#)
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(record.id, MyInt(1));

    let record = sqlx::query_as!(
        OptionalRecord,
        r#"SELECT owner_id AS "id: _" FROM tweet WHERE id = 1"#
    )
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(record.id, Some(MyInt(1)));

    let record = sqlx::query_as!(
        Record,
        r#"SELECT owner_id AS "id!: _" FROM tweet WHERE id = 1"#
    )
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(record.id, MyInt(1));

    let record = sqlx::query!(r#"SELECT owner_id AS "id: MyInt" FROM tweet WHERE id = 1"#)
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(record.id, Some(MyInt(1)));
    Ok(())
}

#[derive(PartialEq, Eq, Debug, Clone, Copy, sqlx::Type)]
#[sqlx(rename_all = "lowercase")]
enum MyEnum {
    Red,
    Green,
    Blue,
}

#[derive(PartialEq, Eq, Debug, sqlx::Type)]
#[repr(i32)]
enum MyCEnum {
    Red = 0,
    Green,
    Blue,
}

#[derive(PartialEq, Eq, Debug, sqlx::Type)]
struct MyRecord {
    id: u32,
    color: MyEnum,
}

#[sqlx_macros::test]
async fn test_custom_types() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;

    let record = sqlx::query!(
        r#"SELECT 'red'::Enum('red', 'green', 'blue') AS "color: MyEnum", 2 AS "number: MyCEnum",
                  {record:Tuple(id UInt32, color String)} AS "record: MyRecord""#,
        MyRecord {
            id: 5,
            color: MyEnum::Green
        } as MyRecord
    )
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(record.color, MyEnum::Red);
    assert_eq!(record.number, MyCEnum::Blue);
    assert_eq!(record.record.color, MyEnum::Green);

    let color = sqlx::query_scalar!(
        r#"SELECT {color:String} AS "color: MyEnum""#,
        MyEnum::Blue as MyEnum
    )
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(color, MyEnum::Blue);
    Ok(())
}

#[sqlx_macros::test]
async fn test_from_row() -> anyhow::Result<()> {
    #[derive(serde::Deserialize)]
    struct Json {
        a: u32,
    }

    #[derive(sqlx::FromRow)]
    struct Row {
        #[sqlx(try_from = "u64")]
        id: i64,
        #[sqlx(json)]
        json: Json,
        #[sqlx(json(nullable))]
        nothing: Option<Json>,
        #[sqlx(default)]
        missing: Option<String>,
    }

    let mut conn = new::<ClickHouse>().await?;
    let row: Row = sqlx::query_as(
        r#"SELECT id, '{"a": 1}' AS json, NULL::Nullable(String) AS nothing FROM tweet WHERE id = 1"#,
    )
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(row.id, 1);
    assert_eq!(row.json.a, 1);
    assert!(row.nothing.is_none());
    assert!(row.missing.is_none());
    Ok(())
}

// The macros report that both `chrono` and `time` are enabled.
#[allow(deprecated)]
#[sqlx_macros::test]
async fn test_types_of_other_crates() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let row = sqlx::query!(
        "SELECT toUUID('61f0c404-5cb3-11e7-907b-a6006ad3dba0') AS id, toDate('2024-02-29') AS day, \
                toDateTime('2024-02-29 01:02:03', 'UTC') AS time, 1.50::Decimal(10, 2) AS price"
    )
    .fetch_one(&mut conn)
    .await?;
    let id: sqlx::types::Uuid = row.id;
    assert_eq!(id.to_string(), "61f0c404-5cb3-11e7-907b-a6006ad3dba0");
    assert_eq!(row.day.to_string(), "2024-02-29");
    assert!(row.time.to_string().starts_with("2024-02-29 1:02:03"));
    assert_eq!(row.price.to_string(), "1.50");
    Ok(())
}
