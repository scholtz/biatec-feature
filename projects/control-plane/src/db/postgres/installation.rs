use async_trait::async_trait;

use super::Session;
use crate::db::{EnvironmentRecord, Environments, NewEnvironment, Result};

#[async_trait]
impl Environments for Session {
    async fn environment_keys(&mut self) -> Result<Vec<String>> {
        let rows = sqlx::query_scalar("select key from environments order by position, key");
        Ok(rows.fetch_all(&mut *self.0).await?)
    }

    async fn insert_environment(&mut self, environment: &NewEnvironment<'_>) -> Result<()> {
        sqlx::query(
            "insert into environments (key, name, protected, position) values ($1, $2, $3, $4)",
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
            "select key, name, protected, position, created_at from environments
             where key = $1 for update",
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
            "update environments set name = coalesce($2, name),
                 protected = coalesce($3, protected), position = coalesce($4, position)
             where key = $1",
        )
        .bind(key)
        .bind(name)
        .bind(protected)
        .bind(position)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn delete_environment(&mut self, key: &str) -> Result<()> {
        let query = sqlx::query("delete from environments where key = $1");
        query.bind(key).execute(&mut *self.0).await?;
        Ok(())
    }
}
