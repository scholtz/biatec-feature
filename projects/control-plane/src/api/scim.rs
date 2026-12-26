//! Where an identity provider creates, changes and disables the accounts of people who sign in
//! with OpenID Connect, over SCIM (RFC 7644).
//!
//! `externalId` is what the account is known by at sign-in. Nobody is ever recognised by a user
//! name or an email address, which people may be able to change.

use axum::extract::rejection::QueryRejection;
use axum::extract::{FromRequest, FromRequestParts, Path, Query, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::Body;
use crate::App;
use crate::auth::{LONGEST_NAME, Principal};
use crate::change::{AuditEntry, audit};
use crate::config::{IdClaim, ScimConfig};
use crate::db::{
    self, KnownIdentity, Provisioned, ProvisionedUser, Transaction, UserKey, UserToProvision,
};
use crate::error::Error;
use crate::limits;
use crate::scim::filter::Filter;
use crate::scim::schema::{Document, Schema, Selection, USER};
use crate::scim::{Kind, Problem, patch};

pub const PATH: &str = "/api/v1/scim/v2";
/// Resources in one answer.
const LARGEST_PAGE: i64 = 200;
const PAGE: i64 = 100;
/// Accounts that a filter reads at a time.
const SCANNED: i64 = 500;
/// Attributes of one user.
const LARGEST_USER: usize = 64 * 1024;

static SCHEMAS: [&Schema; 1] = [&USER];

/// An answer in the format of the standard.
struct Answer(StatusCode, Value);

impl IntoResponse for Answer {
    fn into_response(self) -> Response {
        let mut response = (self.0, Json(self.1)).into_response();
        let kind = HeaderValue::from_static("application/scim+json");
        response.headers_mut().insert(header::CONTENT_TYPE, kind);
        response
    }
}

#[derive(Debug)]
struct Failure {
    status: StatusCode,
    kind: Option<Kind>,
    detail: String,
}

impl Failure {
    fn new(status: StatusCode, detail: &str) -> Self {
        Self { status, kind: None, detail: detail.into() }
    }

    fn no_user() -> Self {
        Self::new(StatusCode::NOT_FOUND, "there is no user with this id")
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        let mut body = json!({
            "schemas": ["urn:ietf:params:scim:api:messages:2.0:Error"],
            "status": self.status.as_u16().to_string(),
            "detail": self.detail,
        });
        if let Some(kind) = self.kind {
            body["scimType"] = kind.name().into();
        }
        Answer(self.status, body).into_response()
    }
}

impl From<Problem> for Failure {
    fn from(problem: Problem) -> Self {
        let status = match problem.kind {
            Kind::Uniqueness => StatusCode::CONFLICT,
            _ => StatusCode::BAD_REQUEST,
        };
        Self { status, kind: Some(problem.kind), detail: problem.detail }
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        let detail = error.message().localized();
        // This also writes the details of internal errors into the log.
        match error.into_response().status() {
            StatusCode::UNPROCESSABLE_ENTITY => Problem::new(Kind::InvalidValue, detail).into(),
            status => Self::new(status, &detail),
        }
    }
}

impl From<db::Error> for Failure {
    fn from(error: db::Error) -> Self {
        match error {
            db::Error::Unique(_) => {
                Problem::new(Kind::Uniqueness, "another user has this userName or externalId")
                    .into()
            }
            error => Error::from(error).into(),
        }
    }
}

type Result<T, E = Failure> = std::result::Result<T, E>;

/// An administrator of the operator's organization, usually with an API token.
struct Caller {
    principal: Principal,
    scim: ScimConfig,
}

impl FromRequestParts<App> for Caller {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self> {
        let principal = Principal::from_request_parts(parts, app).await?;
        principal.require_operator()?;
        let missing = || {
            let detail = "SCIM manages the accounts of OpenID Connect, which is not set up";
            Failure::new(StatusCode::NOT_FOUND, detail)
        };
        Ok(Self { principal, scim: app.auth.scim.clone().ok_or_else(missing)? })
    }
}

/// The body of a request, with its problems in the format of the standard.
struct Message(Value);

impl FromRequest<App> for Message {
    type Rejection = Failure;

    async fn from_request(request: Request, app: &App) -> Result<Self> {
        match Body::from_request(request, app).await {
            Ok(Body(value)) => Ok(Self(value)),
            Err(Error::Invalid(message)) => {
                Err(Problem::new(Kind::InvalidSyntax, message.localized()).into())
            }
            Err(error) => Err(error.into()),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Parameters {
    filter: Option<String>,
    start_index: Option<i64>,
    count: Option<i64>,
    attributes: Option<String>,
    excluded_attributes: Option<String>,
}

impl Parameters {
    fn selection(&self, schema: &Schema) -> Selection {
        let (only, without) = (self.attributes.as_deref(), self.excluded_attributes.as_deref());
        Selection::new(schema, only, without)
    }
}

impl FromRequestParts<App> for Parameters {
    type Rejection = Failure;

    async fn from_request_parts(parts: &mut Parts, app: &App) -> Result<Self> {
        let parameters = Query::from_request_parts(parts, app).await;
        let wrong = |e: QueryRejection| Problem::new(Kind::InvalidValue, e.body_text());
        Ok(parameters.map_err(wrong)?.0)
    }
}

pub fn router() -> Router<App> {
    let unsupported =
        || async { Failure::new(StatusCode::NOT_IMPLEMENTED, "this operation is not supported") };
    Router::new()
        .route("/ServiceProviderConfig", get(configuration))
        .route("/ResourceTypes", get(resource_types))
        .route("/ResourceTypes/{name}", get(resource_type))
        .route("/Schemas", get(schemas))
        .route("/Schemas/{id}", get(schema))
        .route("/Users", get(users).post(create))
        .route("/Users/{id}", get(user).put(replace).patch(change).delete(remove))
        .route("/Users/.search", post(unsupported))
        .route("/.search", post(unsupported))
        .route("/Bulk", post(unsupported))
        .route("/Me", any(unsupported))
        .fallback(|| async { Failure::new(StatusCode::NOT_FOUND, "there is nothing here") })
        .method_not_allowed_fallback(|| async {
            Failure::new(StatusCode::METHOD_NOT_ALLOWED, "this method is not supported here")
        })
}

fn list(resources: Vec<Value>, total: i64, start: i64) -> Answer {
    let body = json!({
        "schemas": ["urn:ietf:params:scim:api:messages:2.0:ListResponse"],
        "totalResults": total,
        "startIndex": start,
        "itemsPerPage": resources.len(),
        "Resources": resources,
    });
    Answer(StatusCode::OK, body)
}

/// All of them. They are described without filters, as section 4 of RFC 7644 demands.
fn description(parameters: &Parameters, about: Vec<Value>) -> Result<Answer> {
    if parameters.filter.is_some() {
        let detail = "there are no filters for this address";
        return Err(Failure::new(StatusCode::FORBIDDEN, detail));
    }
    let total = about.len() as i64;
    Ok(list(about, total, 1))
}

async fn configuration(caller: Caller, parameters: Parameters) -> Result<Answer> {
    description(&parameters, vec![])?;
    let no = json!({ "supported": false });
    let body = json!({
        "schemas": ["urn:ietf:params:scim:schemas:core:2.0:ServiceProviderConfig"],
        "patch": { "supported": true },
        "bulk": { "supported": false, "maxOperations": 0, "maxPayloadSize": 0 },
        "filter": { "supported": true, "maxResults": LARGEST_PAGE },
        "changePassword": no,
        "sort": no,
        "etag": no,
        "authenticationSchemes": [{
            "type": "oauthbearertoken",
            "name": "API token",
            "description": "An API token with the role Admin for the whole organization",
            "primary": true,
        }],
        "meta": {
            "resourceType": "ServiceProviderConfig",
            "location": format!("{}/ServiceProviderConfig", caller.scim.url),
        },
    });
    Ok(Answer(StatusCode::OK, body))
}

async fn resource_types(caller: Caller, parameters: Parameters) -> Result<Answer> {
    description(&parameters, SCHEMAS.iter().map(|s| s.resource_type(&caller.scim.url)).collect())
}

async fn resource_type(caller: Caller, Path(name): Path<String>) -> Result<Answer> {
    let missing = || Failure::new(StatusCode::NOT_FOUND, "there is no such resource type");
    let schema = SCHEMAS.iter().find(|schema| schema.name == name).ok_or_else(missing)?;
    Ok(Answer(StatusCode::OK, schema.resource_type(&caller.scim.url)))
}

async fn schemas(caller: Caller, parameters: Parameters) -> Result<Answer> {
    description(&parameters, SCHEMAS.iter().map(|s| s.describe(&caller.scim.url)).collect())
}

async fn schema(caller: Caller, Path(id): Path<String>) -> Result<Answer> {
    let missing = || Failure::new(StatusCode::NOT_FOUND, "there is no such schema");
    let schema = SCHEMAS.iter().find(|schema| schema.id == id).ok_or_else(missing)?;
    Ok(Answer(StatusCode::OK, schema.describe(&caller.scim.url)))
}

fn location(base: &str, id: Uuid) -> String {
    format!("{base}{}/{id}", USER.endpoint)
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
        "location": location(&scim.url, user.id),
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

/// How many match the filter, and those on the page.
async fn search(
    db: &(impl Provisioned + ?Sized),
    scim: &ScimConfig,
    filter: &Filter,
    skip: i64,
    count: i64,
) -> Result<(i64, Vec<ProvisionedUser>)> {
    let matches = |user: &ProvisionedUser| filter.matches(&resource(scim, user).into());
    let name = filter.equal_to("userName").map(key_of);
    let external_id = filter.equal_to("externalId").map(|id| scim.id_claim.key(id));
    let key = match (filter.equal_to("id"), &name, &external_id) {
        (Some(id), ..) => match id.parse() {
            Ok(id) => Some(UserKey::Id(id)),
            Err(_) => return Ok((0, vec![])),
        },
        (_, Some(name), _) => Some(UserKey::Name(name)),
        (.., Some(id)) => Some(UserKey::ExternalId(id)),
        _ => None,
    };
    let (mut total, mut page) = (0, vec![]);
    let mut add = |user: ProvisionedUser| {
        if matches(&user) {
            if (skip..skip.saturating_add(count)).contains(&total) {
                page.push(user);
            }
            total += 1;
        }
    };
    if let Some(key) = key {
        db.find_provisioned_user(key).await?.into_iter().for_each(add);
        return Ok((total, page));
    }
    // Not by their number: it changes when somebody deletes one meanwhile.
    let mut next = Some(Uuid::nil());
    while let Some(last) = next {
        let users = db.provisioned_users_after(last, SCANNED).await?;
        next = users.last().filter(|_| users.len() == SCANNED as usize).map(|user| user.id);
        users.into_iter().for_each(&mut add);
    }
    Ok((total, page))
}

async fn users(State(app): State<App>, caller: Caller, parameters: Parameters) -> Result<Answer> {
    let start = parameters.start_index.unwrap_or(1).max(1);
    let count = parameters.count.unwrap_or(PAGE).clamp(0, LARGEST_PAGE);
    let filter = parameters.filter.as_deref().filter(|filter| !filter.trim().is_empty());
    let (total, page) = match filter {
        Some(filter) => {
            let filter = Filter::parse(&USER, filter)?;
            search(&*app.db, &caller.scim, &filter, start - 1, count).await?
        }
        None => {
            let total = app.db.count_provisioned_users().await?;
            let page = match count {
                0 => vec![],
                count => app.db.provisioned_users(start - 1, count).await?,
            };
            (total, page)
        }
    };
    let selection = parameters.selection(&USER);
    let show = |user| selection.apply(&USER, resource(&caller.scim, user)).into();
    Ok(list(page.iter().map(show).collect(), total, start))
}

fn id_of(id: &str) -> Result<Uuid> {
    id.parse().map_err(|_| Failure::no_user())
}

async fn user(
    State(app): State<App>,
    caller: Caller,
    Path(id): Path<String>,
    parameters: Parameters,
) -> Result<Answer> {
    let found = app.db.find_provisioned_user(UserKey::Id(id_of(&id)?)).await?;
    let user = found.ok_or_else(Failure::no_user)?;
    Ok(answer(StatusCode::OK, &caller, &parameters, &user))
}

/// Names are the same without case, and without the spaces around them.
fn key_of(name: &str) -> String {
    name.trim().to_lowercase()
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

/// Starts a change. All of them wait for each other here.
async fn begin(app: &App, caller: &Caller) -> Result<Box<dyn Transaction>> {
    let mut tx = app.db.begin().await?;
    limits::lock(&mut *tx, &caller.principal.organization, None).await?;
    caller.principal.still_administrator(&mut *tx, None, None).await?;
    Ok(tx)
}

async fn log(
    tx: &mut dyn Transaction,
    caller: &Caller,
    action: &str,
    target: &str,
    after: Value,
) -> Result<()> {
    let entry = AuditEntry {
        organization: Some(&caller.principal.organization),
        actor: &caller.principal.name,
        action,
        target,
        after: Some(after),
        ..Default::default()
    };
    Ok(audit(tx, entry).await?)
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

async fn create(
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
    let mut response = answer(StatusCode::CREATED, &caller, &parameters, &user).into_response();
    if let Ok(location) = HeaderValue::from_str(&location(&caller.scim.url, user.id)) {
        response.headers_mut().insert(header::LOCATION, location);
    }
    Ok(response)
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
    log(&mut *tx, caller, action, &wanted.name, after).await?;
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
    let before = found(tx.provisioned_user(id).await)?;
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
        tx.retire_identity(before.person, &nobody(before.person)).await?;
        let name = tx.person(before.person).await?.username;
        let after = json!({ "account": before.person, "disabled": true, "replacedBy": person });
        log(&mut *tx, caller, "user.update", &name, after).await?;
    }
    tx.update_provisioned(&wanted.account((id, person), external_id, disabled)).await?;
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
    log(&mut *tx, caller, "user.update", &wanted.name, after).await?;
    let user = tx.provisioned_user(id).await?;
    tx.commit().await?;
    Ok(user)
}

fn found<T>(result: db::Result<T>) -> Result<T> {
    result.map_err(|error| match error {
        db::Error::NotFound => Failure::no_user(),
        error => error.into(),
    })
}

async fn replace(
    State(app): State<App>,
    caller: Caller,
    Path(id): Path<String>,
    parameters: Parameters,
    Message(message): Message,
) -> Result<Answer> {
    let id = id_of(&id)?;
    let new = USER.read(&message)?;
    let user = update(&app, &caller, id, |_| Ok(new.clone())).await?;
    Ok(answer(StatusCode::OK, &caller, &parameters, &user))
}

async fn change(
    State(app): State<App>,
    caller: Caller,
    Path(id): Path<String>,
    parameters: Parameters,
    Message(message): Message,
) -> Result<Answer> {
    let id = id_of(&id)?;
    let apply = |before: &Document| {
        let after = patch::apply(&USER, before, &message)?;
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
async fn remove(
    State(app): State<App>,
    caller: Caller,
    Path(id): Path<String>,
) -> Result<StatusCode> {
    let id = id_of(&id)?;
    let mut tx = begin(&app, &caller).await?;
    let person = found(tx.provisioned_user(id).await)?.person;
    tx.update_user(person, Some(true), None).await?;
    tx.end_sessions_of(person).await?;
    tx.delete_provisioned(id).await?;
    let name = tx.person(person).await?.username;
    let after = json!({ "provisioned": false, "disabled": true });
    log(&mut *tx, &caller, "user.update", &name, after).await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}
