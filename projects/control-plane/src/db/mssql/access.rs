use async_trait::async_trait;
use uuid::Uuid;

use super::row::Json;
use super::statement::Text;
use super::{Session, added, sql};
use crate::db::{
    Access, GrantRecord, NewInvitation, NewRole, NewToken, OpenInvitation, Result, RoleRecord,
    StoredToken,
};

impl Session {
    async fn add_role(&mut self, id: Uuid, role: &NewRole<'_>) -> Result<u64> {
        if let Some(person) = role.user_id {
            self.claim_person(person).await?;
        }
        if let Some(environment) = role.environment {
            self.keep_environment(environment).await?;
        }
        sql("insert into organization_roles (id, user_id, group_name, role, project, environment,
                 organization)
             values (@P1, @P2, @P3, @P4, @P5, @P6, @P7)")
        .bind(id)
        .bind(role.user_id)
        .bind(role.group_name.map(Text))
        .bind(role.role)
        .bind(role.project)
        .bind(role.environment)
        .bind(role.organization)
        .run(&mut self.db)
        .await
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
            Some(("user", id)) => (
                "select cast(iif(exists (select 1 from users u
                     join granted_roles b on b.person = u.id
                     join organizations o on o.[key] = b.organization
                     where u.id = @P1 and u.disabled = 0 and b.organization = @P2
                       and o.blocked = 0
                       and b.role = 'admin' and (b.project is null or b.project = @P3)
                       and (b.environment is null or b.environment = @P4)), 1, 0) as bit)",
                id,
            ),
            Some(("token", id)) => (
                "select cast(iif(exists (select 1 from organization_tokens t
                     join organizations o on o.[key] = t.organization
                     where t.id = @P1 and t.organization = @P2 and o.blocked = 0
                       and t.role = 'admin' and (t.project is null or t.project = @P3)
                       and (t.environment is null or t.environment = @P4)
                       and (t.expires_at is null or t.expires_at > sysutcdatetime())), 1, 0)
                     as bit)",
                id,
            ),
            _ => return Ok(false),
        };
        let Ok(id) = id.parse::<Uuid>() else { return Ok(false) };
        let answer = sql(query).bind(id).bind(organization).bind(project).bind(environment);
        answer.one(&mut self.db).await
    }

    async fn is_member(&mut self, organization: &str, person: Uuid) -> Result<bool> {
        let answer = sql("select cast(iif(exists (select 1 from organization_roles
                 where organization = @P1 and user_id = @P2), 1, 0) as bit)");
        answer.bind(organization).bind(person).one(&mut self.db).await
    }

    async fn active_grants(
        &mut self,
        person: Uuid,
        organization: &str,
    ) -> Result<Vec<GrantRecord>> {
        let rows = sql("select g.role, g.project, g.environment
             from granted_roles g join users u on u.id = g.person
             where g.person = @P1 and u.disabled = 0 and g.organization = @P2
               and not exists (select 1 from organizations
                   where [key] = g.organization and blocked = 1)");
        rows.bind(person).bind(organization).all(&mut self.db).await
    }

    async fn count_tokens_of(&mut self, organization: &str, owner: &str) -> Result<i64> {
        let count = sql("select count(*) from organization_tokens
             where organization = @P1 and owner = @P2
                 and (expires_at is null or expires_at > sysutcdatetime())");
        count.bind(organization).bind(owner).one(&mut self.db).await
    }

    async fn count_administrators(&mut self, organization: &str) -> Result<i64> {
        let count = sql("select count(*) from organization_roles
             where organization = @P1 and role = 'admin' and project is null
                 and environment is null");
        count.bind(organization).one(&mut self.db).await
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
        let row = sql(
            "select id, user_id, group_name, role, project, environment, organization, created_at
             from organization_roles with (updlock, rowlock)
             where organization = @P1 and id = @P2",
        );
        row.bind(organization).bind(id).one(&mut self.db).await
    }

    async fn delete_role(&mut self, id: Uuid) -> Result<()> {
        let query = sql("delete from organization_roles where id = @P1");
        query.bind(id).run(&mut self.db).await?;
        Ok(())
    }

    async fn insert_token(&mut self, token: &NewToken<'_>) -> Result<()> {
        if let Some(environment) = token.environment {
            self.keep_environment(environment).await?;
        }
        // SQL Server knows no later years.
        sql("insert into organization_tokens (id, name, hash, hint, role, project, environment,
                 created_by, organization, owner, permissions, expires_at)
             values (@P1, @P2, @P3, @P4, @P5, @P6, @P7, @P8, @P9, @P10, @P12,
                 case when @P11 > datediff(day, sysutcdatetime(), '9999-12-30')
                     then cast('9999-12-31T23:59:59.999999' as datetime2(6))
                     else dateadd(day, @P11, sysutcdatetime()) end)")
        .bind(token.id)
        .bind(Text(token.name))
        .bind(token.hash)
        .bind(Text(token.hint))
        .bind(token.role)
        .bind(token.project)
        .bind(token.environment)
        .bind(Text(token.created_by))
        .bind(token.organization)
        .bind(token.owner)
        .bind(token.expires_in_days)
        .bind(token.permissions.map(Json))
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn token_is_live(&mut self, organization: &str, id: Uuid) -> Result<bool> {
        let live = sql("select cast(iif(exists (select 1 from organization_tokens t
                 where t.organization = @P1 and t.id = @P2
                   and (t.expires_at is null or t.expires_at > sysutcdatetime())
                   and not exists (select 1 from organizations
                       where [key] = t.organization and blocked = 1)), 1, 0) as bit)");
        live.bind(organization).bind(id).one(&mut self.db).await
    }

    async fn token(&mut self, organization: &str, id: Uuid) -> Result<StoredToken> {
        let row = sql(
            "select name, project, environment, owner from organization_tokens with (updlock, rowlock)
             where organization = @P1 and id = @P2",
        );
        row.bind(organization).bind(id).one(&mut self.db).await
    }

    async fn delete_token(&mut self, id: Uuid) -> Result<()> {
        let query = sql("delete from organization_tokens where id = @P1");
        query.bind(id).run(&mut self.db).await?;
        Ok(())
    }

    async fn insert_invitation(&mut self, invitation: &NewInvitation<'_>) -> Result<()> {
        sql("insert into invitations (id, organization, hash, role, project, created_by, creator)
             values (@P1, @P2, @P3, @P4, @P5, @P6, @P7)")
        .bind(invitation.id)
        .bind(invitation.organization)
        .bind(invitation.hash)
        .bind(invitation.role)
        .bind(invitation.project)
        .bind(Text(invitation.created_by))
        .bind(Text(invitation.creator))
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn open_invitation(&mut self, hash: &[u8]) -> Result<Option<OpenInvitation>> {
        // The row before its place in the index, as when somebody deletes it.
        let id = sql("select id from invitations where hash = @P1").bind(hash);
        let Some(id) = id.optional::<Uuid>(&mut self.db).await? else { return Ok(None) };
        let row = sql("select id, creator, organization, role, project
             from invitations with (updlock, rowlock)
             where id = @P1 and expires_at > sysutcdatetime()");
        row.bind(id).optional(&mut self.db).await
    }

    async fn invited_to(&mut self, hash: &[u8]) -> Result<Option<(String, Option<String>)>> {
        let row = sql("select organization, project from invitations where hash = @P1");
        row.bind(hash).optional(&mut self.db).await
    }

    async fn invitation_scope(
        &mut self,
        organization: &str,
        id: Uuid,
    ) -> Result<(String, Option<String>)> {
        let row = sql("select role, project from invitations with (updlock, rowlock)
             where organization = @P1 and id = @P2");
        row.bind(organization).bind(id).one(&mut self.db).await
    }

    async fn delete_invitation(&mut self, organization: &str, id: Uuid) -> Result<()> {
        let query = sql("delete from invitations where organization = @P1 and id = @P2");
        query.bind(organization).bind(id).run(&mut self.db).await?;
        Ok(())
    }
}
