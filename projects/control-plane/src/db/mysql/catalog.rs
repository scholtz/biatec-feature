use async_trait::async_trait;
use uuid::Uuid;

use super::MySql;
use crate::db::*;

#[async_trait]
impl Catalog for MySql {
    async fn users(&self) -> Result<Vec<UserRecord>> {
        let rows = sqlx::query_as(
            "select id, provider, external_id, username, display_name, `groups`, disabled,
                 created_at, last_login_at, last_organization,
                 exists (select 1 from provisioned_users where person = u.id) as provisioned
             from users u order by username",
        );
        Ok(rows.fetch_all(&self.pool).await?)
    }

    async fn members(&self, organization: &str) -> Result<Vec<MemberRecord>> {
        let rows = sqlx::query_as(
            "select id, provider, username, display_name, disabled from users u where exists (
                 select 1 from organization_roles where organization = ? and user_id = u.id)
             order by username",
        );
        Ok(rows.bind(organization).fetch_all(&self.pool).await?)
    }

    async fn role_bindings(&self, organization: &str) -> Result<Vec<RoleBinding>> {
        let rows = sqlx::query_as(
            "select id, user_id, group_name, role, project, environment, organization, created_at,
                 (select username || ' (' || provider || ')' from users
                  where id = b.user_id) as username
             from organization_roles b where organization = ? order by created_at",
        );
        Ok(rows.bind(organization).fetch_all(&self.pool).await?)
    }

    async fn tokens(&self, organization: &str) -> Result<Vec<TokenRecord>> {
        let rows = sqlx::query_as(
            "select id, name, hint, role, project, environment, organization, created_by,
                 owner, permissions, created_at, expires_at
             from organization_tokens where organization = ? order by created_at",
        );
        Ok(rows.bind(organization).fetch_all(&self.pool).await?)
    }

    async fn invitations(&self, organization: &str) -> Result<Vec<InvitationRecord>> {
        let rows = sqlx::query_as(
            "select id, organization, role, project, created_by, created_at, expires_at
             from invitations where organization = ? and expires_at > now(6) order by created_at",
        );
        Ok(rows.bind(organization).fetch_all(&self.pool).await?)
    }

    async fn webhooks(&self, organization: &str) -> Result<Vec<WebhookRecord>> {
        let rows = sqlx::query_as(
            "select id, name, url, events, projects, enabled, failing_since, created_by, created_at
             from webhooks where organization = ? order by created_at, id",
        );
        Ok(rows.bind(organization).fetch_all(&self.pool).await?)
    }

    async fn deliveries(&self, organization: &str, webhook: Uuid) -> Result<Vec<DeliveryRecord>> {
        let rows = sqlx::query_as(
            "select d.id, d.message, d.event, d.data, d.created_at, d.next_at, d.attempts, d.sent_at, d.delivered,
                 d.status, d.problem
             from webhook_deliveries d join webhooks w on w.id = d.webhook
             where w.organization = ? and w.id = ? order by d.id desc limit 50",
        );
        Ok(rows.bind(organization).bind(webhook).fetch_all(&self.pool).await?)
    }

    async fn organizations_of(&self, person: Uuid) -> Result<Vec<Membership>> {
        let rows = sqlx::query_as(
            "select `key`, name, approvals from organizations
             where `key` in (select organization from memberships where person = ?) order by name, `key`",
        );
        Ok(rows.bind(person).fetch_all(&self.pool).await?)
    }

    async fn all_organizations(&self) -> Result<Vec<OrganizationSummary>> {
        let rows = sqlx::query_as(
            "select `key`, name, blocked, created_at,
                 (select username || ' (' || provider || ')' from users where id = o.created_by)
                     as created_by,
                 (select count(*) from projects where organization = o.`key`) as projects
             from organizations o order by o.created_at desc, o.`key`",
        );
        Ok(rows.fetch_all(&self.pool).await?)
    }

    async fn environments(&self, organization: &str) -> Result<Vec<EnvironmentSummary>> {
        let rows = sqlx::query_as(
            "select e.`key`, e.name, e.protected, e.position, e.created_at,
                 e.protected and o.approvals as needs_approval
             from environments e, organizations o where o.`key` = ? order by e.position, e.`key`",
        );
        Ok(rows.bind(organization).fetch_all(&self.pool).await?)
    }

    async fn edges(&self) -> Result<Vec<EdgeRecord>> {
        let rows = sqlx::query_as(
            "select environment, instance_id, version, seen_at, last_error, revisions,
                 seen_at > now(6) - interval 30 second as online
             from edges where seen_at > now(6) - interval 1 day order by environment, instance_id",
        );
        Ok(rows.fetch_all(&self.pool).await?)
    }

    async fn list_edge_keys(&self) -> Result<Vec<EdgeKeyRecord>> {
        let rows = sqlx::query_as(
            "select id, environment, name, hint, created_by, created_at
             from edge_keys order by created_at",
        );
        Ok(rows.fetch_all(&self.pool).await?)
    }

    async fn recent_activity(&self, before: Option<i64>, limit: i64) -> Result<Vec<Activity>> {
        let rows = sqlx::query_as(
            "select id, at, organization, actor, action, project, environment, target
             from audit where (? is null or id < ?) order by id desc limit ?",
        );
        Ok(rows.bind(before).bind(before).bind(limit).fetch_all(&self.pool).await?)
    }

    async fn audit(&self, filter: &AuditFilter<'_>) -> Result<Vec<AuditRecord>> {
        let rows = sqlx::query_as(
            "select id, at, actor, action, project, environment, target, `before`, after, organization
             from (select a.*, row_number() over (order by id desc) as number,
                       sum(size) over (order by id desc) as bytes
                   from (select * from audit
                         where organization = ? and (? is null or project = ?)
                           and (? is null or target = ?)
                           and (? is null or environment = ?)
                           and (? is null or environment is null
                               or environment member of (cast(? as json)))
                           and (? or not (action like 'role_binding.%' or action like 'custom_role.%'
                               or action like 'invitation.%' or action like 'token.%'
                               or action like 'user.%' or action like 'group.%'))
                           and (? is null or id < ?)
                         order by id desc limit ?) a) t
             where number = 1 or bytes <= 4194304 order by id desc",
        )
        .bind(filter.organization)
        .bind(filter.project)
        .bind(filter.project)
        .bind(filter.target)
        .bind(filter.target)
        .bind(filter.environment)
        .bind(filter.environment)
        .bind(filter.within.map(sqlx::types::Json))
        .bind(filter.within.map(sqlx::types::Json))
        .bind(filter.access)
        .bind(filter.before)
        .bind(filter.before)
        .bind(filter.limit);
        Ok(rows.fetch_all(&self.pool).await?)
    }

    async fn projects(&self, organization: &str) -> Result<Vec<ProjectSummary>> {
        let rows = sqlx::query_as(
            "select `key`, name, description, organization, created_at,
                 (select count(*) from flags where project = p.`key` and not archived) as flags,
                 (select count(*) from change_requests where project = p.`key` and status = 'open')
                     as open_change_requests,
                 (select count(*) from experiments where project = p.`key` and status = 'running')
                     as running_experiments
             from projects p where organization = ? order by name",
        );
        Ok(rows.bind(organization).fetch_all(&self.pool).await?)
    }

    async fn sdk_keys(&self, project: &str) -> Result<Vec<SdkKeyRecord>> {
        let rows = sqlx::query_as(
            "select id, project, environment, kind, name, hint, created_by, created_at
             from sdk_keys where project = ? order by environment, created_at",
        );
        Ok(rows.bind(project).fetch_all(&self.pool).await?)
    }

    async fn flags(&self, project: &str) -> Result<Vec<FlagSummary>> {
        let rows = sqlx::query_as(
            "select project, `key`, type as flag_type, kind, description, owner, tags, variants,
                 client_visible, archived, version, metadata, created_at, updated_at,
                 (select cast(max(day) as char) from `usage` u where u.project = f.project and u.flag = f.`key`)
                     as last_evaluated
             from flags f where project = ? order by f.`key`",
        );
        Ok(rows.bind(project).fetch_all(&self.pool).await?)
    }

    async fn flag_states(&self, project: &str) -> Result<Vec<FlagState>> {
        let rows = sqlx::query_as(
            "select flag, environment, config -> '$.enabled' = true as enabled, version
             from flag_configs where project = ?",
        );
        Ok(rows.bind(project).fetch_all(&self.pool).await?)
    }

    async fn last_evaluations(&self, project: &str) -> Result<Vec<Evaluation>> {
        let rows = sqlx::query_as(
            "select u.flag, u.environment, cast(max(u.day) as char) as day from `usage` u
             where u.project = ? and exists (select 1 from flags f
                 where f.project = u.project and f.`key` = u.flag)
             group by u.flag, u.environment",
        );
        Ok(rows.bind(project).fetch_all(&self.pool).await?)
    }

    async fn usage(&self, project: &str, flag: &str) -> Result<Vec<UsageRecord>> {
        let rows = sqlx::query_as(
            "select environment, variant, cast(day as char) as day, count from `usage` u
             where project = ? and flag = ? and u.day > current_date - interval 30 day
             order by u.day, variant",
        );
        Ok(rows.bind(project).bind(flag).fetch_all(&self.pool).await?)
    }

    async fn segments(&self, project: &str) -> Result<Vec<SegmentRecord>> {
        let rows = sqlx::query_as(
            "select project, `key`, name, description, rule, version, updated_at
             from segments where project = ? order by `key`",
        );
        Ok(rows.bind(project).fetch_all(&self.pool).await?)
    }

    async fn segment_uses(&self, project: &str) -> Result<Vec<(String, String, String)>> {
        // Only the names, because the configurations of all flags can be large.
        let rows = sqlx::query_as(
            "select distinct s.`key`, c.flag, c.environment from flag_configs c
             join json_table(c.config, '$.rules[*].conditions[*]' columns (
                 operator varchar(30) path '$.operator',
                 nested path '$.values[*]' columns (
                     value varchar(200) character set utf8mb4 collate utf8mb4_0900_bin
                         path '$' null on error))) v
             join segments s on s.project = c.project and s.`key` = v.value
             where c.project = ? and v.operator in ('in_segment', 'not_in_segment')",
        );
        Ok(rows.bind(project).fetch_all(&self.pool).await?)
    }

    async fn change_requests(&self, project: &str) -> Result<Vec<ChangeRequestRecord>> {
        let rows = sqlx::query_as(
            "select id, project, title, `change`, status, author_id, person, author, reviewer,
                 comment, created_at, resolved_at, apply_at, series
             from (select r.*, sum(length(`change`))
                          over (order by status = 'open' desc, created_at desc, id) as bytes
                   from (select * from change_requests where project = ?
                         order by status = 'open' desc, created_at desc limit 200) r) t
             where bytes <= 8388608 or status = 'open' order by created_at desc",
        );
        Ok(rows.bind(project).fetch_all(&self.pool).await?)
    }

    async fn schedules(&self, project: &str) -> Result<Vec<ScheduleRecord>> {
        let rows = sqlx::query_as(
            "select id, project, title, changes, due_at, series, approved, person, author, status, outcome,
                 created_at, resolved_at,
                 -- Until when it is held back: by its own pause, or for a step whose time has
                 -- come by the pause of an earlier one. Judged here, by the clock that counts.
                 coalesce(case when status = 'waiting' and retry_at > now(6) then retry_at end,
                     case when status = 'waiting' and due_at <= now(6) then
                         (select min(e.retry_at) from scheduled_changes e
                          where e.series = t.series and e.status = 'waiting'
                              and e.due_at < t.due_at and e.retry_at > now(6)) end) as retry_at
             from (select *, row_number() over (partition by status in ('waiting', 'paused')
                       order by resolved_at desc, due_at) as n
                   from scheduled_changes where project = ?) t
             where status in ('waiting', 'paused') or n <= 50
             order by status in ('waiting', 'paused') desc, if(status in ('waiting', 'paused'), due_at, null),
                 resolved_at desc",
        );
        Ok(rows.bind(project).fetch_all(&self.pool).await?)
    }

    async fn experiments(&self, project: &str) -> Result<Vec<ExperimentSummary>> {
        let rows = sqlx::query_as(
            "select id, project, `key`, name, hypothesis, environment, flag, control_variant,
                 metrics, status, allocation, created_at, started_at, stopped_at,
                 (select count(*) from exposures where experiment = e.id) as units
             from experiments e where project = ? and guard_series is null order by created_at desc",
        );
        Ok(rows.bind(project).fetch_all(&self.pool).await?)
    }
}
