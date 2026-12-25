use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;
use tracing::error;

use crate::messages::Message;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug)]
pub enum Error {
    Unauthorized,
    InvalidCredentials,
    Forbidden(Message),
    NotFound(Message),
    Conflict(Message),
    ApprovalRequired,
    Invalid(Message),
    TooManyAttempts,
    /// The body of the request did not arrive in time.
    TooSlow,
    /// The details are for the log, not for the caller.
    Unavailable(String),
    Internal(String),
}

impl Error {
    pub fn message(&self) -> Message {
        match self {
            Self::Unauthorized => Message::SignInRequired,
            Self::InvalidCredentials => Message::InvalidCredentials,
            Self::Forbidden(m) | Self::NotFound(m) | Self::Conflict(m) | Self::Invalid(m) => {
                m.clone()
            }
            Self::ApprovalRequired => Message::ApprovalRequired,
            Self::TooManyAttempts => Message::TooManyAttempts,
            Self::TooSlow => Message::InvalidBody { detail: "timeout".into() },
            Self::Unavailable(_) => Message::ServiceUnavailable,
            Self::Internal(_) => Message::InternalError,
        }
    }

    fn describe(&self) -> (StatusCode, &'static str) {
        match self {
            Self::Unauthorized => (StatusCode::UNAUTHORIZED, "unauthorized"),
            Self::InvalidCredentials => (StatusCode::UNAUTHORIZED, "invalid_credentials"),
            Self::Forbidden(_) => (StatusCode::FORBIDDEN, "forbidden"),
            Self::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
            Self::Conflict(_) => (StatusCode::CONFLICT, "conflict"),
            Self::ApprovalRequired => (StatusCode::CONFLICT, "approval_required"),
            Self::Invalid(_) => (StatusCode::UNPROCESSABLE_ENTITY, "invalid"),
            Self::TooManyAttempts => (StatusCode::TOO_MANY_REQUESTS, "too_many_attempts"),
            Self::TooSlow => (StatusCode::REQUEST_TIMEOUT, "timeout"),
            Self::Unavailable(_) => (StatusCode::SERVICE_UNAVAILABLE, "unavailable"),
            Self::Internal(_) => (StatusCode::INTERNAL_SERVER_ERROR, "internal"),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.message().fmt(f)
    }
}

impl std::error::Error for Error {}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        if let Self::Internal(details) | Self::Unavailable(details) = &self {
            error!(details, "request failed");
        }
        let (status, code) = self.describe();
        let message = self.message();
        let mut body = json!({ "error": { "code": code, "message": message.localized() } });
        // Loading the new version helps only after this conflict.
        if matches!(message, Message::ChangedMeanwhile { .. }) {
            body["error"]["outdated"] = true.into();
        }
        (status, Json(body)).into_response()
    }
}

impl From<sqlx::Error> for Error {
    fn from(error: sqlx::Error) -> Self {
        match &error {
            sqlx::Error::RowNotFound => Self::NotFound(Message::ItemNotFound),
            sqlx::Error::Database(e) if e.is_unique_violation() => {
                Self::Conflict(Message::AlreadyExists)
            }
            sqlx::Error::Database(e) if e.is_foreign_key_violation() => {
                Self::Conflict(Message::ReferenceInvalid)
            }
            // Deadlock, or a query that took too long. Nothing was changed, and trying
            // again can help.
            sqlx::Error::Database(e) if matches!(e.code().as_deref(), Some("40P01" | "57014")) => {
                Self::Unavailable(error.to_string())
            }
            sqlx::Error::Io(_)
            | sqlx::Error::Tls(_)
            | sqlx::Error::PoolTimedOut
            | sqlx::Error::PoolClosed => Self::Unavailable(error.to_string()),
            _ => Self::Internal(error.to_string()),
        }
    }
}

impl From<serde_json::Error> for Error {
    fn from(error: serde_json::Error) -> Self {
        Self::Internal(error.to_string())
    }
}

impl From<JsonRejection> for Error {
    fn from(rejection: JsonRejection) -> Self {
        Self::Invalid(Message::InvalidBody { detail: rejection.body_text().into() })
    }
}
