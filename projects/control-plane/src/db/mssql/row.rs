//! Rows as the records of the interfaces.

use mssql_rs::{ColumnValues, Row};
use serde::de::DeserializeOwned;
use time::PrimitiveDateTime;
use uuid::Uuid;

use crate::db::records::records;
use crate::db::*;

pub trait Record: Sized {
    fn read(row: &Row) -> Result<Self>;
}

/// A document in a column with text.
pub struct Json<T>(pub T);

/// `None` when the column has another type, or null.
pub trait Column: Sized {
    fn read(row: &Row, index: usize) -> Option<Self>;
}

macro_rules! columns {
    ($($type:ty)*) => {$(
        impl Column for $type {
            fn read(row: &Row, index: usize) -> Option<Self> {
                row.try_get(index).ok().flatten()
            }
        }
    )*};
}
columns!(bool i32 f64 Uuid Vec<u8>);

impl Column for i64 {
    fn read(row: &Row, index: usize) -> Option<Self> {
        let number = row.try_get(index).ok().flatten();
        number.or_else(|| i32::read(row, index).map(Self::from))
    }
}

/// Some are stored as UTF-8 bytes.
impl Column for String {
    fn read(row: &Row, index: usize) -> Option<Self> {
        let text = row.try_get(index).ok().flatten();
        text.or_else(|| Self::from_utf8(Column::read(row, index)?).ok())
    }
}

impl<T: DeserializeOwned> Column for Json<T> {
    fn read(row: &Row, index: usize) -> Option<Self> {
        let text: &str = row.try_get(index).ok().flatten()?;
        serde_json::from_str(text).ok().map(Self)
    }
}

/// The database has all times in UTC.
impl Column for Timestamp {
    fn read(row: &Row, index: usize) -> Option<Self> {
        let at: PrimitiveDateTime = row.try_get(index).ok().flatten()?;
        Some(Self::from_unix_micros(at.assume_utc().unix_timestamp_nanos() / 1_000))
    }
}

impl<T: Column> Column for Option<T> {
    fn read(row: &Row, index: usize) -> Option<Self> {
        match row.raw_value(index)? {
            ColumnValues::Null => Some(None),
            _ => T::read(row, index).map(Some),
        }
    }
}

fn at<T: Column>(row: &Row, index: usize) -> Result<T> {
    let unusable = || Error::Other(format!("column {index} has an unexpected value"));
    T::read(row, index).ok_or_else(unusable)
}

fn named<T: Column>(row: &Row, name: &str) -> Result<T> {
    let index = row.column_index(name);
    let value = index.and_then(|index| T::read(row, index));
    value.ok_or_else(|| Error::Other(format!("column {name} is missing or unusable")))
}

macro_rules! scalars {
    ($($type:ty)*) => {$(
        impl Record for $type {
            fn read(row: &Row) -> Result<Self> {
                at(row, 0)
            }
        }
    )*};
}
scalars!(bool i64 String Uuid Vec<u8> Option<String> Option<Uuid>);

impl<T: DeserializeOwned> Record for Json<T> {
    fn read(row: &Row) -> Result<Self> {
        at(row, 0)
    }
}

macro_rules! tuples {
    ($(($($type:ident $index:tt)*))*) => {$(
        impl<$($type: Column),*> Record for ($($type,)*) {
            fn read(row: &Row) -> Result<Self> {
                Ok(($(at::<$type>(row, $index)?,)*))
            }
        }
    )*};
}
tuples!((A 0 B 1) (A 0 B 1 C 2) (A 0 B 1 C 2 D 3) (A 0 B 1 C 2 D 3 E 4));

/// See `records`.
macro_rules! record {
    ($($type:ident { $($field:ident),* }
        $(lists { $($list:ident),* })? $(json { $($json:ident),* })?
        $(optional { $($optional:ident),* })? $(flatten { $($inner:ident),* })?;)*) => {$(
        impl Record for $type {
            fn read(row: &Row) -> Result<Self> {
                Ok(Self {
                    $($field: named(row, stringify!($field))?,)*
                    $($($list: named::<Json<_>>(row, stringify!($list))?.0,)*)?
                    $($($json: named::<Json<_>>(row, stringify!($json))?.0,)*)?
                    $($($optional: named::<Option<Json<_>>>(row, stringify!($optional))?
                        .map(|value| value.0),)*)?
                    $($($inner: Record::read(row)?,)*)?
                })
            }
        }
    )*};
}
records!(record);
