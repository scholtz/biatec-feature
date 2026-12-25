/// What the rest of the control plane has to tell apart. The texts are for the log.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("no row")]
    NotFound,
    #[error("{0}")]
    Unique(String),
    #[error("{0}")]
    ForeignKey(String),
    /// No connection, a deadlock, or it took too long. Nothing was changed, and trying
    /// again can help.
    #[error("{0}")]
    Unavailable(String),
    /// A value that cannot be stored, for example a text with a NUL character.
    #[error("{0}")]
    Data(String),
    #[error("{0}")]
    Other(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        let text = error.to_string();
        match &error {
            sqlx::Error::RowNotFound => Self::NotFound,
            sqlx::Error::Database(e) if e.is_unique_violation() => Self::Unique(text),
            sqlx::Error::Database(e) if e.is_foreign_key_violation() => Self::ForeignKey(text),
            // Deadlock, or a query that took too long.
            sqlx::Error::Database(e) if matches!(e.code().as_deref(), Some("40P01" | "57014")) => {
                Self::Unavailable(text)
            }
            sqlx::Error::Database(e) if e.code().is_some_and(|code| code.starts_with("22")) => {
                Self::Data(text)
            }
            sqlx::Error::Io(_)
            | sqlx::Error::Tls(_)
            | sqlx::Error::PoolTimedOut
            | sqlx::Error::PoolClosed => Self::Unavailable(text),
            _ => Self::Other(text),
        }
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Other(error.to_string())
    }
}
