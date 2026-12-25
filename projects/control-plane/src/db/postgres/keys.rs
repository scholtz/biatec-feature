use async_trait::async_trait;
use uuid::Uuid;

use super::Session;
use crate::db::{KeyRecord, Keys, NewEdgeKey, NewSdkKey, Result};

#[async_trait]
impl Keys for Session {
    async fn insert_edge_key(&mut self, key: &NewEdgeKey<'_>) -> Result<()> {
        sqlx::query(
            "insert into edge_keys (id, environment, name, hash, hint, created_by)
             values ($1, $2, $3, $4, $5, $6)",
        )
        .bind(key.id)
        .bind(key.environment)
        .bind(key.name)
        .bind(key.hash)
        .bind(key.hint)
        .bind(key.created_by)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn edge_key(&mut self, id: Uuid) -> Result<KeyRecord> {
        let row =
            sqlx::query_as("select environment, name from edge_keys where id = $1 for update");
        Ok(row.bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn delete_edge_key(&mut self, id: Uuid) -> Result<()> {
        let query = sqlx::query("delete from edge_keys where id = $1");
        query.bind(id).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn insert_sdk_key(&mut self, key: &NewSdkKey<'_>) -> Result<()> {
        sqlx::query(
            "insert into sdk_keys (id, project, environment, kind, name, hash, hint, created_by)
             values ($1, $2, $3, $4, $5, $6, $7, $8)",
        )
        .bind(key.id)
        .bind(key.project)
        .bind(key.environment)
        .bind(key.kind)
        .bind(key.name)
        .bind(key.hash)
        .bind(key.hint)
        .bind(key.created_by)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn sdk_key(&mut self, project: &str, id: Uuid) -> Result<KeyRecord> {
        let row = sqlx::query_as(
            "select environment, name from sdk_keys where project = $1 and id = $2 for update",
        );
        Ok(row.bind(project).bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn delete_sdk_key(&mut self, id: Uuid) -> Result<()> {
        let query = sqlx::query("delete from sdk_keys where id = $1");
        query.bind(id).execute(&mut *self.0).await?;
        Ok(())
    }
}
