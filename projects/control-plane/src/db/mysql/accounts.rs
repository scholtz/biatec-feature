use async_trait::async_trait;
use sqlx::types::Json;
use uuid::Uuid;

use super::{MySql, Session, added};
use crate::db::{
    Accounts, CustomRoleRecord, Error, GrantRecord, NewIdentity, Result, SessionHolder, TokenHolder,
};

#[async_trait]
impl Accounts for MySql {
    async fn token(&self, hash: &[u8]) -> Result<Option<TokenHolder>> {
        let row = sqlx::query_as(
            "select id, name, organization, owner, permissions, role, project, environment
             from organization_tokens t
             where hash = ? and (expires_at is null or expires_at > now(6))
               and not exists (select 1 from organizations where `key` = t.organization and blocked)",
        );
        Ok(row.bind(hash).fetch_optional(&self.pool).await?)
    }

    async fn token_by_id(&self, id: Uuid) -> Result<Option<TokenHolder>> {
        let row = sqlx::query_as(
            "select id, name, organization, owner, permissions, role, project, environment
             from organization_tokens t
             where id = ? and (expires_at is null or expires_at > now(6))
               and not exists (select 1 from organizations where `key` = t.organization and blocked)",
        );
        Ok(row.bind(id).fetch_optional(&self.pool).await?)
    }

    async fn session(&self, hash: &[u8], wanted: Option<&str>) -> Result<Option<SessionHolder>> {
        let row = sqlx::query_as(
            "select u.id, u.username, u.provider, (
                 select m.organization from memberships m where m.person = u.id
                 order by not (m.organization <=> coalesce(?, s.organization)),
                     m.organization <> 'default', m.organization limit 1) as organization
             from sessions s join users u on u.id = s.user_id
             where s.hash = ? and s.expires_at > now(6) and not u.disabled",
        );
        Ok(row.bind(wanted).bind(hash).fetch_optional(&self.pool).await?)
    }

    async fn grants(&self, person: Uuid, organization: &str) -> Result<Vec<GrantRecord>> {
        let rows = sqlx::query_as(
            "select b.role, b.project, b.environment from organization_roles b, users u
             where u.id = ? and b.organization = ? and (b.user_id = u.id
                 -- Directory `groups` never apply to other accounts or organizations.
                 or (b.organization = 'default' and u.provider in ('ldap', 'oidc')
                     and b.group_name member of (u.`groups`)))
             order by 1, 2, 3",
        );
        Ok(rows.bind(person).bind(organization).fetch_all(&self.pool).await?)
    }

    async fn custom_roles(&self, organization: &str) -> Result<Vec<CustomRoleRecord>> {
        let rows = sqlx::query_as(
            "select name, description, permissions, updated_by, updated_at from custom_roles
             where organization = ? order by name",
        );
        Ok(rows.bind(organization).fetch_all(&self.pool).await?)
    }

    async fn person_active(&self, person: Uuid) -> Result<bool> {
        let row = sqlx::query_scalar("select not disabled from users where id = ?");
        Ok(row.bind(person).fetch_optional(&self.pool).await?.unwrap_or(false))
    }

    async fn projects_of(&self, organization: &str) -> Result<Vec<String>> {
        let rows = sqlx::query_scalar("select `key` from projects where organization = ?");
        Ok(rows.bind(organization).fetch_all(&self.pool).await?)
    }

    async fn end_session(&self, hash: &[u8]) -> Result<()> {
        sqlx::query("delete from sessions where hash = ?").bind(hash).execute(&self.pool).await?;
        Ok(())
    }

    async fn failed_sign_ins(&self, username: &str, minutes: i32) -> Result<i64> {
        let count = sqlx::query_scalar(
            "select count(*) from login_failures
             where username = ? and at > now(6) - interval ? minute",
        );
        Ok(count.bind(username).bind(minutes).fetch_one(&self.pool).await?)
    }

    async fn locked_sign_ins(&self, minutes: i32, failures: i64) -> Result<i64> {
        let count = sqlx::query_scalar(
            "select count(*) from (select username from login_failures
                 where at > now(6) - interval ? minute
                 group by username having count(*) >= ?) as locked",
        );
        Ok(count.bind(minutes).bind(failures).fetch_one(&self.pool).await?)
    }

    async fn sign_in_failed(&self, username: &str) -> Result<()> {
        sqlx::query("insert into login_failures (username) values (?)")
            .bind(username)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn local_account(&self, username: &str) -> Result<Option<(Uuid, Option<String>)>> {
        let row = sqlx::query_as(
            "select id, password_hash from users
             where provider = 'local' and external_id = ? and not disabled",
        );
        Ok(row.bind(username).fetch_optional(&self.pool).await?)
    }

    async fn rename_identity(&self, provider: &str, from: &str, to: &str) -> Result<()> {
        let mut tx = Session(self.pool.begin().await?);
        let Some(known) = tx.claim_identity(provider, from).await? else { return Ok(()) };
        // An `update` cannot read the same table in a condition, but in a join.
        let renamed = sqlx::query(
            "update users u left join users other
                 on other.provider = u.provider and other.external_id = ?
             set u.external_id = ? where u.id = ? and other.id is null",
        );
        let renamed = renamed.bind(to).bind(to).bind(known.id).execute(&mut *tx.0).await;
        // The other one can be added at the same moment.
        if added(renamed)? {
            tx.0.commit().await?;
        }
        Ok(())
    }

    async fn save_identity(&self, identity: &NewIdentity<'_>) -> Result<(Uuid, bool)> {
        if let Some(known) = self.update_identity(identity).await? {
            return Ok(known);
        }
        let id = Uuid::new_v4();
        let new = sqlx::query(
            "insert into users (id, provider, external_id, username, display_name, `groups`)
             values (?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(identity.provider)
        .bind(identity.external_id)
        .bind(identity.username)
        .bind(identity.display_name)
        .bind(Json(identity.groups));
        if added(new.execute(&self.pool).await)? {
            return Ok((id, false));
        }
        // Another sign-in of the same person was faster.
        self.update_identity(identity).await?.ok_or(Error::NotFound)
    }

    async fn finish_flow(&self, state_hash: &[u8]) -> Result<bool> {
        let flow = sqlx::query(
            "insert into oidc_flows (state_hash, verifier, nonce, expires_at)
             values (?, '', '', now(6) + interval 1 day)",
        );
        added(flow.bind(state_hash).execute(&self.pool).await)
    }
}

impl MySql {
    /// The person, when there is one.
    async fn update_identity(&self, identity: &NewIdentity<'_>) -> Result<Option<(Uuid, bool)>> {
        let mut tx = Session(self.pool.begin().await?);
        let known = tx.claim_identity(identity.provider, identity.external_id).await?;
        let Some(Known { id, disabled }) = known else { return Ok(None) };
        // With the lock on the account, these see what the provider has changed meanwhile.
        let groups = sqlx::query("update users set `groups` = ? where id = ? and not grouped");
        groups.bind(Json(identity.groups)).bind(id).execute(&mut *tx.0).await?;
        // A statement of its own, because an `update` would lock what it reads.
        if tx.provisioned_as(id).await?.is_none() {
            sqlx::query("update users set username = ?, display_name = ? where id = ?")
                .bind(identity.username)
                .bind(identity.display_name)
                .bind(id)
                .execute(&mut *tx.0)
                .await?;
        }
        tx.0.commit().await?;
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
        let id = sqlx::query_scalar("select id from users where provider = ? and external_id = ?");
        let id = id.bind(provider).bind(external_id).fetch_optional(&mut *self.0).await?;
        let Some(id): Option<Uuid> = id else { return Ok(None) };
        let row = sqlx::query_as("select external_id, disabled from users where id = ? for update");
        let row: Option<(String, bool)> = row.bind(id).fetch_optional(&mut *self.0).await?;
        // It can have changed during the wait.
        let known = row.filter(|(now, _)| now == external_id);
        Ok(known.map(|(_, disabled)| Known { id, disabled }))
    }

    /// The id for the identity provider.
    pub(super) async fn provisioned_as(&mut self, person: Uuid) -> Result<Option<Uuid>> {
        let row = sqlx::query_scalar("select id from provisioned_users where person = ?");
        Ok(row.bind(person).fetch_optional(&mut *self.0).await?)
    }
}
