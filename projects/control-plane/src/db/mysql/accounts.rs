use async_trait::async_trait;
use sqlx::types::Json;
use uuid::Uuid;

use super::{MySql, added};
use crate::db::{Accounts, GrantRecord, NewIdentity, Result, SessionHolder, TokenHolder};

#[async_trait]
impl Accounts for MySql {
    async fn token(&self, hash: &[u8]) -> Result<Option<TokenHolder>> {
        let row = sqlx::query_as(
            "select id, name, organization, owner, role, project, environment
             from organization_tokens t
             where hash = ? and (expires_at is null or expires_at > now(6))
               and not exists (select 1 from organizations where `key` = t.organization and blocked)",
        );
        Ok(row.bind(hash).fetch_optional(&self.pool).await?)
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
        // An `update` cannot read the same table in a condition, but in a join.
        sqlx::query(
            "update users u left join users other
                 on other.provider = u.provider and other.external_id = ?
             left join provisioned_users p on p.person = u.id
             set u.external_id = ?
             where u.provider = ? and u.external_id = ? and other.id is null
                 and p.person is null",
        )
        .bind(to)
        .bind(to)
        .bind(provider)
        .bind(from)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn save_identity(&self, identity: &NewIdentity<'_>) -> Result<(Uuid, bool)> {
        sqlx::query(
            "insert into users (id, provider, external_id, username, display_name, `groups`)
             values (?, ?, ?, ?, ?, ?) as new on duplicate key update
                 username = if(exists (select 1 from provisioned_users where person = users.id),
                     users.username, new.username),
                 display_name = if(
                     exists (select 1 from provisioned_users where person = users.id),
                     users.display_name, new.display_name),
                 `groups` = new.`groups`",
        )
        .bind(Uuid::new_v4())
        .bind(identity.provider)
        .bind(identity.external_id)
        .bind(identity.username)
        .bind(identity.display_name)
        .bind(Json(identity.groups))
        .execute(&self.pool)
        .await?;
        let row =
            sqlx::query_as("select id, disabled from users where provider = ? and external_id = ?");
        let row = row.bind(identity.provider).bind(identity.external_id);
        Ok(row.fetch_one(&self.pool).await?)
    }

    async fn finish_flow(&self, state_hash: &[u8]) -> Result<bool> {
        let flow = sqlx::query(
            "insert into oidc_flows (state_hash, verifier, nonce, expires_at)
             values (?, '', '', now(6) + interval 1 day)",
        );
        added(flow.bind(state_hash).execute(&self.pool).await)
    }
}
