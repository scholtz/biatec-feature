use async_trait::async_trait;
use uuid::Uuid;

use super::Session;
use crate::db::{EnvironmentRecord, Environments, NewEnvironment, Result};

#[async_trait]
impl Environments for Session {
    async fn environment_keys(&mut self) -> Result<Vec<String>> {
        let rows = sqlx::query_scalar("select `key` from environments order by position, `key`");
        Ok(rows.fetch_all(&mut *self.0).await?)
    }

    async fn insert_environment(&mut self, environment: &NewEnvironment<'_>) -> Result<()> {
        sqlx::query(
            "insert into environments (`key`, name, protected, position) values (?, ?, ?, ?)",
        )
        .bind(environment.key)
        .bind(environment.name)
        .bind(environment.protected)
        .bind(environment.position)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn environment(&mut self, key: &str) -> Result<EnvironmentRecord> {
        let row = sqlx::query_as(
            "select `key`, name, protected, position, created_at from environments
             where `key` = ? for update",
        );
        Ok(row.bind(key).fetch_one(&mut *self.0).await?)
    }

    async fn update_environment(
        &mut self,
        key: &str,
        name: Option<&str>,
        protected: Option<bool>,
        position: Option<i32>,
    ) -> Result<()> {
        sqlx::query(
            "update environments set name = coalesce(?, name),
                 protected = coalesce(?, protected), position = coalesce(?, position)
             where `key` = ?",
        )
        .bind(name)
        .bind(protected)
        .bind(position)
        .bind(key)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn delete_environment(&mut self, key: &str) -> Result<()> {
        // Nobody can add something to it any more.
        let row = sqlx::query("select 1 from environments where `key` = ? for update");
        row.bind(key).execute(&mut *self.0).await?;
        // Others delete these without the lock of a project. They lock the row before its place
        // in an index, and the foreign key would find it there.
        for (rows, delete) in [
            (
                "select id from edge_keys where environment = ? order by id",
                "delete from edge_keys where id = ?",
            ),
            (
                "select id from organization_roles where environment = ? order by id",
                "delete from organization_roles where id = ?",
            ),
            (
                "select id from organization_tokens where environment = ? order by id",
                "delete from organization_tokens where id = ?",
            ),
        ] {
            let ids: Vec<Uuid> = sqlx::query_scalar(rows).bind(key).fetch_all(&mut *self.0).await?;
            for id in ids {
                sqlx::query(delete).bind(id).execute(&mut *self.0).await?;
            }
        }
        for query in [
            "insert into erasures (experiment) select id from experiments where environment = ?",
            "delete from environments where `key` = ?",
        ] {
            sqlx::query(query).bind(key).execute(&mut *self.0).await?;
        }
        Ok(())
    }
}
