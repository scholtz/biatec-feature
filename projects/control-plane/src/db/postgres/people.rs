use async_trait::async_trait;
use uuid::Uuid;

use super::Session;
use crate::db::{NewSession, NewUser, People, Person, Result};

#[async_trait]
impl People for Session {
    async fn count_local_users(&mut self) -> Result<i64> {
        let count = sqlx::query_scalar("select count(*) from users where provider = 'local'");
        Ok(count.fetch_one(&mut *self.0).await?)
    }

    async fn insert_user(&mut self, user: &NewUser<'_>) -> Result<()> {
        sqlx::query(
            "insert into users (id, provider, external_id, username, display_name, password_hash)
             values ($1, 'local', $2, $2, $3, $4)",
        )
        .bind(user.id)
        .bind(user.username)
        .bind(user.display_name)
        .bind(user.password_hash)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn update_user(
        &mut self,
        id: Uuid,
        disabled: Option<bool>,
        password_hash: Option<&str>,
    ) -> Result<()> {
        sqlx::query(
            "update users set disabled = coalesce($2, disabled),
                 password_hash = coalesce($3, password_hash)
             where id = $1",
        )
        .bind(id)
        .bind(disabled)
        .bind(password_hash)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn person(&mut self, id: Uuid) -> Result<Person> {
        let row = sqlx::query_as("select username, provider from users where id = $1");
        Ok(row.bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn start_session(&mut self, session: &NewSession<'_>) -> Result<bool> {
        // This first, and the organization from a second statement: while somebody deletes that
        // organization, one statement would still see it.
        let seen = sqlx::query(
            "update users set last_login_at = now()
             where id = $1 and not disabled and ($2::text is null or password_hash = $2)
                 and ($3::text is null or external_id = $3)",
        );
        let seen = seen.bind(session.person).bind(session.password_hash).bind(session.external_id);
        if seen.execute(&mut *self.0).await?.rows_affected() == 0 {
            return Ok(false);
        }
        sqlx::query(
            "insert into sessions (hash, user_id, expires_at, organization)
             select $1, id, now() + make_interval(hours => $3), last_organization
             from users where id = $2",
        )
        .bind(session.hash)
        .bind(session.person)
        .bind(session.hours)
        .execute(&mut *self.0)
        .await?;
        Ok(true)
    }

    async fn end_sessions_of(&mut self, person: Uuid) -> Result<()> {
        let query = sqlx::query("delete from sessions where user_id = $1");
        query.bind(person).execute(&mut *self.0).await?;
        Ok(())
    }
}
