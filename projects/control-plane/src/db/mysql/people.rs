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
             values (?, 'local', ?, ?, ?, ?)",
        )
        .bind(user.id)
        .bind(user.username)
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
            "update users set disabled = coalesce(?, disabled),
                 password_hash = coalesce(?, password_hash)
             where id = ?",
        )
        .bind(disabled)
        .bind(password_hash)
        .bind(id)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn person(&mut self, id: Uuid) -> Result<Person> {
        let row = sqlx::query_as("select username, provider from users where id = ?");
        Ok(row.bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn start_session(&mut self, session: &NewSession<'_>) -> Result<bool> {
        // This first: a new session locks the person too, but less. Two sign-ins at the same
        // time would both have that lock and wait for each other.
        let seen = sqlx::query(
            "update users set last_login_at = now(6)
             where id = ? and not disabled and (? is null or password_hash = ?)
                 and (? is null or external_id = ?)",
        );
        let (hash, external_id) = (session.password_hash, session.external_id);
        let seen = seen.bind(session.person).bind(hash).bind(hash);
        let seen = seen.bind(external_id).bind(external_id);
        if seen.execute(&mut *self.0).await?.rows_affected() == 0 {
            return Ok(false);
        }
        sqlx::query(
            "insert into sessions (hash, user_id, expires_at, organization)
             select ?, id, now(6) + interval ? hour, last_organization from users where id = ?",
        )
        .bind(session.hash)
        .bind(session.hours)
        .bind(session.person)
        .execute(&mut *self.0)
        .await?;
        Ok(true)
    }

    async fn end_sessions_of(&mut self, person: Uuid) -> Result<()> {
        // By their key, as when one of them ends. Found with another index, that would be
        // locked first, and the two could wait for each other.
        let sessions =
            sqlx::query_scalar("select hash from sessions where user_id = ? order by hash");
        let sessions: Vec<Vec<u8>> = sessions.bind(person).fetch_all(&mut *self.0).await?;
        for session in sessions {
            let query = sqlx::query("delete from sessions where hash = ?");
            query.bind(session).execute(&mut *self.0).await?;
        }
        Ok(())
    }
}
