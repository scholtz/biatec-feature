use async_trait::async_trait;

use super::Result;

/// For probes and metrics.
#[async_trait]
pub trait Monitoring: Send + Sync {
    /// Whether the database answers.
    async fn ping(&self) -> Result<()>;

    fn connections(&self) -> Connections;

    /// Edges that were seen in the last 30 seconds, for every environment.
    async fn edge_counts(&self) -> Result<Vec<EdgeCount>>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Connections {
    pub open: usize,
    /// Open ones that nobody uses now.
    pub idle: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EdgeCount {
    pub environment: String,
    pub online: i64,
    /// Online ones that do not have all current snapshots.
    pub behind: i64,
}
