use async_trait::async_trait;
use uuid::Uuid;

use super::Result;

/// Keys of edges and applications.
#[async_trait]
pub trait Keys: Send {
    async fn insert_edge_key(&mut self, key: &NewEdgeKey<'_>) -> Result<()>;
    /// Locks it. `Error::NotFound` when it does not exist.
    async fn edge_key(&mut self, id: Uuid) -> Result<KeyRecord>;
    async fn delete_edge_key(&mut self, id: Uuid) -> Result<()>;

    async fn insert_sdk_key(&mut self, key: &NewSdkKey<'_>) -> Result<()>;
    /// Locks it. `Error::NotFound` when it does not exist.
    async fn sdk_key(&mut self, project: &str, id: Uuid) -> Result<KeyRecord>;
    async fn delete_sdk_key(&mut self, id: Uuid) -> Result<()>;
}

pub struct NewEdgeKey<'a> {
    pub id: Uuid,
    pub environment: &'a str,
    pub name: &'a str,
    pub hash: &'a [u8],
    pub hint: &'a str,
    pub created_by: &'a str,
}

pub struct NewSdkKey<'a> {
    pub id: Uuid,
    pub project: &'a str,
    pub environment: &'a str,
    pub kind: &'a str,
    pub name: &'a str,
    pub hash: &'a [u8],
    pub hint: &'a str,
    pub created_by: &'a str,
}

#[derive(Debug, Clone)]
pub struct KeyRecord {
    pub environment: String,
    pub name: String,
}
