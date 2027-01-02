use super::connection::Connection;
use super::statement::sql;
use crate::db::{Error, Result};

/// In order. A file that was released does not change any more.
const ALL: &[&str] = &[
    include_str!("../../../migrations/mssql/0001_initial.sql"),
    include_str!("../../../migrations/mssql/0002_token_owner.sql"),
    include_str!("../../../migrations/mssql/0003_webhooks.sql"),
    include_str!("../../../migrations/mssql/0004_provisioned_users.sql"),
    include_str!("../../../migrations/mssql/0005_provisioned_groups.sql"),
    include_str!("../../../migrations/mssql/0006_scheduled_changes.sql"),
    include_str!("../../../migrations/mssql/0007_token_permissions.sql"),
    include_str!("../../../migrations/mssql/0008_mail_templates.sql"),
    include_str!("../../../migrations/mssql/0009_custom_roles.sql"),
    include_str!("../../../migrations/mssql/0010_api_requests.sql"),
    include_str!("../../../migrations/mssql/0011_billing.sql"),
    include_str!("../../../migrations/mssql/0012_billing_stops.sql"),
    include_str!("../../../migrations/mssql/0013_month_prices.sql"),
    include_str!("../../../migrations/mssql/0014_organization_creations.sql"),
    include_str!("../../../migrations/mssql/0015_operator_alerts.sql"),
    include_str!("../../../migrations/mssql/0016_feedback.sql"),
    include_str!("../../../migrations/mssql/0017_warehouses.sql"),
    include_str!("../../../migrations/mssql/0018_exposure_multiple.sql"),
    include_str!("../../../migrations/mssql/0019_git_sources.sql"),
    include_str!("../../../migrations/mssql/0020_metric_time.sql"),
    include_str!("../../../migrations/mssql/0021_schedule_retries.sql"),
    include_str!("../../../migrations/mssql/0022_paused_schedules.sql"),
    include_str!("../../../migrations/mssql/0023_guarded_rollouts.sql"),
    include_str!("../../../migrations/mssql/0024_metric_fields.sql"),
];

pub async fn run(mut db: Connection) -> Result<()> {
    // It may wait for another replica, and change large tables.
    db.patient = true;
    // In Azure, `db_id()` can be another one than here.
    let versions = sql("select is_read_committed_snapshot_on from sys.databases
         where name = db_name()");
    if !versions.one::<bool>(&mut db).await? {
        // Readers and writers would wait for each other.
        return Err(Error::Other(
            "the database needs: alter database … set read_committed_snapshot on".into(),
        ));
    }
    db.begin().await?;
    // Another replica may start at the same moment.
    sql("exec sp_getapplock 'migrations', 'Exclusive', 'Transaction', -1").run(&mut db).await?;
    sql("if object_id('schema_versions') is null create table schema_versions (
             version bigint primary key,
             at datetime2(6) not null default sysutcdatetime())")
    .run(&mut db)
    .await?;
    let done = sql("select isnull(max(version), 0) from schema_versions");
    let done: i64 = done.one(&mut db).await?;
    // A newer version of this program may have added more.
    for (version, migration) in (1..).zip(ALL).skip_while(|(version, _)| *version <= done) {
        for batch in migration.replace('\r', "").split("\ngo\n") {
            db.send(batch, vec![]).await?;
        }
        let add = sql("insert into schema_versions (version) values (@P1)");
        add.bind(version).run(&mut db).await?;
    }
    db.commit().await
}
