//! What is about the drivers and not about one engine. `sqlx` is the driver of two of them.

use sqlx::mysql::MySqlDatabaseError;
use sqlx::postgres::PgDatabaseError;

use super::{Error, mysql, postgres};

/// What the program logs. `wanted` comes from `RUST_LOG`. One driver logs all errors of the
/// server by itself, also those that are expected, and their texts have stored values. So
/// somebody has to ask for it by its name.
pub fn log_filter(wanted: Option<String>) -> String {
    let wanted = wanted.filter(|wanted| !wanted.is_empty()).unwrap_or_else(|| "info".into());
    if wanted.contains("mssql") { wanted } else { wanted + ",mssql_tds=off,mssql_rs=off" }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_values_are_logged_only_on_purpose() {
        for (wanted, filter) in [
            (None, "info,mssql_tds=off,mssql_rs=off"),
            (Some("debug"), "debug,mssql_tds=off,mssql_rs=off"),
            (Some("info,mssql_tds=warn"), "info,mssql_tds=warn"),
        ] {
            assert_eq!(log_filter(wanted.map(String::from)), filter);
        }
    }
}
