use serde::de::DeserializeOwned;
use serde_json::Value;
use sqlx::Row as _;
use sqlx::postgres::PgRow;
use uuid::Uuid;

use super::{Json, Result};

pub enum Row {
    Postgres(PgRow),
}

/// A value of one column.
pub trait Column: Sized {
    fn read(row: &Row, index: usize) -> Result<Self>;
}

macro_rules! column {
    ($($type:ty)*) => {$(
        impl Column for $type {
            fn read(row: &Row, index: usize) -> Result<Self> {
                match row {
                    Row::Postgres(row) => Ok(row.try_get(index)?),
                }
            }
        }

        impl Column for Option<$type> {
            fn read(row: &Row, index: usize) -> Result<Self> {
                match row {
                    Row::Postgres(row) => Ok(row.try_get(index)?),
                }
            }
        }
    )*};
}
column!(bool i32 i64 f64 String Vec<u8> Uuid Value Vec<String>);

impl<T: DeserializeOwned> Column for Json<T> {
    fn read(row: &Row, index: usize) -> Result<Self> {
        match row {
            Row::Postgres(row) => Ok(Self(row.try_get::<sqlx::types::Json<T>, _>(index)?.0)),
        }
    }
}

impl<T: DeserializeOwned> Column for Option<Json<T>> {
    fn read(row: &Row, index: usize) -> Result<Self> {
        match row {
            Row::Postgres(row) => {
                let value: Option<sqlx::types::Json<T>> = row.try_get(index)?;
                Ok(value.map(|v| Json(v.0)))
            }
        }
    }
}

pub trait FromRow: Sized {
    fn from_row(row: &Row) -> Result<Self>;
}

macro_rules! tuples {
    ($(($($type:ident $index:tt),*))*) => {$(
        impl<$($type: Column),*> FromRow for ($($type,)*) {
            fn from_row(row: &Row) -> Result<Self> {
                Ok(($($type::read(row, $index)?,)*))
            }
        }
    )*};
}
tuples! {
    (A 0)
    (A 0, B 1)
    (A 0, B 1, C 2)
    (A 0, B 1, C 2, D 3)
    (A 0, B 1, C 2, D 3, E 4)
    (A 0, B 1, C 2, D 3, E 4, F 5)
    (A 0, B 1, C 2, D 3, E 4, F 5, G 6)
}
