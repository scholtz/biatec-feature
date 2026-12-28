//! What the organization has used, for its administrators: the limits and the last days.

use axum::Json;
use axum::extract::State;
use serde::Serialize;

use crate::App;
use crate::auth::{OPERATOR, Permission, Principal};
use crate::db::DayCount;
use crate::error::Result;
use crate::limits::{Limit, MAIL_QUOTA};

/// Days that the daily numbers cover.
const DAYS: i64 = 30;

#[derive(Serialize)]
struct Item {
    name: &'static str,
    used: i64,
    max: i64,
}

#[derive(Serialize)]
struct Project {
    key: String,
    name: String,
    flags: Item,
}

#[derive(Serialize)]
pub struct Usage {
    /// The organization of the operator has no limits.
    unlimited: bool,
    limits: Vec<Item>,
    projects: Vec<Project>,
    /// API requests that the edges have answered, by day.
    requests: Vec<DayCount>,
    /// Evaluations that the edges have reported, by day.
    evaluations: Vec<DayCount>,
    /// Entries in the audit log, which are the changes, by day.
    changes: Vec<DayCount>,
    /// Messages sent by e-mail, by day.
    mails: Vec<DayCount>,
}

pub async fn usage(State(app): State<App>, principal: Principal) -> Result<Json<Usage>> {
    principal.require_permission(Permission::AuditRead, None, None)?;
    let organization = &principal.organization;
    let mut tx = app.db.begin().await?;
    let mut limits = Vec::new();
    for (name, limit) in [
        ("projects", Limit::Projects),
        ("members", Limit::Members),
        ("tokens", Limit::Tokens),
        ("invitations", Limit::Invitations),
        ("webhooks", Limit::Webhooks),
    ] {
        limits.push(Item { name, used: tx.count(limit, organization).await?, max: limit.max() });
    }
    drop(tx);
    let projects = app.db.projects(organization).await?;
    let flags = |used| Item { name: "flags", used, max: Limit::Flags.max() };
    let projects = projects
        .into_iter()
        .filter(|p| principal.require_view(&p.project.key).is_ok())
        .map(|p| Project { key: p.project.key, name: p.project.name, flags: flags(p.flags) })
        .collect();
    // Messages have their own series: a change is what is not one.
    let mails = app.db.entries(organization, DAYS, Some(MAIL_QUOTA)).await?;
    let mut changes = app.db.entries(organization, DAYS, None).await?;
    for day in &mut changes {
        day.count -= mails.iter().find(|m| m.day == day.day).map_or(0, |m| m.count);
    }
    changes.retain(|day| day.count > 0);
    Ok(Json(Usage {
        unlimited: organization == OPERATOR,
        limits,
        projects,
        requests: app.db.requests(organization, DAYS).await?,
        evaluations: app.db.evaluations(organization, DAYS).await?,
        changes,
        mails,
    }))
}
