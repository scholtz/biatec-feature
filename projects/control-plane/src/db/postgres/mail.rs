use async_trait::async_trait;

use super::{Postgres, Session};
use crate::db::{MailTemplates, NewTemplate, Result, TemplateChanges, TemplateRecord};

#[async_trait]
impl MailTemplates for Postgres {
    async fn templates(&self, organization: &str) -> Result<Vec<TemplateRecord>> {
        let rows = sqlx::query_as(
            "select kind, language, subject, body, updated_by, updated_at from mail_templates
             where organization = $1 order by kind, language",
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
             where organization = $1 and kind = $2 and language = $3",
        );
        Ok(row.bind(organization).bind(kind).bind(language).fetch_optional(&self.pool).await?)
    }
}

#[async_trait]
impl TemplateChanges for Session {
    async fn save_template(&mut self, template: &NewTemplate<'_>) -> Result<()> {
        sqlx::query(
            "insert into mail_templates (organization, kind, language, subject, body, updated_by)
             values ($1, $2, $3, $4, $5, $6)
             on conflict (organization, kind, language) do update
             set subject = $4, body = $5, updated_by = $6, updated_at = now()",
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
            "delete from mail_templates where organization = $1 and kind = $2 and language = $3",
        );
        let deleted = deleted.bind(organization).bind(kind).bind(language).execute(&mut *self.0);
        Ok(deleted.await?.rows_affected() == 1)
    }
}
