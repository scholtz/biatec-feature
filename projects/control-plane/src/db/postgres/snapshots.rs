use std::collections::HashMap;
use std::time::Duration;

use async_trait::async_trait;
use sqlx::postgres::PgListener;

use super::{CHANNEL, Postgres};
use crate::db::{Changes, Published, Result, Snapshots, StoredSnapshot};

#[async_trait]
impl Snapshots for Postgres {
    async fn published(&self) -> Result<Vec<Published>> {
        let query = "select environment, project, max(revision) as revision from snapshots
             group by environment, project";
        Ok(sqlx::query_as(query).fetch_all(&self.pool).await?)
    }

    async fn snapshot(&self, of: &Published) -> Result<Option<StoredSnapshot>> {
        let row = sqlx::query_as(
            "select schema_version, checksum, content,
                 extract(epoch from created_at)::bigint as published_at
             from snapshots where environment = $1 and project = $2 and revision = $3",
        );
        let row = row.bind(&of.environment).bind(&of.project).bind(of.revision);
        Ok(row.fetch_optional(&self.pool).await?)
    }

    async fn edge_keys(&self) -> Result<HashMap<Vec<u8>, String>> {
        let keys = sqlx::query_as("select hash, environment from edge_keys");
        Ok(keys.fetch_all(&self.pool).await?.into_iter().collect())
    }

    async fn changes(&self) -> Result<Box<dyn Changes>> {
        let mut listener = PgListener::connect_with(&self.pool).await?;
        listener.listen(CHANNEL).await?;
        Ok(Box::new(Listener(listener)))
    }
}

struct Listener(PgListener);

#[async_trait]
impl Changes for Listener {
    async fn wait(&mut self, time: Duration) -> Result<bool> {
        match tokio::time::timeout(time, self.0.try_recv()).await {
            Ok(notification) => Ok(notification?.is_some()),
            Err(_) => Ok(true),
        }
    }
}
