//! The reason of an answer. `reasons-vectors.json` is also run by the tests of `projects/provider-js`:
//! the provider for Node.js has to say `SPLIT` where the edge says it.

use biatec_engine::FlagSet;
use serde_json::{Value, json};

#[test]
fn reasons_match_the_vectors() {
    let doc: Value = serde_json::from_str(include_str!("reasons-vectors.json")).unwrap();
    let flags = FlagSet::parse(&doc["definition"].to_string()).unwrap();
    let cases = doc["cases"].as_array().unwrap();
    // Every flag of the definition has a case, or a new pattern would pass unchecked.
    for key in doc["definition"]["flags"].as_object().unwrap().keys() {
        assert!(cases.iter().any(|case| case["flag"] == *key), "no case for {key}");
    }
    let mut wrong = Vec::new();
    for case in cases {
        let (key, context) = (case["flag"].as_str().unwrap(), &case["context"]);
        let result = flags.evaluate(key, context, 0).unwrap();
        let actual = json!({
            "value": result.value.cloned().unwrap_or(Value::Null),
            "variant": result.variant.map_or(Value::Null, |v| json!(v)),
            "reason": result.reason.as_str(),
        });
        if actual != case["expect"] {
            wrong.push(format!("{key} {context}: expected {}, got {actual}", case["expect"]));
        }
    }
    assert!(wrong.is_empty(), "{} differ:\n{}", wrong.len(), wrong.join("\n"));
}
