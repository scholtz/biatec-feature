//! Groups, which give roles to the users in them.

use std::collections::BTreeSet;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    Answer, Caller, Failure, Message, Page, Parameters, Result, begin, created, found, id_of,
    key_of, listing, location, log,
};
use crate::App;
use crate::auth::LONGEST_NAME;
use crate::db::{
    GroupKey, GroupToProvision, ProvisionedGroup, ProvisionedGroups, ProvisionedMember, Transaction,
};
use crate::scim::filter::Filter;
use crate::scim::patch::{self, Members};
use crate::scim::schema::{Document, GROUP, USER};
use crate::scim::{Kind, Problem};

/// Groups that a filter reads at a time.
const SCANNED: i64 = 500;
/// Members of all groups in one answer. A page ends earlier when there are more.
const MOST_MEMBERS: i64 = 50_000;
/// With more, the answer to a change is only that it is done.
const MEMBERS_AFTER_CHANGE: i64 = 1000;
/// Names of members in the audit log.
const NAMED: usize = 100;

fn missing() -> Failure {
    Failure::new(StatusCode::NOT_FOUND, "there is no group with this id")
}

/// What the caller can set, without the members.
fn settable(group: &ProvisionedGroup) -> Document {
    let mut document = Document::new();
    document.insert("displayName".into(), group.display_name.as_str().into());
    if let Some(id) = &group.external_id {
        document.insert("externalId".into(), id.as_str().into());
    }
    document
}

fn resource(base: &str, group: &ProvisionedGroup) -> Document {
    let mut document = settable(group);
    document.insert("schemas".into(), json!([GROUP.id]));
    document.insert("id".into(), json!(group.id));
    let meta = json!({
        "resourceType": GROUP.name,
        "created": group.created_at,
        "lastModified": group.updated_at,
        "location": location(base, &GROUP, group.id),
    });
    document.insert("meta".into(), meta);
    document
}

/// Whether the caller wants to see the members. Reading them can take long.
fn shows_members(parameters: &Parameters) -> bool {
    let members = Document::from_iter([("members".to_owned(), json!([{ "value": "x" }]))]);
    !parameters.selection(&GROUP).apply(&GROUP, members).is_empty()
}

async fn show(
    app: &App,
    caller: &Caller,
    parameters: &Parameters,
    group: &ProvisionedGroup,
) -> Result<Value> {
    let mut document = resource(&caller.scim.url, group);
    if group.members > 0 && shows_members(parameters) {
        let members = app.db.provisioned_members(group.id).await?.into_iter();
        let member = |member: ProvisionedMember| {
            let address = location(&caller.scim.url, &USER, member.id);
            json!({ "value": member.id, "$ref": address, "display": member.name, "type": "User" })
        };
        document.insert("members".into(), members.map(member).collect());
    }
    Ok(parameters.selection(&GROUP).apply(&GROUP, document).into())
}

async fn search(
    db: &(impl ProvisionedGroups + ?Sized),
    base: &str,
    filter: &Filter,
    page: &mut Page<ProvisionedGroup>,
) -> Result<()> {
    if let Some(member) = filter.contains("members")? {
        // The database finds the groups of this member, so all of them contain it.
        let groups = match member.parse() {
            Ok(member) => db.provisioned_groups_of(member).await?,
            Err(_) => vec![],
        };
        for group in groups {
            let mut document = resource(base, &group);
            document.insert("members".into(), json!([{ "value": member }]));
            page.add(filter.matches(&document.into()), group);
        }
        return Ok(());
    }
    let matches = |group: &ProvisionedGroup| filter.matches(&resource(base, group).into());
    let name = filter.equal_to("displayName").map(key_of);
    let key = match (filter.equal_to("id"), &name, filter.equal_to("externalId")) {
        (Some(id), ..) => match id.parse() {
            Ok(id) => Some(GroupKey::Id(id)),
            Err(_) => return Ok(()),
        },
        (_, Some(name), _) => Some(GroupKey::Name(name)),
        (.., Some(id)) => Some(GroupKey::ExternalId(id)),
        _ => None,
    };
    if let Some(key) = key {
        if let Some(group) = db.find_provisioned_group(key).await? {
            page.add(matches(&group), group);
        }
        return Ok(());
    }
    let mut next = Some(Uuid::nil());
    while let Some(last) = next {
        let groups = db.provisioned_groups_after(last, SCANNED).await?;
        next = groups.last().filter(|_| groups.len() == SCANNED as usize).map(|group| group.id);
        for group in groups {
            page.add(matches(&group), group);
        }
    }
    Ok(())
}

pub async fn list(
    State(app): State<App>,
    caller: Caller,
    parameters: Parameters,
) -> Result<Answer> {
    let mut page = Page::new(&parameters);
    match parameters.filter() {
        Some(filter) => {
            let filter = Filter::parse(&GROUP, filter)?;
            search(&*app.db, &caller.scim.url, &filter, &mut page).await?;
        }
        None => {
            page.total = app.db.count_provisioned_groups().await?;
            if page.count > 0 {
                page.items = app.db.provisioned_groups(page.skip, page.count).await?;
            }
        }
    }
    let (mut shown, mut members) = (vec![], 0);
    for group in &page.items {
        members += if shows_members(&parameters) { group.members } else { 0 };
        if !shown.is_empty() && members > MOST_MEMBERS {
            break;
        }
        shown.push(show(&app, &caller, &parameters, group).await?);
    }
    Ok(listing(shown, page.total, page.skip + 1))
}

pub async fn read(
    State(app): State<App>,
    caller: Caller,
    Path(id): Path<String>,
    parameters: Parameters,
) -> Result<Answer> {
    let id = id_of(&id, missing)?;
    let group = app.db.find_provisioned_group(GroupKey::Id(id)).await?.ok_or_else(missing)?;
    Ok(Answer(StatusCode::OK, show(&app, &caller, &parameters, &group).await?))
}

/// What an identity provider wants a group to be, without the members.
#[derive(PartialEq)]
struct Wanted {
    name: String,
    key: String,
    external_id: Option<String>,
    external_key: Option<String>,
}

impl Wanted {
    fn new(document: &Document) -> Result<Self, Problem> {
        let text = |name: &str| -> Result<Option<String>, Problem> {
            let text = document.get(name).and_then(Value::as_str).unwrap_or_default().trim();
            if text.chars().count() > LONGEST_NAME {
                let detail = format!("'{name}' is longer than {LONGEST_NAME} characters");
                return Err(Problem::new(Kind::InvalidValue, detail));
            }
            Ok((!text.is_empty()).then(|| text.to_owned()))
        };
        // The schema demands a name.
        let name = text("displayName")?.unwrap_or_default();
        let external_id = text("externalId")?;
        let external_key = external_id.as_deref().map(key_of);
        Ok(Self { key: key_of(&name), name, external_id, external_key })
    }

    fn group(&self, id: Uuid) -> GroupToProvision<'_> {
        GroupToProvision {
            id,
            display_name: &self.name,
            key: &self.key,
            external_id: self.external_id.as_deref(),
            external_key: self.external_key.as_deref(),
        }
    }
}

/// The group and all of its members, when the message says something about these.
fn whole(message: &Value) -> Result<(Document, Members), Problem> {
    let document = GROUP.read(message)?;
    let members = patch::members(&GROUP, message)?;
    Ok((document, members.map(Members::exactly).unwrap_or_default()))
}

pub async fn create(
    State(app): State<App>,
    caller: Caller,
    parameters: Parameters,
    Message(message): Message,
) -> Result<Response> {
    let (document, members) = whole(&message)?;
    let wanted = Wanted::new(&document)?;
    let id = Uuid::new_v4();
    let mut tx = begin(&app, &caller).await?;
    tx.insert_group(&wanted.group(id)).await?;
    let changed = change_members(&mut *tx, id, &members).await?;
    tx.apply_groups(&changed.added).await?;
    let after = json!({ "externalId": wanted.external_id, "members": changed.describe() });
    log(&mut *tx, &caller, "group.create", &wanted.name, (None, after)).await?;
    let group = tx.provisioned_group(id).await?;
    tx.commit().await?;
    let body = show(&app, &caller, &parameters, &group).await?;
    Ok(created(body, &location(&caller.scim.url, &GROUP, id)))
}

struct Changed {
    added: Vec<Uuid>,
    removed: Vec<Uuid>,
    /// Some of them.
    names: [Vec<String>; 2],
}

impl Changed {
    fn describe(&self) -> Value {
        let [added, removed] = &self.names;
        json!({
            "added": self.added.len(), "removed": self.removed.len(),
            "namesOfAdded": added, "namesOfRemoved": removed,
        })
    }
}

/// `apply_groups` has to follow for those who were added or removed.
async fn change_members(
    tx: &mut dyn Transaction,
    group: Uuid,
    members: &Members,
) -> Result<Changed> {
    let ids = |ids: &BTreeSet<String>| -> BTreeSet<Uuid> {
        ids.iter().filter_map(|id| id.parse().ok()).collect()
    };
    let add = ids(&members.add);
    let users = tx.known_users(&Vec::from_iter(add.iter().copied())).await?;
    let known: BTreeSet<_> = users.iter().map(|user| user.id).collect();
    // Also those that are no ids at all.
    let unknown = |id: &&String| id.parse().map_or(true, |id: Uuid| !known.contains(&id));
    let unknown: Vec<_> = members.add.iter().filter(unknown).take(10).cloned().collect();
    if !unknown.is_empty() {
        let detail = format!("these members are not users here: {}", unknown.join(", "));
        return Err(Problem::new(Kind::InvalidValue, detail).into());
    }
    let nothing = add.is_empty() && members.remove.is_empty() && !members.replace;
    let before: BTreeSet<Uuid> = match nothing {
        true => BTreeSet::new(),
        false => tx.members_of(group).await?.into_iter().collect(),
    };
    let added = Vec::from_iter(add.difference(&before).copied());
    let removed: Vec<Uuid> = match members.replace {
        true => before.difference(&add).copied().collect(),
        false => ids(&members.remove).intersection(&before).copied().collect(),
    };
    if !added.is_empty() {
        tx.add_members(group, &added).await?;
    }
    if !removed.is_empty() {
        tx.remove_members(group, &removed).await?;
    }
    let names = |users: &[Uuid]| users[..users.len().min(NAMED)].to_vec();
    let named = |users: Vec<ProvisionedMember>| users.into_iter().map(|user| user.name);
    let names = [
        named(tx.known_users(&names(&added)).await?).collect(),
        named(tx.known_users(&names(&removed)).await?).collect(),
    ];
    Ok(Changed { added, removed, names })
}

/// Changes the group to what `new` returns.
async fn update(
    app: &App,
    caller: &Caller,
    parameters: &Parameters,
    id: Uuid,
    new: impl FnOnce(&Document) -> Result<(Document, Members), Problem> + Send,
) -> Result<Response> {
    let mut tx = begin(app, caller).await?;
    let mut group = found(tx.provisioned_group(id).await, missing)?;
    let before = Wanted::new(&settable(&group))?;
    let (document, members) = new(&settable(&group))?;
    let wanted = Wanted::new(&document)?;
    let changed = change_members(&mut *tx, id, &members).await?;
    let same_members = changed.added.is_empty() && changed.removed.is_empty();
    // Providers send everything again from time to time.
    if wanted != before || !same_members {
        tx.update_group(&wanted.group(id)).await?;
        // Roles are given to both.
        let renamed = (&wanted.key, &wanted.external_key) != (&before.key, &before.external_key);
        let mut affected = changed.removed.clone();
        match renamed {
            true => affected.extend(tx.members_of(id).await?),
            false => affected.extend(&changed.added),
        }
        tx.apply_groups(&affected).await?;
        let before = json!({ "name": before.name, "externalId": before.external_id });
        let after = json!({
            "name": wanted.name, "externalId": wanted.external_id, "members": changed.describe(),
        });
        log(&mut *tx, caller, "group.update", &wanted.name, (Some(before), after)).await?;
        group = tx.provisioned_group(id).await?;
        tx.commit().await?;
    }
    if group.members > MEMBERS_AFTER_CHANGE
        && parameters.attributes.is_none()
        && shows_members(parameters)
    {
        // Entra ID adds the members of a large group in many requests.
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    let body = show(app, caller, parameters, &group).await?;
    Ok(Answer(StatusCode::OK, body).into_response())
}

/// Without `members`, they stay as they are. The standard allows both, and everybody would lose
/// the roles of the group.
pub async fn replace(
    State(app): State<App>,
    caller: Caller,
    Path(id): Path<String>,
    parameters: Parameters,
    Message(message): Message,
) -> Result<Response> {
    let id = id_of(&id, missing)?;
    let new = whole(&message)?;
    update(&app, &caller, &parameters, id, |_| Ok(new)).await
}

pub async fn change(
    State(app): State<App>,
    caller: Caller,
    Path(id): Path<String>,
    parameters: Parameters,
    Message(message): Message,
) -> Result<Response> {
    let id = id_of(&id, missing)?;
    let apply = |before: &Document| {
        let patched = patch::apply(&GROUP, before, &message)?;
        Ok((patched.document, patched.apart))
    };
    update(&app, &caller, &parameters, id, apply).await
}

/// Everybody in it loses the roles that were given to it. The roles stay for a new group with
/// the same name.
pub async fn remove(
    State(app): State<App>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    let id = id_of(&id, missing)?;
    let mut tx = begin(&app, &caller).await?;
    let group = found(tx.provisioned_group(id).await, missing)?;
    let members = tx.members_of(id).await?;
    tx.delete_group(id).await?;
    tx.apply_groups(&members).await?;
    let after = json!({ "externalId": group.external_id, "members": members.len() });
    log(&mut *tx, &caller, "group.delete", &group.display_name, (None, after)).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
