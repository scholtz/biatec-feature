use async_trait::async_trait;
use uuid::Uuid;

use super::statement::Text;
use super::{Session, sql};
use crate::db::{NewSession, NewUser, People, Person, Result};

#[async_trait]
impl People for Session {
    async fn count_local_users(&mut self) -> Result<i64> {
        sql("select count(*) from users where provider = 'local'").one(&mut self.db).await
    }

    async fn insert_user(&mut self, user: &NewUser<'_>) -> Result<()> {
        sql("insert into users (id, provider, external_id, username, display_name, password_hash)
             values (@P1, 'local', @P2, @P2, @P3, @P4)")
        .bind(user.id)
        .bind(Text(user.username))
        .bind(Text(user.display_name))
        .bind(user.password_hash)
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn update_user(
        &mut self,
        id: Uuid,
        disabled: Option<bool>,
        password_hash: Option<&str>,
    ) -> Result<()> {
        let query = sql("update users set disabled = coalesce(@P2, disabled),
                 password_hash = coalesce(@P3, password_hash)
             where id = @P1");
        query.bind(id).bind(disabled).bind(password_hash).run(&mut self.db).await?;
        Ok(())
    }

    async fn person(&mut self, id: Uuid) -> Result<Person> {
        let row = sql("select username, provider from users where id = @P1");
        row.bind(id).one(&mut self.db).await
    }

    async fn start_session(&mut self, session: &NewSession<'_>) -> Result<bool> {
        // This first: a new session locks the person too, but less. Two sign-ins at the same
        // time would both have that lock and wait for each other.
        let seen = sql("update users set last_login_at = sysutcdatetime()
             where id = @P1 and disabled = 0 and (@P2 is null or password_hash = @P2)
                 and (@P3 is null or external_id = @P3
                     and external_bytes = cast(@P3 as varbinary(1400)))");
        let seen = seen.bind(session.person).bind(session.password_hash.map(Text));
        let seen = seen.bind(session.external_id.map(Text));
        if seen.run(&mut self.db).await? == 0 {
            return Ok(false);
        }
        let new = sql("insert into sessions (hash, user_id, expires_at, organization)
             select @P1, id, dateadd(hour, @P3, sysutcdatetime()), last_organization
             from users where id = @P2");
        let new = new.bind(session.hash).bind(session.person).bind(session.hours);
        new.run(&mut self.db).await?;
        Ok(true)
    }

    async fn end_sessions_of(&mut self, person: Uuid) -> Result<()> {
        // By their key, as when one of them ends. Found with another index, that would be
        // locked first, and the two could wait for each other.
        let sessions = sql("select hash from sessions where user_id = @P1 order by hash");
        for session in sessions.bind(person).all::<Vec<u8>>(&mut self.db).await? {
            let query = sql("delete from sessions where hash = @P1");
            query.bind(session.as_slice()).run(&mut self.db).await?;
        }
        Ok(())
    }
}
