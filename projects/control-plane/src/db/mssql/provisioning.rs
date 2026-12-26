use async_trait::async_trait;
use uuid::Uuid;

use super::accounts::Known;
use super::row::Json;
use super::statement::Text;
use super::{Session, SqlServer, sql};
use crate::db::{
    KnownIdentity, Provisioned, ProvisionedUser, Provisioning, Result, UserKey, UserToProvision,
};

/// Provisioned users with their accounts, for this condition or order.
macro_rules! users {
    ($rest:literal) => {
        concat!(
            "select p.id, p.person, u.external_id, u.disabled, p.attributes, p.created_at, p.updated_at
             from provisioned_users p join users u on u.id = p.person ",
            $rest
        )
    };
}

#[async_trait]
impl Provisioned for SqlServer {
    async fn count_provisioned_users(&self) -> Result<i64> {
        let count = sql("select count(*) from provisioned_users");
        count.one(&mut self.connection().await?).await
    }

    async fn provisioned_users(&self, skip: i64, limit: i64) -> Result<Vec<ProvisionedUser>> {
        let rows =
            sql(users!("order by p.created_at, p.id offset @P1 rows fetch next @P2 rows only"));
        rows.bind(skip).bind(limit).all(&mut self.connection().await?).await
    }

    async fn provisioned_users_after(&self, id: Uuid, limit: i64) -> Result<Vec<ProvisionedUser>> {
        let rows =
            sql(users!("where p.id > @P1 order by p.id offset 0 rows fetch next @P2 rows only"));
        rows.bind(id).bind(limit).all(&mut self.connection().await?).await
    }

    async fn find_provisioned_user(&self, key: UserKey<'_>) -> Result<Option<ProvisionedUser>> {
        let row = match key {
            UserKey::Id(id) => sql(users!("where p.id = @P1")).bind(id),
            UserKey::Name(name) => sql(users!("where p.[key] = @P1")).bind(Text(name)),
            UserKey::ExternalId(id) => sql(users!(
                "where u.provider = 'oidc' and u.external_id = @P1
                     and u.external_bytes = cast(@P1 as varbinary(1400))"
            ))
            .bind(Text(id)),
        };
        row.optional(&mut self.connection().await?).await
    }
}

#[async_trait]
impl Provisioning for Session {
    async fn provisioned_user(&mut self, id: Uuid) -> Result<ProvisionedUser> {
        let row =
            sql("select p.id, p.person, u.external_id, u.disabled, p.attributes, p.created_at,
                 p.updated_at
             from provisioned_users p with (updlock, rowlock)
                 join users u with (updlock, rowlock) on u.id = p.person
             where p.id = @P1");
        row.bind(id).one(&mut self.db).await
    }

    async fn identity(&mut self, external_id: &str) -> Result<Option<KnownIdentity>> {
        let known = self.claim_identity("oidc", external_id).await?;
        let Some(Known { id, disabled }) = known else { return Ok(None) };
        let row = sql("select id from provisioned_users where person = @P1");
        let provisioned = row.bind(id).optional(&mut self.db).await?;
        Ok(Some(KnownIdentity { person: id, disabled, provisioned }))
    }

    async fn signed_in_without(&mut self, start: &str) -> Result<Vec<Uuid>> {
        let rows = sql("select distinct u.id from users u join sessions s on s.user_id = u.id
             where u.provider = 'oidc' and left(u.external_id, len(@P1)) <> @P1
             order by u.id");
        rows.bind(Text(start)).all(&mut self.db).await
    }

    async fn insert_identity(&mut self, user: &UserToProvision<'_>) -> Result<()> {
        sql("insert into users (id, provider, external_id, username, display_name, disabled)
             values (@P1, 'oidc', @P2, @P3, @P4, @P5)")
        .bind(user.person)
        .bind(Text(user.external_id))
        .bind(Text(user.user_name))
        .bind(Text(user.display_name))
        .bind(user.disabled)
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn insert_provisioned(&mut self, user: &UserToProvision<'_>) -> Result<()> {
        // The new row locks the account too, but less than what follows.
        self.claim_person(user.person).await?;
        sql("insert into provisioned_users (id, person, [key], attributes)
             values (@P1, @P2, @P3, @P4)")
        .bind(user.id)
        .bind(user.person)
        .bind(Text(user.key))
        .bind(Json(user.attributes))
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn update_provisioned(&mut self, user: &UserToProvision<'_>) -> Result<()> {
        sql("update users set external_id = @P2, username = @P3, display_name = @P4,
                 disabled = @P5
             where id = @P1")
        .bind(user.person)
        .bind(Text(user.external_id))
        .bind(Text(user.user_name))
        .bind(Text(user.display_name))
        .bind(user.disabled)
        .run(&mut self.db)
        .await?;
        sql("update provisioned_users set person = @P2, [key] = @P3, attributes = @P4,
                 updated_at = sysutcdatetime()
             where id = @P1")
        .bind(user.id)
        .bind(user.person)
        .bind(Text(user.key))
        .bind(Json(user.attributes))
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn retire_identity(
        &mut self,
        person: Uuid,
        external_id: &str,
        successor: Uuid,
    ) -> Result<()> {
        sql("update users set grouped = 1 where id = @P2
                 and exists (select 1 from users where id = @P1 and grouped = 1)")
        .bind(person)
        .bind(successor)
        .run(&mut self.db)
        .await?;
        let query =
            sql("update users set external_id = @P2, disabled = 1, groups = '[]' where id = @P1");
        query.bind(person).bind(Text(external_id)).run(&mut self.db).await?;
        Ok(())
    }

    async fn delete_provisioned(&mut self, id: Uuid) -> Result<()> {
        for query in [
            "update users set groups = '[]'
             where id = (select person from provisioned_users where id = @P1)",
            "delete from provisioned_members where user_id = @P1",
            "delete from provisioned_users where id = @P1",
        ] {
            sql(query).bind(id).run(&mut self.db).await?;
        }
        Ok(())
    }
}
