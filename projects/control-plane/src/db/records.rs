//! The columns of all records that the interfaces return. Every engine reads the same ones
//! in its own way.

/// Calls the macro `$record` of an engine for each record. A field is a column with the
/// same name. Those in `lists` are lists of texts, those in `json` are JSON, and those in
/// `optional` are JSON or null. `flatten` is a record of its own.
macro_rules! records {
    ($record:ident) => {
        $record! {
            AlertRecord { id, kind, subject, period, amount, raised_at, acknowledged_at,
                acknowledged_by };
            Creator { username, provider, created };
            AccountRecord { id, organization, former, company, street, city, postal_code, country,
                registration_id, tax_id, vat_id, email, accepted_on, accepted_by };
            ActiveConfig { flag, environment } json { config };
            ActiveFlag { key, flag_type, client_visible } json { variants, metadata };
            ActiveKey { environment, hash, kind };
            AuditRecord { id, at, actor, action, project, environment, target,
                organization }
                optional { before, after };
            ChangeRequestRecord { id, project, title, status, author_id, person, author,
                reviewer, comment, created_at, resolved_at, apply_at, series }
                json { change };
            Claim { lease, webhook, organization, name, url, secret, failures, failing_long,
                delivery, message, event, created_at, attempts, old }
                json { data };
            DeliveryRecord { id, message, event, created_at, next_at, attempts, sent_at, delivered, status,
                problem }
                json { data };
            NextDue { id, project, series, title, author };
            DueSchedule { id, project, title, series, approved, author_id, person, author } json { changes };
            CustomRoleRecord { name, description, updated_by, updated_at }
                json { permissions };
            Activity { id, at, organization, actor, action, project, environment, target };
            Counted { organization, count };
            DayCount { day, count };
            DayRequests { organization, day, count };
            EdgeCount { environment, online, behind };
            EdgeKeyRecord { id, environment, name, hint, created_by, created_at };
            EdgeRecord { environment, instance_id, version, seen_at, last_error,
                online }
                json { revisions };
            EnvironmentRecord { key, name, protected, position, created_at };
            EnvironmentSummary { needs_approval } flatten { environment };
            ExperimentRecord { id, project, key, name, hypothesis, environment,
                flag, control_variant, status, created_at, started_at, stopped_at }
                json { metrics }
                optional { allocation };
            ExperimentState { id, environment, flag, control_variant, status };
            ExperimentSummary { units } flatten { experiment };
            Evaluation { flag, environment, day };
            FlagRecord { project, key, flag_type, kind, description, owner,
                client_visible, archived, version, created_at, updated_at }
                lists { tags }
                json { variants, metadata };
            FlagState { flag, environment, enabled, version };
            FlagSummary { last_evaluated } flatten { flag };
            GitSourceRecord { id, project, environment, organization, url, token, author_id,
                author, content_hash, managed, flag_problems, problem, checked_at, applied_at };
            FeedbackRecord { id, organization, name, page, message, status, created_at };
            GrantRecord { role, project, environment };
            InvitationRecord { id, organization, role, project, created_by,
                created_at, expires_at };
            InvoiceRecord { id, number, account, organization, period, issued_on, due_on,
                requests, amount_cents, corrects, paid_on, paid_by }
                json { document };
            KeyRecord { environment, name };
            LastSnapshot { revision, checksum, size };
            MemberRecord { id, provider, username, display_name, disabled };
            Membership { key, name, approvals };
            OpenInvitation { id, creator, organization, role, project };
            OpenRequest { author_id, person, author, title, apply_in_seconds, series } json { changes };
            OrganizationRecord { key, name, approvals, blocked, created_at };
            OrganizationSummary { key, name, blocked, created_at, created_by,
                projects };
            Person { username, provider };
            ProjectEnvironment { key, needs_approval };
            ProjectRecord { key, name, description, organization, created_at };
            ProjectSummary { flags, open_change_requests, running_experiments }
                flatten { project };
            ProvisionedGroup { id, display_name, external_id, members, created_at, updated_at };
            ProvisionedMember { id, name };
            ProvisionedUser { id, person, external_id, disabled, created_at, updated_at } json { attributes };
            Published { environment, project, revision };
            RoleBinding { username } flatten { role };
            RoleRecord { id, user_id, group_name, role, project, environment,
                organization, created_at };
            RunningExperiment { id, project } lists { variants, events };
            RunningRecord { environment, id, key, flag, status };
            ScheduleRecord { id, project, title, due_at, series, approved, person, author, status, outcome,
                created_at, resolved_at, retry_at }
                json { changes };
            SdkKeyRecord { id, project, environment, kind, name, hint, created_by,
                created_at };
            SegmentRecord { project, key, name, description, version, updated_at } json { rule };
            SessionHolder { id, username, provider, organization };
            StoredConfig { version } json { config };
            StoredToken { name, project, environment, owner };
            Stop { organization, until_at };
            StoredSnapshot { schema_version, checksum, content, published_at };
            Waiting { id, series, approved, author_id, person, title, status, outcome }
                json { changes };
            Subscription { id } lists { events, projects };
            TokenHolder { id, name, organization, owner } optional { permissions } flatten { grant };
            TokenRecord { id, name, hint, role, project, environment, organization,
                created_by, owner, created_at, expires_at }
                optional { permissions };
            TemplateRecord { kind, language, subject, body, updated_by, updated_at };
            UsageRecord { environment, variant, day, count };
            UserRecord { id, provider, external_id, username, display_name,
                disabled, created_at, last_login_at, last_organization, provisioned }
                lists { groups };
            ExposureRow { unit, variant, multiple, first_at };
            VariantTotals { variant, units, sum, sum_of_squares, sum_before, sum_of_squares_before,
                sum_of_products, covered };
            WarehouseRecord { id, organization, kind, settings, secret, first_day, exported_through, problem };
            ExportedExposure { project, environment, experiment, experiment_id, flag, unit, variant, multiple, at };
            ExportedEvent { project, environment, name, unit, value, at, fields };
            ExportedEvaluation { project, environment, flag, variant, day, count };
            WebhookRecord { id, name, url, enabled, failing_since, created_by, created_at }
                lists { events, projects };
        }
    };
}

pub(super) use records;
