//! What is about the drivers and not about one engine. `sqlx` is the driver of two of them.

use sqlx::mysql::MySqlDatabaseError;
use sqlx::postgres::PgDatabaseError;

use super::{Error, mysql, postgres};

/// What the program logs without `RUST_LOG`. One driver logs all errors of the server by
/// itself, also those that are expected, and their texts have stored values.
pub const USUAL_LOG: &str = "info,mssql_tds=off,mssql_rs=off";

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        let text = error.to_string();
        match &error {
            sqlx::Error::RowNotFound => Self::NotFound,
            sqlx::Error::Io(_)
            | sqlx::Error::Tls(_)
            | sqlx::Error::PoolTimedOut
            | sqlx::Error::PoolClosed => Self::Unavailable(text),
            sqlx::Error::Database(e) if e.is_unique_violation() => Self::Unique(text),
            sqlx::Error::Database(e) if e.is_foreign_key_violation() => Self::ForeignKey(text),
            sqlx::Error::Database(e) => {
                if let Some(e) = e.try_downcast_ref::<PgDatabaseError>() {
                    postgres::meaning(e.code())(text)
                } else if let Some(e) = e.try_downcast_ref::<MySqlDatabaseError>() {
                    mysql::meaning(e.number())(text)
                } else {
                    Self::Other(text)
                }
            }
            _ => Self::Other(text),
        }
    }
}
