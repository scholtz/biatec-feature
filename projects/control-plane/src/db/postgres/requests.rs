use async_trait::async_trait;
use sqlx::types::Json;
use uuid::Uuid;

use super::Session;
use crate::db::{ChangeRequests, NewRequest, OpenRequest, Result};

#[async_trait]
impl ChangeRequests for Session {
    async fn insert_request(&mut self, request: &NewRequest<'_>) -> Result<()> {
        sqlx::query(
            "insert into change_requests (id, project, title, change, author_id, author, person)
             values ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(request.id)
        .bind(request.project)
        .bind(request.title)
        .bind(Json(request.changes))
        .bind(request.author_id)
        .bind(request.author)
        .bind(request.person)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn open_request(&mut self, project: &str, id: Uuid) -> Result<Option<OpenRequest>> {
        let row = sqlx::query_as(
            "select author_id, person, title, change as changes from change_requests
             where project = $1 and id = $2 and status = 'open' for update",
        );
        Ok(row.bind(project).bind(id).fetch_optional(&mut *self.0).await?)
    }

    async fn resolve_request(
        &mut self,
        id: Uuid,
        status: &str,
        reviewer: &str,
        comment: &str,
    ) -> Result<()> {
        sqlx::query(
            "update change_requests
             set status = $2, reviewer = $3, comment = $4, resolved_at = now() where id = $1",
        )
        .bind(id)
        .bind(status)
        .bind(reviewer)
        .bind(comment)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }
}
