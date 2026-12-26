use async_trait::async_trait;
use sqlx::types::Json;
use uuid::Uuid;

use super::{Postgres, Session};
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
impl Provisioned for Postgres {
    async fn count_provisioned_users(&self) -> Result<i64> {
        let count = sqlx::query_scalar("select count(*) from provisioned_users");
        Ok(count.fetch_one(&self.pool).await?)
    }

    async fn provisioned_users(&self, skip: i64, limit: i64) -> Result<Vec<ProvisionedUser>> {
        let rows = sqlx::query_as(users!("order by p.created_at, p.id offset $1 limit $2"));
        Ok(rows.bind(skip).bind(limit).fetch_all(&self.pool).await?)
    }

    async fn provisioned_users_after(&self, id: Uuid, limit: i64) -> Result<Vec<ProvisionedUser>> {
        let rows = sqlx::query_as(users!("where p.id > $1 order by p.id limit $2"));
        Ok(rows.bind(id).bind(limit).fetch_all(&self.pool).await?)
    }

    async fn find_provisioned_user(&self, key: UserKey<'_>) -> Result<Option<ProvisionedUser>> {
        let row = match key {
            UserKey::Id(id) => sqlx::query_as(users!("where p.id = $1")).bind(id),
            UserKey::Name(name) => sqlx::query_as(users!("where p.key = $1")).bind(name),
            UserKey::ExternalId(id) => {
                sqlx::query_as(users!("where u.provider = 'oidc' and u.external_id = $1")).bind(id)
            }
        };
        Ok(row.fetch_optional(&self.pool).await?)
    }
}

#[async_trait]
impl Provisioning for Session {
    async fn provisioned_user(&mut self, id: Uuid) -> Result<ProvisionedUser> {
        let row = sqlx::query_as(users!(
            "where p.id = $1
             for update"
        ));
        Ok(row.bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn identity(&mut self, external_id: &str) -> Result<Option<KnownIdentity>> {
        let row = sqlx::query_as(
            "select id, disabled, (select id from provisioned_users where person = u.id)
             from users u where provider = 'oidc' and external_id = $1
             for update of u",
        );
        let row = row.bind(external_id).fetch_optional(&mut *self.0).await?;
        Ok(row.map(|(person, disabled, provisioned)| KnownIdentity {
            person,
            disabled,
            provisioned,
        }))
    }

    async fn signed_in_without(&mut self, start: &str) -> Result<Vec<Uuid>> {
        let rows = sqlx::query_scalar(
            "select distinct u.id from users u join sessions s on s.user_id = u.id
             where u.provider = 'oidc' and left(u.external_id, char_length($1)) <> $1
             order by u.id",
        );
        Ok(rows.bind(start).fetch_all(&mut *self.0).await?)
    }

    async fn insert_identity(&mut self, user: &UserToProvision<'_>) -> Result<()> {
        sqlx::query(
            "insert into users (id, provider, external_id, username, display_name, disabled)
             values ($1, 'oidc', $2, $3, $4, $5)",
        )
        .bind(user.person)
        .bind(user.external_id)
        .bind(user.user_name)
        .bind(user.display_name)
        .bind(user.disabled)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn insert_provisioned(&mut self, user: &UserToProvision<'_>) -> Result<()> {
        sqlx::query(
            "insert into provisioned_users (id, person, key, attributes) values ($1, $2, $3, $4)",
        )
        .bind(user.id)
        .bind(user.person)
        .bind(user.key)
        .bind(Json(user.attributes))
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn update_provisioned(&mut self, user: &UserToProvision<'_>) -> Result<()> {
        sqlx::query(
            "update users set external_id = $2, username = $3, display_name = $4, disabled = $5
             where id = $1",
        )
        .bind(user.person)
        .bind(user.external_id)
        .bind(user.user_name)
        .bind(user.display_name)
        .bind(user.disabled)
        .execute(&mut *self.0)
        .await?;
        sqlx::query(
            "update provisioned_users set person = $2, key = $3, attributes = $4, updated_at = now()
             where id = $1",
        )
        .bind(user.id)
        .bind(user.person)
        .bind(user.key)
        .bind(Json(user.attributes))
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn retire_identity(
        &mut self,
        person: Uuid,
        external_id: &str,
        successor: Uuid,
    ) -> Result<()> {
        sqlx::query(
            "update users u set grouped = true from users old
             where u.id = $2 and old.id = $1 and old.grouped",
        )
        .bind(person)
        .bind(successor)
        .execute(&mut *self.0)
        .await?;
        let query = sqlx::query(
            "update users set external_id = $2, disabled = true, groups = '{}' where id = $1",
        );
        query.bind(person).bind(external_id).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn delete_provisioned(&mut self, id: Uuid) -> Result<()> {
        for query in [
            "update users set groups = '{}' where id = (select person from provisioned_users where id = $1)",
            "delete from provisioned_users where id = $1",
        ] {
            sqlx::query(query).bind(id).execute(&mut *self.0).await?;
        }
        Ok(())
    }
}
