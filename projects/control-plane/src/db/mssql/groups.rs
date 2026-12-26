use async_trait::async_trait;
use uuid::Uuid;

use super::row::Json;
use super::statement::Text;
use super::{Session, SqlServer, sql};
use crate::db::{
    GroupKey, GroupProvisioning, GroupToProvision, ProvisionedGroup, ProvisionedGroups,
    ProvisionedMember, Result,
};

/// Members that one statement changes. With 5000 locks it would lock the whole table.
const AT_ONCE: usize = 1000;

const MEMBERS: &str = "select p.id, u.username as name
    from provisioned_members m join provisioned_users p on p.id = m.user_id
        join users u on u.id = p.person
    where m.group_id = @P1 order by p.id";

/// Groups for this condition or order.
macro_rules! groups {
    ($rest:literal) => {
        concat!(
            "select g.id, g.display_name, g.external_id,
                 (select count_big(*) from provisioned_members where group_id = g.id) as members,
                 g.created_at, g.updated_at
             from provisioned_groups g ",
            $rest
        )
    };
}

#[async_trait]
impl ProvisionedGroups for SqlServer {
    async fn count_provisioned_groups(&self) -> Result<i64> {
        let count = sql("select count(*) from provisioned_groups");
        count.one(&mut self.connection().await?).await
    }

    async fn provisioned_groups(&self, skip: i64, limit: i64) -> Result<Vec<ProvisionedGroup>> {
        let rows =
            sql(groups!("order by g.created_at, g.id offset @P1 rows fetch next @P2 rows only"));
        rows.bind(skip).bind(limit).all(&mut self.connection().await?).await
    }

    async fn provisioned_groups_after(
        &self,
        id: Uuid,
        limit: i64,
    ) -> Result<Vec<ProvisionedGroup>> {
        let rows =
            sql(groups!("where g.id > @P1 order by g.id offset 0 rows fetch next @P2 rows only"));
        rows.bind(id).bind(limit).all(&mut self.connection().await?).await
    }

    async fn find_provisioned_group(&self, key: GroupKey<'_>) -> Result<Option<ProvisionedGroup>> {
        let row = match key {
            GroupKey::Id(id) => sql(groups!("where g.id = @P1")).bind(id),
            GroupKey::Name(name) => sql(groups!("where g.[key] = @P1")).bind(Text(name)),
            GroupKey::ExternalId(id) => sql(groups!("where g.external_id = @P1")).bind(Text(id)),
        };
        row.optional(&mut self.connection().await?).await
    }

    async fn provisioned_groups_of(&self, user: Uuid) -> Result<Vec<ProvisionedGroup>> {
        let rows = sql(groups!(
            "where g.id in (select group_id from provisioned_members where user_id = @P1)
             order by g.id"
        ));
        rows.bind(user).all(&mut self.connection().await?).await
    }

    async fn provisioned_members(&self, group: Uuid) -> Result<Vec<ProvisionedMember>> {
        let rows = sql(MEMBERS);
        rows.bind(group).all(&mut self.connection().await?).await
    }
}

#[async_trait]
impl GroupProvisioning for Session {
    async fn provisioned_group(&mut self, id: Uuid) -> Result<ProvisionedGroup> {
        sql(groups!("where g.id = @P1")).bind(id).one(&mut self.db).await
    }

    async fn is_named(&mut self, names: &[&str], except: Uuid) -> Result<bool> {
        for name in names {
            let row = sql("select id from provisioned_groups
                 where id <> @P1 and ([key] = @P2 or external_key = @P2)");
            let row = row.bind(except).bind(Text(name));
            if !row.all::<Uuid>(&mut self.db).await?.is_empty() {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn insert_group(&mut self, group: &GroupToProvision<'_>) -> Result<()> {
        sql("insert into provisioned_groups (id, display_name, [key], external_id, external_key)
             values (@P1, @P2, @P3, @P4, @P5)")
        .bind(group.id)
        .bind(Text(group.display_name))
        .bind(Text(group.key))
        .bind(group.external_id.map(Text))
        .bind(group.external_key.map(Text))
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn update_group(&mut self, group: &GroupToProvision<'_>) -> Result<()> {
        sql("update provisioned_groups set display_name = @P2, [key] = @P3, external_id = @P4,
                 external_key = @P5, updated_at = sysutcdatetime()
             where id = @P1")
        .bind(group.id)
        .bind(Text(group.display_name))
        .bind(Text(group.key))
        .bind(group.external_id.map(Text))
        .bind(group.external_key.map(Text))
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn delete_group(&mut self, id: Uuid) -> Result<()> {
        let members = self.members_of(id).await?;
        self.remove_members(id, &members).await?;
        sql("delete from provisioned_groups where id = @P1").bind(id).run(&mut self.db).await?;
        Ok(())
    }

    async fn members_of(&mut self, group: Uuid) -> Result<Vec<Uuid>> {
        let rows = sql("select user_id from provisioned_members where group_id = @P1");
        rows.bind(group).all(&mut self.db).await
    }

    async fn named_members(&mut self, group: Uuid) -> Result<Vec<ProvisionedMember>> {
        sql(MEMBERS).bind(group).all(&mut self.db).await
    }

    async fn known_users(&mut self, users: &[Uuid]) -> Result<Vec<ProvisionedMember>> {
        let rows = sql("select p.id, u.username as name
             from provisioned_users p join users u on u.id = p.person where p.id in (
                 select id from openjson(@P1) with (id uniqueidentifier '$'))");
        rows.bind(Json(users)).all(&mut self.db).await
    }

    async fn add_members(&mut self, group: Uuid, users: &[Uuid]) -> Result<()> {
        self.db.patient = true;
        for users in users.chunks(AT_ONCE) {
            sql("update u set grouped = 1
                 from openjson(@P1) with (id uniqueidentifier '$') i
                     join provisioned_users p on p.id = i.id
                     join users u on u.id = p.person
                 where u.grouped = 0 option (loop join)")
            .bind(Json(users))
            .run(&mut self.db)
            .await?;
            sql("insert into provisioned_members (group_id, user_id)
                 select @P1, id from openjson(@P2) with (id uniqueidentifier '$')")
            .bind(group)
            .bind(Json(users))
            .run(&mut self.db)
            .await?;
        }
        Ok(())
    }

    async fn remove_members(&mut self, group: Uuid, users: &[Uuid]) -> Result<()> {
        self.db.patient = true;
        for users in users.chunks(AT_ONCE) {
            sql("delete m from openjson(@P2) with (id uniqueidentifier '$') i
                     join provisioned_members m on m.group_id = @P1 and m.user_id = i.id
                 option (loop join)")
            .bind(group)
            .bind(Json(users))
            .run(&mut self.db)
            .await?;
        }
        Ok(())
    }

    async fn apply_groups(&mut self, users: &[Uuid]) -> Result<()> {
        self.db.patient = true;
        for users in users.chunks(AT_ONCE) {
            // Accounts are found by their id, and so locked in the same way as by a sign-in.
            sql("update u set groups = isnull((
                     select '[' + string_agg('\"' + string_escape(n.name, 'json') + '\"', ',') + ']'
                     from (select cast(g.[key] as nvarchar(max)) as name
                           from provisioned_members m join provisioned_groups g
                               on g.id = m.group_id
                           where m.user_id = p.id
                           union
                           select g.external_key
                           from provisioned_members m join provisioned_groups g
                               on g.id = m.group_id
                           where m.user_id = p.id and g.external_key is not null) n), '[]')
                 from openjson(@P1) with (id uniqueidentifier '$') i
                     join provisioned_users p on p.id = i.id
                     join users u on u.id = p.person
                 where u.grouped = 1 option (loop join)")
            .bind(Json(users))
            .run(&mut self.db)
            .await?;
        }
        Ok(())
    }
}
