use async_trait::async_trait;
use uuid::Uuid;

use super::{Session, added};
use crate::db::{
    Access, GrantRecord, NewInvitation, NewRole, NewToken, OpenInvitation, Result, RoleRecord,
    StoredToken,
};

impl Session {
    async fn add_role(&mut self, id: Uuid, role: &NewRole<'_>) -> sqlx::Result<()> {
        if let Some(person) = role.user_id {
            self.claim_person(person).await?;
        }
        sqlx::query(
            "insert into organization_roles (id, user_id, group_name, role, project, environment,
                 organization)
             values (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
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
}

#[async_trait]
impl Access for Session {
    async fn is_administrator(
        &mut self,
        principal: &str,
        organization: &str,
        project: Option<&str>,
        environment: Option<&str>,
    ) -> Result<bool> {
        let (query, id) = match principal.split_once(':') {
            // Directory groups never apply to other accounts or organizations.
            Some(("user", id)) => (
                "select exists (select 1 from users u
                     join organization_roles b on b.user_id = u.id
                         or (b.organization = 'default' and u.provider in ('ldap', 'oidc')
                             and b.group_name member of (u.`groups`))
                     join organizations o on o.`key` = b.organization
                     where u.id = ? and not u.disabled and b.organization = ? and not o.blocked
                       and b.role = 'admin' and (b.project is null or b.project = ?)
                       and (b.environment is null or b.environment = ?))",
                id,
            ),
            Some(("token", id)) => (
                "select exists (select 1 from organization_tokens t
                     join organizations o on o.`key` = t.organization
                     where t.id = ? and t.organization = ? and not o.blocked
                       and t.role = 'admin' and (t.project is null or t.project = ?)
                       and (t.environment is null or t.environment = ?)
                       and (t.expires_at is null or t.expires_at > now(6)))",
                id,
            ),
            _ => return Ok(false),
        };
        let Ok(id) = id.parse::<Uuid>() else { return Ok(false) };
        let answer = sqlx::query_scalar(query).bind(id).bind(organization);
        Ok(answer.bind(project).bind(environment).fetch_one(&mut *self.0).await?)
    }

    async fn is_member(&mut self, organization: &str, person: Uuid) -> Result<bool> {
        let answer = sqlx::query_scalar(
            "select exists (select 1 from organization_roles
                 where organization = ? and user_id = ?)",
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
             where u.id = ? and not u.disabled and b.organization = ?
               and not exists (select 1 from organizations where `key` = b.organization and blocked)
               and (b.user_id = u.id
                 or (b.organization = 'default' and u.provider in ('ldap', 'oidc')
                     and b.group_name member of (u.`groups`)))",
        );
        Ok(rows.bind(person).bind(organization).fetch_all(&mut *self.0).await?)
    }

    async fn count_tokens_of(&mut self, organization: &str, owner: &str) -> Result<i64> {
        let count = sqlx::query_scalar(
            "select count(*) from organization_tokens where organization = ? and owner = ?
                 and (expires_at is null or expires_at > now(6))",
        );
        Ok(count.bind(organization).bind(owner).fetch_one(&mut *self.0).await?)
    }

    async fn count_administrators(&mut self, organization: &str) -> Result<i64> {
        let count = sqlx::query_scalar(
            "select count(*) from organization_roles where organization = ? and role = 'admin'
                 and project is null and environment is null",
        );
        Ok(count.bind(organization).fetch_one(&mut *self.0).await?)
    }

    async fn insert_role(&mut self, role: &NewRole<'_>) -> Result<RoleRecord> {
        let id = Uuid::new_v4();
        self.add_role(id, role).await?;
        self.role(role.organization, id).await
    }

    async fn ensure_role(&mut self, role: &NewRole<'_>) -> Result<()> {
        added(self.add_role(Uuid::new_v4(), role).await)?;
        Ok(())
    }

    async fn role(&mut self, organization: &str, id: Uuid) -> Result<RoleRecord> {
        let row = sqlx::query_as(
            "select id, user_id, group_name, role, project, environment, organization, created_at
             from organization_roles where organization = ? and id = ? for update",
        );
        Ok(row.bind(organization).bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn delete_role(&mut self, id: Uuid) -> Result<()> {
        let query = sqlx::query("delete from organization_roles where id = ?");
        query.bind(id).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn insert_token(&mut self, token: &NewToken<'_>) -> Result<()> {
        // MySQL knows no later years.
        sqlx::query(
            "insert into organization_tokens (id, name, hash, hint, role, project, environment,
                 created_by, expires_at, organization, owner, permissions)
             values (?, ?, ?, ?, ?, ?, ?, ?, if(
                 ? > timestampdiff(day, now(6), '9999-12-31'), '9999-12-31 23:59:59.999999',
                 now(6) + interval ? day), ?, ?, ?)",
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
        .bind(token.expires_in_days)
        .bind(token.organization)
        .bind(token.owner)
        .bind(token.permissions)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn token_is_live(&mut self, organization: &str, id: Uuid) -> Result<bool> {
        let live = sqlx::query_scalar::<_, i64>(
            "select count(*) from organization_tokens t
             where t.organization = ? and t.id = ?
               and (t.expires_at is null or t.expires_at > now(6))
               and not exists (select 1 from organizations
                   where `key` = t.organization and blocked)",
        );
        Ok(live.bind(organization).bind(id).fetch_one(&mut *self.0).await? > 0)
    }

    async fn token(&mut self, organization: &str, id: Uuid) -> Result<StoredToken> {
        let row = sqlx::query_as(
            "select name, project, environment, owner from organization_tokens where organization = ? and id = ? for update",
        );
        Ok(row.bind(organization).bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn delete_token(&mut self, id: Uuid) -> Result<()> {
        let query = sqlx::query("delete from organization_tokens where id = ?");
        query.bind(id).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn insert_invitation(&mut self, invitation: &NewInvitation<'_>) -> Result<()> {
        sqlx::query(
            "insert into invitations (id, organization, hash, role, project, created_by, creator)
             values (?, ?, ?, ?, ?, ?, ?)",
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
        // The row before its place in the index, as when somebody deletes it.
        let id = sqlx::query_scalar("select id from invitations where hash = ?").bind(hash);
        let id: Option<Uuid> = id.fetch_optional(&mut *self.0).await?;
        let Some(id) = id else { return Ok(None) };
        let row = sqlx::query_as(
            "select id, creator, organization, role, project from invitations
             where id = ? and expires_at > now(6) for update",
        );
        Ok(row.bind(id).fetch_optional(&mut *self.0).await?)
    }

    async fn invited_to(&mut self, hash: &[u8]) -> Result<Option<(String, Option<String>)>> {
        let row = sqlx::query_as("select organization, project from invitations where hash = ?");
        Ok(row.bind(hash).fetch_optional(&mut *self.0).await?)
    }

    async fn invitation_scope(
        &mut self,
        organization: &str,
        id: Uuid,
    ) -> Result<(String, Option<String>)> {
        let row = sqlx::query_as(
            "select role, project from invitations where organization = ? and id = ? for update",
        );
        Ok(row.bind(organization).bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn delete_invitation(&mut self, organization: &str, id: Uuid) -> Result<()> {
        let query = sqlx::query("delete from invitations where organization = ? and id = ?");
        query.bind(organization).bind(id).execute(&mut *self.0).await?;
        Ok(())
    }
}
