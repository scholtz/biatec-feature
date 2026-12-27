use async_trait::async_trait;

use super::{MySql, Session};
use crate::db::{MailTemplates, NewTemplate, Result, TemplateChanges, TemplateRecord};

#[async_trait]
impl MailTemplates for MySql {
    async fn templates(&self, organization: &str) -> Result<Vec<TemplateRecord>> {
        let rows = sqlx::query_as(
            "select kind, language, subject, body, updated_by, updated_at from mail_templates
             where organization = ? order by kind, language",
        );
        Ok(rows.bind(organization).fetch_all(&self.pool).await?)
    }

    async fn template(
        &self,
        organization: &str,
        kind: &str,
        language: &str,
    ) -> Result<Option<TemplateRecord>> {
        let row = sqlx::query_as(
            "select kind, language, subject, body, updated_by, updated_at from mail_templates
             where organization = ? and kind = ? and language = ?",
        );
        Ok(row.bind(organization).bind(kind).bind(language).fetch_optional(&self.pool).await?)
    }
}

#[async_trait]
impl TemplateChanges for Session {
    async fn save_template(&mut self, template: &NewTemplate<'_>) -> Result<()> {
        sqlx::query(
            "insert into mail_templates (organization, kind, language, subject, body, updated_by)
             values (?, ?, ?, ?, ?, ?)
             on duplicate key update subject = values(subject), body = values(body),
                 updated_by = values(updated_by), updated_at = now(6)",
        )
        .bind(template.organization)
        .bind(template.kind)
        .bind(template.language)
        .bind(template.subject)
        .bind(template.body)
        .bind(template.updated_by)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn delete_template(
        &mut self,
        organization: &str,
        kind: &str,
        language: &str,
    ) -> Result<bool> {
        let deleted = sqlx::query(
            "delete from mail_templates where organization = ? and kind = ? and language = ?",
        );
        let deleted = deleted.bind(organization).bind(kind).bind(language).execute(&mut *self.0);
        Ok(deleted.await?.rows_affected() == 1)
    }
}
