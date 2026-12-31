//! What signed-in people tell the operator of the hosted service. It is plain text, and is
//! only ever shown as such.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use schemars::JsonSchema;
use serde::Deserialize;
use uuid::Uuid;

use super::Body;
use crate::App;
use crate::auth::{Permission, Principal};
use crate::db::{FeedbackRecord, NewFeedback};
use crate::error::{Error, Result};
use crate::messages::Message;

/// Characters.
const LONGEST_MESSAGE: usize = 2000;
const LONGEST_PAGE: usize = 200;
/// From one person in 24 hours.
const PER_DAY: i64 = 5;
const LISTED: i64 = 200;
const MOST_LISTED: i64 = 10_000;

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FeedbackText {
    message: String,
    /// The page of the GUI that the person was on.
    #[serde(default)]
    page: String,
}

pub async fn send(
    State(app): State<App>,
    principal: Principal,
    Body(body): Body<FeedbackText>,
) -> Result<StatusCode> {
    // Gathered only where others than the operator sign up.
    if !app.auth.sign_up {
        return Err(Error::NotFound(Message::ItemNotFound));
    }
    let person = principal.id.strip_prefix("user:").and_then(|id| Uuid::parse_str(id).ok());
    let Some(person) = person else {
        return Err(Error::Forbidden(Message::PersonRequired));
    };
    let message = body.message.trim();
    let length = message.chars().count();
    let control = |c: char| c.is_control() && c != '\n' && c != '\r' && c != '\t';
    if length == 0 || length > LONGEST_MESSAGE || message.chars().any(control) {
        return Err(Error::Invalid(Message::FeedbackInvalid));
    }
    let page: String = body.page.chars().filter(|c| !c.is_control()).take(LONGEST_PAGE).collect();
    let mut tx = app.db.begin().await?;
    // So that requests at the same moment count each other.
    tx.lock_person(person).await?;
    if tx.count_recent_feedback(person).await? >= PER_DAY {
        let limit = PER_DAY.to_string().into();
        return Err(Error::Conflict(Message::FeedbackLimit { limit }));
    }
    let feedback = NewFeedback {
        id: Uuid::new_v4(),
        // Someone without an organization, or whose only one is blocked, acts in the
        // operator's one without any role there, and is not one of its people.
        organization: match principal.grants.is_empty() {
            true => "",
            false => &principal.organization,
        },
        person,
        name: &principal.name,
        page: &page,
        message,
    };
    tx.insert_feedback(&feedback).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct Listed {
    /// How many, to see more than the first ones.
    limit: Option<i64>,
}

pub async fn all(
    State(app): State<App>,
    principal: Principal,
    Query(query): Query<Listed>,
) -> Result<Json<Vec<FeedbackRecord>>> {
    principal.require_operator()?;
    let limit = query.limit.unwrap_or(LISTED).clamp(1, MOST_LISTED);
    Ok(Json(app.db.feedback(limit).await?))
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FeedbackStatus {
    New,
    Done,
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct FeedbackChange {
    status: FeedbackStatus,
}

pub async fn change(
    State(app): State<App>,
    principal: Principal,
    Path(id): Path<Uuid>,
    Body(body): Body<FeedbackChange>,
) -> Result<StatusCode> {
    principal.require_operator()?;
    let status = match body.status {
        FeedbackStatus::New => "new",
        FeedbackStatus::Done => "done",
    };
    let mut tx = app.db.begin().await?;
    principal.still_permitted(&mut *tx, Permission::OrganizationManage, None, None).await?;
    if !tx.set_feedback_status(id, status).await? {
        return Err(Error::NotFound(Message::ItemNotFound));
    }
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
