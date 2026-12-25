use async_trait::async_trait;

use super::Session;
use crate::db::{NewProject, ProjectRecord, Projects, Result};

#[async_trait]
impl Projects for Session {
    async fn insert_project(&mut self, project: &NewProject<'_>) -> Result<()> {
        sqlx::query(
            "insert into projects (`key`, name, description, organization) values (?, ?, ?, ?)",
        )
        .bind(project.key)
        .bind(project.name)
        .bind(project.description)
        .bind(project.organization)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn project(&mut self, key: &str) -> Result<ProjectRecord> {
        let row = sqlx::query_as(
            "select `key`, name, description, organization, created_at from projects where `key` = ?",
        );
        Ok(row.bind(key).fetch_one(&mut *self.0).await?)
    }

    async fn update_project(
        &mut self,
        key: &str,
        name: Option<&str>,
        description: Option<&str>,
    ) -> Result<()> {
        sqlx::query(
            "update projects set name = coalesce(?, name),
                 description = coalesce(?, description)
             where `key` = ?",
        )
        .bind(name)
        .bind(description)
        .bind(key)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn delete_project(&mut self, key: &str) -> Result<()> {
        for query in [
            "insert into erasures (project) values (?)",
            "insert into erasures (experiment) select id from experiments where project = ?",
            "delete from projects where `key` = ?",
        ] {
            sqlx::query(query).bind(key).execute(&mut *self.0).await?;
        }
        Ok(())
    }

    async fn count_live_flags(&mut self, project: &str) -> Result<i64> {
        let count = sqlx::query_scalar(
            "select count(*) from flags f
             join flag_configs c on c.project = f.project and c.flag = f.`key`
             join environments e on e.`key` = c.environment
             where f.project = ? and not f.archived and e.protected
               and c.config -> '$.enabled' = true",
        );
        Ok(count.bind(project).fetch_one(&mut *self.0).await?)
    }
}
