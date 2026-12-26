use async_trait::async_trait;
use uuid::Uuid;

use super::{Postgres, Session};
use crate::db::{
    GroupKey, GroupProvisioning, GroupToProvision, ProvisionedGroup, ProvisionedGroups,
    ProvisionedMember, Result,
};

const MEMBERS: &str = "select p.id, u.username as name
    from provisioned_members m join provisioned_users p on p.id = m.user_id
        join users u on u.id = p.person
    where m.group_id = $1 order by p.id";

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
impl ProvisionedGroups for Postgres {
    async fn count_provisioned_groups(&self) -> Result<i64> {
        let count = sqlx::query_scalar("select count(*) from provisioned_groups");
        Ok(count.fetch_one(&self.pool).await?)
    }

    async fn provisioned_groups(&self, skip: i64, limit: i64) -> Result<Vec<ProvisionedGroup>> {
        let rows = sqlx::query_as(groups!("order by g.created_at, g.id offset $1 limit $2"));
        Ok(rows.bind(skip).bind(limit).fetch_all(&self.pool).await?)
    }

    async fn provisioned_groups_after(
        &self,
        id: Uuid,
        limit: i64,
    ) -> Result<Vec<ProvisionedGroup>> {
        let rows = sqlx::query_as(groups!("where g.id > $1 order by g.id limit $2"));
        Ok(rows.bind(id).bind(limit).fetch_all(&self.pool).await?)
    }

    async fn find_provisioned_group(&self, key: GroupKey<'_>) -> Result<Option<ProvisionedGroup>> {
        let row = match key {
            GroupKey::Id(id) => sqlx::query_as(groups!("where g.id = $1")).bind(id),
            GroupKey::Name(name) => sqlx::query_as(groups!("where g.key = $1")).bind(name),
            GroupKey::ExternalId(id) => {
                sqlx::query_as(groups!("where g.external_id = $1")).bind(id)
            }
        };
        Ok(row.fetch_optional(&self.pool).await?)
    }

    async fn provisioned_groups_of(&self, user: Uuid) -> Result<Vec<ProvisionedGroup>> {
        let rows = sqlx::query_as(groups!(
            "where g.id in (select group_id from provisioned_members where user_id = $1)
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
        let row = sqlx::query_as(groups!("where g.id = $1"));
        Ok(row.bind(id).fetch_one(&mut *self.0).await?)
    }

    async fn is_named(&mut self, names: &[&str], except: Uuid) -> Result<bool> {
        let row = sqlx::query_scalar(
            "select exists (select 1 from provisioned_groups
                 where id <> $1 and (key = any($2) or external_key = any($2)))",
        );
        Ok(row.bind(except).bind(names).fetch_one(&mut *self.0).await?)
    }

    async fn insert_group(&mut self, group: &GroupToProvision<'_>) -> Result<()> {
        sqlx::query(
            "insert into provisioned_groups (id, display_name, key, external_id, external_key)
             values ($1, $2, $3, $4, $5)",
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
            "update provisioned_groups set display_name = $2, key = $3, external_id = $4,
                 external_key = $5, updated_at = now()
             where id = $1",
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

    async fn delete_group(&mut self, id: Uuid) -> Result<()> {
        let query = sqlx::query("delete from provisioned_groups where id = $1");
        query.bind(id).execute(&mut *self.0).await?;
        Ok(())
    }

    async fn members_of(&mut self, group: Uuid) -> Result<Vec<Uuid>> {
        let rows =
            sqlx::query_scalar("select user_id from provisioned_members where group_id = $1");
        Ok(rows.bind(group).fetch_all(&mut *self.0).await?)
    }

    async fn named_members(&mut self, group: Uuid) -> Result<Vec<ProvisionedMember>> {
        Ok(sqlx::query_as(MEMBERS).bind(group).fetch_all(&mut *self.0).await?)
    }

    async fn known_users(&mut self, users: &[Uuid]) -> Result<Vec<ProvisionedMember>> {
        let rows = sqlx::query_as(
            "select p.id, u.username as name from provisioned_users p join users u on u.id = p.person
             where p.id = any($1)",
        );
        Ok(rows.bind(users).fetch_all(&mut *self.0).await?)
    }

    async fn add_members(&mut self, group: Uuid, users: &[Uuid]) -> Result<()> {
        sqlx::query(
            "update users u set grouped = true from provisioned_users p
             where p.id = any($1) and u.id = p.person and not u.grouped",
        )
        .bind(users)
        .execute(&mut *self.0)
        .await?;
        sqlx::query(
            "insert into provisioned_members (group_id, user_id) select $1, unnest($2::uuid[])",
        )
        .bind(group)
        .bind(users)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }

    async fn remove_members(&mut self, group: Uuid, users: &[Uuid]) -> Result<()> {
        sqlx::query("delete from provisioned_members where group_id = $1 and user_id = any($2)")
            .bind(group)
            .bind(users)
            .execute(&mut *self.0)
            .await?;
        Ok(())
    }

    async fn apply_groups(&mut self, users: &[Uuid]) -> Result<()> {
        sqlx::query(
            "update users u set groups = coalesce((
                 select array_agg(n.name order by n.name) from (
                     select g.key as name from provisioned_groups g
                         join provisioned_members m on m.group_id = g.id where m.user_id = p.id
                     union
                     select g.external_key from provisioned_groups g
                         join provisioned_members m on m.group_id = g.id
                     where m.user_id = p.id and g.external_key is not null) n), '{}')
             from provisioned_users p
             where p.id = any($1) and u.grouped and u.id = p.person",
        )
        .bind(users)
        .execute(&mut *self.0)
        .await?;
        Ok(())
    }
}
