use sqlx::clickhouse::ClickHouse;
use sqlx::{Executor, Row};
use sqlx_test::{new, test_type};

#[sqlx::test]
async fn test_derive_strong_enum() -> anyhow::Result<()> {
    #[derive(sqlx::Type, PartialEq, Eq, Debug)]
    #[sqlx(rename_all = "PascalCase")]
    enum PascalCaseEnum {
        FooFoo,
        BarBar,
        BazBaz,
    }

    #[derive(sqlx::Type, PartialEq, Eq, Debug)]
    #[sqlx(rename_all = "camelCase")]
    enum CamelCaseEnum {
        FooFoo,
        BarBar,
        BazBaz,
    }

    #[derive(sqlx::Type, PartialEq, Eq, Debug)]
    #[sqlx(rename_all = "snake_case")]
    enum SnakeCaseEnum {
        FooFoo,
        BarBar,
        BazBaz,
    }

    #[derive(sqlx::Type, PartialEq, Eq, Debug)]
    #[sqlx(rename_all = "SCREAMING_SNAKE_CASE")]
    enum ScreamingSnakeCaseEnum {
        FooFoo,
        BarBar,
        BazBaz,
    }

    #[derive(sqlx::Type, PartialEq, Eq, Debug)]
    #[sqlx(rename_all = "kebab-case")]
    enum KebabCaseEnum {
        FooFoo,
        BarBar,
        BazBaz,
    }

    #[derive(sqlx::Type, PartialEq, Eq, Debug)]
    #[sqlx(rename_all = "lowercase")]
    enum LowerCaseEnum {
        FooFoo,
        BarBar,
        BazBaz,
    }

    #[derive(sqlx::Type, PartialEq, Eq, Debug)]
    #[sqlx(rename_all = "UPPERCASE")]
    enum UpperCaseEnum {
        FooFoo,
        BarBar,
        BazBaz,
    }

    #[derive(sqlx::Type, PartialEq, Eq, Debug)]
    enum DefaultCaseEnum {
        FooFoo,
        BarBar,
        BazBaz,
    }

    #[derive(sqlx::FromRow, PartialEq, Eq, Debug)]
    struct StrongEnumRow {
        pascal_case: PascalCaseEnum,
        camel_case: CamelCaseEnum,
        snake_case: SnakeCaseEnum,
        screaming_snake_case: ScreamingSnakeCaseEnum,
        kebab_case: KebabCaseEnum,
        lowercase: LowerCaseEnum,
        uppercase: UpperCaseEnum,
        default_case: DefaultCaseEnum,
    }

    let mut conn = new::<ClickHouse>().await?;

    sqlx::raw_sql(
        r#"
            CREATE TEMPORARY TABLE strong_enum (
                pascal_case Enum('FooFoo', 'BarBar', 'BazBaz'),
                camel_case Enum('fooFoo', 'barBar', 'bazBaz'),
                snake_case Enum('foo_foo', 'bar_bar', 'baz_baz'),
                screaming_snake_case Enum('FOO_FOO', 'BAR_BAR', 'BAZ_BAZ'),
                kebab_case Enum('foo-foo', 'bar-bar', 'baz-baz'),
                lowercase Enum('foofoo', 'barbar', 'bazbaz'),
                uppercase Enum('FOOFOO', 'BARBAR', 'BAZBAZ'),
                default_case Enum('FooFoo', 'BarBar', 'BazBaz')
            );
        "#,
    )
    .execute(&mut conn)
    .await?;

    let input = StrongEnumRow {
        pascal_case: PascalCaseEnum::FooFoo,
        camel_case: CamelCaseEnum::BarBar,
        snake_case: SnakeCaseEnum::BazBaz,
        screaming_snake_case: ScreamingSnakeCaseEnum::FooFoo,
        kebab_case: KebabCaseEnum::BarBar,
        lowercase: LowerCaseEnum::BazBaz,
        uppercase: UpperCaseEnum::FooFoo,
        default_case: DefaultCaseEnum::BarBar,
    };

    sqlx::query(
        r#"
            INSERT INTO strong_enum(
                pascal_case,
                camel_case,
                snake_case,
                screaming_snake_case,
                kebab_case,
                lowercase,
                uppercase,
                default_case
            )
            VALUES (?, ?, ?, ?, ?, ?, ?, ?)
        "#,
    )
    .bind(&input.pascal_case)
    .bind(&input.camel_case)
    .bind(&input.snake_case)
    .bind(&input.screaming_snake_case)
    .bind(&input.kebab_case)
    .bind(&input.lowercase)
    .bind(&input.uppercase)
    .bind(&input.default_case)
    .execute(&mut conn)
    .await?;

    let output: StrongEnumRow = sqlx::query_as("SELECT * FROM strong_enum")
        .fetch_one(&mut conn)
        .await?;

    assert_eq!(input, output);

    Ok(())
}

#[sqlx::test]
async fn test_derive_weak_enum() -> anyhow::Result<()> {
    #[derive(sqlx::Type, Debug, PartialEq, Eq)]
    #[repr(i8)]
    enum WeakEnumI8 {
        Foo = i8::MIN,
        Bar = 0,
        Baz = i8::MAX,
    }

    #[derive(sqlx::Type, Debug, PartialEq, Eq)]
    #[repr(i16)]
    enum WeakEnumI16 {
        Foo = i16::MIN,
        Bar = 0,
        Baz = i16::MAX,
    }

    #[derive(sqlx::Type, Debug, PartialEq, Eq)]
    #[repr(i32)]
    enum WeakEnumI32 {
        Foo = i32::MIN,
        Bar = 0,
        Baz = i32::MAX,
    }

    #[derive(sqlx::Type, Debug, PartialEq, Eq)]
    #[repr(i64)]
    enum WeakEnumI64 {
        Foo = i64::MIN,
        Bar = 0,
        Baz = i64::MAX,
    }

    #[derive(sqlx::Type, Debug, PartialEq, Eq)]
    #[repr(u8)]
    enum WeakEnumU8 {
        Foo = 0,
        Bar = 1,
        Baz = u8::MAX,
    }

    #[derive(sqlx::Type, Debug, PartialEq, Eq)]
    #[repr(u16)]
    enum WeakEnumU16 {
        Foo = 0,
        Bar = 1,
        Baz = u16::MAX,
    }

    #[derive(sqlx::Type, Debug, PartialEq, Eq)]
    #[repr(u32)]
    enum WeakEnumU32 {
        Foo = 0,
        Bar = 1,
        Baz = u32::MAX,
    }

    #[derive(sqlx::Type, Debug, PartialEq, Eq)]
    #[repr(u64)]
    enum WeakEnumU64 {
        Foo = 0,
        Bar = 1,
        Baz = u64::MAX,
    }

    #[derive(sqlx::FromRow, Debug, PartialEq, Eq)]
    struct WeakEnumRow {
        i8: WeakEnumI8,
        i16: WeakEnumI16,
        i32: WeakEnumI32,
        i64: WeakEnumI64,
        u8: WeakEnumU8,
        u16: WeakEnumU16,
        u32: WeakEnumU32,
        u64: WeakEnumU64,
    }

    let mut conn = new::<ClickHouse>().await?;

    sqlx::raw_sql(
        r#"
            CREATE TEMPORARY TABLE weak_enum (
                i8 Int8,
                i16 Int16,
                i32 Int32,
                i64 Int64,
                u8 UInt8,
                u16 UInt16,
                u32 UInt32,
                u64 UInt64
            )
        "#,
    )
    .execute(&mut conn)
    .await?;

    let rows_in = vec![
        WeakEnumRow {
            i8: WeakEnumI8::Foo,
            i16: WeakEnumI16::Foo,
            i32: WeakEnumI32::Foo,
            i64: WeakEnumI64::Foo,
            u8: WeakEnumU8::Foo,
            u16: WeakEnumU16::Foo,
            u32: WeakEnumU32::Foo,
            u64: WeakEnumU64::Foo,
        },
        WeakEnumRow {
            i8: WeakEnumI8::Bar,
            i16: WeakEnumI16::Bar,
            i32: WeakEnumI32::Bar,
            i64: WeakEnumI64::Bar,
            u8: WeakEnumU8::Bar,
            u16: WeakEnumU16::Bar,
            u32: WeakEnumU32::Bar,
            u64: WeakEnumU64::Bar,
        },
        WeakEnumRow {
            i8: WeakEnumI8::Baz,
            i16: WeakEnumI16::Baz,
            i32: WeakEnumI32::Baz,
            i64: WeakEnumI64::Baz,
            u8: WeakEnumU8::Baz,
            u16: WeakEnumU16::Baz,
            u32: WeakEnumU32::Baz,
            u64: WeakEnumU64::Baz,
        },
    ];

    for row in &rows_in {
        sqlx::query(
            r#"
                INSERT INTO weak_enum(i8, i16, i32, i64, u8, u16, u32, u64)
                VALUES (?, ?, ?, ?, ?, ?, ?, ?)
            "#,
        )
        .bind(&row.i8)
        .bind(&row.i16)
        .bind(&row.i32)
        .bind(&row.i64)
        .bind(&row.u8)
        .bind(&row.u16)
        .bind(&row.u32)
        .bind(&row.u64)
        .execute(&mut conn)
        .await?;
    }

    let rows_out: Vec<WeakEnumRow> = sqlx::query_as("SELECT * FROM weak_enum ORDER BY i8")
        .fetch_all(&mut conn)
        .await?;

    assert_eq!(rows_in, rows_out);

    Ok(())
}

#[derive(PartialEq, Eq, Debug, Clone, Copy, sqlx::Type)]
#[sqlx(rename_all = "lowercase")]
enum Mood {
    Happy,
    Sad,
}

test_type!(strong_enum<Mood>(ClickHouse,
    "'happy'" == Mood::Happy,
    "'sad'::LowCardinality(String)" == Mood::Sad,
    "'sad'::Enum('happy', 'sad')" == Mood::Sad,
));

test_type!(strong_enum_array<Vec<Mood>>(ClickHouse,
    "['happy', 'sad']" == vec![Mood::Happy, Mood::Sad],
    "['sad']::Array(Enum('happy', 'sad'))" == vec![Mood::Sad],
));

test_type!(strong_enum_option<Option<Mood>>(ClickHouse,
    "'sad'::Nullable(Enum('happy', 'sad'))" == Some(Mood::Sad),
    "NULL::Nullable(String)" == None::<Mood>,
));

#[sqlx::test]
async fn it_reports_unknown_variants() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    let error = sqlx::query_scalar::<_, Mood>("SELECT 'angry'")
        .fetch_one(&mut conn)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("angry"), "{error}");
    Ok(())
}

#[derive(PartialEq, Eq, Debug, sqlx::Type)]
#[sqlx(transparent)]
struct TransparentTuple(i64);

#[derive(PartialEq, Eq, Debug, sqlx::Type)]
#[sqlx(transparent)]
struct TransparentNamed {
    field: i64,
}

#[derive(PartialEq, Eq, Debug, sqlx::Type)]
#[sqlx(transparent)]
struct TransparentGeneric<T>(T);

test_type!(transparent_tuple<TransparentTuple>(ClickHouse,
    "0" == TransparentTuple(0),
    "23523" == TransparentTuple(23523)
));

test_type!(transparent_named<TransparentNamed>(ClickHouse,
    "0" == TransparentNamed { field: 0 },
    "23523" == TransparentNamed { field: 23523 },
));

test_type!(transparent_array<TransparentGeneric<Vec<Option<String>>>>(ClickHouse,
    "['a', NULL]" == TransparentGeneric(vec![Some("a".to_owned()), None]),
));

test_type!(array_of_transparent<Vec<TransparentTuple>>(ClickHouse,
    "[1, 2]" == vec![TransparentTuple(1), TransparentTuple(2)],
));

#[derive(PartialEq, Debug, Clone, sqlx::Type)]
#[sqlx(rename_all = "camelCase")]
struct Point {
    x: f64,
    y: f64,
    #[sqlx(rename = "name")]
    label: Option<String>,
    all_tags: Vec<String>,
    mood: Mood,
}

fn point() -> Point {
    Point {
        x: 0.1,
        y: -2.0,
        label: Some("it's".to_owned()),
        all_tags: vec!["a\\".to_owned(), "\n".to_owned()],
        mood: Mood::Sad,
    }
}

const POINT: &str = "Tuple(x Float64, y Float64, name Nullable(String), \
                     allTags Array(String), mood Enum('happy', 'sad'))";

#[sqlx::test]
async fn it_maps_a_struct_to_a_named_tuple() -> anyhow::Result<()> {
    let mut conn = new::<ClickHouse>().await?;
    conn.execute(sqlx::AssertSqlSafe(format!(
        "CREATE TEMPORARY TABLE points (id UInt8, point {POINT}, points Array({POINT}))"
    )))
    .await?;

    let points = vec![
        point(),
        Point {
            label: None,
            all_tags: vec![],
            mood: Mood::Happy,
            ..point()
        },
    ];
    sqlx::query("INSERT INTO points VALUES (?, ?, ?)")
        .bind(1)
        .bind(point())
        .bind(&points)
        .execute(&mut conn)
        .await?;
    let mut insert = conn.bulk_insert("points", &[]).await?;
    insert
        .push_row(|row| {
            row.push_bind(2_u8).push_bind(point()).push_bind(&points);
        })
        .await?;
    insert.finish().await?;

    let rows = conn.fetch_all("SELECT * FROM points ORDER BY id").await?;
    assert_eq!(rows.len(), 2);
    for row in rows {
        assert_eq!(row.get::<Point, _>("point"), point());
        assert_eq!(row.get::<Vec<Point>, _>("points"), points);
    }

    let names: (f64, Vec<String>) =
        sqlx::query_as("SELECT tupleElement({p:Tuple(x Float64, y Float64, name Nullable(String), allTags Array(String), mood String)} AS p, 'y'), p.allTags")
            .bind(point())
            .fetch_one(&mut conn)
            .await?;
    assert_eq!(names, (-2.0, point().all_tags));
    Ok(())
}

#[sqlx::test]
async fn it_binds_a_struct_by_the_names_of_the_elements() -> anyhow::Result<()> {
    #[derive(PartialEq, Clone, Debug, sqlx::Type)]
    struct Size {
        width: i32,
        #[sqlx(rename = "h")]
        height: i32,
    }
    let mut conn = new::<ClickHouse>().await?;
    let size = Size {
        width: 1,
        height: 2,
    };

    let sizes: (Size, Vec<Size>, i32) = sqlx::query_as(
        "SELECT {a:Tuple(h Int32, width Int32)} AS a, {b:Array(Tuple(h Int8, width Int64))}, a.h",
    )
    .bind(&size)
    .bind(vec![size.clone()])
    .fetch_one(&mut conn)
    .await?;
    assert_eq!(sizes, (size.clone(), vec![size.clone()], 2));

    let mut insert = {
        conn.execute("CREATE TEMPORARY TABLE sizes (size Tuple(h Int32, width Int32))")
            .await?;
        conn.bulk_insert("sizes", &[]).await?
    };
    insert
        .push_row(|row| {
            row.push_bind(&size);
        })
        .await?;
    insert.finish().await?;
    let inserted: Size = sqlx::query_scalar("SELECT size FROM sizes")
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(inserted, size);

    let error = sqlx::query("SELECT {a:Tuple(height Int32, width Int32)}")
        .bind(&size)
        .fetch_one(&mut conn)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("\"height\""), "{error}");
    Ok(())
}

#[sqlx::test]
async fn it_decodes_a_struct_by_the_names_of_the_elements() -> anyhow::Result<()> {
    #[derive(PartialEq, Debug, sqlx::Type)]
    struct Pair {
        first: i64,
        second: String,
    }
    let mut conn = new::<ClickHouse>().await?;

    // The element names have priority over the order.
    let pair: Pair =
        sqlx::query_scalar("SELECT CAST(('b', 1), 'Tuple(second String, first UInt8)')")
            .fetch_one(&mut conn)
            .await?;
    let expected = Pair {
        first: 1,
        second: "b".to_owned(),
    };
    assert_eq!(pair, expected);

    let pair: Pair = sqlx::query_scalar("SELECT (1, 'b')")
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(pair, expected);

    let error = sqlx::query_scalar::<_, Pair>("SELECT (1, 'b', 2)")
        .fetch_one(&mut conn)
        .await
        .unwrap_err();
    assert!(matches!(error, sqlx::Error::ColumnDecode { .. }), "{error}");
    Ok(())
}

#[sqlx::test]
async fn it_derives_a_generic_struct() -> anyhow::Result<()> {
    #[derive(PartialEq, Debug, sqlx::Type)]
    struct Wrapper<T> {
        value: T,
        others: Vec<T>,
    }
    let mut conn = new::<ClickHouse>().await?;
    let wrapper = Wrapper {
        value: 5_u32,
        others: vec![1, 2],
    };
    let result: Wrapper<u32> = sqlx::query_scalar("SELECT ?")
        .bind(&wrapper)
        .fetch_one(&mut conn)
        .await?;
    assert_eq!(result, wrapper);
    Ok(())
}
