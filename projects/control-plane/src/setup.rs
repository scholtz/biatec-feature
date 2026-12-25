//! First start and housekeeping.

use std::collections::BTreeMap;
use std::time::Duration;

use crate::db::{self, Db};
use serde_json::json;
use tracing::{info, warn};
use uuid::Uuid;

use crate::auth::hash_password;
use crate::change::{Approval, create_flag, lock_project, republish};
use crate::config::Config;
use crate::error::{Error, Result};
use crate::model::{FlagConfig, FlagKind, FlagType, NewFlag, Serve};

/// Project with the flags that control Biatec Feature itself.
pub const OWN_PROJECT: &str = "biatec-feature";
const SYSTEM: &str = "system";
/// Lets one replica at a time do the setup.
const LOCK: i64 = 0x6269_6174_6563;

pub async fn prepare(db: &Db, config: &Config) -> Result<()> {
    let mut tx = db.begin().await?;
    tx.lock_number(LOCK).await?;
    let environments: i64 =
        db::query_scalar("select count(*) from environments").fetch_one(&mut tx).await?;
    if environments == 0 {
        info!("first start, creating environments and own flags");
        db::query(
            "insert into environments (key, name, protected, position) values
                 ('development', 'Development', false, 1),
                 ('staging', 'Staging', false, 2),
                 ('production', 'Production', true, 3)",
        )
        .execute(&mut tx)
        .await?;
        db::query(
            "insert into projects (key, name, description)
             values ($1, 'Biatec Feature', 'Flags that control this installation')",
        )
        .bind(OWN_PROJECT)
        .execute(&mut tx)
        .await?;
        for flag in own_flags() {
            let served = Serve::Variant { variant: Some("default".into()) };
            let config = FlagConfig {
                enabled: true,
                off_variant: Some("default".into()),
                rules: vec![],
                fallthrough: served,
                custom: None,
            };
            let configs = ["development", "staging", "production"]
                .map(|environment| (environment.to_owned(), config.clone()));
            create_flag(&mut tx, SYSTEM, OWN_PROJECT, flag, configs.into(), Approval::Given)
                .await?;
        }
    }
    if let Some(password) = &config.bootstrap_password {
        // Only without any local user, so that a changed password stays.
        let locals: i64 = db::query_scalar("select count(*) from users where provider = 'local'")
            .fetch_one(&mut tx)
            .await?;
        if locals == 0 {
            let id = Uuid::new_v4();
            db::query(
                "insert into users (id, provider, external_id, username, display_name,
                     password_hash)
                 values ($1, 'local', 'admin', 'admin', 'Administrator', $2)",
            )
            .bind(id)
            .bind(hash_password(password)?)
            .execute(&mut tx)
            .await?;
            db::query("insert into organization_roles (user_id, role) values ($1, 'admin')")
                .bind(id)
                .execute(&mut tx)
                .await?;
        }
    }
    if let Some(group) = &config.admin_group {
        db::query(
            "insert into organization_roles (group_name, role) values ($1, 'admin')
             on conflict do nothing",
        )
        .bind(group.to_lowercase())
        .execute(&mut tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

fn own_flags() -> Vec<NewFlag> {
    let flag = |key: &str, flag_type, kind, description: &str, variants: Vec<(&str, _)>| NewFlag {
        key: key.into(),
        flag_type,
        kind,
        description: description.into(),
        owner: "platform".into(),
        tags: vec!["self".into()],
        metadata: BTreeMap::new(),
        variants: variants.into_iter().map(|(k, v)| (k.to_owned(), v)).collect::<BTreeMap<_, _>>(),
        client_visible: true,
    };
    let on_off = || vec![("default", json!(true)), ("off", json!(false))];
    vec![
        flag(
            "experiments",
            FlagType::Boolean,
            FlagKind::Release,
            "Experiments in the GUI and API",
            on_off(),
        ),
        flag(
            "custom-targeting",
            FlagType::Boolean,
            FlagKind::Permission,
            "JsonLogic editor in the GUI",
            on_off(),
        ),
        flag(
            "announcement",
            FlagType::String,
            FlagKind::Ops,
            "Banner at the top of the GUI, for example for maintenance",
            vec![("default", json!(""))],
        ),
    ]
}

/// Deletes the events of projects and experiments that are gone, a few at a time.
/// A new project can have the key of an old one, and keeps its own events.
pub async fn erase(db: &Db) -> Result<()> {
    const QUERIES: [&str; 2] = [
        "delete from metric_events where ctid = any(array(
             select m.ctid from metric_events m where m.project in (select project from erasures)
               and (m.stored_at <= (select max(at) from erasures e where e.project = m.project)
                    or not exists (select 1 from projects where key = m.project))
             limit 10000))",
        "delete from exposures where ctid = any(array(
             select x.ctid from exposures x
             where x.experiment in (select experiment from erasures) limit 10000))",
    ];
    for query in QUERIES {
        while db::query(query).execute(db).await? > 0 {}
    }
    // Kept for a while, for what a replica of the previous version still adds.
    db::query("delete from erasures where at < now() - interval '1 day'").execute(db).await?;
    Ok(())
}

pub fn erase_soon(db: &Db) {
    let db = db.clone();
    tokio::spawn(async move {
        if let Err(error) = erase(&db).await {
            warn!(%error, "events are deleted later");
        }
    });
}

/// Removes data that is no longer needed. Safe to run on every replica.
pub async fn housekeeping(db: Db) {
    const TASKS: [&str; 11] = [
        "delete from sessions where expires_at < now()",
        "delete from oidc_flows where expires_at < now()",
        "delete from login_failures where at < now() - interval '1 day'",
        "delete from event_batches where at < now() - interval '2 days'",
        "delete from edges where seen_at < now() - interval '1 day'",
        "delete from usage where day < current_date - 400",
        "delete from invitations where expires_at < now()",
        "delete from stored_events where day < current_date",
        // The operator's own experiments may run longer.
        "delete from metric_events m using projects p
         where p.key = m.project and p.organization <> 'default'
           and m.at < now() - interval '90 days'",
        "delete from exposures x using experiments e, projects p
         where e.id = x.experiment and p.key = e.project and p.organization <> 'default'
           and x.first_at < now() - interval '90 days'",
        // People that left the service. A new sign-in creates the account again.
        "delete from users u where provider = 'github' and not disabled
           and coalesce(last_login_at, created_at) < now() - interval '30 days'
           and not exists (select 1 from organization_roles where user_id = u.id)",
    ];
    // The second run comes soon, after an upgrade has stopped the old replicas.
    let mut pause = Duration::from_secs(300);
    loop {
        for task in TASKS {
            if let Err(error) = db::query(task).execute(&db).await {
                warn!(%error, "housekeeping failed");
            }
        }
        erase_soon(&db);
        republish_projects(&db).await;
        tokio::time::sleep(pause).await;
        pause = Duration::from_secs(3600);
    }
}

/// During an upgrade a replica of the previous version may publish a project
/// without what it does not know yet. Does nothing for unchanged projects.
pub async fn republish_projects(db: &Db) {
    let projects = db::query_scalar("select key from projects order by key").fetch_all(db).await;
    let mut projects: Vec<String> = projects.unwrap_or_else(|error| {
        warn!(%error, "projects could not be checked");
        vec![]
    });
    // What fails for a moment is repeated soon, and the rest after an hour.
    for pause in [0, 5, 30, 120] {
        if projects.is_empty() {
            return;
        }
        tokio::time::sleep(Duration::from_secs(pause)).await;
        projects = publish_each(db, projects).await;
    }
}

/// Returns the projects that failed.
async fn publish_each(db: &Db, projects: Vec<String>) -> Vec<String> {
    let mut failed = vec![];
    for project in projects {
        let result: Result<()> = async {
            let mut tx = db.begin().await?;
            lock_project(&mut tx, &project).await?;
            republish(&mut tx, &project).await?;
            Ok(tx.commit().await?)
        }
        .await;
        match result {
            // Deleted since the list was read.
            Ok(()) | Err(Error::NotFound(_)) => {}
            Err(error) => {
                warn!(%error, project, "project could not be published again");
                failed.push(project);
            }
        }
    }
    failed
}
