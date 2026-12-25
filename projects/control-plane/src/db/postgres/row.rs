//! Rows as the records of the interfaces.

use sqlx::error::BoxDynError;
use sqlx::postgres::{PgRow, PgTypeInfo, PgValueFormat, PgValueRef};
use sqlx::types::Json;
use sqlx::{Decode, FromRow, Postgres, Row, Type};

use crate::db::records::records;
use crate::db::*;

const YEAR_2000: i128 = 946_684_800_000_000;

impl Type<Postgres> for Timestamp {
    fn type_info() -> PgTypeInfo {
        PgTypeInfo::with_name("timestamptz")
    }
}

/// PostgreSQL sends microseconds since 2000.
impl Decode<'_, Postgres> for Timestamp {
    fn decode(value: PgValueRef<'_>) -> Result<Self, BoxDynError> {
        if value.format() != PgValueFormat::Binary {
            return Err("a timestamp as text".into());
        }
        let micros = i64::from_be_bytes(value.as_bytes()?.try_into()?);
        Ok(Self::from_unix_micros(YEAR_2000 + i128::from(micros)))
    }
}

/// See `records`.
macro_rules! record {
    ($($type:ident { $($field:ident),* }
        $(lists { $($list:ident),* })? $(json { $($json:ident),* })?
        $(optional { $($optional:ident),* })? $(flatten { $($inner:ident),* })?;)*) => {$(
        impl FromRow<'_, PgRow> for $type {
            fn from_row(row: &PgRow) -> sqlx::Result<Self> {
                Ok(Self {
                    $($field: row.try_get(stringify!($field))?,)*
                    $($($list: row.try_get(stringify!($list))?,)*)?
                    $($($json: row.try_get::<Json<_>, _>(stringify!($json))?.0,)*)?
                    $($($optional: row
                        .try_get::<Option<Json<_>>, _>(stringify!($optional))?
                        .map(|value| value.0),)*)?
                    $($($inner: FromRow::from_row(row)?,)*)?
                })
            }
        }
    )*};
}
records!(record);
