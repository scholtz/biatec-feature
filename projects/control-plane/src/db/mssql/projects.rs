use async_trait::async_trait;

use super::statement::Text;
use super::{Session, sql};
use crate::db::{NewProject, ProjectRecord, Projects, Result};

impl Session {
    /// Everything that belongs to a project. The caller has claimed it, so that nobody can
    /// add more.
    pub(super) async fn empty_project(&mut self, key: &str) -> Result<()> {
        self.db.patient = true;
        for query in [
            "insert into erasures (project) values (@P1)",
            "insert into erasures (experiment) select id from experiments where project = @P1",
            "delete from experiments where project = @P1",
            "delete from flag_configs where project = @P1",
            "delete from flags where project = @P1",
            "delete from segments where project = @P1",
            "delete from sdk_keys where project = @P1",
            "delete from snapshots where project = @P1",
            "delete from change_requests where project = @P1",
            "delete from usage where project = @P1",
            // With the organization, because these are found by both.
            "delete from organization_roles where project = @P1
                 and organization = (select organization from projects where [key] = @P1)",
            "delete from organization_tokens where project = @P1
                 and organization = (select organization from projects where [key] = @P1)",
            "delete from invitations where project = @P1
                 and organization = (select organization from projects where [key] = @P1)",
        ] {
            sql(query).bind(key).run(&mut self.db).await?;
        }
        Ok(())
    }
}

#[async_trait]
impl Projects for Session {
    async fn insert_project(&mut self, project: &NewProject<'_>) -> Result<()> {
        sql("insert into projects ([key], name, description, organization)
             values (@P1, @P2, @P3, @P4)")
        .bind(project.key)
        .bind(Text(project.name))
        .bind(Text(project.description))
        .bind(project.organization)
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn project(&mut self, key: &str) -> Result<ProjectRecord> {
        let row = sql("select [key], name, description, organization, created_at from projects
             where [key] = @P1");
        row.bind(key).one(&mut self.db).await
    }

    async fn update_project(
        &mut self,
        key: &str,
        name: Option<&str>,
        description: Option<&str>,
    ) -> Result<()> {
        let query = sql("update projects set name = coalesce(@P2, name),
                 description = coalesce(@P3, description)
             where [key] = @P1");
        query.bind(key).bind(name.map(Text)).bind(description.map(Text)).run(&mut self.db).await?;
        Ok(())
    }

    async fn delete_project(&mut self, key: &str) -> Result<()> {
        self.empty_project(key).await?;
        sql("delete from projects where [key] = @P1").bind(key).run(&mut self.db).await?;
        Ok(())
    }

    async fn count_live_flags(&mut self, project: &str) -> Result<i64> {
        let count = sql("select count(*) from flags f
             join flag_configs c on c.project = f.project and c.flag = f.[key]
             join environments e on e.[key] = c.environment
             where f.project = @P1 and f.archived = 0 and e.protected = 1
                 and json_value(c.config, '$.enabled') = 'true'");
        count.bind(project).one(&mut self.db).await
    }
}
