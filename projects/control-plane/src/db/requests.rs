use async_trait::async_trait;
use uuid::Uuid;

use super::Result;
use crate::model::Change;

/// Changes that wait for a second person.
#[async_trait]
pub trait ChangeRequests: Send {
    async fn insert_request(&mut self, request: &NewRequest<'_>) -> Result<()>;
    /// `None` when somebody has decided about it. Locks it.
    async fn open_request(&mut self, project: &str, id: Uuid) -> Result<Option<OpenRequest>>;
    async fn resolve_request(
        &mut self,
        id: Uuid,
        status: &str,
        reviewer: &str,
        comment: &str,
    ) -> Result<()>;
    /// The other open requests of a rollout, which are decided together.
    async fn open_in_series(&mut self, project: &str, series: Uuid, but: Uuid)
    -> Result<Vec<Uuid>>;
}

pub struct NewRequest<'a> {
    pub id: Uuid,
    pub project: &'a str,
    pub title: &'a str,
    pub changes: &'a [Change],
    pub author_id: &'a str,
    /// The person behind the author, see `auth::Principal`.
    pub person: Option<&'a str>,
    pub author: &'a str,
    /// Seconds from now, when it is to be applied after the approval.
    pub apply_in_seconds: Option<i64>,
    /// The steps of a rollout are decided together.
    pub series: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub struct OpenRequest {
    pub author_id: String,
    /// `None` for one of a version that did not store it.
    pub person: Option<String>,
    pub author: String,
    pub title: String,
    pub changes: Vec<Change>,
    /// Seconds until the time that was asked for, negative when it has passed.
    pub apply_in_seconds: Option<i64>,
    pub series: Option<Uuid>,
}
