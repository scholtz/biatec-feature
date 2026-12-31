use async_trait::async_trait;
use uuid::Uuid;

use super::statement::Text;
use super::{Session, SqlServer, sql};
use crate::db::{Feedback, FeedbackChanges, FeedbackRecord, NewFeedback, Result};

#[async_trait]
impl Feedback for SqlServer {
    async fn feedback(&self, limit: i64) -> Result<Vec<FeedbackRecord>> {
        sql("select top (@P1) id, organization, name, page, message, status, created_at
             from feedback order by iif(status = 'done', 1, 0), created_at desc, id
             option (recompile)")
        .bind(limit)
        .all(&mut self.connection().await?)
        .await
    }

    async fn forget_old_feedback(&self) -> Result<()> {
        sql("delete from feedback where created_at < dateadd(day, -400, sysutcdatetime())")
            .run(&mut self.connection().await?)
            .await?;
        Ok(())
    }
}

#[async_trait]
impl FeedbackChanges for Session {
    async fn count_recent_feedback(&mut self, person: Uuid) -> Result<i64> {
        sql("select count_big(*) from feedback
             where person = @P1 and created_at > dateadd(day, -1, sysutcdatetime())")
        .bind(person)
        .one(&mut self.db)
        .await
    }

    async fn insert_feedback(&mut self, feedback: &NewFeedback<'_>) -> Result<()> {
        let insert = sql("insert into feedback (id, organization, person, name, page, message)
             values (@P1, @P2, @P3, @P4, @P5, @P6)");
        let insert = insert.bind(feedback.id).bind(feedback.organization).bind(feedback.person);
        let insert =
            insert.bind(Text(feedback.name)).bind(Text(feedback.page)).bind(Text(feedback.message));
        insert.run(&mut self.db).await?;
        Ok(())
    }

    async fn set_feedback_status(&mut self, id: Uuid, status: &str) -> Result<bool> {
        let update = sql("update feedback set status = @P1 where id = @P2");
        Ok(update.bind(status).bind(id).run(&mut self.db).await? == 1)
    }
}
