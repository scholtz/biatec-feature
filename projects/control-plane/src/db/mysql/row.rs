//! Rows as the records of the interfaces.

use sqlx::error::BoxDynError;
use sqlx::mysql::{MySqlRow, MySqlTypeInfo, MySqlValueRef};
use sqlx::types::Json;
use sqlx::types::time::PrimitiveDateTime;
use sqlx::{Decode, FromRow, Row, Type};

use crate::db::records::records;
use crate::db::*;

impl Type<sqlx::MySql> for Timestamp {
    fn type_info() -> MySqlTypeInfo {
        <PrimitiveDateTime as Type<sqlx::MySql>>::type_info()
    }
}

/// Every connection uses UTC.
impl Decode<'_, sqlx::MySql> for Timestamp {
    fn decode(value: MySqlValueRef<'_>) -> Result<Self, BoxDynError> {
        let at = <PrimitiveDateTime as Decode<sqlx::MySql>>::decode(value)?.assume_utc();
        Ok(Self::from_unix_micros(at.unix_timestamp_nanos() / 1_000))
    }
}

/// See `records`.
macro_rules! record {
    ($($type:ident { $($field:ident),* }
        $(lists { $($list:ident),* })? $(json { $($json:ident),* })?
        $(optional { $($optional:ident),* })? $(flatten { $($inner:ident),* })?;)*) => {$(
        impl FromRow<'_, MySqlRow> for $type {
            fn from_row(row: &MySqlRow) -> sqlx::Result<Self> {
                Ok(Self {
                    $($field: row.try_get(stringify!($field))?,)*
                    $($($list: row.try_get::<Json<_>, _>(stringify!($list))?.0,)*)?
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
