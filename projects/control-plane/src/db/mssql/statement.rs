use mssql_rs::Row;
use mssql_tds::datatypes::sql_string::SqlString;
use mssql_tds::datatypes::sqltypes::SqlType;
use serde::Serialize;
use uuid::Uuid;

use super::connection::Connection;
use super::row::{Json, Record};
use crate::db::{Error, Result};

/// The values are `@P1`, `@P2` and so on in the text.
pub struct Statement {
    text: &'static str,
    values: Result<Vec<SqlType>>,
}

pub fn sql(text: &'static str) -> Statement {
    Statement { text, values: Ok(vec![]) }
}

impl Statement {
    pub fn bind(mut self, value: impl Value) -> Self {
        self.values = self.values.and_then(|mut values| {
            values.push(value.encode()?);
            Ok(values)
        });
        self
    }

    /// Returns the number of changed rows.
    pub async fn run(self, db: &mut Connection) -> Result<u64> {
        Ok(db.send(self.text, self.values?).await?.1)
    }

    pub async fn all<T: Record>(self, db: &mut Connection) -> Result<Vec<T>> {
        let rows: Vec<Row> = db.send(self.text, self.values?).await?.0;
        rows.iter().map(T::read).collect()
    }

    pub async fn optional<T: Record>(self, db: &mut Connection) -> Result<Option<T>> {
        Ok(self.all(db).await?.into_iter().next())
    }

    pub async fn one<T: Record>(self, db: &mut Connection) -> Result<T> {
        self.optional(db).await?.ok_or(Error::NotFound)
    }
}

pub trait Value: Sized {
    fn encode(self) -> Result<SqlType>;
    /// The server has to know the type also without a value.
    fn null() -> SqlType;
}

impl<T: Value> Value for Option<T> {
    fn encode(self) -> Result<SqlType> {
        self.map_or_else(|| Ok(T::null()), T::encode)
    }

    fn null() -> SqlType {
        T::null()
    }
}

/// Longer ones have another type, with which some searches are slower.
const TEXT: usize = 4_000;
const BYTES: usize = 8_000;

/// What people write. `&str` is a key.
///
/// SQL Server ignores spaces at the end of a text when it compares it, and zeros at the end of
/// bytes. So no key ends with a space, and there is no NUL in any text, as in PostgreSQL. Where
/// people write something that has to be compared exactly, the statement compares its bytes.
pub struct Text<'a>(pub &'a str);

impl Value for Text<'_> {
    fn encode(self) -> Result<SqlType> {
        if self.0.contains('\0') {
            return Err(Error::Data("a text with a NUL character".into()));
        }
        let text = Some(SqlString::from_utf8_string(self.0.into()));
        Ok(match self.0.encode_utf16().count() {
            0..=TEXT => SqlType::NVarchar(text, TEXT as u16),
            _ => SqlType::NVarcharMax(text),
        })
    }

    fn null() -> SqlType {
        SqlType::NVarchar(None, TEXT as u16)
    }
}

impl Value for &str {
    fn encode(self) -> Result<SqlType> {
        if self.ends_with(' ') {
            return Err(Error::Data("a key with a space at its end".into()));
        }
        Text(self).encode()
    }

    fn null() -> SqlType {
        Text::null()
    }
}

impl Value for &String {
    fn encode(self) -> Result<SqlType> {
        self.as_str().encode()
    }

    fn null() -> SqlType {
        <&str>::null()
    }
}

impl Value for &[u8] {
    fn encode(self) -> Result<SqlType> {
        Ok(match self.len() {
            0..=BYTES => SqlType::VarBinary(Some(self.into()), BYTES as u16),
            _ => SqlType::VarBinaryMax(Some(self.into())),
        })
    }

    fn null() -> SqlType {
        SqlType::VarBinary(None, BYTES as u16)
    }
}

impl<T: Serialize> Value for Json<T> {
    fn encode(self) -> Result<SqlType> {
        let text = serde_json::to_string(&self.0)?;
        if has_nul(&text) {
            return Err(Error::Data("a NUL character in JSON".into()));
        }
        text.as_str().encode()
    }

    fn null() -> SqlType {
        <&str>::null()
    }
}

/// Whether one is in a text of this JSON, and not only the characters `\u0000` themselves.
fn has_nul(json: &str) -> bool {
    json.match_indices("\\u0000").any(|(at, _)| {
        let before = json[..at].bytes().rev().take_while(|byte| *byte == b'\\').count();
        before.is_multiple_of(2)
    })
}

macro_rules! simple {
    ($($type:ty: $kind:ident;)*) => {$(
        impl Value for $type {
            fn encode(self) -> Result<SqlType> {
                Ok(SqlType::$kind(Some(self)))
            }

            fn null() -> SqlType {
                SqlType::$kind(None)
            }
        }
    )*};
}
simple! {
    bool: Bit;
    i32: Int;
    i64: BigInt;
    f64: Float;
    Uuid: Uuid;
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_a_nul_character_is_refused() {
        for (value, refused) in
            [("\0", true), ("\\\0", true), ("\\u0000", false), ("a\\\\u0000", false)]
        {
            assert_eq!(Json(json!({ "x": value })).encode().is_err(), refused, "{value:?}");
        }
        assert!("\0".encode().is_err() && "0".encode().is_ok());
        assert!("a ".encode().is_err() && Text("a ").encode().is_ok());
    }
}
