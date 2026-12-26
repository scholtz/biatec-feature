//! Users, who are accounts for OpenID Connect.
//!
//! `externalId` is what the account is known by at sign-in. Nobody is ever recognised by a user
//! name or an email address, which people may be able to change.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Response;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    Answer, Caller, Failure, Message, Page, Parameters, Result, begin, created, found, id_of,
    key_of, listing, location, log,
};
use crate::App;
use crate::auth::LONGEST_NAME;
use crate::config::{IdClaim, ScimConfig};
use crate::db::{
    KnownIdentity, Provisioned, ProvisionedUser, Transaction, UserKey, UserToProvision,
};
use crate::scim::filter::Filter;
use crate::scim::schema::{Document, USER};
use crate::scim::{Kind, Problem, patch};

/// Accounts that a filter reads at a time.
const SCANNED: i64 = 500;
/// Attributes of one user.
const LARGEST_USER: usize = 64 * 1024;

fn missing() -> Failure {
    Failure::new(StatusCode::NOT_FOUND, "there is no user with this id")
}

/// What the caller can set, with the state of the account.
fn settable(claim: &IdClaim, user: &ProvisionedUser) -> Document {
    let mut document = user.attributes.as_object().cloned().unwrap_or_default();
    // It can have changed at a sign-in, after the operator chose another claim. One from the
    // former claim is left out, so that the provider sends the new one.
    if document.remove("externalId").is_some()
        && let Some(id) = claim.value(&user.external_id)
    {
        document.insert("externalId".into(), id.into());
    }
    document.insert("active".into(), (!user.disabled).into());
    document
}

fn resource(scim: &ScimConfig, user: &ProvisionedUser) -> Document {
    let mut document = settable(&scim.id_claim, user);
    document.insert("schemas".into(), json!([USER.id]));
    document.insert("id".into(), json!(user.id));
    let meta = json!({
        "resourceType": USER.name,
        "created": user.created_at,
        "lastModified": user.updated_at,
        "location": location(&scim.url, &USER, user.id),
    });
    document.insert("meta".into(), meta);
    document
}

fn answer(
    status: StatusCode,
    caller: &Caller,
    parameters: &Parameters,
    user: &ProvisionedUser,
) -> Answer {
    let selected = parameters.selection(&USER).apply(&USER, resource(&caller.scim, user));
    Answer(status, selected.into())
}

async fn search(
    db: &(impl Provisioned + ?Sized),
    scim: &ScimConfig,
    filter: &Filter,
    page: &mut Page<ProvisionedUser>,
) -> Result<()> {
    let matches = |user: &ProvisionedUser| filter.matches(&resource(scim, user).into());
    let name = filter.equal_to("userName").map(key_of);
    let external_id = filter.equal_to("externalId").map(|id| scim.id_claim.key(id));
    let key = match (filter.equal_to("id"), &name, &external_id) {
        (Some(id), ..) => match id.parse() {
            Ok(id) => Some(UserKey::Id(id)),
            Err(_) => return Ok(()),
        },
        (_, Some(name), _) => Some(UserKey::Name(name)),
        (.., Some(id)) => Some(UserKey::ExternalId(id)),
        _ => None,
    };
    if let Some(key) = key {
        if let Some(user) = db.find_provisioned_user(key).await? {
            page.add(matches(&user), user);
        }
        return Ok(());
    }
    // Not by their number: it changes when somebody deletes one meanwhile.
    let mut next = Some(Uuid::nil());
    while let Some(last) = next {
        let users = db.provisioned_users_after(last, SCANNED).await?;
        next = users.last().filter(|_| users.len() == SCANNED as usize).map(|user| user.id);
        for user in users {
            page.add(matches(&user), user);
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
            let filter = Filter::parse(&USER, filter)?;
            search(&*app.db, &caller.scim, &filter, &mut page).await?;
        }
        None => {
            page.total = app.db.count_provisioned_users().await?;
            if page.count > 0 {
                page.items = app.db.provisioned_users(page.skip, page.count).await?;
            }
        }
    }
    let selection = parameters.selection(&USER);
    let show = |user| selection.apply(&USER, resource(&caller.scim, user)).into();
    Ok(listing(page.items.iter().map(show).collect(), page.total, page.skip + 1))
}

pub async fn read(
    State(app): State<App>,
    caller: Caller,
    Path(id): Path<String>,
    parameters: Parameters,
) -> Result<Answer> {
    let found = app.db.find_provisioned_user(UserKey::Id(id_of(&id, missing)?)).await?;
    let user = found.ok_or_else(missing)?;
    Ok(answer(StatusCode::OK, &caller, &parameters, &user))
}

/// What an identity provider wants an account to be.
struct Wanted {
    name: String,
    key: String,
    display_name: String,
    /// What the account is known by.
    external_id: Option<String>,
    active: Option<bool>,
    attributes: Value,
}

impl Wanted {
    fn new(claim: &IdClaim, mut document: Document) -> Result<Self, Problem> {
        let active = document.remove("active").and_then(|active| active.as_bool());
        let text = |value: Option<&Value>| {
            let text = value.and_then(Value::as_str).map(str::trim);
            text.filter(|text| !text.is_empty()).map(str::to_owned)
        };
        let external_id = document.get("externalId").and_then(Value::as_str).map(str::to_owned);
        let external_id = external_id.filter(|id| !id.trim().is_empty());
        if external_id.is_none() {
            document.remove("externalId");
        }
        let name = text(document.get("userName")).unwrap_or_default();
        // Without the spaces around it, as others are compared with it.
        document.insert("userName".into(), name.as_str().into());
        for (attribute, value) in [("userName", Some(&name)), ("externalId", external_id.as_ref())]
        {
            if value.is_some_and(|value| value.chars().count() > LONGEST_NAME) {
                let detail = format!("'{attribute}' is longer than {LONGEST_NAME} characters");
                return Err(Problem::new(Kind::InvalidValue, detail));
            }
        }
        let parts = document.get("name");
        let part = |part: &str| text(parts.and_then(|name| name.get(part)));
        let whole = || {
            let parts: Vec<_> =
                [part("givenName"), part("familyName")].into_iter().flatten().collect();
            (!parts.is_empty()).then(|| parts.join(" "))
        };
        let display_name = text(document.get("displayName"))
            .or_else(|| part("formatted"))
            .or_else(whole)
            .unwrap_or_else(|| name.clone());
        let external_id = external_id.map(|id| claim.key(&id));
        let attributes = Value::from(document);
        if attributes.to_string().len() > LARGEST_USER {
            let detail = format!("a user can have {LARGEST_USER} bytes");
            return Err(Problem::new(Kind::InvalidValue, detail));
        }
        Ok(Self { key: key_of(&name), name, display_name, external_id, active, attributes })
    }

    fn account<'a>(
        &'a self,
        (id, person): (Uuid, Uuid),
        external_id: &'a str,
        disabled: bool,
    ) -> UserToProvision<'a> {
        UserToProvision {
            id,
            person,
            external_id,
            user_name: &self.name,
            key: &self.key,
            display_name: &self.display_name,
            disabled,
            attributes: &self.attributes,
        }
    }
}

/// An id at sign-in that no provider has.
fn nobody(person: Uuid) -> String {
    format!("scim:{person}")
}

/// The account that signs in with this id, if there is one. It is an error when it is
/// provisioned as somebody else.
async fn unmanaged(tx: &mut dyn Transaction, external_id: &str) -> Result<Option<KnownIdentity>> {
    match tx.identity(external_id).await? {
        // It can be one that does not show the id, after the provider has removed it.
        Some(KnownIdentity { provisioned: Some(id), .. }) => {
            let detail = format!("the user {id} is known by this externalId");
            Err(Problem::new(Kind::Uniqueness, detail).into())
        }
        account => Ok(account),
    }
}

/// Whether to do it once more: somebody can sign in for the first time between two statements,
/// and then this finds their account.
fn is_taken<T>(result: &Result<T>) -> bool {
    matches!(result, Err(Failure { kind: Some(Kind::Uniqueness), .. }))
}

pub async fn create(
    State(app): State<App>,
    caller: Caller,
    parameters: Parameters,
    Message(message): Message,
) -> Result<Response> {
    let wanted = Wanted::new(&caller.scim.id_claim, USER.read(&message)?)?;
    let mut added = add(&app, &caller, &wanted).await;
    if is_taken(&added) {
        added = add(&app, &caller, &wanted).await;
    }
    let user = added?;
    let Answer(_, body) = answer(StatusCode::CREATED, &caller, &parameters, &user);
    Ok(created(body, &location(&caller.scim.url, &USER, user.id)))
}

async fn add(app: &App, caller: &Caller, wanted: &Wanted) -> Result<ProvisionedUser> {
    let mut tx = begin(app, caller).await?;
    // Somebody who has signed in before, or was provisioned before.
    let known = match &wanted.external_id {
        Some(id) => unmanaged(&mut *tx, id).await?,
        None => None,
    };
    let (id, person) = (Uuid::new_v4(), known.map_or_else(Uuid::new_v4, |known| known.person));
    // An administrator can have disabled the account. Only a clear word enables it again.
    let disabled = match wanted.active {
        Some(active) => !active,
        None => known.is_some_and(|known| known.disabled),
    };
    let nobody = nobody(person);
    let external_id = wanted.external_id.as_deref().unwrap_or(&nobody);
    let account = wanted.account((id, person), external_id, disabled);
    if known.is_none() {
        tx.insert_identity(&account).await?;
    }
    tx.insert_provisioned(&account).await?;
    if known.is_some() {
        tx.update_provisioned(&account).await?;
        if disabled {
            tx.end_sessions_of(person).await?;
        }
    }
    let action = if known.is_some() { "user.update" } else { "user.create" };
    let after = json!({ "provisioned": true, "disabled": disabled });
    log(&mut *tx, caller, action, &wanted.name, (None, after)).await?;
    let user = tx.provisioned_user(id).await?;
    tx.commit().await?;
    Ok(user)
}

/// Changes what `new` returns for the attributes that there are.
async fn update(
    app: &App,
    caller: &Caller,
    id: Uuid,
    new: impl Fn(&Document) -> Result<Document, Problem> + Send + Sync,
) -> Result<ProvisionedUser> {
    let changed = update_once(app, caller, id, &new).await;
    if is_taken(&changed) { update_once(app, caller, id, &new).await } else { changed }
}

async fn update_once(
    app: &App,
    caller: &Caller,
    id: Uuid,
    new: &(impl Fn(&Document) -> Result<Document, Problem> + Send + Sync),
) -> Result<ProvisionedUser> {
    let mut tx = begin(app, caller).await?;
    let before = found(tx.provisioned_user(id).await, missing)?;
    let claim = &caller.scim.id_claim;
    let known = settable(claim, &before);
    let mut wanted = Wanted::new(claim, new(&known)?)?;
    // The provider did not see the one from the former claim, and has not removed it.
    if let Some(id) = before.attributes.get("externalId")
        && !known.contains_key("externalId")
        && wanted.external_id.is_none()
    {
        wanted.attributes["externalId"] = id.clone();
    }
    let mut disabled = wanted.active.map_or(before.disabled, |active| !active);
    // It stays what the account is known by when the attribute is left out. Otherwise the
    // person would get a new account at the next sign-in, also when this one is disabled.
    let external_id = wanted.external_id.as_deref().unwrap_or(&before.external_id);
    let same = external_id == before.external_id
        && disabled == before.disabled
        && wanted.attributes == before.attributes;
    // Providers send everything again from time to time.
    if same {
        return Ok(before);
    }
    let renamed = external_id != before.external_id;
    let existing = match renamed {
        true => unmanaged(&mut *tx, external_id).await?,
        false => None,
    };
    // The person has signed in with the right id before the provider knew it, and works with
    // that account.
    let person = existing.map_or(before.person, |existing| existing.person);
    if existing.is_some_and(|existing| existing.disabled) {
        // An administrator has disabled it. That the former account was active says nothing
        // about this one, only what the request itself contains.
        let mut unknown = known.clone();
        unknown.remove("active");
        disabled |= !new(&unknown)?.contains_key("active");
    }
    if existing.is_some() {
        tx.retire_identity(before.person, &nobody(before.person), person).await?;
        let name = tx.person(before.person).await?.username;
        let after = json!({ "account": before.person, "disabled": true, "replacedBy": person });
        log(&mut *tx, caller, "user.update", &name, (None, after)).await?;
    }
    tx.update_provisioned(&wanted.account((id, person), external_id, disabled)).await?;
    if person != before.person {
        tx.apply_groups(&[id]).await?;
    }
    // After the changes, which keep out new ones. Whoever was signed in may not be the person
    // that the account belongs to now.
    if disabled || renamed {
        tx.end_sessions_of(before.person).await?;
    }
    if disabled && person != before.person {
        tx.end_sessions_of(person).await?;
    }
    let names = USER.attributes.iter().map(|a| a.name).chain(["externalId"]);
    let changed = names.filter(|name| wanted.attributes.get(name) != before.attributes.get(name));
    let after = json!({ "disabled": disabled, "changed": changed.collect::<Vec<_>>() });
    log(&mut *tx, caller, "user.update", &wanted.name, (None, after)).await?;
    let user = tx.provisioned_user(id).await?;
    tx.commit().await?;
    Ok(user)
}

pub async fn replace(
    State(app): State<App>,
    caller: Caller,
    Path(id): Path<String>,
    parameters: Parameters,
    Message(message): Message,
) -> Result<Answer> {
    let id = id_of(&id, missing)?;
    let new = USER.read(&message)?;
    let user = update(&app, &caller, id, |_| Ok(new.clone())).await?;
    Ok(answer(StatusCode::OK, &caller, &parameters, &user))
}

pub async fn change(
    State(app): State<App>,
    caller: Caller,
    Path(id): Path<String>,
    parameters: Parameters,
    Message(message): Message,
) -> Result<Answer> {
    let id = id_of(&id, missing)?;
    let apply = |before: &Document| {
        let after = patch::apply(&USER, before, &message)?.document;
        // Neither state would be a safe guess.
        if before.contains_key("active") && !after.contains_key("active") {
            let detail = "'active' has to be true or false";
            return Err(Problem::new(Kind::Mutability, detail));
        }
        Ok(after)
    };
    let user = update(&app, &caller, id, apply).await?;
    Ok(answer(StatusCode::OK, &caller, &parameters, &user))
}

/// The account stays for the audit log, and nobody can sign in with it.
pub async fn remove(
    State(app): State<App>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    let id = id_of(&id, missing)?;
    let mut tx = begin(&app, &caller).await?;
    let person = found(tx.provisioned_user(id).await, missing)?.person;
    tx.update_user(person, Some(true), None).await?;
    tx.end_sessions_of(person).await?;
    tx.delete_provisioned(id).await?;
    let name = tx.person(person).await?.username;
    let after = json!({ "provisioned": false, "disabled": true });
    log(&mut *tx, &caller, "user.update", &name, (None, after)).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
