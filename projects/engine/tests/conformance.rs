//! Runs the public flagd evaluator conformance suite against the engine.
//!
//! The suite has no licence file, so it is downloaded instead of vendored:
//! `node scripts/fetch-conformance.mjs`. Without it the test fails, so that a
//! missing download cannot look like success.
//!
//! The engine does not know which type the application asks for: it returns the configured
//! value. The examples that expect `TYPE_MISMATCH`, and the difference between integers and
//! floats, are for whoever does. The same suite runs through the typed flagd services of the
//! edge in `edge/src/flagd_conformance.rs`.

mod gherkin;

use biatec_engine::FlagSet;
use gherkin::Answer;
use serde_json::Value;

#[test]
fn flagd_evaluator_suite() {
    let load = |name| FlagSet::load(&gherkin::flags(name)).unwrap();
    let operators = load("jsonlogic-operators-flags.json");
    let general = load("testkit-flags.json");
    gherkin::run(true, |ask| {
        let flags = if ask.operators { &operators } else { &general };
        let context = Value::Object(ask.context.clone());
        match flags.evaluate(ask.key, &context, 1_700_000_000) {
            Ok(e) => Answer {
                value: e.value.cloned(),
                reason: e.reason.as_str().into(),
                error: String::new(),
                metadata: e.metadata.clone(),
            },
            Err(e) => {
                Answer { reason: "ERROR".into(), error: e.code().into(), ..Default::default() }
            }
        }
    });
}
