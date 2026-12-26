use async_trait::async_trait;
use uuid::Uuid;

use super::row::Json;
use super::statement::Text;
use super::{Session, sql};
use crate::db::{ChangeRequests, NewRequest, OpenRequest, Result};

#[async_trait]
impl ChangeRequests for Session {
    async fn insert_request(&mut self, request: &NewRequest<'_>) -> Result<()> {
        sql("insert into change_requests (id, project, title, change, author_id, author, person)
             values (@P1, @P2, @P3, @P4, @P5, @P6, @P7)")
        .bind(request.id)
        .bind(request.project)
        .bind(Text(request.title))
        .bind(Json(request.changes))
        .bind(Text(request.author_id))
        .bind(Text(request.author))
        .bind(request.person)
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn open_request(&mut self, project: &str, id: Uuid) -> Result<Option<OpenRequest>> {
        let row = sql("select author_id, person, title, change as changes
             from change_requests with (updlock, rowlock)
             where project = @P1 and id = @P2 and status = 'open'");
        row.bind(project).bind(id).optional(&mut self.db).await
    }

    async fn resolve_request(
        &mut self,
        id: Uuid,
        status: &str,
        reviewer: &str,
        comment: &str,
    ) -> Result<()> {
        let query = sql("update change_requests
             set status = @P2, reviewer = @P3, comment = @P4, resolved_at = sysutcdatetime()
             where id = @P1");
        query
            .bind(id)
            .bind(status)
            .bind(Text(reviewer))
            .bind(Text(comment))
            .run(&mut self.db)
            .await?;
        Ok(())
    }
}
