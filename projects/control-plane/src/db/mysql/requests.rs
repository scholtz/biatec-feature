use async_trait::async_trait;
use sqlx::types::Json;
use uuid::Uuid;

use super::Session;
use crate::db::{ChangeRequests, NewRequest, OpenRequest, Result};

#[async_trait]
impl ChangeRequests for Session {
    async fn insert_request(&mut self, request: &NewRequest<'_>) -> Result<()> {
        sqlx::query(
            "insert into change_requests (id, project, title, `change`, author_id, author, person,
                 apply_at, series)
             values (?, ?, ?, ?, ?, ?, ?, now(6) + interval ? second, ?)",
        )
        .bind(request.id)
        .bind(request.project)
        .bind(request.title)
        .bind(Json(request.changes))
        .bind(request.author_id)
        .bind(request.author)
        .bind(request.person)
        .bind(request.apply_in_seconds)
        .bind(request.series)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn open_request(&mut self, project: &str, id: Uuid) -> Result<Option<OpenRequest>> {
        let row = sqlx::query_as(
            "select author_id, person, author, title, `change` as changes, series,
                 timestampdiff(second, now(6), apply_at) as apply_in_seconds
             from change_requests
             where project = ? and id = ? and status = 'open' for update",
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
             set status = ?, reviewer = ?, comment = ?, resolved_at = now(6) where id = ?",
        )
        .bind(status)
        .bind(reviewer)
        .bind(comment)
        .bind(id)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn open_in_series(
        &mut self,
        project: &str,
        series: Uuid,
        but: Uuid,
    ) -> Result<Vec<Uuid>> {
        let ids = sqlx::query_scalar(
            "select id from change_requests
             where project = ? and series = ? and id <> ? and status = 'open' order by id",
        );
        Ok(ids.bind(project).bind(series).bind(but).fetch_all(&mut *self.0).await?)
    }
}
