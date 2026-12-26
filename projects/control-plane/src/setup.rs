//! First start and housekeeping.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tracing::{info, warn};
use uuid::Uuid;

use crate::auth::{OPERATOR, hash_password};
use crate::change::{Approval, create_flag, lock_project, republish};
use crate::config::Config;
use crate::db::{
    Database, Housekeeping, NewEnvironment, NewProject, NewRole, NewUser, Outdated, Task,
};
use crate::error::{Error, Result};
use crate::model::{FlagConfig, FlagKind, FlagType, NewFlag, Serve};

/// Project with the flags that control Biatec Feature itself.
pub const OWN_PROJECT: &str = "biatec-feature";
const SYSTEM: &str = "system";
/// Of a new installation, by key, with their names and whether they are protected.
const ENVIRONMENTS: [(&str, &str, bool); 3] = [
    ("development", "Development", false),
    ("staging", "Staging", false),
    ("production", "Production", true),
];
/// Events that one statement deletes, so that none of them takes long.
const ERASED_AT_ONCE: i64 = 10_000;

pub async fn prepare(db: &dyn Database, config: &Config) -> Result<()> {
    let mut tx = db.begin().await?;
    tx.lock_task(Task::Setup).await?;
    if tx.environment_keys().await?.is_empty() {
        info!("first start, creating environments and own flags");
        for (position, (key, name, protected)) in ENVIRONMENTS.into_iter().enumerate() {
            let position = position as i32 + 1;
            tx.insert_environment(&NewEnvironment { key, name, protected, position }).await?;
        }
        let project = NewProject {
            key: OWN_PROJECT,
            name: "Biatec Feature",
            description: "Flags that control this installation",
            organization: OPERATOR,
        };
        tx.insert_project(&project).await?;
        for flag in own_flags() {
            let served = Serve::Variant { variant: Some("default".into()) };
            let config = FlagConfig {
                enabled: true,
                off_variant: Some("default".into()),
                rules: vec![],
                fallthrough: served,
                custom: None,
            };
            let configs = ENVIRONMENTS.map(|(key, ..)| (key.to_owned(), config.clone()));
            create_flag(&mut *tx, SYSTEM, OWN_PROJECT, flag, configs.into(), Approval::Given)
                .await?;
        }
    }
    if let Some(password) = &config.bootstrap_password {
        // Only without any local user, so that a changed password stays.
        if tx.count_local_users().await? == 0 {
            let id = Uuid::new_v4();
            let user = NewUser {
                id,
                username: "admin",
                display_name: "Administrator",
                password_hash: &hash_password(password)?,
            };
            tx.insert_user(&user).await?;
            tx.insert_role(&administrator(Some(id), None)).await?;
        }
    }
    if let Some(group) = &config.admin_group {
        tx.ensure_role(&administrator(None, Some(&group.to_lowercase()))).await?;
    }
    if let Some(scim) = &config.auth.scim {
        // After the operator chose another claim. At the next sign-in, people get the account
        // that the identity provider manages. It could not end the sessions of another one.
        for person in tx.signed_in_without(&scim.id_claim.key("")).await? {
            tx.end_sessions_of(person).await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

fn administrator(user_id: Option<Uuid>, group_name: Option<&str>) -> NewRole<'_> {
    NewRole {
        organization: OPERATOR,
        user_id,
        group_name,
        role: "admin",
        project: None,
        environment: None,
    }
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
pub async fn erase(db: &dyn Housekeeping) -> Result<()> {
    while db.erase_metrics(ERASED_AT_ONCE).await? > 0 {}
    while db.erase_exposures(ERASED_AT_ONCE).await? > 0 {}
    db.remove(Outdated::Erasures).await?;
    Ok(())
}

pub fn erase_soon(db: &Arc<dyn Database>) {
    let db = db.clone();
    tokio::spawn(async move {
        if let Err(error) = erase(&*db).await {
            warn!(%error, "events are deleted later");
        }
    });
}

/// Removes everything that is outdated. One failure does not keep the rest.
pub async fn clean(db: &dyn Housekeeping) {
    // `erase` still needs these, and removes them after that.
    for outdated in Outdated::ALL.into_iter().filter(|o| *o != Outdated::Erasures) {
        if let Err(error) = db.remove(outdated).await {
            warn!(%error, ?outdated, "housekeeping failed");
        }
    }
}

/// Safe to run on every replica. Never returns.
pub async fn housekeeping(db: Arc<dyn Database>) {
    // The second run comes soon, after an upgrade has stopped the old replicas.
    let mut pause = Duration::from_secs(300);
    loop {
        clean(&*db).await;
        erase_soon(&db);
        republish_projects(&*db).await;
        tokio::time::sleep(pause).await;
        pause = Duration::from_secs(3600);
    }
}

/// During an upgrade a replica of the previous version may publish a project
/// without what it does not know yet. Does nothing for unchanged projects.
pub async fn republish_projects(db: &dyn Database) {
    let mut projects = db.project_keys().await.unwrap_or_else(|error| {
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
async fn publish_each(db: &dyn Database, projects: Vec<String>) -> Vec<String> {
    let mut failed = vec![];
    for project in projects {
        let result: Result<()> = async {
            let mut tx = db.begin().await?;
            lock_project(&mut *tx, &project).await?;
            republish(&mut *tx, &project).await?;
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

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use async_trait::async_trait;

    use super::*;
    use crate::db;

    /// Some rows that belong to nobody, and what was done.
    struct Rows {
        metrics: Mutex<i64>,
        exposures: Mutex<i64>,
        done: Mutex<Vec<Outdated>>,
    }

    impl Rows {
        fn new(metrics: i64, exposures: i64) -> Self {
            let done = Mutex::default();
            Self { metrics: Mutex::new(metrics), exposures: Mutex::new(exposures), done }
        }

        fn take(rows: &Mutex<i64>, limit: i64) -> u64 {
            let mut left = rows.lock().unwrap();
            let taken = limit.min(*left);
            *left -= taken;
            taken as u64
        }
    }

    #[async_trait]
    impl Housekeeping for Rows {
        async fn remove(&self, outdated: Outdated) -> db::Result<u64> {
            self.done.lock().unwrap().push(outdated);
            match outdated {
                Outdated::Usage => Err(db::Error::Unavailable("busy".into())),
                _ => Ok(1),
            }
        }

        async fn erase_metrics(&self, limit: i64) -> db::Result<u64> {
            Ok(Self::take(&self.metrics, limit))
        }

        async fn erase_exposures(&self, limit: i64) -> db::Result<u64> {
            Ok(Self::take(&self.exposures, limit))
        }

        async fn project_keys(&self) -> db::Result<Vec<String>> {
            unreachable!()
        }
    }

    #[tokio::test]
    async fn one_failure_does_not_stop_housekeeping() {
        let rows = Rows::new(0, 0);
        clean(&rows).await;
        let done = rows.done.into_inner().unwrap();
        assert_eq!(done.len(), Outdated::ALL.len() - 1);
        assert!(!done.contains(&Outdated::Erasures), "`erase` still needs them");
    }

    #[tokio::test]
    async fn all_events_are_erased_before_the_notes_about_them() {
        let rows = Rows::new(ERASED_AT_ONCE * 2 + 1, 3);
        erase(&rows).await.unwrap();
        assert_eq!((*rows.metrics.lock().unwrap(), *rows.exposures.lock().unwrap()), (0, 0));
        assert_eq!(*rows.done.lock().unwrap(), [Outdated::Erasures]);
    }
}
