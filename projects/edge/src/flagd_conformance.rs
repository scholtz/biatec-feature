//! The flagd evaluator conformance suite through the typed services of the edge, which is
//! where an application hears of a mismatch of types: the engine does not know which type
//! is asked for. See `engine/tests/conformance.rs`.

#[path = "../../engine/tests/gherkin/mod.rs"]
mod gherkin;

use std::sync::atomic::AtomicI64;

use super::v2::service_server::Service;
use super::*;
use crate::events::tests::Stopped;
use crate::store::tests::snapshot;
use gherkin::{Answer, Ask};
use tonic::Code;

/// With the set of flags of the suite in a project of its own.
fn edge(flags: &str) -> Flagd {
    let store = Arc::new(Store::empty());
    store.install(snapshot("suite", 1, &gherkin::flags(flags)), false).unwrap();
    store.retain(&["suite".to_owned()]).unwrap();
    Flagd {
        store,
        events: Arc::default(),
        require_key: false,
        context_values: Arc::default(),
        clock: Arc::new(Stopped(AtomicI64::new(1_700_000_000_000))),
    }
}

/// Asks as a flagd provider does, with the method of the type.
async fn ask(flagd: &Flagd, ask: Ask<'_>) -> Answer {
    macro_rules! resolve {
        ($method:ident, $request:ident, $value:expr) => {{
            let request =
                v2::$request { flag_key: ask.key.into(), context: Some(to_struct(ask.context)) };
            flagd.$method(Request::new(request)).await.map(|response| {
                let response = response.into_inner();
                Answer {
                    value: response.value.map($value),
                    reason: response.reason,
                    error: String::new(),
                    metadata: response.metadata.map(to_map).unwrap_or_default(),
                }
            })
        }};
    }
    let answer = match ask.kind {
        "Boolean" => resolve!(resolve_boolean, ResolveBooleanRequest, Value::from),
        "String" => resolve!(resolve_string, ResolveStringRequest, Value::from),
        "Integer" => resolve!(resolve_int, ResolveIntRequest, Value::from),
        "Float" => resolve!(resolve_float, ResolveFloatRequest, Value::from),
        "Object" => {
            resolve!(resolve_object, ResolveObjectRequest, |o| Value::Object(to_map(o)))
        }
        other => panic!("the suite has a new type: {other}"),
    };
    answer.unwrap_or_else(|status| {
        assert_ne!(status.code(), Code::Internal, "{status}");
        Answer { reason: "ERROR".into(), error: status.message().into(), ..Default::default() }
    })
}

#[test]
fn flagd_evaluator_suite_through_the_typed_services() {
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let operators = edge("jsonlogic-operators-flags.json");
    let general = edge("testkit-flags.json");
    gherkin::run(false, |asked| {
        let flagd = if asked.operators { &operators } else { &general };
        runtime.block_on(ask(flagd, asked))
    });
}
