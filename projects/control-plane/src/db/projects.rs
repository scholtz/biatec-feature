use async_trait::async_trait;
use serde::Serialize;

use super::{Result, Timestamp};

#[async_trait]
pub trait Projects: Send {
    async fn insert_project(&mut self, project: &NewProject<'_>) -> Result<()>;
    /// `Error::NotFound` when it does not exist.
    async fn project(&mut self, key: &str) -> Result<ProjectRecord>;
    /// `None` leaves a value as it is.
    async fn update_project(
        &mut self,
        key: &str,
        name: Option<&str>,
        description: Option<&str>,
    ) -> Result<()>;
    /// With everything in it. The events follow later, see `Housekeeping`.
    async fn delete_project(&mut self, key: &str) -> Result<()>;
    /// Flags that are on in a protected environment.
    async fn count_live_flags(&mut self, project: &str) -> Result<i64>;
}

pub struct NewProject<'a> {
    pub key: &'a str,
    pub name: &'a str,
    pub description: &'a str,
    pub organization: &'a str,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProjectRecord {
    pub key: String,
    pub name: String,
    pub description: String,
    pub organization: String,
    pub created_at: Timestamp,
}
