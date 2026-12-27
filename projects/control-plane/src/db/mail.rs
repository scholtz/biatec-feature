use async_trait::async_trait;

use super::{Result, Timestamp};

/// The texts of messages that organizations have changed.
#[async_trait]
pub trait MailTemplates: Send + Sync {
    async fn templates(&self, organization: &str) -> Result<Vec<TemplateRecord>>;

    async fn template(
        &self,
        organization: &str,
        kind: &str,
        language: &str,
    ) -> Result<Option<TemplateRecord>>;
}

/// Changes of the texts, in the transaction of the permission check and the audit entry.
#[async_trait]
pub trait TemplateChanges: Send {
    /// Replaces the text of the kind in the language.
    async fn save_template(&mut self, template: &NewTemplate<'_>) -> Result<()>;

    /// False when there was none.
    async fn delete_template(
        &mut self,
        organization: &str,
        kind: &str,
        language: &str,
    ) -> Result<bool>;
}

pub struct NewTemplate<'a> {
    pub organization: &'a str,
    pub kind: &'a str,
    pub language: &'a str,
    pub subject: &'a str,
    pub body: &'a str,
    /// For people to read.
    pub updated_by: &'a str,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct TemplateRecord {
    pub kind: String,
    pub language: String,
    pub subject: String,
    pub body: String,
    pub updated_by: String,
    pub updated_at: Timestamp,
}
