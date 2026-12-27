use async_trait::async_trait;

use super::statement::Text;
use super::{Session, SqlServer, sql};
use crate::db::{MailTemplates, NewTemplate, Result, TemplateChanges, TemplateRecord};

#[async_trait]
impl MailTemplates for SqlServer {
    async fn templates(&self, organization: &str) -> Result<Vec<TemplateRecord>> {
        let rows = sql("select kind, language, subject, body, updated_by, updated_at
             from mail_templates where organization = @P1 order by kind, language");
        rows.bind(organization).all(&mut self.connection().await?).await
    }

    async fn template(
        &self,
        organization: &str,
        kind: &str,
        language: &str,
    ) -> Result<Option<TemplateRecord>> {
        let row = sql("select kind, language, subject, body, updated_by, updated_at
             from mail_templates where organization = @P1 and kind = @P2 and language = @P3");
        row.bind(organization)
            .bind(kind)
            .bind(language)
            .optional(&mut self.connection().await?)
            .await
    }
}

#[async_trait]
impl TemplateChanges for Session {
    async fn save_template(&mut self, template: &NewTemplate<'_>) -> Result<()> {
        // Two saves at the same moment: the lock of the key makes the second one an update.
        sql("merge mail_templates with (holdlock) as t
             using (select @P1 as organization, @P2 as kind, @P3 as language) as s
                 on t.organization = s.organization and t.kind = s.kind
                     and t.language = s.language
             when matched then update set subject = @P4, body = @P5, updated_by = @P6,
                 updated_at = sysutcdatetime()
             when not matched then insert (organization, kind, language, subject, body, updated_by)
                 values (@P1, @P2, @P3, @P4, @P5, @P6);")
        .bind(template.organization)
        .bind(template.kind)
        .bind(template.language)
        .bind(Text(template.subject))
        .bind(Text(template.body))
        .bind(Text(template.updated_by))
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn delete_template(
        &mut self,
        organization: &str,
        kind: &str,
        language: &str,
    ) -> Result<bool> {
        let deleted = sql("delete from mail_templates
             where organization = @P1 and kind = @P2 and language = @P3");
        let deleted = deleted.bind(organization).bind(kind).bind(language);
        Ok(deleted.run(&mut self.db).await? == 1)
    }
}
