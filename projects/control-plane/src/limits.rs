//! What one organization may use. The operator's own one has no limits.

use sqlx::PgConnection;

use crate::auth::OPERATOR;
use crate::error::{Error, Result};
use crate::messages::Message;

/// Compiled flags of one project and environment.
pub const SNAPSHOT_BYTES: usize = 256 * 1024;
/// Organizations that one person may create.
pub const ORGANIZATIONS: i64 = 3;

#[derive(Clone, Copy)]
pub enum Limit {
    // In an organization
    Projects,
    Members,
    Tokens,
    Invitations,
    // In a project
    Flags,
    Segments,
    SdkKeys,
    Experiments,
    ChangeRequests,
}

impl Limit {
    fn rule(self) -> (i64, &'static str) {
        match self {
            Self::Projects => (5, "select count(*) from projects where organization = $1"),
            Self::Members => {
                (25, "select count(distinct user_id) from role_bindings where organization = $1")
            }
            Self::Tokens => (20, "select count(*) from api_tokens where organization = $1"),
            Self::Invitations => (25, "select count(*) from invitations where organization = $1"),
            Self::Flags => (200, "select count(*) from flags where project = $1"),
            Self::Segments => (50, "select count(*) from segments where project = $1"),
            Self::SdkKeys => (20, "select count(*) from sdk_keys where project = $1"),
            Self::Experiments => (20, "select count(*) from experiments where project = $1"),
            Self::ChangeRequests => {
                (50, "select count(*) from change_requests where project = $1 and status = 'open'")
            }
        }
    }
}

pub async fn is_limited(tx: &mut PgConnection, project: &str) -> Result<bool> {
    let owner: Option<String> =
        sqlx::query_scalar("select organization from projects where key = $1")
            .bind(project)
            .fetch_optional(tx)
            .await?;
    Ok(owner.is_some_and(|owner| owner != OPERATOR))
}

fn reached(limit: i64) -> Error {
    Error::Conflict(Message::LimitReached { limit: limit.to_string().into() })
}

/// Call this after adding something. An error rolls the addition back.
/// The project has to be locked.
pub async fn in_project(tx: &mut PgConnection, project: &str, limit: Limit) -> Result<()> {
    if is_limited(tx, project).await? { count(tx, project, limit).await } else { Ok(()) }
}

/// Call this after adding something. An error rolls the addition back.
pub async fn in_organization(
    tx: &mut PgConnection,
    organization: &str,
    limit: Limit,
) -> Result<()> {
    if organization == OPERATOR {
        return Ok(());
    }
    // Others that add at the same moment wait here, and then count this one.
    sqlx::query("select 1 from organizations where key = $1 for update")
        .bind(organization)
        .execute(&mut *tx)
        .await?;
    count(tx, organization, limit).await
}

async fn count(tx: &mut PgConnection, owner: &str, limit: Limit) -> Result<()> {
    let (max, query) = limit.rule();
    let count: i64 = sqlx::query_scalar(query).bind(owner).fetch_one(tx).await?;
    if count > max { Err(reached(max)) } else { Ok(()) }
}

/// Organizations that this person has created, including a new one.
pub async fn of_person(tx: &mut PgConnection, user: uuid::Uuid) -> Result<()> {
    sqlx::query("select 1 from users where id = $1 for update")
        .bind(user)
        .execute(&mut *tx)
        .await?;
    let count: i64 = sqlx::query_scalar("select count(*) from organizations where created_by = $1")
        .bind(user)
        .fetch_one(tx)
        .await?;
    if count > ORGANIZATIONS { Err(reached(ORGANIZATIONS)) } else { Ok(()) }
}
