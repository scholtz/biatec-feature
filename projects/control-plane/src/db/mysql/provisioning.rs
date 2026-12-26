use async_trait::async_trait;
use sqlx::types::Json;
use uuid::Uuid;

use super::accounts::Known;
use super::{MySql, Session};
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
impl Provisioned for MySql {
    async fn count_provisioned_users(&self) -> Result<i64> {
        let count = sqlx::query_scalar("select count(*) from provisioned_users");
        Ok(count.fetch_one(&self.pool).await?)
    }

    async fn provisioned_users(&self, skip: i64, limit: i64) -> Result<Vec<ProvisionedUser>> {
        let rows = sqlx::query_as(users!("order by p.created_at, p.id limit ?, ?"));
        Ok(rows.bind(skip).bind(limit).fetch_all(&self.pool).await?)
    }

    async fn provisioned_users_after(&self, id: Uuid, limit: i64) -> Result<Vec<ProvisionedUser>> {
        let rows = sqlx::query_as(users!("where p.id > ? order by p.id limit ?"));
        Ok(rows.bind(id).bind(limit).fetch_all(&self.pool).await?)
    }

    async fn find_provisioned_user(&self, key: UserKey<'_>) -> Result<Option<ProvisionedUser>> {
        let row = match key {
            UserKey::Id(id) => sqlx::query_as(users!("where p.id = ?")).bind(id),
            UserKey::Name(name) => sqlx::query_as(users!("where p.`key` = ?")).bind(name),
            UserKey::ExternalId(id) => {
                sqlx::query_as(users!("where u.provider = 'oidc' and u.external_id = ?")).bind(id)
            }
        };
        Ok(row.fetch_optional(&self.pool).await?)
    }
}

#[async_trait]
impl Provisioning for Session {
    async fn provisioned_user(&mut self, id: Uuid) -> Result<ProvisionedUser> {
        let row = sqlx::query_as(users!(
            "where p.id = ?
             for update"
        ));
        Ok(row.bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn identity(&mut self, external_id: &str) -> Result<Option<KnownIdentity>> {
        let known = self.claim_identity("oidc", external_id).await?;
        let Some(Known { id, disabled }) = known else { return Ok(None) };
        let provisioned = self.provisioned_as(id).await?;
        Ok(Some(KnownIdentity { person: id, disabled, provisioned }))
    }

    async fn signed_in_without(&mut self, start: &str) -> Result<Vec<Uuid>> {
        let rows = sqlx::query_scalar(
            "select distinct u.id from users u join sessions s on s.user_id = u.id
             where u.provider = 'oidc' and left(u.external_id, char_length(?)) <> ?
             order by u.id",
        );
        Ok(rows.bind(start).bind(start).fetch_all(&mut *self.0).await?)
    }

    async fn insert_identity(&mut self, user: &UserToProvision<'_>) -> Result<()> {
        sqlx::query(
            "insert into users (id, provider, external_id, username, display_name, disabled)
             values (?, 'oidc', ?, ?, ?, ?)",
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
        // The new row locks the account too, but less than what follows.
        self.claim_person(user.person).await?;
        sqlx::query(
            "insert into provisioned_users (id, person, `key`, attributes) values (?, ?, ?, ?)",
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
            "update users set external_id = ?, username = ?, display_name = ?, disabled = ?
             where id = ?",
        )
        .bind(user.external_id)
        .bind(user.user_name)
        .bind(user.display_name)
        .bind(user.disabled)
        .bind(user.person)
        .execute(&mut *self.0)
        .await?;
        sqlx::query(
            "update provisioned_users set person = ?, `key` = ?, attributes = ?, updated_at = now(6)
             where id = ?",
        )
        .bind(user.person)
        .bind(user.key)
        .bind(Json(user.attributes))
        .bind(user.id)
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
            "update users u join users old on old.id = ? and old.grouped set u.grouped = true
             where u.id = ?",
        )
        .bind(person)
        .bind(successor)
        .execute(&mut *self.0)
        .await?;
        let query = sqlx::query(
            "update users set external_id = ?, disabled = true, `groups` = json_array() where id = ?",
        );
        query.bind(external_id).bind(person).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn delete_provisioned(&mut self, id: Uuid) -> Result<()> {
        for query in [
            "update users set `groups` = json_array()
             where id = (select person from provisioned_users where id = ?)",
            "delete from provisioned_users where id = ?",
        ] {
            sqlx::query(query).bind(id).execute(&mut *self.0).await?;
        }
        Ok(())
    }
}
