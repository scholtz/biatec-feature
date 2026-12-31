use async_trait::async_trait;
use uuid::Uuid;

use super::Postgres;
use crate::db::{
    Accounts, CustomRoleRecord, Error, GrantRecord, NewIdentity, Result, SessionHolder, TokenHolder,
};

#[async_trait]
impl Accounts for Postgres {
    async fn token(&self, hash: &[u8]) -> Result<Option<TokenHolder>> {
        let row = sqlx::query_as(
            "select id, name, organization, owner, permissions, role, project, environment
             from organization_tokens t
             where hash = $1 and (expires_at is null or expires_at > now())
               and not exists (select 1 from organizations where key = t.organization and blocked)",
        );
        Ok(row.bind(hash).fetch_optional(&self.pool).await?)
    }

    async fn token_by_id(&self, id: Uuid) -> Result<Option<TokenHolder>> {
        let row = sqlx::query_as(
            "select id, name, organization, owner, permissions, role, project, environment
             from organization_tokens t
             where id = $1 and (expires_at is null or expires_at > now())
               and not exists (select 1 from organizations where key = t.organization and blocked)",
        );
        Ok(row.bind(id).fetch_optional(&self.pool).await?)
    }

    async fn session(&self, hash: &[u8], wanted: Option<&str>) -> Result<Option<SessionHolder>> {
        let row = sqlx::query_as(
            "select u.id, u.username, u.provider, (
                 select o from organization_of(u.id) o
                 order by o is distinct from coalesce($2, s.organization), o <> 'default', o
                 limit 1) as organization
             from sessions s join users u on u.id = s.user_id
             where s.hash = $1 and s.expires_at > now() and not u.disabled",
        );
        Ok(row.bind(hash).bind(wanted).fetch_optional(&self.pool).await?)
    }

    async fn grants(&self, person: Uuid, organization: &str) -> Result<Vec<GrantRecord>> {
        let rows = sqlx::query_as(
            "select b.role, b.project, b.environment from organization_roles b, users u
             where u.id = $1 and b.organization = $2 and (b.user_id = u.id
                 -- Directory groups never apply to other accounts or organizations.
                 or (b.organization = 'default' and u.provider in ('ldap', 'oidc')
                     and b.group_name = any(u.groups)))
             order by 1, 2, 3",
        );
        Ok(rows.bind(person).bind(organization).fetch_all(&self.pool).await?)
    }

    async fn custom_roles(&self, organization: &str) -> Result<Vec<CustomRoleRecord>> {
        let rows = sqlx::query_as(
            "select name, description, permissions, updated_by, updated_at from custom_roles
             where organization = $1 order by name",
        );
        Ok(rows.bind(organization).fetch_all(&self.pool).await?)
    }

    async fn person_active(&self, person: Uuid) -> Result<bool> {
        let row = sqlx::query_scalar("select not disabled from users where id = $1");
        Ok(row.bind(person).fetch_optional(&self.pool).await?.unwrap_or(false))
    }

    async fn projects_of(&self, organization: &str) -> Result<Vec<String>> {
        let rows = sqlx::query_scalar("select key from projects where organization = $1");
        Ok(rows.bind(organization).fetch_all(&self.pool).await?)
    }

    async fn end_session(&self, hash: &[u8]) -> Result<()> {
        sqlx::query("delete from sessions where hash = $1").bind(hash).execute(&self.pool).await?;
        Ok(())
    }

    async fn failed_sign_ins(&self, username: &str, minutes: i32) -> Result<i64> {
        let count = sqlx::query_scalar(
            "select count(*) from login_failures
             where username = $1 and at > now() - make_interval(mins => $2)",
        );
        Ok(count.bind(username).bind(minutes).fetch_one(&self.pool).await?)
    }

    async fn locked_sign_ins(&self, minutes: i32, failures: i64) -> Result<i64> {
        let count = sqlx::query_scalar(
            "select count(*) from (select username from login_failures
                 where at > now() - make_interval(mins => $1)
                 group by username having count(*) >= $2) as locked",
        );
        Ok(count.bind(minutes).bind(failures).fetch_one(&self.pool).await?)
    }

    async fn sign_in_failed(&self, username: &str) -> Result<()> {
        sqlx::query("insert into login_failures (username) values ($1)")
            .bind(username)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn local_account(&self, username: &str) -> Result<Option<(Uuid, Option<String>)>> {
        let row = sqlx::query_as(
            "select id, password_hash from users
             where provider = 'local' and external_id = $1 and not disabled",
        );
        Ok(row.bind(username).fetch_optional(&self.pool).await?)
    }

    async fn rename_identity(&self, provider: &str, from: &str, to: &str) -> Result<()> {
        let renamed = sqlx::query(
            "update users set external_id = $3 where provider = $1 and external_id = $2
                 and not exists (select 1 from users where provider = $1 and external_id = $3)",
        )
        .bind(provider)
        .bind(from)
        .bind(to)
        .execute(&self.pool)
        .await;
        match renamed.map_err(Error::from) {
            // The other one was added at the same moment.
            Ok(_) | Err(Error::Unique(_)) => Ok(()),
            Err(error) => Err(error),
        }
    }

    async fn save_identity(&self, identity: &NewIdentity<'_>) -> Result<(Uuid, bool)> {
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query_as(
            "insert into users (id, provider, external_id, username, display_name, groups)
             values ($1, $2, $3, $4, $5, $6)
             on conflict (provider, external_id) do update set groups = users.groups
             returning id, disabled",
        )
        .bind(Uuid::new_v4())
        .bind(identity.provider)
        .bind(identity.external_id)
        .bind(identity.username)
        .bind(identity.display_name)
        .bind(identity.groups);
        let (id, disabled) = row.fetch_one(&mut *tx).await?;
        // With the lock on the account, this sees whether it was provisioned meanwhile.
        sqlx::query(
            "update users set username = $2, display_name = $3 where id = $1
                 and not exists (select 1 from provisioned_users where person = $1)",
        )
        .bind(id)
        .bind(identity.username)
        .bind(identity.display_name)
        .execute(&mut *tx)
        .await?;
        let groups = sqlx::query("update users set groups = $2 where id = $1 and not grouped");
        groups.bind(id).bind(identity.groups).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok((id, disabled))
    }

    async fn finish_flow(&self, state_hash: &[u8]) -> Result<bool> {
        let added = sqlx::query(
            "insert into oidc_flows (state_hash, verifier, nonce, expires_at)
             values ($1, '', '', now() + interval '1 day') on conflict do nothing",
        );
        Ok(added.bind(state_hash).execute(&self.pool).await?.rows_affected() == 1)
    }
}
