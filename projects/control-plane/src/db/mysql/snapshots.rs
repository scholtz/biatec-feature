use std::collections::HashMap;
use std::time::Duration;

use async_trait::async_trait;
use sqlx::MySqlPool;
use tokio::time::{Instant, sleep};

use super::MySql;
use crate::db::{Changes, Published, Result, Snapshots, StoredSnapshot};

/// MySQL cannot tell the replicas about changes, so they ask this often.
const PAUSE: Duration = Duration::from_millis(500);

#[async_trait]
impl Snapshots for MySql {
    async fn published(&self) -> Result<Vec<Published>> {
        let query = "select environment, project, max(revision) as revision from snapshots
             group by environment, project";
        Ok(sqlx::query_as(query).fetch_all(&self.pool).await?)
    }

    async fn snapshot(&self, of: &Published) -> Result<Option<StoredSnapshot>> {
        let row = sqlx::query_as(
            "select schema_version, checksum, content,
                 cast(unix_timestamp(created_at) as signed) as published_at
             from snapshots where environment = ? and project = ? and revision = ?",
        );
        let row = row.bind(&of.environment).bind(&of.project).bind(of.revision);
        Ok(row.fetch_optional(&self.pool).await?)
    }

    async fn edge_keys(&self) -> Result<HashMap<Vec<u8>, String>> {
        let keys = sqlx::query_as("select hash, environment from edge_keys");
        Ok(keys.fetch_all(&self.pool).await?.into_iter().collect())
    }

    async fn changes(&self) -> Result<Box<dyn Changes>> {
        let pool = self.pool.clone();
        let seen = signals(&pool).await?;
        Ok(Box::new(Watcher { pool, seen }))
    }
}

struct Watcher {
    pool: MySqlPool,
    seen: Signals,
}

/// How many there are, and the last one. The last one alone is not enough: a transaction
/// with a smaller number can end later.
type Signals = (i64, Option<i64>);

async fn signals(pool: &MySqlPool) -> Result<Signals> {
    Ok(sqlx::query_as("select count(*), max(id) from signals").fetch_one(pool).await?)
}

#[async_trait]
impl Changes for Watcher {
    async fn wait(&mut self, time: Duration) -> Result<bool> {
        let end = Instant::now() + time;
        while Instant::now() < end {
            sleep(PAUSE.min(end - Instant::now())).await;
            let current = signals(&self.pool).await?;
            if current != self.seen {
                self.seen = current;
                break;
            }
        }
        Ok(true)
    }
}
