use async_trait::async_trait;
use uuid::Uuid;

use super::row::Json;
use super::statement::Text;
use super::{SqlServer, sql};
use crate::db::*;

#[async_trait]
impl Catalog for SqlServer {
    async fn users(&self) -> Result<Vec<UserRecord>> {
        let rows =
            sql("select id, provider, external_id, username, display_name, groups, disabled,
                 created_at, last_login_at, last_organization,
                 cast(iif(exists (select 1 from provisioned_users where person = u.id), 1, 0) as bit)
                     as provisioned
             from users u order by username");
        rows.all(&mut self.connection().await?).await
    }

    async fn members(&self, organization: &str) -> Result<Vec<MemberRecord>> {
        let rows =
            sql("select id, provider, username, display_name, disabled from users u where exists (
                 select 1 from organization_roles where organization = @P1 and user_id = u.id)
             order by username");
        rows.bind(organization).all(&mut self.connection().await?).await
    }

    async fn role_bindings(&self, organization: &str) -> Result<Vec<RoleBinding>> {
        let rows = sql(
            "select id, user_id, group_name, role, project, environment, organization, created_at,
                 (select username + ' (' + provider + ')' from users
                  where id = b.user_id) as username
             from organization_roles b where organization = @P1 order by created_at",
        );
        rows.bind(organization).all(&mut self.connection().await?).await
    }

    async fn tokens(&self, organization: &str) -> Result<Vec<TokenRecord>> {
        let rows =
            sql("select id, name, hint, role, project, environment, organization, created_by,
                 owner, permissions, created_at, expires_at
             from organization_tokens where organization = @P1 order by created_at");
        rows.bind(organization).all(&mut self.connection().await?).await
    }

    async fn invitations(&self, organization: &str) -> Result<Vec<InvitationRecord>> {
        let rows = sql("select id, organization, role, project, created_by, created_at, expires_at
             from invitations where organization = @P1 and expires_at > sysutcdatetime()
             order by created_at");
        rows.bind(organization).all(&mut self.connection().await?).await
    }

    async fn webhooks(&self, organization: &str) -> Result<Vec<WebhookRecord>> {
        let rows = sql(
            "select id, name, url, events, projects, enabled, failing_since, created_by, created_at
             from webhooks where organization = @P1 order by created_at, id",
        );
        rows.bind(organization).all(&mut self.connection().await?).await
    }

    async fn deliveries(&self, organization: &str, webhook: Uuid) -> Result<Vec<DeliveryRecord>> {
        let rows = sql("select top (50) d.id, d.message, d.event, d.data, d.created_at, d.next_at, d.attempts, d.sent_at, d.delivered,
                 d.status, d.problem
             from webhook_deliveries d join webhooks w on w.id = d.webhook
             where w.organization = @P1 and w.id = @P2 order by d.id desc");
        rows.bind(organization).bind(webhook).all(&mut self.connection().await?).await
    }

    async fn organizations_of(&self, person: Uuid) -> Result<Vec<Membership>> {
        let rows = sql("select [key], name, approvals from organizations
             where [key] in (select organization from memberships where person = @P1)
             order by name, [key]");
        rows.bind(person).all(&mut self.connection().await?).await
    }

    async fn all_organizations(&self) -> Result<Vec<OrganizationSummary>> {
        let rows = sql("select [key], name, blocked, created_at,
                 (select username + ' (' + provider + ')' from users where id = o.created_by)
                     as created_by,
                 (select count(*) from projects where organization = o.[key]) as projects
             from organizations o order by o.created_at desc, o.[key]");
        rows.all(&mut self.connection().await?).await
    }

    async fn environments(&self, organization: &str) -> Result<Vec<EnvironmentSummary>> {
        let rows = sql("select e.[key], e.name, e.protected, e.position, e.created_at,
                 e.protected & o.approvals as needs_approval
             from environments e cross join organizations o where o.[key] = @P1
             order by e.position, e.[key]");
        rows.bind(organization).all(&mut self.connection().await?).await
    }

    async fn edges(&self) -> Result<Vec<EdgeRecord>> {
        let rows = sql("select environment, instance_id, version, seen_at, last_error, revisions,
                 cast(iif(seen_at > dateadd(second, -30, sysutcdatetime()), 1, 0) as bit) as online
             from edges where seen_at > dateadd(day, -1, sysutcdatetime())
             order by environment, instance_id");
        rows.all(&mut self.connection().await?).await
    }

    async fn list_edge_keys(&self) -> Result<Vec<EdgeKeyRecord>> {
        let rows = sql("select id, environment, name, hint, created_by, created_at
             from edge_keys order by created_at");
        rows.all(&mut self.connection().await?).await
    }

    async fn recent_activity(&self, before: Option<i64>, limit: i64) -> Result<Vec<Activity>> {
        sql("select top (@P2) id, at, organization, actor, action, project, environment, target
             from audit where (@P1 is null or id < @P1) order by id desc option (recompile)")
        .bind(before)
        .bind(limit)
        .all(&mut self.connection().await?)
        .await
    }

    async fn audit(&self, filter: &AuditFilter<'_>) -> Result<Vec<AuditRecord>> {
        // The plan depends on which filters there are.
        sql("select id, at, actor, action, project, environment, target, before, after,
                 organization
             from (select a.*, row_number() over (order by id desc) as number,
                       sum(size) over (order by id desc rows unbounded preceding) as bytes
                   from (select top (@P6) * from audit
                         where organization = @P1 and (@P2 is null or project = @P2)
                           and (@P3 is null or target = @P3)
                           and (@P4 is null or environment = @P4)
                           and (@P7 is null or environment is null or environment in (
                               select value collate Latin1_General_100_BIN2 from openjson(@P7)))
                           and (@P8 = 1 or not (action like 'role_binding.%' or action like 'custom_role.%'
                               or action like 'invitation.%' or action like 'token.%'
                               or action like 'user.%' or action like 'group.%'))
                           and (@P5 is null or id < @P5)
                         order by id desc) a) t
             where number = 1 or bytes <= 4194304 order by id desc option (recompile)")
        .bind(filter.organization)
        .bind(filter.project)
        .bind(filter.target.map(Text))
        .bind(filter.environment)
        .bind(filter.before)
        .bind(filter.limit)
        .bind(filter.within.map(Json))
        .bind(filter.access)
        .all(&mut self.connection().await?)
        .await
    }

    async fn projects(&self, organization: &str) -> Result<Vec<ProjectSummary>> {
        let rows = sql("select [key], name, description, organization, created_at,
                 (select count(*) from flags where project = p.[key] and archived = 0) as flags,
                 (select count(*) from change_requests where project = p.[key] and status = 'open')
                     as open_change_requests,
                 (select count(*) from experiments where project = p.[key] and status = 'running')
                     as running_experiments
             from projects p where organization = @P1 order by name");
        rows.bind(organization).all(&mut self.connection().await?).await
    }

    async fn sdk_keys(&self, project: &str) -> Result<Vec<SdkKeyRecord>> {
        let rows = sql("select id, project, environment, kind, name, hint, created_by, created_at
             from sdk_keys where project = @P1 order by environment, created_at");
        rows.bind(project).all(&mut self.connection().await?).await
    }

    async fn flags(&self, project: &str) -> Result<Vec<FlagSummary>> {
        let rows = sql(
            "select project, [key], type as flag_type, kind, description, owner, tags, variants,
                 client_visible, archived, version, metadata, created_at, updated_at,
                 convert(nchar(10), u.day, 23) as last_evaluated
             from flags f outer apply (
                 select max(day) as day from usage where project = f.project
                     and flag = cast(cast(f.[key] collate Latin1_General_100_BIN2_UTF8
                         as varchar(600)) as varbinary(600))
                     and environment in (select [key] from environments)) u
             where project = @P1 order by f.[key]",
        );
        rows.bind(project).all(&mut self.connection().await?).await
    }

    async fn flag_states(&self, project: &str) -> Result<Vec<FlagState>> {
        let rows = sql("select flag, environment, version,
                 cast(iif(json_value(config, '$.enabled') = 'true', 1, 0) as bit) as enabled
             from flag_configs where project = @P1");
        rows.bind(project).all(&mut self.connection().await?).await
    }

    async fn last_evaluations(&self, project: &str) -> Result<Vec<Evaluation>> {
        let rows =
            sql("select f.[key] as flag, u.environment, convert(nchar(10), max(u.day), 23) as day
             from flags f join usage u on u.project = f.project
                 and u.flag = cast(cast(f.[key] collate Latin1_General_100_BIN2_UTF8
                     as varchar(600)) as varbinary(600))
             where f.project = @P1 and u.environment in (select [key] from environments)
             group by f.[key], u.environment");
        rows.bind(project).all(&mut self.connection().await?).await
    }

    async fn usage(&self, project: &str, flag: &str) -> Result<Vec<UsageRecord>> {
        let rows = sql("select environment, variant, convert(nchar(10), day, 23) as day, count
             from usage u where project = @P1 and flag = @P2
                 and environment in (select [key] from environments)
                 and u.day > dateadd(day, -30, cast(sysutcdatetime() as date))
             order by u.day, variant");
        rows.bind(project).bind(flag.as_bytes()).all(&mut self.connection().await?).await
    }

    async fn segments(&self, project: &str) -> Result<Vec<SegmentRecord>> {
        let rows = sql("select project, [key], name, description, [rule], version, updated_at
             from segments where project = @P1 order by [key]");
        rows.bind(project).all(&mut self.connection().await?).await
    }

    async fn segment_uses(&self, project: &str) -> Result<Vec<(String, String, String)>> {
        // Only the names, because the configurations of all flags can be large.
        let rows = sql("select distinct s.[key], c.flag, c.environment from flag_configs c
             cross apply openjson(c.config, '$.rules') r
             cross apply openjson(r.value, '$.conditions') n
             cross apply openjson(n.value, '$.values') v
             join segments s on s.project = c.project
                 and s.[key] = v.value collate Latin1_General_100_BIN2
                 and datalength(s.[key]) = datalength(v.value)
             where c.project = @P1
                 and json_value(n.value, '$.operator') in ('in_segment', 'not_in_segment')");
        rows.bind(project).all(&mut self.connection().await?).await
    }

    async fn change_requests(&self, project: &str) -> Result<Vec<ChangeRequestRecord>> {
        let rows =
            sql("select id, project, title, change, status, author_id, person, author, reviewer,
                 comment, created_at, resolved_at, apply_at, series
             from (select r.*, sum(datalength(change) / 2) over (
                           order by iif(status = 'open', 0, 1), created_at desc, id
                           rows unbounded preceding) as bytes
                   from (select top (200) * from change_requests where project = @P1
                         order by iif(status = 'open', 0, 1), created_at desc) r) t
             where bytes <= 8388608 or status = 'open' order by created_at desc");
        rows.bind(project).all(&mut self.connection().await?).await
    }

    async fn schedules(&self, project: &str) -> Result<Vec<ScheduleRecord>> {
        let rows = sql("select id, project, title, changes, due_at, series, approved, person,
                 author, status, outcome, created_at, resolved_at,
                 -- Until when it is held back: by its own pause, or for a step whose time has
                 -- come by the pause of an earlier one. Judged here, by the clock that counts.
                 coalesce(case when status = 'waiting' and retry_at > sysutcdatetime() then retry_at end,
                     case when status = 'waiting' and due_at <= sysutcdatetime() then
                         (select min(e.retry_at) from scheduled_changes e
                          where e.series = t.series and e.status = 'waiting'
                              and e.due_at < t.due_at and e.retry_at > sysutcdatetime()) end) as retry_at
             from (select *, row_number() over (partition by iif(status in ('waiting', 'paused'), 0, 1)
                       order by resolved_at desc, due_at) as n
                   from scheduled_changes where project = @P1) t
             where status in ('waiting', 'paused') or n <= 50
             order by iif(status in ('waiting', 'paused'), 0, 1), iif(status in ('waiting', 'paused'), due_at, null),
                 resolved_at desc");
        rows.bind(project).all(&mut self.connection().await?).await
    }

    async fn experiments(&self, project: &str) -> Result<Vec<ExperimentSummary>> {
        let rows =
            sql("select id, project, [key], name, hypothesis, environment, flag, control_variant,
                 metrics, status, allocation, created_at, started_at, stopped_at,
                 (select count(*) from exposures where experiment = e.id) as units
             from experiments e where project = @P1 and guard_series is null order by created_at desc");
        rows.bind(project).all(&mut self.connection().await?).await
    }
}
