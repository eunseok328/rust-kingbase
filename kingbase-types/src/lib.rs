//! Conversions to and from Kingbase types.
//!
//! This crate is used by the `tokio-kingbase` and `kingbase` crates. You normally don't need to depend directly on it
//! unless you want to define your own `ToSql` or `FromSql` definitions.
//!
//! # Derive
//!
//! If the `derive` cargo feature is enabled, you can derive `ToSql` and `FromSql` implementations for custom Kingbase
//! types. Explicitly, modify your `Cargo.toml` file to include the following:
//!
//! ```toml
//! [dependencies]
//! kingbase-types = { version = "0.X.X", features = ["derive"] }
//! ```
//!
//! ## Enums
//!
//! Kingbase enums correspond to C-like enums in Rust:
//!
//! ```sql
//! CREATE TYPE "Mood" AS ENUM (
//!     'Sad',
//!     'Ok',
//!     'Happy'
//! );
//! ```
//!
//! ```rust
//! # #[cfg(feature = "derive")]
//! use kingbase_types::{ToSql, FromSql};
//!
//! # #[cfg(feature = "derive")]
//! #[derive(Debug, ToSql, FromSql)]
//! enum Mood {
//!     Sad,
//!     Ok,
//!     Happy,
//! }
//! ```
//!
//! ## Domains
//!
//! Kingbase domains correspond to tuple structs with one member in Rust:
//!
//! ```sql
//! CREATE DOMAIN "SessionId" AS BYTEA CHECK(octet_length(VALUE) = 16);
//! ```
//!
//! ```rust
//! # #[cfg(feature = "derive")]
//! use kingbase_types::{ToSql, FromSql};
//!
//! # #[cfg(feature = "derive")]
//! #[derive(Debug, ToSql, FromSql)]
//! struct SessionId(Vec<u8>);
//! ```
//!
//! ## Newtypes
//!
//! The `#[kingbase(transparent)]` attribute can be used on a single-field tuple struct to create a
//! Rust-only wrapper type that will use the [`ToSql`] & [`FromSql`] implementation of the inner
//! value :
//! ```rust
//! # #[cfg(feature = "derive")]
//! use kingbase_types::{ToSql, FromSql};
//!
//! # #[cfg(feature = "derive")]
//! #[derive(Debug, ToSql, FromSql)]
//! #[kingbase(transparent)]
//! struct UserId(i32);
//! ```
//!
//! ## Composites
//!
//! Kingbase composite types correspond to structs in Rust:
//!
//! ```sql
//! CREATE TYPE "InventoryItem" AS (
//!     name TEXT,
//!     supplier_id INT,
//!     price DOUBLE PRECISION
//! );
//! ```
//!
//! ```rust
//! # #[cfg(feature = "derive")]
//! use kingbase_types::{ToSql, FromSql};
//!
//! # #[cfg(feature = "derive")]
//! #[derive(Debug, ToSql, FromSql)]
//! struct InventoryItem {
//!     name: String,
//!     supplier_id: i32,
//!     price: Option<f64>,
//! }
//! ```
//!
//! ## Naming
//!
//! The derived implementations will enforce exact matches of type, field, and variant names between the Rust and
//! Kingbase types. The `#[kingbase(name = "...")]` attribute can be used to adjust the name on a type, variant, or
//! field:
//!
//! ```sql
//! CREATE TYPE mood AS ENUM (
//!     'sad',
//!     'ok',
//!     'happy'
//! );
//! ```
//!
//! ```rust
//! # #[cfg(feature = "derive")]
//! use kingbase_types::{ToSql, FromSql};
//!
//! # #[cfg(feature = "derive")]
//! #[derive(Debug, ToSql, FromSql)]
//! #[kingbase(name = "mood")]
//! enum Mood {
//!     #[kingbase(name = "sad")]
//!     Sad,
//!     #[kingbase(name = "ok")]
//!     Ok,
//!     #[kingbase(name = "happy")]
//!     Happy,
//! }
//! ```
//!
//! Alternatively, the `#[kingbase(rename_all = "...")]` attribute can be used to rename all fields or variants
//! with the chosen casing convention. This will not affect the struct or enum's type name. Note that
//! `#[kingbase(name = "...")]` takes precendence when used in conjunction with `#[kingbase(rename_all = "...")]`:
//!
//! ```rust
//! # #[cfg(feature = "derive")]
//! use kingbase_types::{ToSql, FromSql};
//!
//! # #[cfg(feature = "derive")]
//! #[derive(Debug, ToSql, FromSql)]
//! #[kingbase(name = "mood", rename_all = "snake_case")]
//! enum Mood {
//!     #[kingbase(name = "ok")]
//!     Ok,             // ok
//!     VeryHappy,      // very_happy
//! }
//! ```
//!
//! The following case conventions are supported:
//! - `"lowercase"`
//! - `"UPPERCASE"`
//! - `"PascalCase"`
//! - `"camelCase"`
//! - `"snake_case"`
//! - `"SCREAMING_SNAKE_CASE"`
//! - `"kebab-case"`
//! - `"SCREAMING-KEBAB-CASE"`
//! - `"Train-Case"`
//!
//! ## Allowing Enum Mismatches
//!
//! By default the generated implementation of [`ToSql`] & [`FromSql`] for enums will require an exact match of the enum
//! variants between the Rust and Kingbase types.
//! To allow mismatches, the `#[kingbase(allow_mismatch)]` attribute can be used on the enum definition:
//!
//! ```sql
//! CREATE TYPE mood AS ENUM (
//!   'Sad',
//!   'Ok',
//!   'Happy'
//! );
//! ```
//!
//! ```rust
//! # #[cfg(feature = "derive")]
//! use kingbase_types::{ToSql, FromSql};
//!
//! # #[cfg(feature = "derive")]
//! #[derive(Debug, ToSql, FromSql)]
//! #[kingbase(allow_mismatch)]
//! enum Mood {
//!    Happy,
//!    Meh,
//! }
//! ```
#![warn(clippy::all, rust_2018_idioms, missing_docs)]
use fallible_iterator::FallibleIterator;
use kingbase_protocol::types::{self, ArrayDimension};
use std::any::type_name;
use std::borrow::Cow;
use std::collections::HashMap;
use std::error::Error;
use std::fmt;
use std::hash::BuildHasher;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(feature = "derive")]
pub use kingbase_derive::{FromSql, ToSql};

#[cfg(feature = "with-serde_json-1")]
pub use crate::serde_json_1::Json;
use crate::type_gen::{Inner, Other};

#[doc(inline)]
pub use kingbase_protocol::Oid;

#[doc(inline)]
pub use pg_lsn::PgLsn;

pub use crate::special::{Date, Timestamp};
use bytes::{BufMut, BytesMut};

// Number of seconds from 1970-01-01 to 2000-01-01
const TIME_SEC_CONVERSION: u64 = 946_684_800;
const USEC_PER_SEC: u64 = 1_000_000;
const NSEC_PER_USEC: u64 = 1_000;

/// Generates a simple implementation of `ToSql::accepts` which accepts the
/// types passed to it.
#[macro_export]
macro_rules! accepts {
    ($($expected:ident),+) => (
        fn accepts(ty: &$crate::Type) -> bool {
            matches!(*ty, $($crate::Type::$expected)|+)
        }
    )
}

/// Generates an implementation of `ToSql::to_sql_checked`.
///
/// All `ToSql` implementations should use this macro.
#[macro_export]
macro_rules! to_sql_checked {
    () => {
        fn to_sql_checked(
            &self,
            ty: &$crate::Type,
            out: &mut $crate::private::BytesMut,
        ) -> ::std::result::Result<
            $crate::IsNull,
            Box<dyn ::std::error::Error + ::std::marker::Sync + ::std::marker::Send>,
        > {
            $crate::__to_sql_checked(self, ty, out)
        }
    };
}

// WARNING: this function is not considered part of this crate's public API.
// It is subject to change at any time.
#[doc(hidden)]
pub fn __to_sql_checked<T>(
    v: &T,
    ty: &Type,
    out: &mut BytesMut,
) -> Result<IsNull, Box<dyn Error + Sync + Send>>
where
    T: ToSql,
{
    if !T::accepts(ty) {
        return Err(Box::new(WrongType::new::<T>(ty.clone())));
    }
    v.to_sql(ty, out)
}

#[cfg(feature = "with-bigdecimal-0_4")]
mod bigdecimal_04;
#[cfg(feature = "with-bit-vec-0_6")]
mod bit_vec_06;
#[cfg(feature = "with-bit-vec-0_7")]
mod bit_vec_07;
#[cfg(feature = "with-bit-vec-0_8")]
mod bit_vec_08;
#[cfg(feature = "with-bit-vec-0_9")]
mod bit_vec_09;
#[cfg(feature = "with-chrono-0_4")]
mod chrono_04;
#[cfg(feature = "with-cidr-0_2")]
mod cidr_02;
#[cfg(feature = "with-cidr-0_3")]
mod cidr_03;
#[cfg(feature = "with-eui48-0_4")]
mod eui48_04;
#[cfg(feature = "with-eui48-1")]
mod eui48_1;
#[cfg(feature = "with-geo-types-0_6")]
mod geo_types_06;
#[cfg(feature = "with-geo-types-0_7")]
mod geo_types_07;
#[cfg(feature = "with-jiff-0_1")]
mod jiff_01;
#[cfg(feature = "with-jiff-0_2")]
mod jiff_02;
#[cfg(feature = "with-rust_decimal-1")]
mod rust_decimal_1;
#[cfg(feature = "with-serde_json-1")]
mod serde_json_1;
#[cfg(feature = "with-smol_str-01")]
mod smol_str_01;
#[cfg(feature = "with-time-0_2")]
mod time_02;
#[cfg(feature = "with-time-0_3")]
mod time_03;
#[cfg(feature = "with-uuid-0_8")]
mod uuid_08;
#[cfg(feature = "with-uuid-1")]
mod uuid_1;

// The time::{date, time} macros produce compile errors if the crate package is renamed.
#[cfg(feature = "with-time-0_2")]
extern crate time_02 as time;

pub mod kingbase;
mod mysql_type_gen;
mod oracle_type_gen;
mod pg_lsn;
mod pg_type_gen;
#[doc(hidden)]
pub mod private;
mod special;
mod sqlserver_type_gen;
mod type_gen;

/// A KingbaseES wire-protocol type table.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum TypeSystem {
    /// PostgreSQL-compatible type table.
    Pg,
    /// KingbaseES MySQL-compatible type table.
    Mysql,
    /// KingbaseES Oracle-compatible type table.
    Oracle,
    /// KingbaseES SQL Server-compatible type table.
    SqlServer,
}

/// A KingbaseES type.
#[derive(PartialEq, Eq, Clone, Hash)]
pub struct Type(Inner);

impl fmt::Debug for Type {
    fn fmt(&self, fmt: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.0, fmt)
    }
}

impl fmt::Display for Type {
    fn fmt(&self, fmt: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.schema() {
            "public" | "pg_catalog" => {}
            schema => write!(fmt, "{schema}.")?,
        }
        fmt.write_str(self.name())
    }
}

impl Type {
    /// Creates a new `Type`.
    pub fn new(name: String, oid: Oid, kind: Kind, schema: String) -> Type {
        Self::new_with_name_match(name, oid, kind, schema, NameMatch::Exact)
    }

    /// Creates a new `Type` using Oracle-compatible catalog name matching.
    ///
    /// An expected all-uppercase identifier can match its lowercase catalog
    /// spelling. Mixed-case identifiers still match exactly.
    pub fn new_oracle(name: String, oid: Oid, kind: Kind, schema: String) -> Type {
        Self::new_with_name_match(name, oid, kind, schema, NameMatch::OracleFoldedUppercase)
    }

    fn new_with_name_match(
        name: String,
        oid: Oid,
        kind: Kind,
        schema: String,
        name_match: NameMatch,
    ) -> Type {
        Type(Inner::Other(Arc::new(Other {
            name,
            oid,
            kind,
            schema,
            name_match,
        })))
    }

    /// Returns the `Type` corresponding to the provided `Oid` if it
    /// corresponds to a built-in type.
    pub fn from_oid(oid: Oid) -> Option<Type> {
        Type::from_pg_oid(oid)
    }

    /// Returns the PostgreSQL-compatible built-in type for an OID.
    pub fn from_pg_oid(oid: Oid) -> Option<Type> {
        pg_type_gen::Inner::from_oid(oid).map(|inner| Type(Inner::Pg(inner)))
    }

    /// Returns the built-in `Type` for an `Oid` in a specific type system.
    pub fn from_oid_in(type_system: TypeSystem, oid: Oid) -> Option<Type> {
        match type_system {
            TypeSystem::Pg => Self::from_pg_oid(oid),
            // Compatibility extensions are checked first. Some Kingbase
            // modes intentionally reuse OIDs that are assigned to unrelated
            // PostgreSQL catalog types, so PG-first lookup would misclassify
            // those values. Shared types then fall back to the PG table.
            TypeSystem::Mysql => mysql_type_gen::Inner::from_oid(oid)
                .map(|inner| Type(Inner::Mysql(inner)))
                .or_else(|| Self::from_pg_oid(oid)),
            TypeSystem::Oracle => oracle_type_gen::Inner::from_oid(oid)
                .map(|inner| Type(Inner::Oracle(inner)))
                .or_else(|| Self::from_pg_oid(oid)),
            TypeSystem::SqlServer => sqlserver_type_gen::Inner::from_oid(oid)
                .map(|inner| Type(Inner::SqlServer(inner)))
                .or_else(|| Self::from_pg_oid(oid)),
        }
    }

    /// Returns the built-in type system this type belongs to, if known.
    pub fn type_system(&self) -> Option<TypeSystem> {
        match self.0 {
            Inner::Pg(_) => Some(TypeSystem::Pg),
            Inner::Mysql(_) => Some(TypeSystem::Mysql),
            Inner::Oracle(_) => Some(TypeSystem::Oracle),
            Inner::SqlServer(_) => Some(TypeSystem::SqlServer),
            Inner::Other(_) => None,
        }
    }

    /// Returns the OID of the `Type`.
    pub fn oid(&self) -> Oid {
        self.0.oid()
    }

    /// Returns the kind of this type.
    pub fn kind(&self) -> &Kind {
        self.0.kind()
    }

    /// Returns the schema of this type.
    pub fn schema(&self) -> &str {
        self.0.schema()
    }

    /// Returns the name of this type.
    pub fn name(&self) -> &str {
        self.0.name()
    }

    /// Returns whether this type's catalog name matches an expected name.
    pub fn matches_name(&self, expected: &str) -> bool {
        match &self.0 {
            Inner::Other(inner) => inner.name_match.matches(&inner.name, expected),
            _ => self.name() == expected,
        }
    }
}

/// Represents the kind of a Kingbase type.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Kind {
    /// A simple type like `VARCHAR` or `INTEGER`.
    Simple,
    /// An enumerated type along with its variants.
    Enum(Vec<String>),
    /// A KingbaseES MySQL-compatible `SET` type.
    Set,
    /// A pseudo-type.
    Pseudo,
    /// An array type along with the type of its elements.
    Array(Type),
    /// A range type along with the type of its elements.
    Range(Type),
    /// A multirange type along with the type of its elements.
    Multirange(Type),
    /// A domain type along with its underlying type.
    Domain(Type),
    /// A composite type along with information about its fields.
    Composite(Vec<Field>),
}

/// Information about a field of a composite type.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Field {
    name: String,
    type_: Type,
    name_match: NameMatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum NameMatch {
    Exact,
    OracleFoldedUppercase,
}

impl NameMatch {
    fn matches(self, catalog: &str, expected: &str) -> bool {
        if catalog == expected {
            return true;
        }

        match self {
            NameMatch::Exact => false,
            NameMatch::OracleFoldedUppercase => {
                expected.bytes().any(|b| b.is_ascii_uppercase())
                    && expected
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
                    && catalog == expected.to_ascii_lowercase()
            }
        }
    }
}

impl Field {
    /// Creates a new `Field`.
    pub fn new(name: String, type_: Type) -> Field {
        Field {
            name,
            type_,
            name_match: NameMatch::Exact,
        }
    }

    /// Creates a new `Field` using KingbaseES Oracle-compatible identifier matching.
    ///
    /// In Oracle compatibility mode, KingbaseES stores quoted, all-uppercase
    /// composite field names in lowercase. This policy allows an expected
    /// all-uppercase identifier to match that lowercase catalog spelling while
    /// preserving exact matching for mixed-case identifiers.
    pub fn new_oracle(name: String, type_: Type) -> Field {
        Field {
            name,
            type_,
            name_match: NameMatch::OracleFoldedUppercase,
        }
    }

    /// Returns the name of the field.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns whether this field's catalog name matches an expected name.
    pub fn matches_name(&self, expected: &str) -> bool {
        self.name_match.matches(&self.name, expected)
    }

    /// Returns the type of the field.
    pub fn type_(&self) -> &Type {
        &self.type_
    }
}

/// An error indicating that a `NULL` Kingbase value was passed to a `FromSql`
/// implementation that does not support `NULL` values.
#[derive(Debug, Clone, Copy)]
pub struct WasNull;

impl fmt::Display for WasNull {
    fn fmt(&self, fmt: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt.write_str("a Kingbase value was `NULL`")
    }
}

impl Error for WasNull {}

/// An error indicating that a conversion was attempted between incompatible
/// Rust and Kingbase types.
#[derive(Debug)]
pub struct WrongType {
    kingbase: Type,
    rust: &'static str,
}

impl fmt::Display for WrongType {
    fn fmt(&self, fmt: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            fmt,
            "cannot convert between the Rust type `{}` and the Kingbase type `{}`",
            self.rust, self.kingbase,
        )
    }
}

impl Error for WrongType {}

impl WrongType {
    /// Creates a new `WrongType` error.
    pub fn new<T>(ty: Type) -> WrongType {
        WrongType {
            kingbase: ty,
            rust: type_name::<T>(),
        }
    }
}

/// A trait for types that can be created from a Kingbase value.
///
/// # Types
///
/// The following implementations are provided by this crate, along with the
/// corresponding Kingbase types:
///
/// | Rust type                         | Kingbase type(s)                              |
/// |-----------------------------------|-----------------------------------------------|
/// | `bool`                            | BOOL                                          |
/// | `i8`                              | "char"                                        |
/// | `i16`                             | SMALLINT, SMALLSERIAL                         |
/// | `i32`                             | INT, SERIAL                                   |
/// | `u32`                             | OID                                           |
/// | `i64`                             | BIGINT, BIGSERIAL                             |
/// | `f32`                             | REAL                                          |
/// | `f64`                             | DOUBLE PRECISION                              |
/// | `&str`/`String`                   | VARCHAR, CHAR(n), TEXT, CITEXT, NAME, UNKNOWN |
/// |                                   | LTREE, LQUERY, LTXTQUERY                      |
/// | `&[u8]`/`Vec<u8>`                 | BYTEA                                         |
/// | `HashMap<String, Option<String>>` | HSTORE                                        |
/// | `SystemTime`                      | TIMESTAMP, TIMESTAMP WITH TIME ZONE           |
/// | `IpAddr`                          | INET                                          |
///
/// KingbaseES MySQL `sys.date` uses [`kingbase::MySqlDate`] for its full finite
/// range. Third-party date types do not accept that KingbaseES type.
///
/// In addition, some implementations are provided for types in third party
/// crates. These are disabled by default; to opt into one of these
/// implementations, activate the Cargo feature corresponding to the crate's
/// name prefixed by `with-`. For example, the `with-serde_json-1` feature enables
/// the implementation for the `serde_json::Value` type.
///
/// | Rust type                       | Kingbase type(s)                    |
/// |---------------------------------|-------------------------------------|
/// | `bigdecimal::BigDecimal`        | NUMERIC                             |
/// | `rust_decimal::Decimal`        | NUMERIC                             |
/// | `chrono::NaiveDateTime`         | TIMESTAMP                           |
/// | `chrono::DateTime<Utc>`         | TIMESTAMP WITH TIME ZONE            |
/// | `chrono::DateTime<Local>`       | TIMESTAMP WITH TIME ZONE            |
/// | `chrono::DateTime<FixedOffset>` | TIMESTAMP WITH TIME ZONE            |
/// | `chrono::NaiveDate`             | DATE                                |
/// | `chrono::NaiveTime`             | TIME                                |
/// | `cidr::IpCidr`                  | CIDR                                |
/// | `cidr::IpInet`                  | INET                                |
/// | `time::PrimitiveDateTime`       | TIMESTAMP                           |
/// | `time::OffsetDateTime`          | TIMESTAMP WITH TIME ZONE            |
/// | `time::Date`                    | DATE                                |
/// | `time::Time`                    | TIME                                |
/// | `jiff::civil::Date`             | DATE                                |
/// | `jiff::civil::DateTime`         | TIMESTAMP                           |
/// | `jiff::civil::Time`             | TIME                                |
/// | `jiff::Timestamp`               | TIMESTAMP WITH TIME ZONE            |
/// | `eui48::MacAddress`             | MACADDR                             |
/// | `geo_types::Point<f64>`         | POINT                               |
/// | `geo_types::Rect<f64>`          | BOX                                 |
/// | `geo_types::LineString<f64>`    | PATH                                |
/// | `serde_json::Value`             | JSON, JSONB                         |
/// | `uuid::Uuid`                    | UUID                                |
/// | `bit_vec::BitVec`               | BIT, VARBIT                         |
/// | `eui48::MacAddress`             | MACADDR                             |
/// | `cidr::InetCidr`                | CIDR                                |
/// | `cidr::InetAddr`                | INET                                |
/// | `smol_str::SmolStr`             | VARCHAR, CHAR(n), TEXT, CITEXT,     |
/// |                                 | NAME, UNKNOWN, LTREE, LQUERY,       |
/// |                                 | LTXTQUERY                           |
///
/// With `with-rust_decimal-1`, `NUMERIC` values must be exactly representable as
/// `rust_decimal::Decimal`. Values requiring rounding or exceeding its range
/// return an error. Fractional trailing zeros may be removed to fit the scale
/// without changing the value. For higher precision, use `bigdecimal::BigDecimal`
/// with `with-bigdecimal-0_4`.
///
/// # Nullability
///
/// In addition to the types listed above, `FromSql` is implemented for
/// `Option<T>` where `T` implements `FromSql`. An `Option<T>` represents a
/// nullable Kingbase value.
///
/// # Arrays
///
/// `FromSql` is implemented for `Vec<T>`, `Box<[T]>` and `[T; N]` where `T`
/// implements `FromSql`, and corresponds to one-dimensional Kingbase arrays.
///
/// **Note:** the impl for arrays only exist when the Cargo feature `array-impls`
/// is enabled.
pub trait FromSql<'a>: Sized {
    /// Creates a new value of this type from a buffer of data of the specified
    /// Kingbase `Type` in its binary format.
    ///
    /// The caller of this method is responsible for ensuring that this type
    /// is compatible with the Kingbase `Type`.
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn Error + Sync + Send>>;

    /// Creates a new value of this type from a `NULL` SQL value.
    ///
    /// The caller of this method is responsible for ensuring that this type
    /// is compatible with the Kingbase `Type`.
    ///
    /// The default implementation returns `Err(Box::new(WasNull))`.
    #[allow(unused_variables)]
    fn from_sql_null(ty: &Type) -> Result<Self, Box<dyn Error + Sync + Send>> {
        Err(Box::new(WasNull))
    }

    /// A convenience function that delegates to `from_sql` and `from_sql_null` depending on the
    /// value of `raw`.
    fn from_sql_nullable(
        ty: &Type,
        raw: Option<&'a [u8]>,
    ) -> Result<Self, Box<dyn Error + Sync + Send>> {
        match raw {
            Some(raw) => Self::from_sql(ty, raw),
            None => Self::from_sql_null(ty),
        }
    }

    /// Determines if a value of this type can be created from the specified
    /// Kingbase `Type`.
    fn accepts(ty: &Type) -> bool;
}

/// A trait for types which can be created from a Kingbase value without borrowing any data.
///
/// This is primarily useful for trait bounds on functions.
pub trait FromSqlOwned: for<'a> FromSql<'a> {}

impl<T> FromSqlOwned for T where T: for<'a> FromSql<'a> {}

impl<'a, T: FromSql<'a>> FromSql<'a> for Option<T> {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<Option<T>, Box<dyn Error + Sync + Send>> {
        <T as FromSql>::from_sql(ty, raw).map(Some)
    }

    fn from_sql_null(_: &Type) -> Result<Option<T>, Box<dyn Error + Sync + Send>> {
        Ok(None)
    }

    fn accepts(ty: &Type) -> bool {
        <T as FromSql>::accepts(ty)
    }
}

impl<'a, T: FromSql<'a>> FromSql<'a> for Vec<T> {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<Vec<T>, Box<dyn Error + Sync + Send>> {
        let member_type = match *ty.kind() {
            Kind::Array(ref member) => member,
            _ => panic!("expected array type"),
        };

        let array = types::array_from_sql(raw)?;
        if array.dimensions().count()? > 1 {
            return Err("array contains too many dimensions".into());
        }

        array
            .values()
            .map(|v| T::from_sql_nullable(member_type, v))
            .collect()
    }

    fn accepts(ty: &Type) -> bool {
        match *ty.kind() {
            Kind::Array(ref inner) => T::accepts(inner),
            _ => false,
        }
    }
}

#[cfg(feature = "array-impls")]
impl<'a, T: FromSql<'a>, const N: usize> FromSql<'a> for [T; N] {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn Error + Sync + Send>> {
        let member_type = match *ty.kind() {
            Kind::Array(ref member) => member,
            _ => panic!("expected array type"),
        };

        let array = types::array_from_sql(raw)?;
        if array.dimensions().count()? > 1 {
            return Err("array contains too many dimensions".into());
        }

        let mut values = array.values();
        let out = array_init::try_array_init(|i| {
            let v = values
                .next()?
                .ok_or_else(|| -> Box<dyn Error + Sync + Send> {
                    format!("too few elements in array (expected {N}, got {i})").into()
                })?;
            T::from_sql_nullable(member_type, v)
        })?;
        if values.next()?.is_some() {
            return Err(
                format!("excess elements in array (expected {N}, got more than that)",).into(),
            );
        }

        Ok(out)
    }

    fn accepts(ty: &Type) -> bool {
        match *ty.kind() {
            Kind::Array(ref inner) => T::accepts(inner),
            _ => false,
        }
    }
}

impl<'a, T: FromSql<'a>> FromSql<'a> for Box<T> {
    fn from_sql(ty: &Type, row: &'a [u8]) -> Result<Self, Box<dyn Error + Sync + Send>> {
        T::from_sql(ty, row).map(Box::new)
    }

    fn accepts(ty: &Type) -> bool {
        T::accepts(ty)
    }
}

impl<'a, T: FromSql<'a>> FromSql<'a> for Box<[T]> {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<Self, Box<dyn Error + Sync + Send>> {
        Vec::<T>::from_sql(ty, raw).map(Vec::into_boxed_slice)
    }

    fn accepts(ty: &Type) -> bool {
        Vec::<T>::accepts(ty)
    }
}

// kdb_raw allocates RAW and its array OIDs when the extension is installed.
// The dynamically discovered sys.raw base type has the BYTEA wire layout.
fn accepts_bytes(ty: &Type) -> bool {
    matches!(
        *ty,
        Type::BYTEA
            | Type::MYSQL_BINARY
            | Type::MYSQL_VARBINARY
            | Type::MYSQL_BLOB
            | Type::MYSQL_LONGBLOB
            | Type::MYSQL_MEDIUMBLOB
            | Type::MYSQL_TINYBLOB
            | Type::ORACLE_BLOB
            | Type::ORACLE_VARBINARY
            | Type::SQLSERVER_BINARY
            | Type::SQLSERVER_VARBINARY
            | Type::SQLSERVER_IMAGE
            | Type::SQLSERVER_ROWVERSION
    ) || (ty.schema() == "sys" && ty.name() == "raw" && matches!(ty.kind(), Kind::Simple))
}

impl<'a> FromSql<'a> for Vec<u8> {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<Vec<u8>, Box<dyn Error + Sync + Send>> {
        <&[u8] as FromSql>::from_sql(ty, raw).map(<[u8]>::to_vec)
    }

    fn accepts(ty: &Type) -> bool {
        accepts_bytes(ty)
    }
}

impl<'a> FromSql<'a> for &'a [u8] {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<&'a [u8], Box<dyn Error + Sync + Send>> {
        if *ty == Type::SQLSERVER_ROWVERSION && raw.len() != 8 {
            return Err("SQL Server ROWVERSION requires exactly 8 bytes".into());
        }
        Ok(types::bytea_from_sql(raw))
    }

    fn accepts(ty: &Type) -> bool {
        accepts_bytes(ty)
    }
}

impl<'a> FromSql<'a> for String {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<String, Box<dyn Error + Sync + Send>> {
        <&str as FromSql>::from_sql(ty, raw).map(ToString::to_string)
    }

    fn accepts(ty: &Type) -> bool {
        <&str as FromSql>::accepts(ty)
    }
}

impl<'a> FromSql<'a> for Box<str> {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<Box<str>, Box<dyn Error + Sync + Send>> {
        <&str as FromSql>::from_sql(ty, raw)
            .map(ToString::to_string)
            .map(String::into_boxed_str)
    }

    fn accepts(ty: &Type) -> bool {
        <&str as FromSql>::accepts(ty)
    }
}

impl<'a> FromSql<'a> for &'a str {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<&'a str, Box<dyn Error + Sync + Send>> {
        match *ty {
            ref ty if ty.name() == "ltree" => types::ltree_from_sql(raw),
            ref ty if ty.name() == "lquery" => types::lquery_from_sql(raw),
            ref ty if ty.name() == "ltxtquery" => types::ltxtquery_from_sql(raw),
            _ => types::text_from_sql(raw),
        }
    }

    fn accepts(ty: &Type) -> bool {
        matches!(
            *ty,
            Type::VARCHAR
                | Type::TEXT
                | Type::BPCHAR
                | Type::NAME
                | Type::UNKNOWN
                | Type::MYSQL_BPCHARBYTE
                | Type::MYSQL_VARCHARBYTE
                | Type::MYSQL_LONGTEXT
                | Type::MYSQL_MEDIUMTEXT
                | Type::MYSQL_TINYTEXT
                | Type::MYSQL_CLOB
                | Type::MYSQL_NCLOB
                | Type::ORACLE_UROWID
                | Type::ORACLE_CLOB
                | Type::ORACLE_NCLOB
                | Type::ORACLE_BPCHARBYTE
                | Type::ORACLE_VARCHARBYTE
        ) || matches!(ty.kind(), Kind::Enum(_) | Kind::Set)
            || ty == &Type::SQLSERVER_NVARCHAR
            || ty == &Type::SQLSERVER_NCHAR
            || ty == &Type::SQLSERVER_BPCHARBYTE
            || ty == &Type::SQLSERVER_VARCHARBYTE
            || ty == &Type::SQLSERVER_SYSNAME
            || ty == &Type::SQLSERVER_SYS_TEXT
            || ty == &Type::SQLSERVER_NTEXT
            || ty == &Type::ORACLE_BFILE
            || ty == &Type::XML
            || matches!(ty.name(), "citext" | "ltree" | "lquery" | "ltxtquery")
    }
}

impl<'a> FromSql<'a> for Cow<'a, str> {
    fn from_sql(ty: &Type, raw: &'a [u8]) -> Result<Cow<'a, str>, Box<dyn Error + Sync + Send>> {
        <&str as FromSql>::from_sql(ty, raw).map(Cow::Borrowed)
    }

    fn accepts(ty: &Type) -> bool {
        <&str as FromSql>::accepts(ty)
    }
}

macro_rules! simple_from {
    ($t:ty, $f:ident, $($expected:ident),+) => {
        impl<'a> FromSql<'a> for $t {
            fn from_sql(_: &Type, raw: &'a [u8]) -> Result<$t, Box<dyn Error + Sync + Send>> {
                types::$f(raw)
            }

            accepts!($($expected),+);
        }
    }
}

simple_from!(bool, bool_from_sql, BOOL, SQLSERVER_SYS_BIT, MYSQL_TINYINT);
simple_from!(i8, char_from_sql, CHAR, MYSQL_TINYINT, ORACLE_TINYINT);
simple_from!(i16, int2_from_sql, INT2, SQLSERVER_SMALLINT);

impl<'a> FromSql<'a> for u16 {
    fn from_sql(_: &Type, raw: &'a [u8]) -> Result<u16, Box<dyn Error + Sync + Send>> {
        Ok(u16::try_from(types::int4_from_sql(raw)?)?)
    }

    // Kingbase may report an integer domain's base type in RowDescription.
    accepts!(MYSQL_UNSIGNED_SMALLINT, INT4);
}

impl<'a> FromSql<'a> for i32 {
    fn from_sql(_: &Type, raw: &'a [u8]) -> Result<i32, Box<dyn Error + Sync + Send>> {
        types::int4_from_sql(raw)
    }

    fn accepts(ty: &Type) -> bool {
        matches!(
            *ty,
            Type::INT4
                | Type::SQLSERVER_INT
                | Type::MYSQL_INT1
                | Type::MYSQL_INT3
                | Type::MYSQL_MEDIUMINT
                | Type::MYSQL_MIDDLEINT
                | Type::MYSQL_YEAR
                | Type::MYSQL_UNSIGNED_TINYINT
                | Type::MYSQL_UNSIGNED_SMALLINT
                | Type::MYSQL_UNSIGNED_MEDIUMINT
        )
    }
}
simple_from!(u32, oid_from_sql, OID, MYSQL_UINT4);
impl<'a> FromSql<'a> for u64 {
    fn from_sql(_: &Type, raw: &'a [u8]) -> Result<u64, Box<dyn Error + Sync + Send>> {
        let bytes: [u8; 8] = raw
            .try_into()
            .map_err(|_| format!("invalid mysql uint8 length: {}", raw.len()))?;
        Ok(u64::from_be_bytes(bytes))
    }

    accepts!(MYSQL_UINT8);
}
simple_from!(i64, int8_from_sql, INT8, SQLSERVER_BIGINT);
simple_from!(f32, float4_from_sql, FLOAT4, SQLSERVER_REAL);
simple_from!(f64, float8_from_sql, FLOAT8, SQLSERVER_FLOAT);

impl<'a, S> FromSql<'a> for HashMap<String, Option<String>, S>
where
    S: Default + BuildHasher,
{
    fn from_sql(
        _: &Type,
        raw: &'a [u8],
    ) -> Result<HashMap<String, Option<String>, S>, Box<dyn Error + Sync + Send>> {
        types::hstore_from_sql(raw)?
            .map(|(k, v)| Ok((k.to_owned(), v.map(str::to_owned))))
            .collect()
    }

    fn accepts(ty: &Type) -> bool {
        ty.name() == "hstore"
    }
}

impl<'a> FromSql<'a> for SystemTime {
    fn from_sql(_: &Type, raw: &'a [u8]) -> Result<SystemTime, Box<dyn Error + Sync + Send>> {
        const OUT_OF_RANGE: &str = "timestamp is outside the range of SystemTime on this platform";
        let time = types::timestamp_from_sql(raw)?;

        // 1601-01-01 in microseconds relative to the database epoch (2000-01-01).
        // Older Windows Rust releases allowed checked subtraction before the FILETIME epoch.
        #[cfg(windows)]
        if time < -12_591_158_400_000_000 {
            return Err(OUT_OF_RANGE.into());
        }
        let epoch = UNIX_EPOCH + Duration::from_secs(TIME_SEC_CONVERSION);

        let negative = time < 0;
        let time = time.unsigned_abs();

        let secs = time / USEC_PER_SEC;
        let nsec = (time % USEC_PER_SEC) * NSEC_PER_USEC;
        let offset = Duration::new(secs, nsec as u32);

        if negative {
            epoch.checked_sub(offset)
        } else {
            epoch.checked_add(offset)
        }
        .ok_or_else(|| OUT_OF_RANGE.into())
    }

    accepts!(
        TIMESTAMP,
        TIMESTAMPTZ,
        MYSQL_DATETIME,
        MYSQL_SYS_TIMESTAMP,
        ORACLE_SYS_DATE,
        SQLSERVER_DATETIME,
        SQLSERVER_SMALLDATETIME
    );
}

impl<'a> FromSql<'a> for IpAddr {
    fn from_sql(_: &Type, raw: &'a [u8]) -> Result<IpAddr, Box<dyn Error + Sync + Send>> {
        let inet = types::inet_from_sql(raw)?;
        Ok(inet.addr())
    }

    accepts!(INET);
}

/// An enum representing the nullability of a Kingbase value.
pub enum IsNull {
    /// The value is NULL.
    Yes,
    /// The value is not NULL.
    No,
}

/// A trait for types that can be converted into Kingbase values.
///
/// # Types
///
/// The following implementations are provided by this crate, along with the
/// corresponding Kingbase types:
///
/// | Rust type                         | Kingbase type(s)                     |
/// |-----------------------------------|--------------------------------------|
/// | `bool`                            | BOOL                                 |
/// | `i8`                              | "char"                               |
/// | `i16`                             | SMALLINT, SMALLSERIAL                |
/// | `i32`                             | INT, SERIAL                          |
/// | `u32`                             | OID                                  |
/// | `i64`                             | BIGINT, BIGSERIAL                    |
/// | `f32`                             | REAL                                 |
/// | `f64`                             | DOUBLE PRECISION                     |
/// | `&str`/`String`                   | VARCHAR, CHAR(n), TEXT, CITEXT, NAME |
/// |                                   | LTREE, LQUERY, LTXTQUERY             |
/// | `&[u8]`/`Vec<u8>`/`[u8; N]`       | BYTEA                                |
/// | `HashMap<String, Option<String>>` | HSTORE                               |
/// | `SystemTime`                      | TIMESTAMP, TIMESTAMP WITH TIME ZONE  |
/// | `IpAddr`                          | INET                                 |
///
/// KingbaseES MySQL `sys.date` uses [`kingbase::MySqlDate`] for its full finite
/// range. Third-party date types do not accept that KingbaseES type.
///
/// In addition, some implementations are provided for types in third party
/// crates. These are disabled by default; to opt into one of these
/// implementations, activate the Cargo feature corresponding to the crate's
/// name prefixed by `with-`. For example, the `with-serde_json-1` feature enables
/// the implementation for the `serde_json::Value` type.
///
/// | Rust type                       | Kingbase type(s)                    |
/// |---------------------------------|-------------------------------------|
/// | `chrono::NaiveDateTime`         | TIMESTAMP                           |
/// | `chrono::DateTime<Utc>`         | TIMESTAMP WITH TIME ZONE            |
/// | `chrono::DateTime<Local>`       | TIMESTAMP WITH TIME ZONE            |
/// | `chrono::DateTime<FixedOffset>` | TIMESTAMP WITH TIME ZONE            |
/// | `chrono::NaiveDate`             | DATE                                |
/// | `chrono::NaiveTime`             | TIME                                |
/// | `cidr::IpCidr`                  | CIDR                                |
/// | `cidr::IpInet`                  | INET                                |
/// | `time::PrimitiveDateTime`       | TIMESTAMP                           |
/// | `time::OffsetDateTime`          | TIMESTAMP WITH TIME ZONE            |
/// | `time::Date`                    | DATE                                |
/// | `time::Time`                    | TIME                                |
/// | `eui48::MacAddress`             | MACADDR                             |
/// | `geo_types::Point<f64>`         | POINT                               |
/// | `geo_types::Rect<f64>`          | BOX                                 |
/// | `geo_types::LineString<f64>`    | PATH                                |
/// | `serde_json::Value`             | JSON, JSONB                         |
/// | `uuid::Uuid`                    | UUID                                |
/// | `bit_vec::BitVec`               | BIT, VARBIT                         |
/// | `eui48::MacAddress`             | MACADDR                             |
///
/// # Nullability
///
/// In addition to the types listed above, `ToSql` is implemented for
/// `Option<T>` where `T` implements `ToSql`. An `Option<T>` represents a
/// nullable Kingbase value.
///
/// # Arrays
///
/// `ToSql` is implemented for `[u8; N]`, `Vec<T>`, `&[T]`, `Box<[T]>` and `[T; N]`
/// where `T` implements `ToSql` and `N` is const usize, and corresponds to one-dimensional
/// Kingbase arrays with an index offset of 1.
/// To make conversion work correctly for `WHERE ... IN` clauses, for example
/// `WHERE col IN ($1)`, you may instead have to use the construct
/// `WHERE col = ANY ($1)` which expects an array.
///
/// **Note:** the impl for arrays only exist when the Cargo feature `array-impls`
/// is enabled.
pub trait ToSql: fmt::Debug {
    /// Converts the value of `self` into the binary format of the specified
    /// Kingbase `Type`, appending it to `out`.
    ///
    /// The caller of this method is responsible for ensuring that this type
    /// is compatible with the Kingbase `Type`.
    ///
    /// The return value indicates if this value should be represented as
    /// `NULL`. If this is the case, implementations **must not** write
    /// anything to `out`.
    fn to_sql(&self, ty: &Type, out: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>>
    where
        Self: Sized;

    /// Determines if a value of this type can be converted to the specified
    /// Kingbase `Type`.
    fn accepts(ty: &Type) -> bool
    where
        Self: Sized;

    /// An adaptor method used internally by Rust-Kingbase.
    ///
    /// *All* implementations of this method should be generated by the
    /// `to_sql_checked!()` macro.
    fn to_sql_checked(
        &self,
        ty: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn Error + Sync + Send>>;

    /// Specify the encode format
    fn encode_format(&self, _ty: &Type) -> Format {
        Format::Binary
    }
}

/// Supported Kingbase message format types
///
/// Using Text format in a message assumes a Kingbase `SERVER_ENCODING` of `UTF8`
#[derive(Clone, Copy, Debug)]
pub enum Format {
    /// Text format (UTF-8)
    Text,
    /// Compact, typed binary format
    Binary,
}

impl<T> ToSql for &T
where
    T: ToSql,
{
    fn to_sql(
        &self,
        ty: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        (*self).to_sql(ty, out)
    }

    fn accepts(ty: &Type) -> bool {
        T::accepts(ty)
    }

    fn encode_format(&self, ty: &Type) -> Format {
        (*self).encode_format(ty)
    }

    to_sql_checked!();
}

impl<T: ToSql> ToSql for Option<T> {
    fn to_sql(
        &self,
        ty: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        match *self {
            Some(ref val) => val.to_sql(ty, out),
            None => Ok(IsNull::Yes),
        }
    }

    fn accepts(ty: &Type) -> bool {
        <T as ToSql>::accepts(ty)
    }

    fn encode_format(&self, ty: &Type) -> Format {
        match self {
            Some(val) => val.encode_format(ty),
            None => Format::Binary,
        }
    }

    to_sql_checked!();
}

impl<T: ToSql> ToSql for &[T] {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        let member_type = match *ty.kind() {
            Kind::Array(ref member) => member,
            _ => panic!("expected array type"),
        };

        // Arrays are normally one indexed by default but oidvector and int2vector *require* zero indexing
        let lower_bound = match *ty {
            Type::OID_VECTOR | Type::INT2_VECTOR => 0,
            _ => 1,
        };

        let dimension = ArrayDimension {
            len: downcast(self.len())?,
            lower_bound,
        };

        types::array_to_sql(
            Some(dimension),
            member_type.oid(),
            self.iter(),
            |e, w| match e.to_sql(member_type, w)? {
                IsNull::No => Ok(kingbase_protocol::IsNull::No),
                IsNull::Yes => Ok(kingbase_protocol::IsNull::Yes),
            },
            w,
        )?;
        Ok(IsNull::No)
    }

    fn accepts(ty: &Type) -> bool {
        match *ty.kind() {
            Kind::Array(ref member) => T::accepts(member),
            _ => false,
        }
    }

    to_sql_checked!();
}

impl ToSql for &[u8] {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        if *ty == Type::SQLSERVER_ROWVERSION && self.len() != 8 {
            return Err("SQL Server ROWVERSION requires exactly 8 bytes".into());
        }
        types::bytea_to_sql(self, w);
        Ok(IsNull::No)
    }

    fn accepts(ty: &Type) -> bool {
        accepts_bytes(ty)
    }

    to_sql_checked!();
}

#[cfg(feature = "array-impls")]
impl<const N: usize> ToSql for [u8; N] {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        <&[u8] as ToSql>::to_sql(&&self[..], ty, w)
    }

    fn accepts(ty: &Type) -> bool {
        accepts_bytes(ty)
    }

    to_sql_checked!();
}

#[cfg(feature = "array-impls")]
impl<T: ToSql, const N: usize> ToSql for [T; N] {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        <&[T] as ToSql>::to_sql(&&self[..], ty, w)
    }

    fn accepts(ty: &Type) -> bool {
        <&[T] as ToSql>::accepts(ty)
    }

    to_sql_checked!();
}

impl<T: ToSql> ToSql for Vec<T> {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        <&[T] as ToSql>::to_sql(&&**self, ty, w)
    }

    fn accepts(ty: &Type) -> bool {
        <&[T] as ToSql>::accepts(ty)
    }

    to_sql_checked!();
}

impl<T: ToSql> ToSql for Box<T> {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        <&T as ToSql>::to_sql(&&**self, ty, w)
    }

    fn accepts(ty: &Type) -> bool {
        <&T as ToSql>::accepts(ty)
    }

    to_sql_checked!();
}

impl<T: ToSql> ToSql for Box<[T]> {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        <&[T] as ToSql>::to_sql(&&**self, ty, w)
    }

    fn accepts(ty: &Type) -> bool {
        <&[T] as ToSql>::accepts(ty)
    }

    to_sql_checked!();
}

impl ToSql for Cow<'_, [u8]> {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        <&[u8] as ToSql>::to_sql(&self.as_ref(), ty, w)
    }

    fn accepts(ty: &Type) -> bool {
        <&[u8] as ToSql>::accepts(ty)
    }

    to_sql_checked!();
}

impl ToSql for Vec<u8> {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        <&[u8] as ToSql>::to_sql(&&**self, ty, w)
    }

    fn accepts(ty: &Type) -> bool {
        <&[u8] as ToSql>::accepts(ty)
    }

    to_sql_checked!();
}

impl ToSql for &str {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        if is_jsonb(ty) {
            w.put_u8(1);
        }
        match ty.name() {
            "ltree" => types::ltree_to_sql(self, w),
            "lquery" => types::lquery_to_sql(self, w),
            "ltxtquery" => types::ltxtquery_to_sql(self, w),
            _ => types::text_to_sql(self, w),
        }
        Ok(IsNull::No)
    }

    fn accepts(ty: &Type) -> bool {
        matches!(
            *ty,
            Type::VARCHAR
                | Type::TEXT
                | Type::JSON
                | Type::BPCHAR
                | Type::NAME
                | Type::UNKNOWN
                | Type::MYSQL_BPCHARBYTE
                | Type::MYSQL_VARCHARBYTE
                | Type::MYSQL_LONGTEXT
                | Type::MYSQL_MEDIUMTEXT
                | Type::MYSQL_TINYTEXT
                | Type::MYSQL_CLOB
                | Type::MYSQL_NCLOB
                | Type::ORACLE_UROWID
                | Type::ORACLE_CLOB
                | Type::ORACLE_NCLOB
                | Type::ORACLE_BPCHARBYTE
                | Type::ORACLE_VARCHARBYTE
        ) || is_jsonb(ty)
            || matches!(ty.kind(), Kind::Enum(_) | Kind::Set)
            || ty == &Type::SQLSERVER_NVARCHAR
            || ty == &Type::SQLSERVER_NCHAR
            || ty == &Type::SQLSERVER_BPCHARBYTE
            || ty == &Type::SQLSERVER_VARCHARBYTE
            || ty == &Type::SQLSERVER_SYSNAME
            || ty == &Type::SQLSERVER_SYS_TEXT
            || ty == &Type::SQLSERVER_NTEXT
            || ty == &Type::ORACLE_BFILE
            || ty == &Type::XML
            || matches!(ty.name(), "citext" | "ltree" | "lquery" | "ltxtquery")
    }

    to_sql_checked!();
}

fn is_jsonb(ty: &Type) -> bool {
    matches!(*ty, Type::JSONB | Type::MYSQL_SYS_JSON | Type::MYSQL_JSON)
}

impl ToSql for Cow<'_, str> {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        <&str as ToSql>::to_sql(&self.as_ref(), ty, w)
    }

    fn accepts(ty: &Type) -> bool {
        <&str as ToSql>::accepts(ty)
    }

    to_sql_checked!();
}

impl ToSql for String {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        <&str as ToSql>::to_sql(&&**self, ty, w)
    }

    fn accepts(ty: &Type) -> bool {
        <&str as ToSql>::accepts(ty)
    }

    to_sql_checked!();
}

impl ToSql for Box<str> {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        <&str as ToSql>::to_sql(&&**self, ty, w)
    }

    fn accepts(ty: &Type) -> bool {
        <&str as ToSql>::accepts(ty)
    }

    to_sql_checked!();
}

macro_rules! simple_to {
    ($t:ty, $f:ident, $($expected:ident),+) => {
        impl ToSql for $t {
            fn to_sql(&self,
                      _: &Type,
                      w: &mut BytesMut)
                      -> Result<IsNull, Box<dyn Error + Sync + Send>> {
                types::$f(*self, w);
                Ok(IsNull::No)
            }

            accepts!($($expected),+);

            to_sql_checked!();
        }
    }
}

simple_to!(bool, bool_to_sql, BOOL, SQLSERVER_SYS_BIT, MYSQL_TINYINT);
simple_to!(i8, char_to_sql, CHAR, MYSQL_TINYINT, ORACLE_TINYINT);
simple_to!(i16, int2_to_sql, INT2, SQLSERVER_SMALLINT);

impl ToSql for u16 {
    fn to_sql(&self, _: &Type, out: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        types::int4_to_sql(i32::from(*self), out);
        Ok(IsNull::No)
    }

    accepts!(MYSQL_UNSIGNED_SMALLINT, INT4);
    to_sql_checked!();
}

impl ToSql for i32 {
    fn to_sql(&self, ty: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        if accepts_mysql_integer(ty) {
            return encode_mysql_integer(i64::from(*self), ty, w);
        }
        types::int4_to_sql(*self, w);
        Ok(IsNull::No)
    }

    fn accepts(ty: &Type) -> bool {
        matches!(*ty, Type::INT4 | Type::SQLSERVER_INT) || accepts_mysql_integer(ty)
    }

    to_sql_checked!();
}
simple_to!(u32, oid_to_sql, OID, MYSQL_UINT4);
impl ToSql for u64 {
    fn to_sql(&self, _: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        w.put_u64(*self);
        Ok(IsNull::No)
    }

    accepts!(MYSQL_UINT8);

    to_sql_checked!();
}
fn mysql_int4_range(ty: &Type) -> Option<(i32, i32)> {
    match *ty {
        Type::MYSQL_INT1 => Some((-128, 127)),
        Type::MYSQL_INT3 | Type::MYSQL_MEDIUMINT | Type::MYSQL_MIDDLEINT => {
            Some((-8_388_608, 8_388_607))
        }
        Type::MYSQL_UNSIGNED_TINYINT => Some((0, 255)),
        Type::MYSQL_UNSIGNED_SMALLINT => Some((0, 65_535)),
        Type::MYSQL_UNSIGNED_MEDIUMINT => Some((0, 16_777_215)),
        _ => None,
    }
}

fn accepts_mysql_integer(ty: &Type) -> bool {
    matches!(
        *ty,
        Type::MYSQL_TINYINT | Type::BOOL | Type::MYSQL_SYS_BIT | Type::MYSQL_YEAR
    ) || mysql_int4_range(ty).is_some()
}

fn encode_mysql_integer(
    value: i64,
    ty: &Type,
    out: &mut BytesMut,
) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
    match *ty {
        Type::MYSQL_TINYINT => types::char_to_sql(i8::try_from(value)?, out),
        Type::BOOL => match value {
            0 => types::bool_to_sql(false, out),
            1 => types::bool_to_sql(true, out),
            _ => return Err("integer BOOL parameters require 0 or 1".into()),
        },
        Type::MYSQL_SYS_BIT => {
            let value = u64::try_from(value)?;
            let width = u64::from((u64::BITS - value.leading_zeros()).max(1));
            return kingbase::MySqlBit::from_u64(width, value)?.to_sql(ty, out);
        }
        Type::MYSQL_YEAR => {
            return kingbase::MySqlYear::new(i32::try_from(value)?)?.to_sql(ty, out);
        }
        _ => {
            let (min, max) = mysql_int4_range(ty).expect("expected a MySQL INT4 domain");
            let value = i32::try_from(value)?;
            if !(min..=max).contains(&value) {
                return Err(format!("integer value out of range for {}", ty.name()).into());
            }
            types::int4_to_sql(value, out);
        }
    }
    Ok(IsNull::No)
}

impl ToSql for i64 {
    fn to_sql(
        &self,
        ty: &Type,
        out: &mut BytesMut,
    ) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        if accepts_mysql_integer(ty) {
            return encode_mysql_integer(*self, ty, out);
        }
        if *ty == Type::INT4 {
            types::int4_to_sql(i32::try_from(*self)?, out);
        } else {
            types::int8_to_sql(*self, out);
        }
        Ok(IsNull::No)
    }

    fn accepts(ty: &Type) -> bool {
        matches!(*ty, Type::INT8 | Type::SQLSERVER_BIGINT | Type::INT4) || accepts_mysql_integer(ty)
    }

    to_sql_checked!();
}
simple_to!(f32, float4_to_sql, FLOAT4, SQLSERVER_REAL);
simple_to!(f64, float8_to_sql, FLOAT8, SQLSERVER_FLOAT);

impl<H> ToSql for HashMap<String, Option<String>, H>
where
    H: BuildHasher,
{
    fn to_sql(&self, _: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        types::hstore_to_sql(
            self.iter().map(|(k, v)| (&**k, v.as_ref().map(|v| &**v))),
            w,
        )?;
        Ok(IsNull::No)
    }

    fn accepts(ty: &Type) -> bool {
        ty.name() == "hstore"
    }

    to_sql_checked!();
}

impl ToSql for SystemTime {
    fn to_sql(&self, _: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        let epoch = UNIX_EPOCH + Duration::from_secs(TIME_SEC_CONVERSION);

        let to_usec = |d: Duration| {
            i128::from(d.as_secs()) * i128::from(USEC_PER_SEC)
                + i128::from(d.subsec_nanos()) / i128::from(NSEC_PER_USEC)
        };

        let time = match self.duration_since(epoch) {
            Ok(duration) => to_usec(duration),
            Err(e) => -to_usec(e.duration()),
        };
        let time = i64::try_from(time)
            .map_err(|_| "SystemTime value out of range for timestamp encoding")?;

        types::timestamp_to_sql(time, w);
        Ok(IsNull::No)
    }

    accepts!(
        TIMESTAMP,
        TIMESTAMPTZ,
        MYSQL_DATETIME,
        MYSQL_SYS_TIMESTAMP,
        ORACLE_SYS_DATE,
        SQLSERVER_DATETIME,
        SQLSERVER_SMALLDATETIME
    );

    to_sql_checked!();
}

impl ToSql for IpAddr {
    fn to_sql(&self, _: &Type, w: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        let netmask = match self {
            IpAddr::V4(_) => 32,
            IpAddr::V6(_) => 128,
        };
        types::inet_to_sql(*self, netmask, w);
        Ok(IsNull::No)
    }

    accepts!(INET);

    to_sql_checked!();
}

fn downcast(len: usize) -> Result<i32, Box<dyn Error + Sync + Send>> {
    if len > i32::MAX as usize {
        Err("value too large to transmit".into())
    } else {
        Ok(len as i32)
    }
}

mod sealed {
    pub trait Sealed {}
}

/// A trait used by clients to abstract over `&dyn ToSql` and `T: ToSql`.
///
/// This cannot be implemented outside of this crate.
pub trait BorrowToSql: sealed::Sealed {
    /// Returns a reference to `self` as a `ToSql` trait object.
    fn borrow_to_sql(&self) -> &dyn ToSql;
}

impl sealed::Sealed for &dyn ToSql {}

impl BorrowToSql for &dyn ToSql {
    #[inline]
    fn borrow_to_sql(&self) -> &dyn ToSql {
        *self
    }
}

impl sealed::Sealed for Box<dyn ToSql + Sync + '_> {}

impl BorrowToSql for Box<dyn ToSql + Sync + '_> {
    #[inline]
    fn borrow_to_sql(&self) -> &dyn ToSql {
        self.as_ref()
    }
}

impl sealed::Sealed for Box<dyn ToSql + Sync + Send + '_> {}
impl BorrowToSql for Box<dyn ToSql + Sync + Send + '_> {
    #[inline]
    fn borrow_to_sql(&self) -> &dyn ToSql {
        self.as_ref()
    }
}

impl sealed::Sealed for &(dyn ToSql + Sync) {}

/// In async contexts it is sometimes necessary to have the additional
/// Sync requirement on parameters for queries since this enables the
/// resulting Futures to be Send, hence usable in, e.g., tokio::spawn.
/// This instance is provided for those cases.
impl BorrowToSql for &(dyn ToSql + Sync) {
    #[inline]
    fn borrow_to_sql(&self) -> &dyn ToSql {
        *self
    }
}

impl<T> sealed::Sealed for T where T: ToSql {}

impl<T> BorrowToSql for T
where
    T: ToSql,
{
    #[inline]
    fn borrow_to_sql(&self) -> &dyn ToSql {
        self
    }
}
