//! Where an identity provider creates, changes and disables the accounts of people who sign in
//! with OpenID Connect, over SCIM (RFC 7644).

use axum::extract::rejection::QueryRejection;
use axum::extract::{FromRequest, FromRequestParts, Path, Query, Request};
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
use crate::auth::{Permission, Principal};
use crate::change::{AuditEntry, audit};
use crate::config::ScimConfig;
use crate::db::{self, Transaction};
use crate::error::Error;
use crate::limits;
use crate::scim::schema::{GROUP, Schema, Selection, USER};
use crate::scim::{Kind, Problem};

mod groups;
mod users;

pub const PATH: &str = "/api/v1/scim/v2";
/// Resources in one answer.
const LARGEST_PAGE: i64 = 200;
const PAGE: i64 = 100;

static SCHEMAS: [&Schema; 2] = [&USER, &GROUP];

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
                Problem::new(Kind::Uniqueness, "another one has the same name or externalId").into()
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

    fn filter(&self) -> Option<&str> {
        self.filter.as_deref().filter(|filter| !filter.trim().is_empty())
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
        .route("/Users", get(users::list).post(users::create))
        .route(
            "/Users/{id}",
            get(users::read).put(users::replace).patch(users::change).delete(users::remove),
        )
        .route("/Users/.search", post(unsupported))
        .route("/Groups", get(groups::list).post(groups::create))
        .route(
            "/Groups/{id}",
            get(groups::read).put(groups::replace).patch(groups::change).delete(groups::remove),
        )
        .route("/Groups/.search", post(unsupported))
        .route("/.search", post(unsupported))
        .route("/Bulk", post(unsupported))
        .route("/Me", any(unsupported))
        .fallback(|| async { Failure::new(StatusCode::NOT_FOUND, "there is nothing here") })
        .method_not_allowed_fallback(|| async {
            Failure::new(StatusCode::METHOD_NOT_ALLOWED, "this method is not supported here")
        })
}

/// The part of a list that the caller asks for.
struct Page<T> {
    skip: i64,
    count: i64,
    /// How many there are, also on other pages.
    total: i64,
    items: Vec<T>,
}

impl<T> Page<T> {
    fn new(parameters: &Parameters) -> Self {
        let skip = parameters.start_index.unwrap_or(1).max(1) - 1;
        let count = parameters.count.unwrap_or(PAGE).clamp(0, LARGEST_PAGE);
        Self { skip, count, total: 0, items: vec![] }
    }

    /// The next one of all, in their order.
    fn add(&mut self, matches: bool, item: T) {
        if matches {
            if (self.skip..self.skip.saturating_add(self.count)).contains(&self.total) {
                self.items.push(item);
            }
            self.total += 1;
        }
    }
}

fn listing(resources: Vec<Value>, total: i64, start: i64) -> Answer {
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
    Ok(listing(about, total, 1))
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

fn location(base: &str, schema: &Schema, id: Uuid) -> String {
    format!("{base}{}/{id}", schema.endpoint)
}

fn created(body: Value, location: &str) -> Response {
    let mut response = Answer(StatusCode::CREATED, body).into_response();
    if let Ok(location) = HeaderValue::from_str(location) {
        response.headers_mut().insert(header::LOCATION, location);
    }
    response
}

fn id_of(id: &str, missing: fn() -> Failure) -> Result<Uuid> {
    id.parse().map_err(|_| missing())
}

/// Names are the same without case, and without the spaces around them.
fn key_of(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Starts a change. All of them wait for each other here.
async fn begin(app: &App, caller: &Caller) -> Result<Box<dyn Transaction>> {
    let mut tx = app.db.begin().await?;
    limits::lock(&mut *tx, &caller.principal.organization, None).await?;
    caller.principal.still_permitted(&mut *tx, Permission::MembersManage, None, None).await?;
    Ok(tx)
}

async fn log(
    tx: &mut dyn Transaction,
    caller: &Caller,
    action: &str,
    target: &str,
    (before, after): (Option<Value>, Value),
) -> Result<()> {
    let entry = AuditEntry {
        organization: Some(&caller.principal.organization),
        actor: &caller.principal.name,
        action,
        target,
        before,
        after: Some(after),
        ..Default::default()
    };
    Ok(audit(tx, entry).await?)
}

fn found<T>(result: db::Result<T>, missing: fn() -> Failure) -> Result<T> {
    result.map_err(|error| match error {
        db::Error::NotFound => missing(),
        error => error.into(),
    })
}
