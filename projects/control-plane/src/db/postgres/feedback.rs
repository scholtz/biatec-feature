use async_trait::async_trait;
use uuid::Uuid;

use super::{Postgres, Session};
use crate::db::{Feedback, FeedbackChanges, FeedbackRecord, NewFeedback, Result};

#[async_trait]
impl Feedback for Postgres {
    async fn feedback(&self, limit: i64) -> Result<Vec<FeedbackRecord>> {
        let rows = sqlx::query_as(
            "select id, organization, name, page, message, status, created_at
             from feedback order by status = 'done', created_at desc, id limit $1",
        );
        Ok(rows.bind(limit).fetch_all(&self.pool).await?)
    }

    async fn forget_old_feedback(&self) -> Result<()> {
        let delete =
            sqlx::query("delete from feedback where created_at < now() - interval '400 days'");
        delete.execute(&self.pool).await?;
        Ok(())
    }
}

#[async_trait]
impl FeedbackChanges for Session {
    async fn count_recent_feedback(&mut self, person: Uuid) -> Result<i64> {
        let count = sqlx::query_scalar(
            "select count(*) from feedback where person = $1 and created_at > now() - interval '1 day'",
        );
        Ok(count.bind(person).fetch_one(&mut *self.0).await?)
    }

    async fn insert_feedback(&mut self, feedback: &NewFeedback<'_>) -> Result<()> {
        let insert = sqlx::query(
            "insert into feedback (id, organization, person, name, page, message)
             values ($1, $2, $3, $4, $5, $6)",
        );
        let insert = insert.bind(feedback.id).bind(feedback.organization).bind(feedback.person);
        let insert = insert.bind(feedback.name).bind(feedback.page).bind(feedback.message);
        insert.execute(&mut *self.0).await?;
        Ok(())
    }

    async fn set_feedback_status(&mut self, id: Uuid, status: &str) -> Result<bool> {
        let update = sqlx::query("update feedback set status = $1 where id = $2");
        Ok(update.bind(status).bind(id).execute(&mut *self.0).await?.rows_affected() == 1)
    }
}
