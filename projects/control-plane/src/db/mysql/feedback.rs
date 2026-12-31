use async_trait::async_trait;
use uuid::Uuid;

use super::{MySql, Session};
use crate::db::{Feedback, FeedbackChanges, FeedbackRecord, NewFeedback, Result};

#[async_trait]
impl Feedback for MySql {
    async fn feedback(&self, limit: i64) -> Result<Vec<FeedbackRecord>> {
        let rows = sqlx::query_as(
            "select id, organization, name, page, message, status, created_at
             from feedback order by status = 'done', created_at desc, id limit ?",
        );
        Ok(rows.bind(limit).fetch_all(&self.pool).await?)
    }

    async fn forget_old_feedback(&self) -> Result<()> {
        let delete = sqlx::query(
            "delete from feedback where created_at < current_timestamp(6) - interval 400 day",
        );
        delete.execute(&self.pool).await?;
        Ok(())
    }
}

#[async_trait]
impl FeedbackChanges for Session {
    async fn count_recent_feedback(&mut self, person: Uuid) -> Result<i64> {
        let count = sqlx::query_scalar(
            "select count(*) from feedback where person = ? and created_at > current_timestamp(6) - interval 1 day",
        );
        Ok(count.bind(person).fetch_one(&mut *self.0).await?)
    }

    async fn insert_feedback(&mut self, feedback: &NewFeedback<'_>) -> Result<()> {
        let insert = sqlx::query(
            "insert into feedback (id, organization, person, name, page, message)
             values (?, ?, ?, ?, ?, ?)",
        );
        let insert = insert.bind(feedback.id).bind(feedback.organization).bind(feedback.person);
        let insert = insert.bind(feedback.name).bind(feedback.page).bind(feedback.message);
        insert.execute(&mut *self.0).await?;
        Ok(())
    }

    async fn set_feedback_status(&mut self, id: Uuid, status: &str) -> Result<bool> {
        let update = sqlx::query("update feedback set status = ? where id = ?");
        Ok(update.bind(status).bind(id).execute(&mut *self.0).await?.rows_affected() == 1)
    }
}
