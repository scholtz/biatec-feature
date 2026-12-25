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

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Other(error.to_string())
    }
}
