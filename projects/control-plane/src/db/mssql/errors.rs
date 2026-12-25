use deadpool::managed::PoolError;
use mssql_tds::error::Error as Tds;

use crate::db::Error;

pub fn error(error: Tds) -> Error {
    let text = error.to_string();
    match &error {
        Tds::SqlServerError { diagnostics } => {
            // A statement can have several, for example one of a trigger.
            let errors = &diagnostics.errors;
            let text = errors.iter().map(|e| format!("{}: {}", e.number, public(&e.message)));
            let text = text.collect::<Vec<_>>().join(" ");
            let known = errors.iter().map(|e| meaning(e.number, &e.message));
            known.flatten().next().unwrap_or(match errors.iter().any(|e| e.class >= 20) {
                // The server ends the connection with these.
                true => Error::Unavailable,
                false => Error::Other,
            })(text)
        }
        Tds::EncodedValueTooLong { .. } => Error::Data(text),
        Tds::UsageError(_)
        | Tds::ImplementationError(_)
        | Tds::UnimplementedFeature { .. }
        | Tds::TypeConversionError(_)
        | Tds::TvpCellSerialization { .. } => Error::Other(text),
        // Everything else is about the connection.
        _ => Error::Unavailable(text),
    }
}

/// Without the stored value that some messages have at their end: this text is logged.
fn public(message: &str) -> &str {
    ["The duplicate key value is", "Truncated value:", "converting the"]
        .iter()
        .filter_map(|value| message.find(value))
        .min()
        .map_or(message, |end| message[..end].trim_end())
}

/// Thrown by our own statements when a lock takes too long.
pub const LOCK_TIMEOUT: u32 = 50_002;

/// Which kind of error a number is.
fn meaning(number: u32, message: &str) -> Option<fn(String) -> Error> {
    Some(match number {
        2601 | 2627 => Error::Unique,
        // Only the text tells a check from a reference.
        547 if message.contains("CHECK") => Error::Data,
        547 => Error::ForeignKey,
        // Too long for memory or a lock, no more memory or locks, deadlock, a database that is
        // starting, moving or only reads, shutdown, and the limits of Azure.
        LOCK_TIMEOUT | 701 | 1204 | 1205 | 1222 | 8645 | 8651 | 922 | 927 | 976 | 983 | 3906
        | 4060 | 6005 | 10928 | 10929 | 17142 | 17830 | 40197 | 40501 | 40613 | 49918 | 49919
        | 49920 => Error::Unavailable,
        // Null, too long, out of range, no number or date, a date out of range in a
        // calculation, too many levels of JSON, or a key that is too long for its index.
        220 | 232 | 241 | 242 | 245 | 515 | 517 | 1946 | 2628 | 8114 | 8115 | 8152 | 13606
        | 13609 => Error::Data,
        _ => return None,
    })
}

impl From<PoolError<Error>> for Error {
    fn from(error: PoolError<Error>) -> Self {
        match error {
            PoolError::Backend(error) => error,
            PoolError::Timeout(_) => Self::Unavailable("no free connection in time".into()),
            PoolError::Closed => Self::Unavailable("the pool is closed".into()),
            error => Self::Other(error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_have_no_stored_values() {
        for (message, text) in [
            (
                "Violation of UNIQUE KEY constraint 'x'. The duplicate key value is (local, eva).",
                "Violation of UNIQUE KEY constraint 'x'.",
            ),
            (
                "String or binary data would be truncated in table 'x'. Truncated value: 'eva'.",
                "String or binary data would be truncated in table 'x'.",
            ),
            ("Transaction was deadlocked.", "Transaction was deadlocked."),
        ] {
            assert_eq!(public(message), text);
        }
    }
}
