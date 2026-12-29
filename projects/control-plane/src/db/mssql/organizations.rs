use async_trait::async_trait;
use uuid::Uuid;

use super::quotas::Lock;
use super::statement::Text;
use super::{Session, sql};
use crate::db::{OrganizationRecord, Organizations, Result};

impl Session {
    /// Before an organization is deleted. A sign-in locks the person and then their
    /// organization, and to delete it first would do that the other way round.
    async fn leave_organization(&mut self, key: &str) -> Result<()> {
        let people = sql("select id from users where last_organization = @P1 order by id");
        for person in people.bind(key).all::<Uuid>(&mut self.db).await? {
            let row = sql("update users set last_organization = null
                 where id = @P1 and last_organization = @P2");
            row.bind(person).bind(key).run(&mut self.db).await?;
        }
        let sessions = sql("select hash from sessions where organization = @P1 order by hash");
        for session in sessions.bind(key).all::<Vec<u8>>(&mut self.db).await? {
            let row = sql("update sessions set organization = null
                 where hash = @P1 and organization = @P2");
            row.bind(session.as_slice()).bind(key).run(&mut self.db).await?;
        }
        Ok(())
    }
}

#[async_trait]
impl Organizations for Session {
    async fn organization_creator(&mut self, key: &str) -> Result<Option<Uuid>> {
        let row = sql("select created_by from organizations where [key] = @P1");
        row.bind(key).one(&mut self.db).await
    }

    async fn insert_organization(
        &mut self,
        key: &str,
        name: &str,
        approvals: bool,
        creator: Uuid,
    ) -> Result<()> {
        self.claim_person(creator).await?;
        sql("insert into organizations ([key], name, approvals, created_by)
             values (@P1, @P2, @P3, @P4)")
        .bind(key)
        .bind(Text(name))
        .bind(approvals)
        .bind(creator)
        .run(&mut self.db)
        .await?;
        Ok(())
    }

    async fn organization(&mut self, key: &str) -> Result<OrganizationRecord> {
        let row = sql("select [key], name, approvals, blocked, created_at from organizations
             where [key] = @P1");
        row.bind(key).one(&mut self.db).await
    }

    async fn update_organization(
        &mut self,
        key: &str,
        name: Option<&str>,
        approvals: Option<bool>,
    ) -> Result<()> {
        let query = sql("update organizations set name = coalesce(@P2, name),
                 approvals = coalesce(@P3, approvals)
             where [key] = @P1");
        query.bind(key).bind(name.map(Text)).bind(approvals).run(&mut self.db).await?;
        Ok(())
    }

    async fn set_blocked(&mut self, key: &str, blocked: bool) -> Result<bool> {
        let changed = sql("update organizations set blocked = @P2 where [key] = @P1");
        Ok(changed.bind(key).bind(blocked).run(&mut self.db).await? == 1)
    }

    async fn delete_organization(&mut self, key: &str) -> Result<()> {
        self.db.patient = true;
        self.leave_organization(key).await?;
        // Nobody can enter it any more. Those who did so meanwhile have to leave too.
        let row = sql("select 1 from organizations with (xlock, rowlock) where [key] = @P1");
        row.bind(key).run(&mut self.db).await?;
        self.leave_organization(key).await?;
        let projects = sql("select [key] from projects where organization = @P1 order by [key]");
        for project in projects.bind(key).all::<String>(&mut self.db).await? {
            // It may be newer than the claim on the others.
            self.lock_row(&project, Lock::Alone).await?;
            self.empty_project(&project).await?;
        }
        for query in [
            "delete from organization_roles where organization = @P1",
            "delete from organization_tokens where organization = @P1",
            "delete from invitations where organization = @P1",
            // A webhook is locked before its deliveries.
            "select 1 from webhooks with (updlock, rowlock) where organization = @P1 order by id",
            "delete from webhook_deliveries
             where webhook in (select id from webhooks where organization = @P1)",
            "delete from webhooks where organization = @P1",
            "delete from projects where organization = @P1",
            "delete from organizations where [key] = @P1",
            // A trigger refuses to delete audit entries without this.
            "insert into erasing (organization) values (@P1)",
            "delete from audit where organization = @P1",
            "delete from erasing where organization = @P1",
        ] {
            sql(query).bind(key).run(&mut self.db).await?;
        }
        Ok(())
    }

    async fn belongs_to(&mut self, person: Uuid, organization: &str) -> Result<bool> {
        let answer = sql("select cast(iif(exists (select 1 from memberships
                 where person = @P1 and organization = @P2), 1, 0) as bit)");
        answer.bind(person).bind(organization).one(&mut self.db).await
    }

    async fn has_blocked_organization(&mut self, person: Uuid) -> Result<bool> {
        let answer = sql("select cast(iif(exists (select 1 from organizations o
                 where blocked = 1 and (created_by = @P1 or exists (
                     select 1 from organization_roles r where r.organization = o.[key]
                         and r.user_id = @P1 and r.role = 'admin' and r.project is null))),
                 1, 0) as bit)");
        answer.bind(person).one(&mut self.db).await
    }

    async fn enter_organization(&mut self, session_hash: &[u8], organization: &str) -> Result<()> {
        // The person before the session, as when an account is disabled. And the organization
        // before the change: whoever deletes it reads the changed rows, and would wait.
        let person = sql("select user_id from sessions where hash = @P1").bind(session_hash);
        let Some(person) = person.optional::<Uuid>(&mut self.db).await? else { return Ok(()) };
        self.claim_person(person).await?;
        let keep = sql("select 1 from organizations with (repeatableread, rowlock)
             where [key] = @P1");
        keep.bind(organization).run(&mut self.db).await?;
        let last = sql("update users set last_organization = @P2 where id = @P1");
        last.bind(person).bind(organization).run(&mut self.db).await?;
        let current = sql("update sessions set organization = @P2 where hash = @P1");
        current.bind(session_hash).bind(organization).run(&mut self.db).await?;
        Ok(())
    }
}
