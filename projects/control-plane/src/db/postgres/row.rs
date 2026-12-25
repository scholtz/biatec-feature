//! Rows as the records of the interfaces.

use sqlx::error::BoxDynError;
use sqlx::postgres::{PgRow, PgTypeInfo, PgValueFormat, PgValueRef};
use sqlx::types::Json;
use sqlx::{Decode, FromRow, Postgres, Row, Type};

use crate::db::*;

const YEAR_2000: i128 = 946_684_800_000_000;

impl Type<Postgres> for Timestamp {
    fn type_info() -> PgTypeInfo {
        PgTypeInfo::with_name("timestamptz")
    }
}

/// PostgreSQL sends microseconds since 2000.
impl Decode<'_, Postgres> for Timestamp {
    fn decode(value: PgValueRef<'_>) -> Result<Self, BoxDynError> {
        if value.format() != PgValueFormat::Binary {
            return Err("a timestamp as text".into());
        }
        let micros = i64::from_be_bytes(value.as_bytes()?.try_into()?);
        Ok(Self::from_unix_micros(YEAR_2000 + i128::from(micros)))
    }
}

/// Every field is a column with the same name. Those after `json` are stored as JSON, and
/// those after `optional` can be null in addition. `flatten` is a record of its own.
macro_rules! record {
    ($type:ident { $($field:ident),* }
     $(json { $($json:ident),* })? $(optional { $($optional:ident),* })?
     $(flatten { $($inner:ident),* })?) => {
        impl FromRow<'_, PgRow> for $type {
            fn from_row(row: &PgRow) -> sqlx::Result<Self> {
                Ok(Self {
                    $($field: row.try_get(stringify!($field))?,)*
                    $($($json: row.try_get::<Json<_>, _>(stringify!($json))?.0,)*)?
                    $($($optional: row
                        .try_get::<Option<Json<_>>, _>(stringify!($optional))?
                        .map(|value| value.0),)*)?
                    $($($inner: FromRow::from_row(row)?,)*)?
                })
            }
        }
    };
}

record!(ActiveConfig { flag, environment } json { config });
record!(ActiveFlag { key, flag_type, client_visible } json { variants, metadata });
record!(ActiveKey { environment, hash, kind });
record!(AuditRecord { id, at, actor, action, project, environment, target, organization }
    optional { before, after });
record!(ChangeRequestRecord { id, project, title, status, author_id, author, reviewer, comment,
    created_at, resolved_at } json { change });
record!(EdgeCount { environment, online, behind });
record!(EdgeKeyRecord { id, environment, name, hint, created_by, created_at });
record!(EdgeRecord { environment, instance_id, version, seen_at, last_error, online }
    json { revisions });
record!(EnvironmentRecord { key, name, protected, position, created_at });
record!(EnvironmentSummary { needs_approval } flatten { environment });
record!(ExperimentRecord { id, project, key, name, hypothesis, environment, flag, control_variant,
    status, created_at, started_at, stopped_at } json { metrics } optional { allocation });
record!(ExperimentState { id, environment, flag, control_variant, status });
record!(ExperimentSummary { units } flatten { experiment });
record!(FlagRecord { project, key, flag_type, kind, description, owner, tags, client_visible,
    archived, version, created_at, updated_at } json { variants, metadata });
record!(FlagState { flag, environment, enabled, version });
record!(FlagSummary { last_evaluated } flatten { flag });
record!(GrantRecord { role, project, environment });
record!(InvitationRecord { id, organization, role, project, created_by, created_at, expires_at });
record!(KeyRecord { environment, name });
record!(LastSnapshot { revision, checksum, size });
record!(MemberRecord { id, provider, username, display_name, disabled });
record!(Membership { key, name, approvals });
record!(OpenInvitation { id, creator, organization, role, project });
record!(OpenRequest { author_id, title } json { changes });
record!(OrganizationRecord { key, name, approvals, blocked, created_at });
record!(OrganizationSummary { key, name, blocked, created_at, created_by, projects });
record!(Person { username, provider });
record!(ProjectEnvironment { key, needs_approval });
record!(ProjectRecord { key, name, description, organization, created_at });
record!(ProjectSummary { flags, open_change_requests, running_experiments } flatten { project });
record!(Published { environment, project, revision });
record!(RoleBinding { username } flatten { role });
record!(RoleRecord {
    id,
    user_id,
    group_name,
    role,
    project,
    environment,
    organization,
    created_at
});
record!(RunningMetrics { id, project } json { allocation, metrics });
record!(RunningRecord { environment, id, key, flag });
record!(SdkKeyRecord { id, project, environment, kind, name, hint, created_by, created_at });
record!(SegmentRecord { project, key, name, description, version, updated_at } json { rule });
record!(SessionHolder { id, username, provider, organization });
record!(StoredConfig { version } json { config });
record!(StoredSnapshot { schema_version, checksum, content, published_at });
record!(TokenHolder { id, name, organization } flatten { grant });
record!(TokenRecord {
    id,
    name,
    hint,
    role,
    project,
    environment,
    organization,
    created_by,
    created_at,
    expires_at
});
record!(UsageRecord { environment, variant, day, count });
record!(UserRecord {
    id,
    provider,
    external_id,
    username,
    display_name,
    groups,
    disabled,
    created_at,
    last_login_at,
    last_organization
});
record!(VariantTotals { variant, units, sum, sum_of_squares });
