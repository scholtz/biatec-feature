use async_trait::async_trait;
use uuid::Uuid;

use super::Result;

/// Flag files that environments follow, and how far reading them got.
///
/// Times are Unix seconds, given by the caller. Reading belongs to one holder at a time, as with
/// `Warehouses`: a change of the settings takes it away.
#[async_trait]
pub trait GitSources: Send + Sync {
    /// Of one project, by environment.
    async fn git_sources(&self, project: &str) -> Result<Vec<GitSourceRecord>>;

    /// Those whose time has come, the longest waiting first, without those of blocked
    /// organizations.
    async fn due_git_sources(&self, now: i64, limit: i64) -> Result<Vec<GitSourceRecord>>;

    /// Takes the right to read until `until`, under a name that nobody else uses. False while
    /// another has it.
    async fn claim_git_source(&self, id: Uuid, holder: &str, now: i64, until: i64) -> Result<bool>;

    /// Gives back the right after a look that applied nothing: the problem, or empty, and
    /// when to look again. Does nothing when `holder` has lost that right.
    async fn settle_git_source(
        &self,
        id: Uuid,
        holder: &str,
        problem: &str,
        now: i64,
        next: i64,
    ) -> Result<()>;
}

/// What changes together with flags or with an entry in the log.
#[async_trait]
pub trait GitSourceChanges: Send {
    async fn git_source(
        &mut self,
        project: &str,
        environment: &str,
    ) -> Result<Option<GitSourceRecord>>;

    /// Creates it, or changes the one of the environment. What was applied is forgotten, it
    /// is due at once, and whoever is reading it loses the right to.
    async fn save_git_source(&mut self, source: &GitSourceSettings<'_>) -> Result<()>;

    /// False when there is none.
    async fn delete_git_source(&mut self, project: &str, environment: &str) -> Result<bool>;

    /// Claims it for `holder` until then, and takes another claim away. False when there is
    /// none.
    async fn claim_git_source_anew(
        &mut self,
        project: &str,
        environment: &str,
        holder: &str,
        until: i64,
    ) -> Result<bool>;

    /// Keeps others from changing it until the end of the transaction. False when `holder`
    /// has lost the right to read it.
    async fn hold_git_source(&mut self, id: Uuid, holder: &str) -> Result<bool>;

    /// Notes what was applied, and gives back the right to read.
    async fn applied_git_source(
        &mut self,
        id: Uuid,
        holder: &str,
        applied: &GitSourceApplied<'_>,
    ) -> Result<()>;
}

#[derive(Debug)]
pub struct GitSourceSettings<'a> {
    pub id: Uuid,
    pub project: &'a str,
    pub environment: &'a str,
    pub url: &'a str,
    /// Empty for none.
    pub token: &'a str,
    pub author_id: &'a str,
    pub author: &'a str,
}

#[derive(Debug)]
pub struct GitSourceApplied<'a> {
    pub content_hash: &'a str,
    /// JSON array of the keys of the flags that the source manages.
    pub managed: &'a str,
    /// JSON array of the flags that could not follow the file.
    pub flag_problems: &'a str,
    pub now: i64,
    pub next: i64,
}

/// Not `Serialize`, because the token must never leave.
#[derive(Clone)]
pub struct GitSourceRecord {
    pub id: Uuid,
    pub project: String,
    pub environment: String,
    pub organization: String,
    pub url: String,
    pub token: String,
    pub author_id: String,
    pub author: String,
    pub content_hash: String,
    pub managed: String,
    pub flag_problems: String,
    pub problem: String,
    pub checked_at: i64,
    pub applied_at: i64,
}
