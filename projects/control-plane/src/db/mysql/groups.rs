use async_trait::async_trait;
use sqlx::types::Json;
use uuid::Uuid;

use super::{MySql, Session};
use crate::db::{
    GroupKey, GroupProvisioning, GroupToProvision, ProvisionedGroup, ProvisionedGroups,
    ProvisionedMember, Result,
};

const MEMBERS: &str = "select p.id, u.username as name
    from provisioned_members m join provisioned_users p on p.id = m.user_id
        join users u on u.id = p.person
    where m.group_id = ? order by p.id";

/// Groups for this condition or order.
macro_rules! groups {
    ($rest:literal) => {
        concat!(
            "select g.id, g.display_name, g.external_id,
                 (select count(*) from provisioned_members where group_id = g.id) as members,
                 g.created_at, g.updated_at
             from provisioned_groups g ",
            $rest
        )
    };
}

#[async_trait]
impl ProvisionedGroups for MySql {
    async fn count_provisioned_groups(&self) -> Result<i64> {
        let count = sqlx::query_scalar("select count(*) from provisioned_groups");
        Ok(count.fetch_one(&self.pool).await?)
    }

    async fn provisioned_groups(&self, skip: i64, limit: i64) -> Result<Vec<ProvisionedGroup>> {
        let rows = sqlx::query_as(groups!("order by g.created_at, g.id limit ?, ?"));
        Ok(rows.bind(skip).bind(limit).fetch_all(&self.pool).await?)
    }

    async fn provisioned_groups_after(
        &self,
        id: Uuid,
        limit: i64,
    ) -> Result<Vec<ProvisionedGroup>> {
        let rows = sqlx::query_as(groups!("where g.id > ? order by g.id limit ?"));
        Ok(rows.bind(id).bind(limit).fetch_all(&self.pool).await?)
    }

    async fn find_provisioned_group(&self, key: GroupKey<'_>) -> Result<Option<ProvisionedGroup>> {
        let row = match key {
            GroupKey::Id(id) => sqlx::query_as(groups!("where g.id = ?")).bind(id),
            GroupKey::Name(name) => sqlx::query_as(groups!("where g.`key` = ?")).bind(name),
            GroupKey::ExternalId(id) => sqlx::query_as(groups!("where g.external_id = ?")).bind(id),
        };
        Ok(row.fetch_optional(&self.pool).await?)
    }

    async fn provisioned_groups_of(&self, user: Uuid) -> Result<Vec<ProvisionedGroup>> {
        let rows = sqlx::query_as(groups!(
            "where g.id in (select group_id from provisioned_members where user_id = ?)
             order by g.id"
        ));
        Ok(rows.bind(user).fetch_all(&self.pool).await?)
    }

    async fn provisioned_members(&self, group: Uuid) -> Result<Vec<ProvisionedMember>> {
        let rows = sqlx::query_as(MEMBERS);
        Ok(rows.bind(group).fetch_all(&self.pool).await?)
    }
}

#[async_trait]
impl GroupProvisioning for Session {
    async fn provisioned_group(&mut self, id: Uuid) -> Result<ProvisionedGroup> {
        let row = sqlx::query_as(groups!("where g.id = ?"));
        Ok(row.bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn is_named(&mut self, names: &[&str], except: Uuid) -> Result<bool> {
        for name in names {
            let row = sqlx::query_scalar(
                "select exists (select 1 from provisioned_groups
                     where id <> ? and (`key` = ? or external_key = ?))",
            );
            if row.bind(except).bind(name).bind(name).fetch_one(&mut *self.0).await? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn insert_group(&mut self, group: &GroupToProvision<'_>) -> Result<()> {
        sqlx::query(
            "insert into provisioned_groups (id, display_name, `key`, external_id, external_key)
             values (?, ?, ?, ?, ?)",
        )
        .bind(group.id)
        .bind(group.display_name)
        .bind(group.key)
        .bind(group.external_id)
        .bind(group.external_key)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn update_group(&mut self, group: &GroupToProvision<'_>) -> Result<()> {
        sqlx::query(
            "update provisioned_groups set display_name = ?, `key` = ?, external_id = ?,
                 external_key = ?, updated_at = now(6)
             where id = ?",
        )
        .bind(group.display_name)
        .bind(group.key)
        .bind(group.external_id)
        .bind(group.external_key)
        .bind(group.id)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn delete_group(&mut self, id: Uuid) -> Result<()> {
        let query = sqlx::query("delete from provisioned_groups where id = ?");
        query.bind(id).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn members_of(&mut self, group: Uuid) -> Result<Vec<Uuid>> {
        let rows = sqlx::query_scalar("select user_id from provisioned_members where group_id = ?");
        Ok(rows.bind(group).fetch_all(&mut *self.0).await?)
    }

    async fn named_members(&mut self, group: Uuid) -> Result<Vec<ProvisionedMember>> {
        Ok(sqlx::query_as(MEMBERS).bind(group).fetch_all(&mut *self.0).await?)
    }

    async fn known_users(&mut self, users: &[Uuid]) -> Result<Vec<ProvisionedMember>> {
        let rows = sqlx::query_as(
            "select p.id, u.username as name from provisioned_users p join users u on u.id = p.person
             where p.id in (
                 select uuid_to_bin(x) from json_table(?, '$[*]' columns (x char(36) path '$')) i)",
        );
        Ok(rows.bind(Json(users)).fetch_all(&mut *self.0).await?)
    }

    async fn add_members(&mut self, group: Uuid, users: &[Uuid]) -> Result<()> {
        sqlx::query(
            "update users u join provisioned_users p on p.person = u.id set u.grouped = true
             where not u.grouped and p.id in (
                 select uuid_to_bin(x) from json_table(?, '$[*]' columns (x char(36) path '$')) i)",
        )
        .bind(Json(users))
        .execute(&mut *self.0)
        .await?;
        sqlx::query(
            "insert into provisioned_members (group_id, user_id)
             select ?, uuid_to_bin(x) from json_table(?, '$[*]' columns (x char(36) path '$')) i",
        )
        .bind(group)
        .bind(Json(users))
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn remove_members(&mut self, group: Uuid, users: &[Uuid]) -> Result<()> {
        sqlx::query(
            "delete from provisioned_members where group_id = ? and user_id in (
                 select uuid_to_bin(x) from json_table(?, '$[*]' columns (x char(36) path '$')) i)",
        )
        .bind(group)
        .bind(Json(users))
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn apply_groups(&mut self, users: &[Uuid]) -> Result<()> {
        sqlx::query(
            "update users u join provisioned_users p on p.person = u.id
             set u.`groups` = coalesce((
                 select json_arrayagg(n.name) from (
                     select g.`key` as name from provisioned_groups g
                         join provisioned_members m on m.group_id = g.id where m.user_id = p.id
                     union
                     select g.external_key from provisioned_groups g
                         join provisioned_members m on m.group_id = g.id
                     where m.user_id = p.id and g.external_key is not null) n), json_array())
             where u.grouped and p.id in (
                 select uuid_to_bin(x) from json_table(?, '$[*]' columns (x char(36) path '$')) i)",
        )
        .bind(Json(users))
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }
}
