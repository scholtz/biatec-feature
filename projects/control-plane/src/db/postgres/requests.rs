use async_trait::async_trait;
use sqlx::types::Json;
use uuid::Uuid;

use super::Session;
use crate::db::{ChangeRequests, NewRequest, OpenRequest, Result};

#[async_trait]
impl ChangeRequests for Session {
    async fn insert_request(&mut self, request: &NewRequest<'_>) -> Result<()> {
        sqlx::query(
            "insert into change_requests (id, project, title, change, author_id, author, person,
                 apply_at, series)
             values ($1, $2, $3, $4, $5, $6, $7,
                 now() + make_interval(secs => $8::double precision), $9)",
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
            "select author_id, person, author, title, change as changes, series,
                 extract(epoch from apply_at - now())::bigint as apply_in_seconds
             from change_requests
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

    async fn open_in_series(
        &mut self,
        project: &str,
        series: Uuid,
        but: Uuid,
    ) -> Result<Vec<Uuid>> {
        let ids = sqlx::query_scalar(
            "select id from change_requests
             where project = $1 and series = $2 and id <> $3 and status = 'open' order by id",
        );
        Ok(ids.bind(project).bind(series).bind(but).fetch_all(&mut *self.0).await?)
    }
}
