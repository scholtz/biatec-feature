use serde::de::DeserializeOwned;
use serde_json::value::RawValue;
use serde_json::{Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{Column as _, Row as _, TypeInfo as _, ValueRef as _};
use time::{Date, OffsetDateTime, PrimitiveDateTime};
use uuid::Uuid;

use super::{Error, Json, Result};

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

/// A row as a JSON object with the names of the columns. The statement has to name them
/// too: with `select *` a column that the next version adds would break this one, which
/// still runs during an upgrade, and secrets such as `password_hash` would get into answers.
impl FromRow for Value {
    fn from_row(row: &Row) -> Result<Self> {
        let mut object = Map::new();
        for (name, cell) in cells(row)? {
            let value = match cell {
                Cell::Value(value) => value,
                Cell::Text(text) => serde_json::from_str(text)?,
            };
            object.insert(name.to_owned(), value);
        }
        Ok(Self::Object(object))
    }
}

/// The same object as text, for long lists: as values they need many times the memory.
pub struct RawJson(pub String);

impl FromRow for RawJson {
    fn from_row(row: &Row) -> Result<Self> {
        let mut object = String::from("{");
        for (name, cell) in cells(row)? {
            if object.len() > 1 {
                object.push(',');
            }
            object.push_str(&serde_json::to_string(name)?);
            object.push(':');
            match cell {
                Cell::Value(value) => object.push_str(&value.to_string()),
                Cell::Text(text) => object.push_str(text),
            }
        }
        object.push('}');
        Ok(Self(object))
    }
}

enum Cell<'r> {
    Value(Value),
    /// JSON as it is stored.
    Text(&'r str),
}

fn cells(row: &Row) -> Result<Vec<(&str, Cell<'_>)>> {
    let Row::Postgres(row) = row;
    let mut cells = Vec::with_capacity(row.columns().len());
    for (index, column) in row.columns().iter().enumerate() {
        let value: Option<Value> = match column.type_info().name() {
            "JSONB" => {
                let json: Option<sqlx::types::Json<&RawValue>> = row.try_get(index)?;
                let cell = json.map_or(Cell::Value(Value::Null), |json| Cell::Text(json.0.get()));
                cells.push((column.name(), cell));
                continue;
            }
            "BOOL" => row.try_get::<Option<bool>, _>(index)?.map(Value::from),
            "INT4" => row.try_get::<Option<i32>, _>(index)?.map(Value::from),
            "INT8" => row.try_get::<Option<i64>, _>(index)?.map(Value::from),
            "FLOAT8" => row.try_get::<Option<f64>, _>(index)?.map(Value::from),
            "TEXT" => row.try_get::<Option<String>, _>(index)?.map(Value::from),
            "TEXT[]" => row.try_get::<Option<Vec<String>>, _>(index)?.map(Value::from),
            "UUID" => row.try_get::<Option<Uuid>, _>(index)?.map(|id| id.to_string().into()),
            "DATE" => row.try_get::<Option<Date>, _>(index)?.map(|day| day.to_string().into()),
            "TIMESTAMPTZ" => {
                let at = row.try_get_raw(index)?;
                match at.is_null() {
                    true => None,
                    false => Some(timestamp(since_2000(at.as_bytes())?).into()),
                }
            }
            other => {
                let name = column.name();
                return Err(Error::Other(format!("column {name} has the type {other}")));
            }
        };
        cells.push((column.name(), Cell::Value(value.unwrap_or(Value::Null))));
    }
    Ok(cells)
}

/// PostgreSQL sends microseconds. It knows years after 9999, `time` does not: a token
/// that expires so late is still shown.
fn since_2000(bytes: Result<&[u8], sqlx::error::BoxDynError>) -> Result<OffsetDateTime> {
    let micros = bytes.ok().and_then(|bytes| bytes.try_into().ok()).map(i64::from_be_bytes);
    let micros = micros.ok_or_else(|| Error::Other("a timestamp in another form".into()))?;
    let since_1970 = i128::from(micros) + 946_684_800_000_000;
    let last = PrimitiveDateTime::MAX.assume_utc();
    Ok(OffsetDateTime::from_unix_timestamp_nanos(since_1970 * 1_000).unwrap_or(last))
}

/// The form that PostgreSQL uses in JSON, in UTC.
fn timestamp(at: OffsetDateTime) -> String {
    let at = at.to_offset(time::UtcOffset::UTC);
    let (hour, minute, second, micros) = at.time().as_hms_micro();
    let fraction = match micros {
        0 => String::new(),
        micros => format!(".{micros:06}").trim_end_matches('0').to_owned(),
    };
    format!("{}T{hour:02}:{minute:02}:{second:02}{fraction}+00:00", at.date())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_have_the_form_of_postgresql() {
        let at = |nanos| timestamp(OffsetDateTime::from_unix_timestamp_nanos(nanos).unwrap());
        assert_eq!(at(0), "1970-01-01T00:00:00+00:00");
        assert_eq!(at(1_500_000_000), "1970-01-01T00:00:01.5+00:00");
        assert_eq!(at(1_000_010_000), "1970-01-01T00:00:01.00001+00:00");
        let sent = |micros: i64| timestamp(since_2000(Ok(&micros.to_be_bytes())).unwrap());
        assert_eq!(sent(-1), "1999-12-31T23:59:59.999999+00:00");
        assert_eq!(sent(400_000_000_000_000_000), "9999-12-31T23:59:59.999999+00:00");
    }
}
