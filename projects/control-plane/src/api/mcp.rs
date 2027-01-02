//! Tools for AI assistants, over the Model Context Protocol.
//!
//! A tool is a name for a route of this API. Calling it sends a request through that route,
//! with the token of the caller, so there are no permissions, limits or approvals of its own
//! to keep in step. There are no sessions, and every replica can answer every request.

use std::sync::Arc;

use axum::body::{Body, to_bytes};
use axum::extract::{Extension, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::{Router, middleware};
use biatec_proto::{auth::strip_scheme, sha256};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use rmcp::ServerHandler;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, ErrorData,
    Implementation, JsonObject, ListToolsResult, PaginatedRequestParams, ServerCapabilities,
    ServerConfig, Tool, ToolAnnotations,
};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use schemars::generate::SchemaSettings;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::{MAX_BODY_BYTES, ROUTES, Route, body_limits};
use crate::App;
use crate::auth::OPERATOR;
use crate::db::TokenHolder;
use crate::error::{Error, Result};
use crate::messages::{self, Message};

/// For the names around the arguments of a tool. The route checks the size of the body itself.
pub(super) const ENVELOPE_BYTES: usize = 64 * 1024;
/// The largest answer of a route that a tool passes on. An assistant cannot read more.
const ANSWER_BYTES: usize = 1024 * 1024;

const INSTRUCTIONS: &str = "Feature flags of Biatec Feature. A project has flags. Each flag has \
    its own configuration in every environment, such as development or production. Read a flag \
    before you change it, and send the version that you read. Changes take effect at once, also \
    in production, unless list_environments shows needs_approval for the environment. Then \
    changes of flags and segments that applications there could notice are refused with the \
    code approval_required: use propose_change, and a person approves it. Starting and stopping \
    experiments, and turn_off_flag, never need approval. evaluate_flag tries out \
    what is saved, so configure new rules in an environment such as development first.";

#[derive(Clone, Copy, PartialEq)]
enum Effect {
    Reads,
    /// Adds something, and changes nothing that exists.
    Adds,
    Changes,
    /// Changes nothing more when it is repeated.
    Settles,
}
use Effect::{Adds, Changes, Reads, Settles};

/// What a route expects after the `?`.
struct Parameter {
    name: &'static str,
    kind: &'static str,
    required: bool,
    about: &'static str,
}

struct Definition {
    name: &'static str,
    /// Method and path in `ROUTES`.
    route: (&'static str, &'static str),
    effect: Effect,
    query: &'static [Parameter],
    /// The argument that is sent as the body.
    body: Option<&'static str>,
    about: &'static str,
}

const VERSION: &[Parameter] = &[Parameter {
    name: "version",
    kind: "integer",
    required: true,
    about: "The version that this change is based on, as returned by the tool that reads it",
}];

const fn filter(name: &'static str, kind: &'static str, about: &'static str) -> Parameter {
    Parameter { name, kind, required: false, about }
}

const AUDIT: &[Parameter] = &[
    filter(
        "project",
        "string",
        "Only changes of this project. Without it, the token has to be an administrator of the \
         whole organization",
    ),
    filter("environment", "string", "Only changes in this environment"),
    filter("target", "string", "Only changes of this item, such as the key of a flag"),
    filter("before", "integer", "Only entries with a smaller id, for the next page"),
    filter("limit", "integer", "At most this many entries, 1 to 200. 50 without it"),
];

macro_rules! tools {
    ($($name:ident $effect:ident $method:ident $path:literal $(? $query:ident)? $(+ $body:ident)?,
       $about:literal;)*) => {
        &[$(Definition {
            name: stringify!($name),
            route: (stringify!($method), $path),
            effect: $effect,
            query: tools!(@query $($query)?),
            body: tools!(@body $($body)?),
            about: $about,
        }),*]
    };
    (@query) => { &[] };
    (@query $query:ident) => { $query };
    (@body) => { None };
    (@body $body:ident) => { Some(stringify!($body)) };
}

/// Nothing here shows or creates a secret, gives access, approves a change or deletes
/// something. Those are for people, who also decide about a proposal to delete a segment.
const TOOLS: &[Definition] = tools! {
    who_am_i Reads get "/auth/me",
        "The identity, organization and roles of the API token in use";
    list_environments Reads get "/environments",
        "List the environments. Changes of flags and segments need the approval of a second \
         person where needs_approval is true. Everywhere else they take effect at once, even if the environment is protected";
    get_audit_log Reads get "/audit" ? AUDIT,
        "Who changed what and when, the newest first. Most tokens have to name a project";

    list_projects Reads get "/projects",
        "List the projects that the token can see";
    create_project Adds post "/projects" + project,
        "Create a project";

    list_flags Reads get "/projects/{project}/flags",
        "List the flags of a project, with their state in each environment and when they were \
         last evaluated. That time is missing for flags that only browsers or in-process \
         providers use: it does not prove that a flag is unused";
    get_flag Reads get "/projects/{project}/flags/{flag}",
        "Read a flag with its variants, and its configuration and version in each environment that the token may read";
    get_flag_usage Reads get "/projects/{project}/flags/{flag}/usage",
        "How often a flag was evaluated in the last 30 days, for each day, environment and \
         variant. Bulk requests of browsers and in-process providers are not counted, so an \
         empty answer does not prove that a flag is unused";
    create_flag Adds post "/projects/{project}/flags" + definition,
        "Create a flag. It is switched off in every environment";
    update_flag Changes patch "/projects/{project}/flags/{flag}" ? VERSION + changes,
        "Change the description, variants, tags or other properties of a flag in all \
         environments, or archive it. Variants, tags and metadata that you send replace all \
         existing ones, so send the complete set. The version is the one of the flag itself";
    configure_flag Changes put "/projects/{project}/flags/{flag}/environments/{environment}"
        ? VERSION + config,
        "Replace the whole configuration of a flag in one environment: whether it is on, its \
         rules, and what everybody else gets. The version is the one of the flag in this \
         environment, 0 if it was never configured";
    turn_off_flag Settles post "/projects/{project}/flags/{flag}/environments/{environment}/kill",
        "Switch a flag off in one environment at once, for emergencies. Needs no approval, \
         also where other changes need one";
    evaluate_flag Reads post "/projects/{project}/evaluate" + trial,
        "Try out which variant a flag gives for a context, such as a user, with the \
         configuration that is saved for the environment. The rules of a flag that is off are \
         not used. Counts nowhere";

    list_segments Reads get "/projects/{project}/segments",
        "List the segments of a project: groups of users that rules can refer to";
    save_segment Changes put "/projects/{project}/segments/{segment}" ? VERSION + definition,
        "Create a segment with version 0, or replace an existing one. This affects every flag \
         that uses it";

    list_change_requests Reads get "/projects/{project}/change-requests",
        "List proposed changes and whether they were approved";
    propose_change Adds post "/projects/{project}/change-requests" + proposal,
        "Propose changes for an environment that needs approval. They take effect after another person \
         has approved them";

    list_scheduled_changes Reads get "/projects/{project}/schedules",
        "List the changes that wait for their time, and what happened to the last ones, with the \
         reason when one failed";
    schedule_change Adds post "/projects/{project}/schedules" + schedule,
        "Apply changes at a time in the future, in environments that need no approval. Where \
         approval is needed, propose the change with apply_at instead. A person can cancel it \
         until it is due";
    plan_rollout Adds post "/projects/{project}/rollouts" + rollout,
        "Raise the share of a variant in steps at times in the future. The flag has to serve \
         one variant now. In an environment that needs approval a person approves all the steps \
         together. With guard, it watches metrics and pauses or turns back when the new variant \
         does significantly worse. The rollout also stops when somebody changes the flag by hand, or when an \
         experiment locks its split";

    list_experiments Reads get "/projects/{project}/experiments",
        "List the experiments of a project";
    create_experiment Adds post "/projects/{project}/experiments" + experiment,
        "Plan an experiment that compares the variants of a flag. It does not start yet";
    start_experiment Changes post "/projects/{project}/experiments/{experiment}/start",
        "Start an experiment at once, without approval in any environment. While it runs, the \
         split of its flag is locked in this environment, and the variants and archiving \
         everywhere. The flag can still be switched off";
    stop_experiment Changes post "/projects/{project}/experiments/{experiment}/stop",
        "Stop an experiment at once and for good, without approval in any environment. The flag \
         stays as it is, and can be switched off without stopping the experiment";
    get_experiment_results Reads get "/projects/{project}/experiments/{experiment}/results",
        "Read the results of an experiment, with confidence intervals and a verdict";
};

impl Definition {
    fn route(&self) -> Option<&'static Route> {
        ROUTES.iter().find(|route| (route.method, route.path) == self.route)
    }

    /// Names of the arguments that are part of the path.
    fn places(&self) -> impl Iterator<Item = &'static str> {
        self.route.1.split('/').filter_map(|part| part.strip_prefix('{')?.strip_suffix('}'))
    }

    /// What the route expects as its body.
    fn schema(&self) -> Option<Value> {
        // Not every client follows references.
        let settings = SchemaSettings::draft2020_12().with(|s| s.inline_subschemas = true);
        let schema = self.route()?.schema?;
        Some(schema(&mut settings.into_generator()).to_value())
    }

    /// The body for the route.
    fn content(&self, sent: &Value) -> Option<Value> {
        let mut content = sent.clone();
        use_integers(&self.schema()?, &mut content);
        Some(content)
    }

    fn arguments(&self) -> JsonObject {
        let mut properties = JsonObject::new();
        let mut required = vec![];
        for name in self.places() {
            let about = match name {
                "environment" => "Key of the environment",
                "experiment" => "Key of the experiment",
                "flag" => "Key of the flag",
                "project" => "Key of the project",
                "segment" => "Key of the segment",
                _ => "",
            };
            let schema = json!({ "type": "string", "minLength": 1, "description": about });
            properties.insert(name.into(), schema);
            required.push(name);
        }
        for Parameter { name, kind, required: needed, about } in self.query {
            properties.insert((*name).into(), json!({ "type": kind, "description": about }));
            if *needed {
                required.push(name);
            }
        }
        if let (Some(name), Some(schema)) = (self.body, self.schema()) {
            properties.insert(name.into(), schema);
            required.push(name);
        }
        let mut schema = JsonObject::new();
        schema.insert("type".into(), "object".into());
        schema.insert("properties".into(), properties.into());
        schema.insert("required".into(), json!(required));
        schema.insert("additionalProperties".into(), false.into());
        schema
    }

    fn tool(&self) -> Tool {
        let annotations = ToolAnnotations::new()
            .read_only(self.effect == Reads)
            .destructive(matches!(self.effect, Changes | Settles))
            .idempotent(matches!(self.effect, Reads | Settles))
            .open_world(false);
        Tool::new(self.name, self.about, self.arguments()).with_annotations(annotations)
    }

    /// The request for the route, or what is wrong with the arguments.
    fn request(&self, arguments: &JsonObject) -> Result<Request, String> {
        let known = |name: &str| {
            self.places().any(|place| place == name)
                || self.query.iter().any(|parameter| parameter.name == name)
                || self.body == Some(name)
        };
        if let Some(name) = arguments.keys().find(|name| !known(name)) {
            return Err(format!("there is no argument '{name}'"));
        }
        let missing = |name: &str| format!("the argument '{name}' is missing");
        let mut path = format!("/api/v1{}", self.route.1);
        for name in self.places() {
            let value = arguments.get(name).and_then(Value::as_str).filter(|v| !v.is_empty());
            let value = value.ok_or_else(|| format!("the argument '{name}' must be a text"))?;
            let value = utf8_percent_encode(value, NON_ALPHANUMERIC).to_string();
            path = path.replace(&format!("{{{name}}}"), &value);
        }
        let mut separator = '?';
        for Parameter { name, kind, required, .. } in self.query {
            let value = match arguments.get(*name) {
                None | Some(Value::Null) if *required => return Err(missing(name)),
                None | Some(Value::Null) => continue,
                // Assistants fill what they do not need with an empty text.
                Some(Value::String(text)) if text.is_empty() && !*required => continue,
                Some(value) if *kind == "integer" => whole(value)
                    .ok_or_else(|| format!("the argument '{name}' must be a whole number"))?
                    .to_string(),
                Some(Value::String(text)) => text.clone(),
                Some(other) => other.to_string(),
            };
            path += &format!("{separator}{name}={}", utf8_percent_encode(&value, NON_ALPHANUMERIC));
            separator = '&';
        }
        let body = match self.body {
            Some(name) => {
                let sent = arguments.get(name).ok_or_else(|| missing(name))?;
                self.content(sent).map_or_else(String::new, |content| content.to_string())
            }
            None => String::new(),
        };
        Request::builder()
            .method(self.route.0.to_uppercase().as_str())
            .uri(path)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body))
            .map_err(|error| error.to_string())
    }
}

/// Some clients keep every number with a fraction, and `1.0` is an integer in JSON Schema.
fn whole(value: &Value) -> Option<i64> {
    // Above this, not every whole number can be written with a fraction.
    const EXACT: f64 = (1_i64 << 53) as f64;
    let float = || value.as_f64().filter(|v| v.fract() == 0.0 && v.abs() <= EXACT);
    value.as_i64().or_else(|| float().map(|v| v as i64))
}

/// Writes the numbers without a fraction where the schema wants integers. Others stay as they
/// were sent: in a rule, `2.0` can be the beginning of a version.
fn use_integers(schema: &Value, value: &mut Value) {
    for keyword in ["anyOf", "oneOf", "allOf"] {
        for part in schema[keyword].as_array().into_iter().flatten() {
            use_integers(part, value);
        }
    }
    match value {
        Value::Number(_) => {
            let kind = &schema["type"];
            let integer = |kind: &Value| kind == "integer";
            if integer(kind) || kind.as_array().is_some_and(|kinds| kinds.iter().any(integer)) {
                *value = whole(value).map_or_else(|| value.take(), Value::from);
            }
        }
        Value::Array(items) => {
            items.iter_mut().for_each(|item| use_integers(&schema["items"], item));
        }
        Value::Object(fields) => {
            for (name, field) in fields {
                use_integers(&schema["properties"][name.as_str()], field);
            }
        }
        _ => {}
    }
}

/// Answers the messages of the protocol.
#[derive(Clone)]
pub(super) struct Assistant {
    /// Everything that people can do over HTTP.
    api: Router,
}

impl Assistant {
    async fn call(&self, headers: &HeaderMap, call: CallToolRequestParams) -> Option<Outcome> {
        let definition = TOOLS.iter().find(|tool| tool.name == call.name)?;
        let mut request = match definition.request(&call.arguments.unwrap_or_default()) {
            Ok(request) => request,
            Err(problem) => return Some(Outcome { failed: true, text: problem }),
        };
        // Nothing else of the caller matters to the API.
        for name in [header::AUTHORIZATION, header::ACCEPT_LANGUAGE] {
            if let Some(value) = headers.get(&name) {
                request.headers_mut().insert(name, value.clone());
            }
        }
        let response = match self.api.clone().oneshot(request).await {
            Ok(response) => response,
            Err(never) => match never {},
        };
        let failed = !response.status().is_success();
        let text = match to_bytes(response.into_body(), ANSWER_BYTES).await {
            Ok(body) if body.is_empty() => "Done".into(),
            Ok(body) => String::from_utf8_lossy(&body).into_owned(),
            Err(_) if failed => "The request failed".into(),
            // The change is made, whatever the size of the answer.
            Err(_) if definition.effect != Reads => "Done".into(),
            Err(_) => {
                return Some(Outcome { failed: true, text: "The answer is too large".into() });
            }
        };
        Some(Outcome { failed, text })
    }
}

struct Outcome {
    failed: bool,
    text: String,
}

impl ServerHandler for Assistant {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(
                Implementation::new("biatec-feature", env!("CARGO_PKG_VERSION"))
                    .with_title("Biatec Feature"),
            )
            .with_instructions(INSTRUCTIONS)
    }

    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, ErrorData> {
        Ok(ListToolsResult::with_all_items(TOOLS.iter().map(Definition::tool).collect()))
    }

    async fn call_tool(
        &self,
        call: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let name = call.name.clone();
        let parts = context.extensions.get::<Parts>();
        let headers = parts.map(|parts| &parts.headers).cloned().unwrap_or_default();
        let unknown = || ErrorData::invalid_params(format!("there is no tool '{name}'"), None);
        // Nobody waits for the answer any more: stop, as the API does when a caller leaves.
        let outcome = context.ct.run_until_cancelled(self.call(&headers, call)).await;
        let gone = || ErrorData::internal_error("the request was cancelled", None);
        let Outcome { failed, text } = outcome.ok_or_else(gone)?.ok_or_else(unknown)?;
        let content = vec![ContentBlock::text(text)];
        let result = match failed {
            true => CallToolResult::error(content),
            false => CallToolResult::success(content),
        };
        Ok(result.into())
    }
}

pub(super) type Service = StreamableHttpService<Assistant, NeverSessionManager>;

pub(super) fn service(app: App) -> Service {
    // The language is known per request, and the protocol handles requests in tasks of their
    // own.
    let api = Router::new()
        .nest("/api/v1", super::api())
        .layer(middleware::from_fn(messages::localize))
        .with_state(app);
    tools_of(api)
}

fn tools_of(api: Router) -> Service {
    let assistant = Assistant { api };
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_max_request_body_bytes(MAX_BODY_BYTES + ENVELOPE_BYTES)
        // Requests need a token, which other websites do not have, whatever name they give to
        // the address of this server. Browsers are refused altogether.
        .disable_allowed_hosts()
        .enforce_origin_validation();
    StreamableHttpService::new(move || Ok(assistant.clone()), Arc::default(), config)
}

/// Only with an API token. The session of a browser does not count here.
async fn holder(app: &App, headers: &HeaderMap) -> Result<TokenHolder> {
    let token = headers.get(header::AUTHORIZATION).and_then(|value| value.to_str().ok());
    let hash = sha256(strip_scheme(token.ok_or(Error::Unauthorized)?));
    app.db.token(&hash).await?.ok_or(Error::Unauthorized)
}

pub(super) async fn serve(
    State(app): State<App>,
    Extension(service): Extension<Service>,
    request: Request,
) -> Response {
    let holder = match holder(&app, request.headers()).await {
        Ok(holder) => holder,
        Err(error) => {
            let mut response = error.into_response();
            if response.status() == axum::http::StatusCode::UNAUTHORIZED {
                let bearer = HeaderValue::from_static("Bearer");
                response.headers_mut().insert(header::WWW_AUTHENTICATE, bearer);
            }
            return response;
        }
    };
    let (limit, time) = body_limits(holder.organization == OPERATOR);
    let (parts, body) = request.into_parts();
    let body = match tokio::time::timeout(time, to_bytes(body, limit + ENVELOPE_BYTES)).await {
        Ok(Ok(body)) => body,
        Ok(Err(problem)) => {
            let detail = problem.to_string().into();
            return Error::Invalid(Message::InvalidBody { detail }).into_response();
        }
        Err(_) => return Error::TooSlow.into_response(),
    };
    let request = Request::from_parts(parts, Body::from(body));
    service.handle(request).await.into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(tool: &str, arguments: Value) -> Result<Request, String> {
        let tool = TOOLS.iter().find(|definition| definition.name == tool).unwrap();
        tool.request(arguments.as_object().unwrap())
    }

    #[test]
    fn tools_fit_their_routes() {
        for tool in TOOLS {
            let route = tool.route().unwrap_or_else(|| panic!("{}: no such route", tool.name));
            assert!(!route.public, "{}", tool.name);
            assert_eq!(route.schema.is_some(), tool.body.is_some(), "{}", tool.name);
            let edits = ["put", "patch"].contains(&route.method);
            assert_eq!(edits, tool.query.iter().any(|q| q.name == "version"), "{}", tool.name);
            assert_ne!(route.method, "delete", "{}", tool.name);
            assert!(tool.effect == Reads || route.method != "get", "{}", tool.name);
            let schema = Value::from(tool.arguments());
            assert!(!schema.to_string().contains("$ref"), "{}: {schema}", tool.name);
            for (name, property) in schema["properties"].as_object().unwrap() {
                let explained = property["description"].as_str().is_some_and(|d| !d.is_empty());
                assert!(explained || tool.body == Some(name), "{}: {name}", tool.name);
            }
        }
    }

    /// What belongs to people. A new tool must not change this by accident.
    #[test]
    fn no_tool_gives_access_or_approves() {
        for tool in TOOLS {
            let path = tool.route.1;
            for word in
                ["key", "token", "users", "role", "invitation", "webhook", "approve", "reject"]
            {
                assert!(!path.contains(word), "{}: {path}", tool.name);
            }
        }
    }

    #[tokio::test]
    async fn a_call_ends_when_the_caller_leaves() {
        // The sender is dropped together with the request that owns it.
        let (sender, mut requests) = tokio::sync::mpsc::unbounded_channel();
        let slow = axum::routing::get(move || {
            let (running, ended) = tokio::sync::oneshot::channel::<()>();
            sender.send(ended).unwrap();
            async move {
                let _running = running;
                std::future::pending::<()>().await
            }
        });
        let service = tools_of(Router::new().route("/api/v1/projects", slow));
        let message = json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "list_projects", "arguments": {}}});
        let request = Request::post("/api/v1/mcp")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json, text/event-stream")
            .header(header::HOST, "feature.example")
            .body(Body::from(message.to_string()))
            .unwrap();
        let call = tokio::spawn(async move { service.handle(request).await.map(|_| ()) });
        let ended = requests.recv().await.unwrap();
        call.abort();
        let patience = std::time::Duration::from_secs(10);
        assert!(tokio::time::timeout(patience, ended).await.expect("it still runs").is_err());
    }

    #[test]
    fn only_integers_lose_their_fraction() {
        let body = |tool: &str, sent: Value| {
            let tool = TOOLS.iter().find(|definition| definition.name == tool).unwrap();
            tool.content(&sent).unwrap()
        };
        let config = |weight: Value| {
            json!({"enabled": true, "fallthrough": {"split": [{"variant": "a", "weight": weight}]},
                "rules": [{"conditions": [{"attribute": "version", "operator": "starts_with",
                    "values": [2.0]}], "serve": {"split": [{"variant": "a", "weight": weight}]}}]})
        };
        let read = config(json!(100_000));
        assert_eq!(body("configure_flag", config(json!(100_000.0))).to_string(), read.to_string());
        let wrong = config(json!(0.5));
        assert_eq!(body("configure_flag", wrong.clone()).to_string(), wrong.to_string());
        let proposal = |version: Value, weight: Value| {
            json!({"title": "x", "changes": [{"kind": "flag_config", "flag": "f",
                "environment": "e", "version": version, "config": config(weight)}]})
        };
        let sent = proposal(json!(3.0), json!(1.0));
        let read = proposal(json!(3), json!(1));
        assert_eq!(body("propose_change", sent).to_string(), read.to_string());
    }

    #[test]
    fn arguments_cannot_leave_their_place() {
        let read = |flag: &str| request("get_flag", json!({"project": "shop", "flag": flag}));
        let path = |flag: &str| read(flag).unwrap().uri().to_string();
        assert_eq!(path("a-1"), "/api/v1/projects/shop/flags/a%2D1");
        assert_eq!(path("../x?y=1#z"), "/api/v1/projects/shop/flags/%2E%2E%2Fx%3Fy%3D1%23z");
        assert!(read("").is_err());
        assert!(request("get_flag", json!({"project": "shop"})).is_err());
        assert!(request("get_flag", json!({"project": "shop", "flag": 1})).is_err());
        let audit =
            request("get_audit_log", json!({"target": "a&limit=9", "limit": 5, "before": null}));
        assert_eq!(audit.unwrap().uri(), "/api/v1/audit?target=a%26limit%3D9&limit=5");
        let unknown = request("get_audit_log", json!({"organization": "other"}));
        assert_eq!(unknown.unwrap_err(), "there is no argument 'organization'");
        let empty = request("get_audit_log", json!({"project": "shop", "target": ""}));
        assert_eq!(empty.unwrap().uri(), "/api/v1/audit?project=shop");
        let page = |before: Value| request("get_audit_log", json!({ "before": before }));
        assert_eq!(page(json!(7.0)).unwrap().uri(), "/api/v1/audit?before=7");
        for wrong in [json!(7.5), json!("7"), json!(1e300), json!(true)] {
            assert_eq!(page(wrong).unwrap_err(), "the argument 'before' must be a whole number");
        }
        let config = json!({"project": "p", "flag": "f", "environment": "e", "config": {}});
        assert_eq!(
            request("configure_flag", config).unwrap_err(),
            "the argument 'version' is missing"
        );
    }
}
