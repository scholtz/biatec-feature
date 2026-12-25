use async_trait::async_trait;
use serde::Serialize;

use super::{Result, Timestamp};

/// Environments, which all organizations share.
#[async_trait]
pub trait Environments: Send {
    /// In the order in which people see them.
    async fn environment_keys(&mut self) -> Result<Vec<String>>;
    async fn insert_environment(&mut self, environment: &NewEnvironment<'_>) -> Result<()>;
    /// Locks it. `Error::NotFound` when it does not exist.
    async fn environment(&mut self, key: &str) -> Result<EnvironmentRecord>;
    /// `None` leaves a value as it is.
    async fn update_environment(
        &mut self,
        key: &str,
        name: Option<&str>,
        protected: Option<bool>,
        position: Option<i32>,
    ) -> Result<()>;
    /// With all configurations in it.
    async fn delete_environment(&mut self, key: &str) -> Result<()>;
}

pub struct NewEnvironment<'a> {
    pub key: &'a str,
    pub name: &'a str,
    pub protected: bool,
    pub position: i32,
}

#[derive(Debug, Clone, Serialize)]
pub struct EnvironmentRecord {
    pub key: String,
    pub name: String,
    pub protected: bool,
    pub position: i32,
    pub created_at: Timestamp,
}
