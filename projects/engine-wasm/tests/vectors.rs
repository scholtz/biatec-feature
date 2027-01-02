//! The vectors that the host in every language runs, here without the module.

use biatec_engine_wasm::Engine;
use serde_json::{Value, json};

fn parse(answer: Vec<u8>) -> Value {
    serde_json::from_slice(&answer).unwrap()
}

/// Numbers count by their value: `3.0` is `3`.
fn numbers(value: &mut Value) {
    match value {
        Value::Number(n) => {
            if let Some(f) = n.as_f64().filter(|f| n.is_f64() && f.fract() == 0.0) {
                *value = json!(f as i64);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(numbers),
        Value::Object(map) => map.values_mut().for_each(numbers),
        _ => {}
    }
}

/// An answer as the vectors write it: without texts for people.
fn comparable(mut answer: Value) -> Value {
    let map = answer.as_object_mut().unwrap();
    map.remove("errorMessage");
    if let Some(error) = map.get("error") {
        return json!({ "error": error["code"] });
    }
    if let Some(invalid) = map.get("invalid") {
        let keys: Vec<&String> = invalid.as_object().unwrap().keys().collect();
        answer["invalid"] = json!(keys);
    }
    answer
}

#[test]
fn shared_vectors() {
    let vectors: Value = serde_json::from_str(include_str!("vectors.json")).unwrap();
    assert_eq!(vectors["abi"], biatec_engine_wasm::ABI_VERSION);
    let mut wrong = Vec::new();
    for suite in vectors["suites"].as_array().unwrap() {
        let mut engine = Engine::default();
        for (index, step) in suite["steps"].as_array().unwrap().iter().enumerate() {
            let answer = if let Some(definition) = step.get("load") {
                engine.load(definition.to_string().as_bytes())
            } else if let Some(text) = step["loadText"].as_str() {
                engine.load(text.as_bytes())
            } else if let Some(text) = step["evaluateText"].as_str() {
                engine.evaluate(text.as_bytes())
            } else {
                engine.evaluate(step["evaluate"].to_string().as_bytes())
            };
            let mut actual = comparable(parse(answer));
            numbers(&mut actual);
            if actual != step["expect"] {
                wrong.push(format!(
                    "{} #{index}: expected {}, got {actual}",
                    suite["name"], step["expect"]
                ));
            }
        }
    }
    assert!(wrong.is_empty(), "{} differ:\n{}", wrong.len(), wrong.join("\n"));
}

#[test]
fn a_request_that_cannot_be_read_is_an_error() {
    let mut engine = Engine::default();
    for request in [&b""[..], b"{", b"[]", b"{\"flag\":\"a\"}", b"\xff"] {
        assert_eq!(parse(engine.evaluate(request))["errorCode"], "GENERAL");
    }
    assert_eq!(
        parse(engine.evaluate(br#"{"flag":"a","type":"date","now":0}"#))["errorCode"],
        "GENERAL"
    );
    assert_eq!(parse(engine.load(b"\xff"))["error"]["code"], "PARSE_ERROR");
}

#[test]
fn hostile_metadata_and_rules_make_flags_invalid() {
    let mut engine = Engine::default();
    let flags: serde_json::Map<String, Value> = (0..5_000)
        .map(|i| (i.to_string(), json!({"state": "ENABLED", "variants": {"a": 1}})))
        .collect();
    let document = json!({"flags": flags, "metadata": {"long": "x".repeat(1_000_000)}});
    let answer = parse(engine.load(document.to_string().as_bytes()));
    let invalid = answer["invalid"].as_object().unwrap().len();
    assert!((4_800..5_000).contains(&invalid), "{invalid}");
}

#[test]
fn long_names_are_counted_and_cut() {
    let long = "ж".repeat(450_000);
    let flags = |targeting: Value| -> serde_json::Map<String, Value> {
        (0..5_000)
            .map(|i| {
                let flag =
                    json!({"state": "ENABLED", "variants": {"a": 1}, "targeting": targeting});
                (i.to_string(), flag)
            })
            .collect()
    };
    let mut nested = serde_json::Map::new();
    nested.insert(long.clone(), json!(1));
    let mut engine = Engine::default();
    let document = json!({"flags": flags(Value::Null), "metadata": {"a": [{"b": nested}]}});
    let answer = parse(engine.load(document.to_string().as_bytes()));
    assert!(answer["invalid"].as_object().unwrap().len() > 4_800);

    for evaluator in [json!(nested), json!({"$ref": long})] {
        let document =
            json!({"flags": flags(json!({"$ref": "e"})), "$evaluators": {"e": evaluator}});
        let answer = parse(engine.load(document.to_string().as_bytes()));
        let invalid = answer["invalid"].as_object().unwrap();
        assert_eq!(invalid.len(), 5_000);
        assert!(invalid.values().all(|message| message.as_str().unwrap().len() < 300));
    }
}
