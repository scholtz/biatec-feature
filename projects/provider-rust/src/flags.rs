//! The flags in use: the engine of the edge, with the limits of the WebAssembly module that the
//! providers of other languages run (docs/ENGINE-WASM.md), so that all of them answer alike.

use std::collections::{HashMap, HashSet};

use biatec_engine::{FlagSet, LoadOptions, Reason};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

const MAX_EXPANDED_BYTES: usize = 200 * 1024 * 1024;
const MAX_METADATA_BYTES: usize = 64 * 1024 * 1024;

/// Operators whose answer depends only on their arguments. `var` is looked at for what it reads.
const PURE: &[&str] = &[
    "var",
    "missing",
    "missing_some",
    "if",
    "==",
    "===",
    "!=",
    "!==",
    "!",
    "!!",
    "or",
    "and",
    ">",
    ">=",
    "<",
    "<=",
    "max",
    "min",
    "+",
    "-",
    "*",
    "/",
    "%",
    "map",
    "filter",
    "reduce",
    "all",
    "none",
    "some",
    "merge",
    "in",
    "cat",
    "substr",
    "log",
    "starts_with",
    "ends_with",
    "sem_ver",
    "fractional",
    "resolve",
];

/// The type that an evaluation asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Kind {
    /// Only the shared vectors of the engine ask for it.
    #[cfg_attr(not(test), allow(dead_code))]
    Any,
    Boolean,
    String,
    Integer,
    Float,
    Object,
}

impl Kind {
    fn accepts(self, value: &Value) -> bool {
        match self {
            Self::Any => true,
            Self::Boolean => value.is_boolean(),
            Self::String => value.is_string(),
            Self::Float => value.is_number(),
            // As the edge: a whole number that fits in 64 bits.
            Self::Integer => whole(value).is_some(),
            Self::Object => value.is_object(),
        }
    }
}

/// The number as an integer, when it is one. It is never cut.
pub(crate) fn whole(value: &Value) -> Option<i64> {
    value.as_i64().or_else(|| {
        value
            .as_f64()
            .filter(|f| f.fract() == 0.0 && *f >= i64::MIN as f64 && *f < i64::MAX as f64)
            .filter(|_| !value.is_u64())
            .map(|f| f as i64)
    })
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Answer {
    /// `None`: the application uses its own default.
    pub value: Option<Value>,
    pub variant: Option<String>,
    pub reason: Reason,
    pub metadata: Map<String, Value>,
    /// Given from the cache of the provider.
    pub cached: bool,
}

impl Answer {
    pub fn reason_cached(&mut self) {
        self.cached = true;
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Failed {
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Default)]
pub(crate) struct Flags {
    set: FlagSet,
    /// Flags whose targeting may answer differently for the same context.
    timed: HashSet<String>,
    /// Which version of the flag set this is, for observability.
    version: String,
}

impl Flags {
    /// The flags of a definition, and the keys that differ from those of `previous`.
    ///
    /// `cache` tells whether answers are kept, which is when it matters what depends on time.
    pub fn load(
        previous: Option<&Self>,
        text: &str,
        cache: bool,
    ) -> Result<(Self, Vec<String>), String> {
        let options = LoadOptions {
            keep_provider_markers: true,
            max_expanded: MAX_EXPANDED_BYTES,
            max_metadata: MAX_METADATA_BYTES,
        };
        let set = FlagSet::load_with(text, options).map_err(|e| e.to_string())?;
        for (flag, error) in set.invalid() {
            log::warn!("Biatec Feature: flag '{flag}' cannot be used: {error}");
        }
        let empty = FlagSet::default();
        let changed = set.changed_keys(previous.map_or(&empty, |p| &p.set));
        let mut timed = HashSet::new();
        if cache && let Ok(definition) = serde_json::from_str(text) {
            // A flag that cannot be used is never answered, so it is not looked at.
            let invalid = set.invalid().map(|(key, _)| key).collect();
            timed = time_dependent(&definition, &invalid);
        }
        let version =
            Sha256::digest(text.as_bytes())[..8].iter().map(|b| format!("{b:02x}")).collect();
        Ok((Self { set, timed, version }, changed))
    }

    /// Whether the same context always gives the same answer, until other flags are loaded.
    pub fn cacheable(&self, key: &str) -> bool {
        !self.timed.contains(key)
    }

    /// `now` is the unix time in seconds.
    pub fn evaluate(
        &self,
        key: &str,
        kind: Kind,
        context: Map<String, Value>,
        now: i64,
    ) -> Result<Answer, Failed> {
        let mut context = Value::Object(context);
        whole_numbers(&mut context);
        let evaluation = self
            .set
            .evaluate(key, &context, now)
            .map_err(|e| Failed { code: e.code(), message: e.to_string() })?;
        if evaluation.value.is_some_and(|value| !kind.accepts(value)) {
            return Err(Failed {
                code: "TYPE_MISMATCH",
                message: format!("flag '{key}' has another type"),
            });
        }
        let mut metadata = evaluation.metadata.clone();
        if metadata.contains_key("flagSetId") && !metadata.contains_key("version") {
            metadata.insert("version".into(), self.version.clone().into());
        }
        Ok(Answer {
            value: evaluation.value.cloned(),
            variant: evaluation.variant.map(str::to_owned),
            reason: evaluation.reason,
            metadata,
            cached: false,
        })
    }
}

/// Turns `1.0` into `1`, as the edge does with the context of flagd providers.
fn whole_numbers(value: &mut Value) {
    match value {
        Value::Number(n) if n.is_f64() => {
            if let Some(f) = n.as_f64().filter(|f| f.fract() == 0.0 && f.abs() < 9.0e15) {
                *value = Value::from(f as i64);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(whole_numbers),
        Value::Object(map) => map.values_mut().for_each(whole_numbers),
        _ => {}
    }
}

/// The flags whose targeting reads the time, a name that is only known when it runs, or uses an
/// operator that is not known here, which could do either (docs/PROVIDERS.md, section 7).
fn time_dependent(definition: &Value, skip: &HashSet<&str>) -> HashSet<String> {
    let empty = Map::new();
    let evaluators = definition["$evaluators"].as_object().unwrap_or(&empty);
    // Each evaluator is looked at once, whatever the number of paths that lead to it.
    let mut known = HashMap::new();
    definition["flags"]
        .as_object()
        .unwrap_or(&empty)
        .iter()
        .filter(|(key, flag)| {
            !skip.contains(key.as_str()) && timed(&flag["targeting"], evaluators, &mut known)
        })
        .map(|(key, _)| key.clone())
        .collect()
}

fn fixed_name(name: Option<&Value>) -> bool {
    match name {
        Some(Value::Number(_)) => true,
        Some(Value::String(name)) => {
            !name.is_empty() && (!name.starts_with("$flagd") || name == "$flagd.flagKey")
        }
        _ => false,
    }
}

fn timed<'a>(
    node: &'a Value,
    evaluators: &'a Map<String, Value>,
    known: &mut HashMap<&'a str, bool>,
) -> bool {
    match node {
        Value::Array(items) => items.iter().any(|item| timed(item, evaluators, known)),
        Value::Object(map) => map.iter().any(|(operator, argument)| match operator.as_str() {
            "var" => match argument {
                Value::Array(items) => {
                    !fixed_name(items.first())
                        || items.iter().skip(1).any(|item| timed(item, evaluators, known))
                }
                name => !fixed_name(Some(name)),
            },
            "$ref" if argument.is_string() => {
                let name = argument.as_str().unwrap_or_default();
                if let Some(&answer) = known.get(name) {
                    return answer;
                }
                // A circle reads nothing by itself.
                known.insert(name, false);
                let answer =
                    evaluators.get(name).is_some_and(|rule| timed(rule, evaluators, known));
                known.insert(name, answer);
                answer
            }
            operator => !PURE.contains(&operator) || timed(argument, evaluators, known),
        }),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// The contract of every host of the engine, `projects/engine-wasm/tests/vectors.json`,
    /// run with the code of this provider.
    #[test]
    fn shared_vectors_of_the_engine() {
        // Not in the published crate, which has no tests.
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../engine-wasm/tests/vectors.json");
        let vectors: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(vectors["abi"], 1);
        let mut steps = 0;
        for suite in vectors["suites"].as_array().unwrap() {
            let mut flags: Option<Flags> = None;
            for (index, step) in suite["steps"].as_array().unwrap().iter().enumerate() {
                let expect = &step["expect"];
                let actual = if let Some(document) = step.get("load") {
                    load(&mut flags, &document.to_string())
                } else if let Some(text) = step.get("loadText") {
                    load(&mut flags, text.as_str().unwrap())
                } else if let Some(request) = step.get("evaluate") {
                    evaluate(flags.as_ref(), &request.to_string())
                } else if let Some(text) = step.get("evaluateText") {
                    evaluate(flags.as_ref(), text.as_str().unwrap())
                } else {
                    panic!("a step of another kind: {step}")
                };
                assert!(
                    same(&actual, expect),
                    "{} step {index}: {actual} is not {expect}",
                    suite["name"]
                );
                steps += 1;
            }
        }
        assert!(steps > 500, "only {steps} steps");
    }

    /// Numbers are compared by their value.
    fn same(a: &Value, b: &Value) -> bool {
        match (a, b) {
            (Value::Number(a), Value::Number(b)) => a == b || a.as_f64() == b.as_f64(),
            (Value::Array(a), Value::Array(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b))
            }
            (Value::Object(a), Value::Object(b)) => {
                a.len() == b.len() && a.iter().all(|(k, v)| b.get(k).is_some_and(|w| same(v, w)))
            }
            _ => a == b,
        }
    }

    fn load(flags: &mut Option<Flags>, text: &str) -> Value {
        match Flags::load(flags.as_ref(), text, true) {
            Ok((loaded, changed)) => {
                let mut invalid: Vec<&str> = loaded.set.invalid().map(|(key, _)| key).collect();
                invalid.sort_unstable();
                let answer = json!({ "changed": changed, "invalid": invalid, "metadata": loaded.set.metadata });
                *flags = Some(loaded);
                answer
            }
            Err(_) => json!({ "error": "PARSE_ERROR" }),
        }
    }

    /// The answer of the engine as the module writes it, so that `version`, which the provider
    /// adds to the metadata, is taken out again.
    fn evaluate(flags: Option<&Flags>, request: &str) -> Value {
        #[derive(serde::Deserialize)]
        struct Request {
            flag: String,
            #[serde(default, rename = "type")]
            kind: Option<String>,
            #[serde(default)]
            context: Value,
            now: i64,
        }
        let failed =
            |code: &str| json!({ "reason": "ERROR", "errorCode": code, "flagMetadata": {} });
        let Ok(request) = serde_json::from_str::<Request>(request) else {
            return failed("GENERAL");
        };
        let kind = match request.kind.as_deref() {
            None | Some("any") => Kind::Any,
            Some("boolean") => Kind::Boolean,
            Some("string") => Kind::String,
            Some("integer") => Kind::Integer,
            Some("float" | "number") => Kind::Float,
            Some("object") => Kind::Object,
            Some(_) => return failed("GENERAL"),
        };
        let context = match request.context {
            Value::Null => Map::new(),
            Value::Object(map) => map,
            _ => return failed("INVALID_CONTEXT"),
        };
        let Some(flags) = flags else { return failed("PROVIDER_NOT_READY") };
        match flags.evaluate(&request.flag, kind, context, request.now) {
            Err(e) => failed(e.code),
            Ok(mut answer) => {
                if answer.metadata.get("version") == Some(&flags.version.clone().into()) {
                    answer.metadata.remove("version");
                }
                let mut json =
                    json!({ "reason": answer.reason.as_str(), "flagMetadata": answer.metadata });
                if let Some(value) = answer.value {
                    json["value"] = value;
                }
                if let Some(variant) = answer.variant {
                    json["variant"] = variant.into();
                }
                json
            }
        }
    }

    #[test]
    fn integers_are_not_cut() {
        assert_eq!(whole(&json!(2.0)), Some(2));
        assert_eq!(whole(&json!(2.5)), None);
        assert_eq!(whole(&json!(-3)), Some(-3));
        assert_eq!(whole(&json!(u64::MAX)), None);
        assert_eq!(whole(&json!(1e300)), None);
    }

    #[test]
    fn knows_which_targeting_may_read_the_time() {
        let definition = json!({
            "$evaluators": {
                "time": { ">": [{ "var": "$flagd.timestamp" }, 1] },
                "circle": { "$ref": "circle" },
                "through": { "$ref": "time" }
            },
            "flags": {
                "plain": {},
                "name": { "targeting": { "var": "a" } },
                "index": { "targeting": { "var": [1, "x"] } },
                "key": { "targeting": { "var": "$flagd.flagKey" } },
                "circle": { "targeting": { "$ref": "circle" } },
                "missing": { "targeting": { "$ref": "nothing" } },
                "timestamp": { "targeting": { "var": "$flagd.timestamp" } },
                "ref": { "targeting": { "if": [{ "$ref": "through" }, "a", "b"] } },
                "ref2": { "targeting": { "$ref": "time" } },
                "empty": { "targeting": { "var": "" } },
                "list": { "targeting": { "var": [] } },
                "computed": { "targeting": { "var": { "cat": ["a"] } } },
                "default": { "targeting": { "var": ["a", { "var": "$flagd" }] } },
                "unknown": { "targeting": { "now": [] } }
            }
        });
        let mut found: Vec<String> =
            time_dependent(&definition, &HashSet::new()).into_iter().collect();
        found.sort();
        assert_eq!(
            found,
            ["computed", "default", "empty", "list", "ref", "ref2", "timestamp", "unknown"]
        );
        assert!(time_dependent(&json!(null), &HashSet::new()).is_empty());
        assert!(!time_dependent(&definition, &HashSet::from(["timestamp"])).contains("timestamp"));
    }

    /// Without the memory of what was seen this would take 2^60 steps.
    #[test]
    fn looks_at_each_evaluator_once() {
        let mut evaluators = Map::new();
        for i in 0..60 {
            let next = json!({ "$ref": format!("e{}", i + 1) });
            evaluators.insert(format!("e{i}"), json!({ "and": [next, next] }));
        }
        evaluators.insert("e60".into(), json!({ "var": "a" }));
        let definition = json!({
            "$evaluators": evaluators, "flags": { "f": { "targeting": { "$ref": "e0" } } }
        });
        assert!(time_dependent(&definition, &HashSet::new()).is_empty());
    }

    #[test]
    fn looks_for_the_time_only_for_the_cache() {
        let text = json!({ "flags": { "f": {
            "state": "ENABLED", "variants": { "a": 1 }, "defaultVariant": "a",
            "targeting": { "if": [{ "var": "$flagd.timestamp" }, "a", "a"] }
        } } })
        .to_string();
        assert!(Flags::load(None, &text, false).unwrap().0.cacheable("f"));
        assert!(!Flags::load(None, &text, true).unwrap().0.cacheable("f"));
    }
}
