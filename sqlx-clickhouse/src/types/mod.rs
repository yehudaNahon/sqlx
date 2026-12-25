//! Conversions between Rust and **ClickHouse** types.
//!
//! # Types
//!
//! | Rust type                             | ClickHouse type(s)                                    |
//! |---------------------------------------|-------------------------------------------------------|
//! | `bool`                                | `Bool`, integers                                      |
//! | `i8`, `i16`, `i32`, `i64`, `i128`     | `Int8` … `Int512`, `UInt8` … `UInt512`, `Enum8`, `Enum16`, `Bool` |
//! | `u8`, `u16`, `u32`, `u64`, `u128`     | the same types                                        |
//! | `f32`                                 | `Float32`, `BFloat16`                                 |
//! | `f64`                                 | `Float64`, `Float32`, `BFloat16`                      |
//! | `&str`, [`String`]                    | `String`, `FixedString`, `Enum8`, `Enum16`, `JSON`    |
//! | `&[u8]`, `Vec<u8>`, `[u8; N]`         | `String`, `FixedString`, `Array(UInt8)`               |
//! | [`Ipv4Addr`], [`Ipv6Addr`], [`IpAddr`] | `IPv4`, `IPv6`                                       |
//! | `Vec<T>`, `&[T]`, `[T; N]`            | `Array(T)`, `Nested`, `QBit`, `Ring`, `Map` as pairs  |
//! | [`HashMap<K, V>`], [`BTreeMap<K, V>`] | `Map(K, V)`                                           |
//! | `(A, B, …)` with 1 to 12 elements     | `Tuple(A, B, …)`, `Point`                             |
//! | [`ClickHouseInterval`]                | `IntervalNanosecond` … `IntervalYear`                 |
//!
//! Integers convert between all widths. A value that is out of range for the Rust type causes an
//! error. `NULL` needs an [`Option`].
//!
//! `LowCardinality(T)`, `SimpleAggregateFunction(f, T)` and `Nullable(T)` work as `T`. A value of a
//! `Variant` or `Dynamic` column works as its actual type.
//!
//! Servers older than 26.3 can store an incorrect type in a `Dynamic` or `Variant` column if one
//! `INSERT … VALUES` statement has parameters of different types for that column. Use
//! [`bulk_insert()`] for such rows.
//!
//! A `FixedString` keeps the zero bytes at its end. An `AggregateFunction` state is not readable;
//! use `finalizeAggregation()` in the query.
//!
//! ### [`bigdecimal`](https://crates.io/crates/bigdecimal)
//! Requires the `bigdecimal` Cargo feature flag.
//!
//! | Rust type                             | ClickHouse type(s)                                    |
//! |---------------------------------------|-------------------------------------------------------|
//! | `bigdecimal::BigDecimal`              | `Decimal32` … `Decimal512`, integers                  |
//!
//! ### [`rust_decimal`](https://crates.io/crates/rust_decimal)
//! Requires the `rust_decimal` Cargo feature flag.
//!
//! | Rust type                             | ClickHouse type(s)                                    |
//! |---------------------------------------|-------------------------------------------------------|
//! | `rust_decimal::Decimal`               | `Decimal32` … `Decimal512`, integers                  |
//!
//! `rust_decimal::Decimal` has a maximum of 28 digits. A longer value causes an error.
//!
//! ### [`chrono`](https://crates.io/crates/chrono)
//! Requires the `chrono` Cargo feature flag.
//!
//! | Rust type                             | ClickHouse type(s)                                    |
//! |---------------------------------------|-------------------------------------------------------|
//! | `chrono::DateTime<Utc>`               | `DateTime`, `DateTime64`                              |
//! | `chrono::DateTime<Local>`             | `DateTime`, `DateTime64`                              |
//! | `chrono::DateTime<FixedOffset>`       | `DateTime`, `DateTime64`                              |
//! | `chrono::NaiveDateTime`               | `DateTime`, `DateTime64`, in UTC                      |
//! | `chrono::NaiveDate`                   | `Date`, `Date32`                                      |
//! | `chrono::NaiveTime`                   | `Time`, `Time64`                                      |
//! | `chrono::TimeDelta`                   | `Time`, `Time64`                                      |
//!
//! ### [`time`](https://crates.io/crates/time)
//! Requires the `time` Cargo feature flag.
//!
//! | Rust type                             | ClickHouse type(s)                                    |
//! |---------------------------------------|-------------------------------------------------------|
//! | `time::OffsetDateTime`                | `DateTime`, `DateTime64`                              |
//! | `time::PrimitiveDateTime`             | `DateTime`, `DateTime64`, in UTC                      |
//! | `time::Date`                          | `Date`, `Date32`                                      |
//! | `time::Time`                          | `Time`, `Time64`                                      |
//! | `time::Duration`                      | `Time`, `Time64`                                      |
//!
//! ClickHouse stores a timestamp as the time since the Unix epoch. The time zone of a column or a
//! session changes only the text of the timestamp, so it does not change the decoded value.
//!
//! ### [`uuid`](https://crates.io/crates/uuid)
//! Requires the `uuid` Cargo feature flag.
//!
//! | Rust type                             | ClickHouse type(s)                                    |
//! |---------------------------------------|-------------------------------------------------------|
//! | `uuid::Uuid`                          | `UUID`                                                |
//! | `uuid::fmt::Hyphenated`               | `String`, `FixedString`                               |
//! | `uuid::fmt::Simple`                   | `String`, `FixedString`                               |
//!
//! ### [`json`](https://crates.io/crates/serde_json)
//! Requires the `json` Cargo feature flag.
//!
//! | Rust type                             | ClickHouse type(s)                                    |
//! |---------------------------------------|-------------------------------------------------------|
//! | [`Json<T>`]                           | `JSON`, `String`                                      |
//! | `serde_json::JsonValue`               | `JSON`, `String`                                      |
//! | `&serde_json::value::RawValue`        | `JSON`, `String`                                      |
//!
//! # [Composite types](https://clickhouse.com/docs/sql-reference/data-types/tuple)
//!
//! `#[derive(sqlx::Type)]` on a struct with named fields makes a type for a named `Tuple`:
//!
//! ```rust,ignore
//! #[derive(sqlx::Type)]
//! struct Item { name: String, price: f64 } // Tuple(name String, price Float64)
//! ```
//!
//! Use `#[sqlx(rename = "…")]` on a field, or `#[sqlx(rename_all = "…")]` on the struct, if the names
//! of the tuple elements are different.
//!
//! # [Enumerations](https://clickhouse.com/docs/sql-reference/data-types/enum)
//!
//! `#[derive(sqlx::Type)]` on an enum makes a type for an `Enum8`, an `Enum16` or a `String` column
//! that contains the names of the variants. With `#[repr(i8)]` or another integer, the type is for
//! an integer column.
//!
//! [`bulk_insert()`]: crate::ClickHouseConnection::bulk_insert
//! [`HashMap<K, V>`]: std::collections::HashMap
//! [`BTreeMap<K, V>`]: std::collections::BTreeMap
//! [`Ipv4Addr`]: std::net::Ipv4Addr
//! [`Ipv6Addr`]: std::net::Ipv6Addr
//! [`IpAddr`]: std::net::IpAddr
//! [`Json<T>`]: crate::types::Json

pub(crate) use sqlx_core::types::*;

mod array;
mod bool;
mod bytes;
mod float;
mod inet;
mod int;
mod interval;
mod map;
mod str;
mod text;
mod tuple;

#[cfg(feature = "bigdecimal")]
mod bigdecimal;

#[cfg(feature = "chrono")]
mod chrono;

#[cfg(any(feature = "chrono", feature = "time"))]
mod datetime;

#[cfg(feature = "json")]
mod json;

#[cfg(feature = "rust_decimal")]
mod rust_decimal;

#[cfg(feature = "time")]
mod time;

#[cfg(feature = "uuid")]
mod uuid;

pub use array::ClickHouseHasArrayType;
pub use interval::{ClickHouseInterval, ClickHouseIntervalUnit};
#[doc(hidden)]
pub use tuple::{ClickHouseTupleDecoder, ClickHouseTupleEncoder};
