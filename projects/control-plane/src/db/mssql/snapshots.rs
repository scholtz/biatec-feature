use std::collections::HashMap;
use std::time::Duration;

use async_trait::async_trait;
use tokio::time::{Instant, sleep};

use super::connection::{Connection, Pool};
use super::{SqlServer, sql};
use crate::db::{Changes, Published, Result, Snapshots, StoredSnapshot};

/// SQL Server cannot tell the replicas about changes, so they ask this often.
const PAUSE: Duration = Duration::from_millis(500);

#[async_trait]
impl Snapshots for SqlServer {
    async fn published(&self) -> Result<Vec<Published>> {
        let rows = sql("select environment, project, max(revision) as revision from snapshots
             group by environment, project");
        rows.all(&mut self.connection().await?).await
    }

    async fn snapshot(&self, of: &Published) -> Result<Option<StoredSnapshot>> {
        let row = sql("select schema_version, checksum, content,
                 datediff_big(second, '1970-01-01', created_at) as published_at
             from snapshots where environment = @P1 and project = @P2 and revision = @P3");
        let row = row.bind(&of.environment).bind(&of.project).bind(of.revision);
        row.optional(&mut self.connection().await?).await
    }

    async fn edge_keys(&self) -> Result<HashMap<Vec<u8>, String>> {
        let keys = sql("select hash, environment from edge_keys");
        let keys: Vec<(Vec<u8>, String)> = keys.all(&mut self.connection().await?).await?;
        Ok(keys.into_iter().collect())
    }

    async fn changes(&self) -> Result<Box<dyn Changes>> {
        let pool = self.pool.clone();
        let seen = signals(&pool).await?;
        Ok(Box::new(Watcher { pool, seen }))
    }
}

struct Watcher {
    pool: Pool,
    seen: Signals,
}

/// How many there are, and the last one. The last one alone is not enough: a transaction
/// with a smaller number can end later.
type Signals = (i64, Option<i64>);

async fn signals(pool: &Pool) -> Result<Signals> {
    let mut db = Connection::new(pool.get().await?);
    sql("select count_big(*), max(id) from signals").one(&mut db).await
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
