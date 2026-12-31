use async_trait::async_trait;
use uuid::Uuid;

use super::row::Json;
use super::statement::Text;
use super::{Session, SqlServer, added, sql};
use crate::db::{
    Accounts, CustomRoleRecord, Error, GrantRecord, NewIdentity, Result, SessionHolder,
    TokenHolder, UnitOfWork,
};

#[async_trait]
impl Accounts for SqlServer {
    async fn token(&self, hash: &[u8]) -> Result<Option<TokenHolder>> {
        let row =
            sql("select id, name, organization, owner, permissions, role, project, environment
             from organization_tokens t
             where hash = @P1 and (expires_at is null or expires_at > sysutcdatetime())
               and not exists (select 1 from organizations
                   where [key] = t.organization and blocked = 1)");
        row.bind(hash).optional(&mut self.connection().await?).await
    }

    async fn token_by_id(&self, id: Uuid) -> Result<Option<TokenHolder>> {
        let row =
            sql("select id, name, organization, owner, permissions, role, project, environment
             from organization_tokens t
             where id = @P1 and (expires_at is null or expires_at > sysutcdatetime())
               and not exists (select 1 from organizations
                   where [key] = t.organization and blocked = 1)");
        row.bind(id).optional(&mut self.connection().await?).await
    }

    async fn session(&self, hash: &[u8], wanted: Option<&str>) -> Result<Option<SessionHolder>> {
        let row = sql("select u.id, u.username, u.provider, (
                 select top (1) m.organization from memberships m where m.person = u.id
                 order by iif(m.organization = coalesce(@P1, s.organization), 0, 1),
                     iif(m.organization = 'default', 0, 1), m.organization) as organization
             from sessions s join users u on u.id = s.user_id
             where s.hash = @P2 and s.expires_at > sysutcdatetime() and u.disabled = 0");
        row.bind(wanted).bind(hash).optional(&mut self.connection().await?).await
    }

    async fn grants(&self, person: Uuid, organization: &str) -> Result<Vec<GrantRecord>> {
        let rows = sql("select role, project, environment from granted_roles
             where person = @P1 and organization = @P2 order by role, project, environment");
        rows.bind(person).bind(organization).all(&mut self.connection().await?).await
    }

    async fn custom_roles(&self, organization: &str) -> Result<Vec<CustomRoleRecord>> {
        let rows = sql("select name, description, permissions, updated_by, updated_at
             from custom_roles where organization = @P1 order by name");
        rows.bind(organization).all(&mut self.connection().await?).await
    }

    async fn person_active(&self, person: Uuid) -> Result<bool> {
        let row = sql("select cast(1 - disabled as bit) from users where id = @P1");
        let row: Option<bool> = row.bind(person).optional(&mut self.connection().await?).await?;
        Ok(row.unwrap_or(false))
    }

    async fn projects_of(&self, organization: &str) -> Result<Vec<String>> {
        let rows = sql("select [key] from projects where organization = @P1");
        rows.bind(organization).all(&mut self.connection().await?).await
    }

    async fn end_session(&self, hash: &[u8]) -> Result<()> {
        let query = sql("delete from sessions where hash = @P1");
        query.bind(hash).run(&mut self.connection().await?).await?;
        Ok(())
    }

    async fn failed_sign_ins(&self, username: &str, minutes: i32) -> Result<i64> {
        let count = sql("select count(*) from login_failures
             where username_hash = cast(hashbytes('SHA2_256', @P1) as binary(32))
                 and at > dateadd(minute, -@P2, sysutcdatetime())");
        count.bind(Text(username)).bind(minutes).one(&mut self.connection().await?).await
    }

    async fn locked_sign_ins(&self, minutes: i32, failures: i64) -> Result<i64> {
        let count = sql("select count_big(*) from (select username_hash from login_failures
             where at > dateadd(minute, -@P1, sysutcdatetime())
             group by username_hash having count_big(*) >= @P2) as locked");
        count.bind(minutes).bind(failures).one(&mut self.connection().await?).await
    }

    async fn sign_in_failed(&self, username: &str) -> Result<()> {
        let query = sql("insert into login_failures (username) values (@P1)");
        query.bind(Text(username)).run(&mut self.connection().await?).await?;
        Ok(())
    }

    async fn local_account(&self, username: &str) -> Result<Option<(Uuid, Option<String>)>> {
        // The bytes alone would be cut off at their longest length.
        let row = sql("select id, password_hash from users
             where provider = 'local' and external_id = @P1
                 and external_bytes = cast(@P1 as varbinary(1400)) and disabled = 0");
        row.bind(Text(username)).optional(&mut self.connection().await?).await
    }

    async fn rename_identity(&self, provider: &str, from: &str, to: &str) -> Result<()> {
        let mut tx = self.session().await?;
        let Some(known) = tx.claim_identity(provider, from).await? else { return Ok(()) };
        let renamed = sql("update users set external_id = @P3
             where id = @P1
                 and not exists (select 1 from users where provider = @P2 and external_id = @P3
                     and external_bytes = cast(@P3 as varbinary(1400)))")
        .bind(known.id)
        .bind(provider)
        .bind(Text(to))
        .run(&mut tx.db)
        .await;
        // The other one can be added at the same moment.
        if added(renamed)? {
            tx.commit().await?;
        }
        Ok(())
    }

    async fn save_identity(&self, identity: &NewIdentity<'_>) -> Result<(Uuid, bool)> {
        if let Some(known) = self.update_identity(identity).await? {
            return Ok(known);
        }
        let id = Uuid::new_v4();
        let new =
            sql("insert into users (id, provider, external_id, username, display_name, groups)
             values (@P1, @P2, @P3, @P4, @P5, @P6)")
            .bind(id)
            .bind(identity.provider)
            .bind(Text(identity.external_id))
            .bind(Text(identity.username))
            .bind(Text(identity.display_name))
            .bind(Json(identity.groups));
        if added(new.run(&mut self.connection().await?).await)? {
            return Ok((id, false));
        }
        // Another sign-in of the same person was faster.
        self.update_identity(identity).await?.ok_or(Error::NotFound)
    }

    async fn finish_flow(&self, state_hash: &[u8]) -> Result<bool> {
        let flow = sql("insert into oidc_flows (state_hash, verifier, nonce, expires_at)
             values (@P1, '', '', dateadd(day, 1, sysutcdatetime()))");
        added(flow.bind(state_hash).run(&mut self.connection().await?).await)
    }
}

impl SqlServer {
    /// The person, when there is one.
    async fn update_identity(&self, identity: &NewIdentity<'_>) -> Result<Option<(Uuid, bool)>> {
        let mut tx = self.session().await?;
        let known = tx.claim_identity(identity.provider, identity.external_id).await?;
        let Some(Known { id, disabled }) = known else { return Ok(None) };
        // With the lock on the account, these see what the provider has changed meanwhile.
        let groups = sql("update users set groups = @P2 where id = @P1 and grouped = 0");
        groups.bind(id).bind(Json(identity.groups)).run(&mut tx.db).await?;
        sql("update users set username = @P2, display_name = @P3 where id = @P1
                 and not exists (select 1 from provisioned_users where person = @P1)")
        .bind(id)
        .bind(Text(identity.username))
        .bind(Text(identity.display_name))
        .run(&mut tx.db)
        .await?;
        tx.commit().await?;
        Ok(Some((id, disabled)))
    }
}

/// An account that is locked.
pub(super) struct Known {
    pub id: Uuid,
    pub disabled: bool,
}

impl Session {
    /// Locks the account by its id, like everything else that changes it. By the external id, the
    /// entry of the index would be locked first, and whoever changes that would wait for it.
    pub(super) async fn claim_identity(
        &mut self,
        provider: &str,
        external_id: &str,
    ) -> Result<Option<Known>> {
        let id = sql("select id from users where provider = @P1 and external_id = @P2
                 and external_bytes = cast(@P2 as varbinary(1400))");
        let id = id.bind(provider).bind(Text(external_id)).optional(&mut self.db).await?;
        let Some(id): Option<Uuid> = id else { return Ok(None) };
        let row = sql("select external_id, disabled from users with (updlock, rowlock)
             where id = @P1");
        let row: Option<(String, bool)> = row.bind(id).optional(&mut self.db).await?;
        // It can have changed during the wait.
        let known = row.filter(|(now, _)| now == external_id);
        Ok(known.map(|(_, disabled)| Known { id, disabled }))
    }
}
