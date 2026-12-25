use async_trait::async_trait;
use uuid::Uuid;

use super::statement::Text;
use super::{Session, sql};
use crate::db::{KeyRecord, Keys, NewEdgeKey, NewSdkKey, Result};

#[async_trait]
impl Keys for Session {
    async fn insert_edge_key(&mut self, key: &NewEdgeKey<'_>) -> Result<()> {
        self.keep_environment(key.environment).await?;
        sql("insert into edge_keys (id, environment, name, hash, hint, created_by)
             values (@P1, @P2, @P3, @P4, @P5, @P6)")
        .bind(key.id)
        .bind(key.environment)
        .bind(Text(key.name))
        .bind(key.hash)
        .bind(Text(key.hint))
        .bind(Text(key.created_by))
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn edge_key(&mut self, id: Uuid) -> Result<KeyRecord> {
        let row = sql("select environment, name from edge_keys with (updlock, rowlock)
             where id = @P1");
        row.bind(id).one(&mut self.db).await
    }

    async fn delete_edge_key(&mut self, id: Uuid) -> Result<()> {
        sql("delete from edge_keys where id = @P1").bind(id).run(&mut self.db).await?;
        Ok(())
    }

    async fn insert_sdk_key(&mut self, key: &NewSdkKey<'_>) -> Result<()> {
        self.keep_environment(key.environment).await?;
        sql("insert into sdk_keys (id, project, environment, kind, name, hash, hint, created_by)
             values (@P1, @P2, @P3, @P4, @P5, @P6, @P7, @P8)")
        .bind(key.id)
        .bind(key.project)
        .bind(key.environment)
        .bind(key.kind)
        .bind(Text(key.name))
        .bind(key.hash)
        .bind(Text(key.hint))
        .bind(Text(key.created_by))
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn sdk_key(&mut self, project: &str, id: Uuid) -> Result<KeyRecord> {
        let row = sql("select environment, name from sdk_keys with (updlock, rowlock)
             where project = @P1 and id = @P2");
        row.bind(project).bind(id).one(&mut self.db).await
    }

    async fn delete_sdk_key(&mut self, id: Uuid) -> Result<()> {
        sql("delete from sdk_keys where id = @P1").bind(id).run(&mut self.db).await?;
        Ok(())
    }
}
