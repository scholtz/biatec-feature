//! Management API.
//!
//! One table defines the routes and the OpenAPI document, so that they cannot
//! disagree.

mod access;
mod billing;
mod experiments;
mod feedback;
mod flags;
mod git_sources;
pub(crate) use flags::{FlagdFlag, read_flagd, scope, shared_metadata};
mod installation;
mod mail;
mod mcp;
mod operator;
mod organizations;
mod projects;
mod roles;
mod schedules;
pub(crate) use schedules::back as turning_back;
pub mod scim;
mod sign_in;
mod usage;
mod warehouses;
mod webhooks;

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, Extension, FromRequest, Request};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post, put};
use schemars::generate::SchemaSettings;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use tower_http::limit::RequestBodyLimitLayer;

use crate::App;
use crate::auth::{Checked, Unlimited};
use crate::error::Error;
use crate::limits::{BODY_BYTES, Turn};
use crate::messages::{self, Message};

const BODY_TIME: Duration = Duration::from_secs(20);

/// Crates that write what callers send into the log, several times per request.
pub const TALKATIVE: [&str; 1] = ["rmcp"];

/// The largest body, and how long it may take to arrive.
fn body_limits(unlimited: bool) -> (usize, Duration) {
    match unlimited {
        true => (MAX_BODY_BYTES, 15 * BODY_TIME),
        false => (BODY_BYTES, BODY_TIME),
    }
}

/// JSON body whose problems are reported in the format of the API.
pub struct Body<T>(pub T);

impl<T: DeserializeOwned + Send> FromRequest<App> for Body<T> {
    type Rejection = Error;

    async fn from_request(mut request: Request, app: &App) -> Result<Self, Error> {
        let (limit, time) = body_limits(request.extensions().get::<Unlimited>().is_some());
        DefaultBodyLimit::max(limit).apply(&mut request);
        let checked = request.extensions().get::<Checked>().cloned();
        let (parts, body) = request.into_parts();
        let request = Request::from_parts(parts.clone(), body);
        // Others do not wait for a slow sender.
        let turn = parts.extensions.get::<Arc<Turn>>().cloned();
        if let Some(turn) = &turn {
            turn.leave();
        }
        let result: Result<Json<T>, JsonRejection> =
            tokio::time::timeout(time, Json::from_request(request, app))
                .await
                .map_err(|_| Error::TooSlow)?;
        if let Some(turn) = turn {
            turn.again().await?;
        }
        if let Some(checked) = checked {
            checked.again(&parts, app).await?;
        }
        Ok(Self(result?.0))
    }
}

fn valid_name(name: &str) -> Result<&str, Error> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(Error::Invalid(Message::NameLength));
    }
    Ok(name)
}

pub fn created(value: Value) -> Response {
    (StatusCode::CREATED, Json(value)).into_response()
}

pub struct Route {
    pub method: &'static str,
    pub path: &'static str,
    pub summary: &'static str,
    pub public: bool,
    schema: Option<fn(&mut schemars::SchemaGenerator) -> schemars::Schema>,
}

macro_rules! access {
    (public) => {
        true
    };
    (private) => {
        false
    };
}

macro_rules! schema {
    () => {
        None
    };
    ($body:ty) => {
        Some(|generator| generator.subschema_for::<$body>())
    };
}

macro_rules! routes {
    ($($method:ident $path:literal $handler:path, $access:ident, $summary:literal
       $(, $body:ty)?;)*) => {
        pub const ROUTES: &[Route] = &[$(Route {
            method: stringify!($method),
            path: $path,
            summary: $summary,
            public: access!($access),
            schema: schema!($($body)?),
        }),*];

        fn api() -> Router<App> {
            Router::new()$(.route($path, $method($handler)))*
        }
    };
}

use crate::model::{FlagConfig, FlagUpdate, NewExperiment, NewFlag, Segment};

routes! {
    get "/openapi.json" openapi, public, "This document";
    get "/auth/methods" sign_in::methods, public, "Available ways to sign in";
    post "/auth/login" sign_in::login, public, "Sign in with a password", sign_in::Login;
    get "/auth/oidc/start" sign_in::oidc_start, public, "Redirect to the identity provider";
    get "/auth/oidc/callback" sign_in::oidc_callback, public, "Return from the identity provider";
    get "/auth/github/start" sign_in::github_start, public, "Redirect to GitHub";
    get "/auth/github/callback" sign_in::github_callback, public, "Return from GitHub";
    post "/auth/logout" sign_in::logout, private, "Sign out";
    get "/auth/me" sign_in::me, private, "Current identity and permissions";

    get "/organizations" organizations::list, private, "Organizations of the caller";
    post "/organizations" organizations::create, private,
        "Create an organization, and work in it", organizations::NewOrganization;
    post "/auth/organization" organizations::select, private,
        "Work in another organization", organizations::Selection;
    patch "/organization" organizations::update, private,
        "Rename the current organization, or change whether it needs approvals",
        organizations::OrganizationUpdate;
    delete "/organization" organizations::delete, private,
        "Delete the current organization with everything in it", organizations::Selection;
    get "/invitations" organizations::invitations, private, "List open invitations";
    post "/invitations" organizations::invite, private,
        "Invite a person. The secret is returned once", organizations::NewInvitation;
    delete "/invitations/{id}" organizations::revoke_invitation, private, "Revoke an invitation";
    post "/invitations/accept" organizations::accept, private,
        "Join an organization", organizations::Acceptance;

    get "/all-organizations" organizations::all, private,
        "Organizations of the installation, for its operator";
    patch "/all-organizations/{organization}" organizations::block, private,
        "Block an organization, or allow it again. For the operator", organizations::Blocking;
    delete "/all-organizations/{organization}" organizations::delete_blocked, private,
        "Delete a blocked organization with everything in it. Its people can then create a new \
         one, unless their accounts are disabled. For the operator";

    get "/all-organizations/{organization}" operator::access, private,
        "Members, role bindings, tokens, invitations and roles of an organization. For the \
         operator";
    get "/all-organizations/{organization}/audit" operator::audit, private,
        "Audit log of an organization, newest first. Filter: before. For the operator";
    get "/operator/overview" operator::overview, private,
        "Requests of a month that were free and billed, by organization, and what was \
         invoiced and paid. Filter: period, such as 2027-01. For the operator";
    post "/feedback" feedback::send, private,
        "Tell the operator of the hosted service something. For signed-in people",
        feedback::FeedbackText;
    get "/all-feedback" feedback::all, private,
        "What people told, those not done first. Filter: limit, 200 without it. For the \
        operator";
    patch "/all-feedback/{id}" feedback::change, private,
        "Set whether feedback is done. For the operator", feedback::FeedbackChange;
    get "/warehouses" warehouses::list, private,
        "Data warehouses that the organization sends its data to";
    put "/warehouses/{kind}" warehouses::save, private,
        "Enter or change a data warehouse. Kinds: clickhouse, bigquery", warehouses::NewWarehouse;
    delete "/warehouses/{kind}" warehouses::delete, private, "Stop sending to a data warehouse";
    post "/warehouses/{kind}/test" warehouses::test, private,
        "Sign in to the warehouse and look for the tables";
    get "/operator/alerts" operator::alerts, private,
        "What needs attention, those that nobody acknowledged first. For the operator";
    post "/operator/alerts/{id}/acknowledge" operator::acknowledge, private,
        "Note that an alert was seen. For the operator";
    get "/operator/activity" operator::activity, private,
        "Who did what lately in all organizations. Filter: before. For the operator";

    get "/environments" installation::environments, private, "List environments";
    post "/environments" installation::create_environment, private, "Create an environment",
        installation::NewEnvironment;
    patch "/environments/{environment}" installation::update_environment, private,
        "Rename, reorder or protect an environment", installation::EnvironmentUpdate;
    delete "/environments/{environment}" installation::delete_environment, private,
        "Delete an environment with all of its configuration";
    get "/edges" installation::edges, private, "Edge instances seen in the last day";
    get "/signing-key" installation::signing_key, private,
        "Public key that checks the signatures of flag data";
    get "/edge-keys" installation::edge_keys, private, "List edge keys";
    post "/edge-keys" installation::create_edge_key, private,
        "Create an edge key. The secret is returned once", installation::NewEdgeKey;
    delete "/edge-keys/{id}" installation::delete_edge_key, private, "Revoke an edge key";
    get "/usage" usage::usage, private,
        "What the organization has used: limits, API requests, evaluations, changes and messages of 30 days";
    get "/billing" billing::overview, private,
        "Prices, billing details, the month so far and the invoices of the organization";
    put "/billing/account" billing::save, private,
        "Enter or change the billing details of the organization", billing::NewAccount;
    get "/all-invoices" billing::all, private,
        "Invoices of all organizations, for the operator";
    post "/all-invoices/{id}/paid" billing::paid, private,
        "Mark an invoice as paid. For the operator";
    post "/all-invoices/{id}/credit" billing::credit, private,
        "Correct an invoice with a credit note. For the operator", billing::Correction;
    get "/audit" installation::audit_log, private,
        "Audit log, newest first. Filters: project, target, environment, before, limit";

    get "/projects" projects::list, private, "List visible projects";
    post "/projects" projects::create, private, "Create a project", projects::NewProject;
    patch "/projects/{project}" projects::update, private, "Change name or description",
        projects::ProjectUpdate;
    delete "/projects/{project}" projects::delete, private, "Delete a project with all flags";
    get "/projects/{project}/sdk-keys" projects::sdk_keys, private, "List SDK keys";
    post "/projects/{project}/sdk-keys" projects::create_sdk_key, private,
        "Create an SDK key. The secret is returned once", projects::NewSdkKey;
    delete "/projects/{project}/sdk-keys/{id}" projects::delete_sdk_key, private,
        "Revoke an SDK key";

    get "/projects/{project}/flags" flags::list, private, "List flags with state and usage";
    post "/projects/{project}/flags" flags::create, private, "Create a flag", NewFlag;
    get "/projects/{project}/flags/{flag}" flags::read, private,
        "A flag with its configuration in the environments that the caller may read";
    patch "/projects/{project}/flags/{flag}" flags::update, private,
        "Change properties, variants or archive state. Query: version", FlagUpdate;
    delete "/projects/{project}/flags/{flag}" flags::delete, private, "Delete an archived flag";
    put "/projects/{project}/flags/{flag}/environments/{environment}" flags::configure, private,
        "Set the configuration in one environment. Query: version", FlagConfig;
    post "/projects/{project}/flags/{flag}/environments/{environment}/kill" flags::kill, private,
        "Switch off immediately, also in protected environments";
    get "/projects/{project}/flags/{flag}/usage" flags::usage, private,
        "Evaluations per day, environment and variant";
    post "/projects/{project}/evaluate" flags::evaluate, private,
        "Try out a flag with an evaluation context", flags::Trial;
    post "/projects/{project}/import/flagd" flags::import_flagd, private,
        "Import flags from a flagd definition", flags::FlagdImport;

    get "/projects/{project}/git-sources" git_sources::list, private,
        "Flag files that environments of the project follow";
    put "/projects/{project}/git-sources/{environment}" git_sources::save, private,
        "Let an environment follow a flag file", git_sources::NewGitSource;
    delete "/projects/{project}/git-sources/{environment}" git_sources::delete, private,
        "Stop following a flag file. Flags stay as they are";
    post "/projects/{project}/git-sources/{environment}/sync" git_sources::sync, private,
        "Read and apply the flag file now, also when it has not changed";

    get "/projects/{project}/segments" flags::segments, private, "List segments";
    put "/projects/{project}/segments/{segment}" flags::save_segment, private,
        "Create or replace a segment. Query: version, 0 to create", Segment;
    delete "/projects/{project}/segments/{segment}" flags::delete_segment, private,
        "Delete an unused segment";

    get "/projects/{project}/change-requests" flags::change_requests, private,
        "List change requests";
    post "/projects/{project}/change-requests" flags::propose, private,
        "Propose changes for approval", flags::Proposal;
    post "/projects/{project}/change-requests/{id}/approve" flags::approve, private,
        "Approve and apply. The author cannot approve", flags::Review;
    post "/projects/{project}/change-requests/{id}/reject" flags::reject, private,
        "Reject, or cancel as the author", flags::Review;

    get "/projects/{project}/schedules" schedules::list, private,
        "List what waits for its time, and what was done lately";
    post "/projects/{project}/schedules" schedules::schedule, private,
        "Apply changes at a time, where no approval is needed", schedules::Schedule;
    delete "/projects/{project}/schedules/{id}" schedules::cancel, private,
        "Cancel a change that waits, and the rest of its rollout";
    post "/projects/{project}/schedules/{id}/pause" schedules::pause, private,
        "Pause a change that waits, and the rest of its rollout";
    get "/projects/{project}/schedules/{id}/guard" schedules::measured, private,
        "What the step of a rollout that watches metrics shows";
    post "/projects/{project}/schedules/{id}/rollback" schedules::rollback, private,
        "Stop a rollout and serve the old variant again";
    post "/projects/{project}/schedules/{id}/resume" schedules::resume, private,
        "Resume what was paused. An approved change needs an approver who is not its author";
    post "/projects/{project}/rollouts" schedules::rollout, private,
        "Raise the share of a variant in steps, at the times given", schedules::Rollout;

    get "/projects/{project}/experiments" experiments::list, private, "List experiments";
    post "/projects/{project}/experiments" experiments::create, private,
        "Create an experiment", NewExperiment;
    post "/projects/{project}/experiments/{experiment}/start" experiments::start, private,
        "Start collecting data. Freezes the split of the flag";
    post "/projects/{project}/experiments/{experiment}/stop" experiments::stop, private,
        "Stop collecting data";
    delete "/projects/{project}/experiments/{experiment}" experiments::delete, private,
        "Delete an experiment that is not running";
    get "/projects/{project}/experiments/{experiment}/results" experiments::results, private,
        "Statistical results";
    get "/projects/{project}/experiments/{experiment}/exposures" experiments::exposures, private,
        "Units with their variant and first time, hashed, for a data warehouse. Query: after, limit";
    post "/projects/{project}/experiments/{experiment}/metrics" experiments::import, private,
        "Add metric events that a data warehouse has, also from before the start", experiments::Import;

    get "/users" access::users, private, "List users";
    post "/users" access::create_user, private, "Create a local user", access::NewUser;
    patch "/users/{id}" access::update_user, private, "Disable a user or set a password",
        access::UserUpdate;
    get "/role-bindings" access::bindings, private, "List role bindings";
    post "/role-bindings" access::create_binding, private,
        "Give a role to a user or directory group", access::NewBinding;
    delete "/role-bindings/{id}" access::delete_binding, private, "Remove a role binding";
    get "/custom-roles" roles::list, private,
        "The roles that the organization has defined from permissions";
    put "/custom-roles/{name}" roles::save, private,
        "Define a role, or change one. Nobody gives or defines more than they hold",
        roles::RoleDefinition;
    delete "/custom-roles/{name}" roles::delete, private,
        "Delete a role that nobody has";
    get "/tokens" access::tokens, private, "List API tokens";
    post "/tokens" access::create_token, private,
        "Create an API token. The secret is returned once", access::NewToken;
    delete "/tokens/{id}" access::delete_token, private, "Revoke an API token";

    get "/webhooks" webhooks::list, private, "List webhooks";
    post "/webhooks" webhooks::create, private,
        "Send changes to an address. The secret that signs them is returned once",
        webhooks::NewWebhook;
    patch "/webhooks/{id}" webhooks::update, private, "Change a webhook, or turn it off",
        webhooks::WebhookUpdate;
    delete "/webhooks/{id}" webhooks::delete, private, "Delete a webhook";
    get "/webhooks/{id}/deliveries" webhooks::deliveries, private,
        "The newest messages to a webhook, of the last 7 days";
    post "/webhooks/{id}/test" webhooks::test, private, "Send a message without a change";

    get "/mail-templates" mail::list, private,
        "The texts of the messages of the organization, in every language";
    put "/mail-templates/{kind}/{language}" mail::save, private,
        "Change the text of a message in a language", mail::NewText;
    delete "/mail-templates/{kind}/{language}" mail::reset, private,
        "Go back to the text of the program";
    post "/mail-templates/{kind}/{language}/preview" mail::preview, private,
        "Show a text with example values. Nothing is saved or sent", mail::NewText;

    post "/self/ofrep/v1/evaluate/flags" installation::own_flags, private,
        "Flags that control this product, in OFREP format";
    post "/mcp" mcp::serve, private, "Tools for AI assistants, over the Model Context Protocol";
}

/// Whether the caller reaches every environment that these changes name, as stored: a list,
/// or what has it in `changes`. A change that names none is about the project.
fn reaches(principal: &crate::auth::Principal, project: &str, changes: &str) -> bool {
    if principal.environments_of(project).is_none() {
        return true;
    }
    let Ok(value) = serde_json::from_str::<serde_json::Value>(changes) else { return false };
    let listed = value.get("changes").unwrap_or(&value);
    let listed = listed.as_array().map_or(std::slice::from_ref(listed), Vec::as_slice);
    listed.iter().all(|change| {
        let environment = change.get("environment").and_then(|e| e.as_str());
        environment.is_none_or(|environment| principal.sees(project, environment))
    })
}

const MAX_BODY_BYTES: usize = 3 * 1024 * 1024;

pub fn router(app: App) -> Router {
    Router::new()
        .nest("/api/v1", api())
        .nest(scim::PATH, scim::router())
        .fallback(|| async { Error::NotFound(Message::AddressNotFound) })
        .layer(RequestBodyLimitLayer::new(MAX_BODY_BYTES + mcp::ENVELOPE_BYTES))
        .layer(axum::middleware::from_fn(messages::localize))
        .layer(Extension(mcp::service(app.clone())))
        .with_state(app)
}

async fn openapi() -> Json<Value> {
    Json(document())
}

pub fn document() -> Value {
    let mut generator = SchemaSettings::openapi3().into_generator();
    let mut paths: Map<String, Value> = Map::new();
    for route in ROUTES {
        let parameters: Vec<Value> = route
            .path
            .split('/')
            .filter_map(|part| part.strip_prefix('{')?.strip_suffix('}'))
            .map(|name| {
                json!({ "name": name, "in": "path", "required": true,
                        "schema": { "type": "string" } })
            })
            .collect();
        let mut operation = json!({
            "summary": route.summary,
            "tags": [route.path.split('/').rfind(|p| !p.starts_with('{') && !p.is_empty()
                && !["approve", "reject", "start", "stop", "kill", "test", "sync"].contains(p))],
            "parameters": parameters,
            "responses": {
                "2XX": { "description": "Success" },
                "4XX": { "description": "The request was not accepted", "content": {
                    "application/json": { "schema": { "$ref": "#/components/schemas/Error" } } } },
            },
        });
        if route.public {
            operation["security"] = json!([]);
        }
        if let Some(schema) = route.schema {
            operation["requestBody"] = json!({ "required": true, "content": {
                "application/json": { "schema": schema(&mut generator) } } });
        }
        let item = paths.entry(format!("/api/v1{}", route.path)).or_insert_with(|| json!({}));
        item[route.method] = operation;
    }
    let mut schemas = generator.take_definitions(true);
    schemas.insert(
        "Error".into(),
        json!({ "type": "object", "properties": { "error": { "type": "object", "properties": {
            "code": { "type": "string" }, "message": { "type": "string",
                "description": "In the language of the Accept-Language header" },
            "outdated": { "type": "boolean",
                "description": "True if the change is based on an old version" } } } } }),
    );
    json!({
        "openapi": "3.0.3",
        "info": {
            "title": "Biatec Feature management API",
            "version": env!("CARGO_PKG_VERSION"),
            "license": { "name": "MIT" },
        },
        "security": [{ "token": [] }],
        "paths": paths,
        "components": {
            "schemas": schemas,
            "securitySchemes": { "token": { "type": "http", "scheme": "bearer" } },
        },
    })
}
