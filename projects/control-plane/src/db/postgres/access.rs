use async_trait::async_trait;
use uuid::Uuid;

use super::Session;
use crate::db::{
    Access, GrantRecord, NewInvitation, NewRole, NewToken, OpenInvitation, Result, RoleRecord,
    StoredToken,
};

#[async_trait]
impl Access for Session {
    async fn is_administrator(
        &mut self,
        principal: &str,
        organization: &str,
        project: Option<&str>,
        environment: Option<&str>,
    ) -> Result<bool> {
        let answer = sqlx::query_scalar("select is_administrator($1, $2, $3, $4)");
        let answer = answer.bind(principal).bind(organization).bind(project).bind(environment);
        Ok(answer.fetch_one(&mut *self.0).await?)
    }

    async fn is_member(&mut self, organization: &str, person: Uuid) -> Result<bool> {
        let answer = sqlx::query_scalar(
            "select exists (select 1 from organization_roles
                 where organization = $1 and user_id = $2)",
        );
        Ok(answer.bind(organization).bind(person).fetch_one(&mut *self.0).await?)
    }

    async fn active_grants(
        &mut self,
        person: Uuid,
        organization: &str,
    ) -> Result<Vec<GrantRecord>> {
        let rows = sqlx::query_as(
            "select b.role, b.project, b.environment from organization_roles b, users u
             where u.id = $1 and not u.disabled and b.organization = $2
               and not exists (select 1 from organizations where key = b.organization and blocked)
               and (b.user_id = u.id
                 or (b.organization = 'default' and u.provider in ('ldap', 'oidc')
                     and b.group_name = any(u.groups)))",
        );
        Ok(rows.bind(person).bind(organization).fetch_all(&mut *self.0).await?)
    }

    async fn count_tokens_of(&mut self, organization: &str, owner: &str) -> Result<i64> {
        let count = sqlx::query_scalar(
            "select count(*) from organization_tokens where organization = $1 and owner = $2
                 and (expires_at is null or expires_at > now())",
        );
        Ok(count.bind(organization).bind(owner).fetch_one(&mut *self.0).await?)
    }

    async fn count_administrators(&mut self, organization: &str) -> Result<i64> {
        let count = sqlx::query_scalar(
            "select count(*) from organization_roles where organization = $1 and role = 'admin'
                 and project is null and environment is null",
        );
        Ok(count.bind(organization).fetch_one(&mut *self.0).await?)
    }

    async fn insert_role(&mut self, role: &NewRole<'_>) -> Result<RoleRecord> {
        let row = sqlx::query_as(
            "insert into organization_roles (id, user_id, group_name, role, project, environment,
                 organization)
             values ($1, $2, $3, $4, $5, $6, $7)
             returning id, user_id, group_name, role, project, environment, organization,
                 created_at",
        )
        .bind(Uuid::new_v4())
        .bind(role.user_id)
        .bind(role.group_name)
        .bind(role.role)
        .bind(role.project)
        .bind(role.environment)
        .bind(role.organization);
        Ok(row.fetch_one(&mut *self.0).await?)
    }

    async fn ensure_role(&mut self, role: &NewRole<'_>) -> Result<()> {
        sqlx::query(
            "insert into organization_roles (id, user_id, group_name, role, project, environment,
                 organization)
             values ($1, $2, $3, $4, $5, $6, $7) on conflict do nothing",
        )
        .bind(Uuid::new_v4())
        .bind(role.user_id)
        .bind(role.group_name)
        .bind(role.role)
        .bind(role.project)
        .bind(role.environment)
        .bind(role.organization)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn role(&mut self, organization: &str, id: Uuid) -> Result<RoleRecord> {
        let row = sqlx::query_as(
            "select id, user_id, group_name, role, project, environment, organization, created_at
             from organization_roles where organization = $1 and id = $2 for update",
        );
        Ok(row.bind(organization).bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn delete_role(&mut self, id: Uuid) -> Result<()> {
        let query = sqlx::query("delete from organization_roles where id = $1");
        query.bind(id).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn insert_token(&mut self, token: &NewToken<'_>) -> Result<()> {
        sqlx::query(
            "insert into organization_tokens (id, name, hash, hint, role, project, environment,
                 created_by, expires_at, organization, owner, permissions)
             values ($1, $2, $3, $4, $5, $6, $7, $8, now() + make_interval(days => $9), $10, $11,
                 $12)",
        )
        .bind(token.id)
        .bind(token.name)
        .bind(token.hash)
        .bind(token.hint)
        .bind(token.role)
        .bind(token.project)
        .bind(token.environment)
        .bind(token.created_by)
        .bind(token.expires_in_days)
        .bind(token.organization)
        .bind(token.owner)
        .bind(token.permissions)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn token_is_live(&mut self, organization: &str, id: Uuid) -> Result<bool> {
        let live = sqlx::query_scalar(
            "select exists (select 1 from organization_tokens t
                 where t.organization = $1 and t.id = $2
                   and (t.expires_at is null or t.expires_at > now())
                   and not exists (select 1 from organizations
                       where key = t.organization and blocked))",
        );
        Ok(live.bind(organization).bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn token(&mut self, organization: &str, id: Uuid) -> Result<StoredToken> {
        let row = sqlx::query_as(
            "select name, project, environment, owner from organization_tokens where organization = $1 and id = $2 for update",
        );
        Ok(row.bind(organization).bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn delete_token(&mut self, id: Uuid) -> Result<()> {
        let query = sqlx::query("delete from organization_tokens where id = $1");
        query.bind(id).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn insert_invitation(&mut self, invitation: &NewInvitation<'_>) -> Result<()> {
        sqlx::query(
            "insert into invitations (id, organization, hash, role, project, created_by, creator)
             values ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(invitation.id)
        .bind(invitation.organization)
        .bind(invitation.hash)
        .bind(invitation.role)
        .bind(invitation.project)
        .bind(invitation.created_by)
        .bind(invitation.creator)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn open_invitation(&mut self, hash: &[u8]) -> Result<Option<OpenInvitation>> {
        let row = sqlx::query_as(
            "select id, creator, organization, role, project from invitations
             where hash = $1 and expires_at > now() for update",
        );
        Ok(row.bind(hash).fetch_optional(&mut *self.0).await?)
    }

    async fn invited_to(&mut self, hash: &[u8]) -> Result<Option<(String, Option<String>)>> {
        let row = sqlx::query_as("select organization, project from invitations where hash = $1");
        Ok(row.bind(hash).fetch_optional(&mut *self.0).await?)
    }

    async fn invitation_scope(
        &mut self,
        organization: &str,
        id: Uuid,
    ) -> Result<(String, Option<String>)> {
        let row = sqlx::query_as(
            "select role, project from invitations where organization = $1 and id = $2 for update",
        );
        Ok(row.bind(organization).bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn delete_invitation(&mut self, organization: &str, id: Uuid) -> Result<()> {
        let query = sqlx::query("delete from invitations where organization = $1 and id = $2");
        query.bind(organization).bind(id).execute(&mut *self.0).await?;
        Ok(())
    }
}
