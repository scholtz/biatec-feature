use async_trait::async_trait;
use uuid::Uuid;

use super::statement::Text;
use super::{Session, SqlServer, sql};
use crate::db::{
    GitSourceApplied, GitSourceChanges, GitSourceRecord, GitSourceSettings, GitSources, Result,
};

/// The columns of a record, from `git_sources s` and `projects p`.
macro_rules! columns {
    () => {
        "s.id, s.project, s.environment, p.organization, s.url, s.token, s.author_id, s.author,
         s.content_hash, s.managed, s.flag_problems, s.problem, s.checked_at, s.applied_at
         from git_sources s join projects p on p.[key] = s.project"
    };
}

#[async_trait]
impl GitSources for SqlServer {
    async fn git_sources(&self, project: &str) -> Result<Vec<GitSourceRecord>> {
        sql(concat!("select ", columns!(), " where s.project = @P1 order by s.environment"))
            .bind(project)
            .all(&mut self.connection().await?)
            .await
    }

    async fn due_git_sources(&self, now: i64, limit: i64) -> Result<Vec<GitSourceRecord>> {
        sql(concat!(
            "select top (@P2) ",
            columns!(),
            " join organizations o on o.[key] = p.organization
             where s.lease_until <= @P1 and o.blocked = 0 order by s.lease_until, s.id"
        ))
        .bind(now)
        .bind(limit)
        .all(&mut self.connection().await?)
        .await
    }

    async fn claim_git_source(&self, id: Uuid, holder: &str, now: i64, until: i64) -> Result<bool> {
        let claim = sql("update git_sources set lease_until = @P1, holder = @P2
             where id = @P3 and lease_until <= @P4");
        let claim = claim.bind(until).bind(holder).bind(id).bind(now);
        Ok(claim.run(&mut self.connection().await?).await? == 1)
    }

    async fn settle_git_source(
        &self,
        id: Uuid,
        holder: &str,
        problem: &str,
        now: i64,
        next: i64,
    ) -> Result<()> {
        sql(
            "update git_sources set problem = @P1, checked_at = @P2, lease_until = @P3, holder = ''
             where id = @P4 and holder = @P5",
        )
        .bind(Text(problem))
        .bind(now)
        .bind(next)
        .bind(id)
        .bind(holder)
        .run(&mut self.connection().await?)
        .await?;
        Ok(())
    }
}

#[async_trait]
impl GitSourceChanges for Session {
    async fn git_source(
        &mut self,
        project: &str,
        environment: &str,
    ) -> Result<Option<GitSourceRecord>> {
        sql(concat!("select ", columns!(), " where s.project = @P1 and s.environment = @P2"))
            .bind(project)
            .bind(environment)
            .optional(&mut self.db)
            .await
    }

    async fn save_git_source(&mut self, source: &GitSourceSettings<'_>) -> Result<()> {
        // As everything that refers to an environment.
        self.keep_environment(source.environment).await?;
        sql("merge git_sources with (holdlock) as t
             using (select @P2 as project, @P3 as environment) as s
             on t.project = s.project and t.environment = s.environment
             when matched then update set url = @P4, token = @P5, author_id = @P6, author = @P7,
                 content_hash = case when t.url = @P4 then t.content_hash else '' end,
                 problem = '', lease_until = 0, holder = ''
             when not matched then insert (id, project, environment, url, token, author_id, author)
                 values (@P1, @P2, @P3, @P4, @P5, @P6, @P7);")
        .bind(source.id)
        .bind(source.project)
        .bind(source.environment)
        .bind(Text(source.url))
        .bind(Text(source.token))
        .bind(source.author_id)
        .bind(Text(source.author))
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn delete_git_source(&mut self, project: &str, environment: &str) -> Result<bool> {
        let delete = sql("delete from git_sources where project = @P1 and environment = @P2");
        let delete = delete.bind(project).bind(environment);
        Ok(delete.run(&mut self.db).await? > 0)
    }

    async fn claim_git_source_anew(
        &mut self,
        project: &str,
        environment: &str,
        holder: &str,
        until: i64,
    ) -> Result<bool> {
        let reset = sql("update git_sources set lease_until = @P3, holder = @P4
             where project = @P1 and environment = @P2");
        let reset = reset.bind(project).bind(environment).bind(until).bind(Text(holder));
        Ok(reset.run(&mut self.db).await? > 0)
    }

    async fn hold_git_source(&mut self, id: Uuid, holder: &str) -> Result<bool> {
        let hold = sql("select id from git_sources with (updlock, rowlock)
             where id = @P1 and holder = @P2");
        Ok(hold.bind(id).bind(holder).optional::<Uuid>(&mut self.db).await?.is_some())
    }

    async fn applied_git_source(
        &mut self,
        id: Uuid,
        holder: &str,
        applied: &GitSourceApplied<'_>,
    ) -> Result<()> {
        sql("update git_sources set content_hash = @P1, managed = @P2, flag_problems = @P3,
                 problem = '', checked_at = @P4, applied_at = @P4, lease_until = @P5, holder = ''
             where id = @P6 and holder = @P7")
        .bind(applied.content_hash)
        .bind(Text(applied.managed))
        .bind(Text(applied.flag_problems))
        .bind(applied.now)
        .bind(applied.next)
        .bind(id)
        .bind(holder)
        .run(&mut self.db)
        .await?;
        Ok(())
    }
}
