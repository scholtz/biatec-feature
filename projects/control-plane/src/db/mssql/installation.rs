use async_trait::async_trait;
use uuid::Uuid;

use super::quotas::Lock;
use super::statement::Text;
use super::{Session, sql};
use crate::db::{EnvironmentRecord, Environments, Error, NewEnvironment, Result};

#[async_trait]
impl Environments for Session {
    async fn environment_keys(&mut self) -> Result<Vec<String>> {
        sql("select [key] from environments order by position, [key]").all(&mut self.db).await
    }

    async fn insert_environment(&mut self, environment: &NewEnvironment<'_>) -> Result<()> {
        self.lock_usage(environment.key).await?;
        // The insert would wait until nobody uses the one with this key.
        if self.keep_environment(environment.key).await? {
            return Err(Error::Unique(format!("environment {}", environment.key)));
        }
        sql("insert into environments ([key], name, protected, position)
             values (@P1, @P2, @P3, @P4)")
        .bind(environment.key)
        .bind(Text(environment.name))
        .bind(environment.protected)
        .bind(environment.position)
        .run(&mut self.db)
        .await?;
        // Of an old one with the same key, if there is still something.
        self.db.patient = true;
        sql("delete from usage where environment = @P1")
            .bind(environment.key)
            .run(&mut self.db)
            .await?;
        Ok(())
    }

    async fn environment(&mut self, key: &str) -> Result<EnvironmentRecord> {
        let row = sql("select [key], name, protected, position, created_at
             from environments with (updlock, rowlock) where [key] = @P1");
        row.bind(key).one(&mut self.db).await
    }

    async fn update_environment(
        &mut self,
        key: &str,
        name: Option<&str>,
        protected: Option<bool>,
        position: Option<i32>,
    ) -> Result<()> {
        sql("update environments set name = coalesce(@P2, name),
                 protected = coalesce(@P3, protected), position = coalesce(@P4, position)
             where [key] = @P1")
        .bind(key)
        .bind(name.map(Text))
        .bind(protected)
        .bind(position)
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn delete_environment(&mut self, key: &str) -> Result<()> {
        // Whoever changes something in the environment has its project first, and would then
        // wait for the environment. As this stops everybody, `erase_metrics` deletes what can
        // be much.
        self.db.patient = true;
        let projects = sql("select [key] from projects order by [key]");
        for project in projects.all::<String>(&mut self.db).await? {
            self.lock_row(&project, Lock::Alone).await?;
        }
        for query in [
            // Nobody can add something to it any more.
            "select 1 from environments with (xlock, rowlock) where [key] = @P1",
            "insert into erasures (experiment)
             select id from experiments where environment = @P1",
            "insert into erasures (environment) values (@P1)",
            "delete from experiments where environment = @P1",
            "delete from flag_configs where environment = @P1",
            "delete from sdk_keys where environment = @P1",
            "delete from snapshots where environment = @P1",
            "delete from git_sources where environment = @P1",
            "delete from edges where environment = @P1",
        ] {
            sql(query).bind(key).run(&mut self.db).await?;
        }
        // Others delete these without the lock of a project. They lock the row before its place
        // in an index, so this must not find it there.
        for (rows, delete) in [
            (
                "select id from edge_keys where environment = @P1 order by id",
                "delete from edge_keys where id = @P1",
            ),
            (
                "select id from organization_roles where environment = @P1 order by id",
                "delete from organization_roles where id = @P1",
            ),
            (
                "select id from organization_tokens where environment = @P1 order by id",
                "delete from organization_tokens where id = @P1",
            ),
        ] {
            for id in sql(rows).bind(key).all::<Uuid>(&mut self.db).await? {
                sql(delete).bind(id).run(&mut self.db).await?;
            }
        }
        let query = sql("delete from environments where [key] = @P1");
        query.bind(key).run(&mut self.db).await?;
        Ok(())
    }
}
