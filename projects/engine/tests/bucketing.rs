//! Bucketing must match the published flagd providers. Otherwise a user could
//! see one variant through OFREP and another through in-process evaluation.

use biatec_engine::FlagSet;
use serde_json::{Value, json};

#[test]
fn matches_published_flagd_provider() {
    let doc: Value = serde_json::from_str(include_str!("bucketing-vectors.json")).unwrap();
    let flags = FlagSet::parse(&doc["definition"].to_string()).unwrap();
    let vectors = doc["vectors"].as_array().unwrap();
    assert!(vectors.len() > 300);
    let mut wrong = Vec::new();
    for vector in vectors {
        let (key, unit) = (vector[0].as_str().unwrap(), &vector[1]);
        let context = json!({"targetingKey": unit, "unit": unit});
        let actual = flags.evaluate(key, &context, 0).unwrap().value.unwrap();
        if actual != &vector[2] {
            wrong.push(format!("{key} {unit}: expected {}, got {actual}", vector[2]));
        }
    }
    assert!(wrong.is_empty(), "{} differ:\n{}", wrong.len(), wrong.join("\n"));
}
