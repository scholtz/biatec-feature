//! The engine of the edge for in-process providers, as a WebAssembly module
//! without imports. The host side is described in `docs/ENGINE-WASM.md`.
//!
//! Everything but the boundary to the host is here, and safe.

#[cfg(target_arch = "wasm32")]
mod ffi;

use biatec_engine::{Evaluation, FlagSet, LoadOptions};
use serde::Deserialize;
use serde_json::{Map, Value, json};

/// Version of the exports and of the JSON they take and return. It changes when
/// a host written for the version before would not work.
pub const ABI_VERSION: u32 = 1;
/// Largest input the module takes: twice the largest definition, and little enough
/// that no context takes an instance to 1 GiB.
pub const MAX_INPUT_BYTES: usize = 4 * 1024 * 1024;
/// Far lower than the limit of the edge, so that an instance stays below 1 GiB,
/// which hosts can set as its cap: the flags before are kept while new ones are
/// loaded.
const MAX_EXPANDED_BYTES: usize = 200 * 1024 * 1024;
const MAX_METADATA_BYTES: usize = 64 * 1024 * 1024;

/// One instance: the flags in use.
#[derive(Default)]
pub struct Engine(Option<FlagSet>);

#[derive(Deserialize)]
struct Request {
    flag: String,
    #[serde(default, rename = "type")]
    kind: Kind,
    #[serde(default)]
    context: Value,
    /// Unix time in seconds.
    now: i64,
}

#[derive(Deserialize, Default, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Kind {
    #[default]
    Any,
    Boolean,
    String,
    Number,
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
            Self::Number | Self::Float => value.is_number(),
            // As the edge: a whole number that fits in 64 bits.
            Self::Integer => {
                value.is_i64()
                    || value.as_f64().is_some_and(|f| {
                        f.fract() == 0.0 && f >= i64::MIN as f64 && f < i64::MAX as f64
                    })
            }
            // As the edge for flagd providers: a list is no object.
            Self::Object => value.is_object(),
        }
    }
}

impl Engine {
    /// Takes a flag definition document. The flags before stay in use when it
    /// cannot be loaded.
    pub fn load(&mut self, definition: &[u8]) -> Vec<u8> {
        let options = LoadOptions {
            keep_provider_markers: true,
            max_expanded: MAX_EXPANDED_BYTES,
            max_metadata: MAX_METADATA_BYTES,
        };
        let loaded = std::str::from_utf8(definition)
            .map_err(|e| e.to_string())
            .and_then(|text| FlagSet::load_with(text, options).map_err(|e| e.to_string()));
        let answer = match loaded {
            Ok(set) => {
                let changed = set.changed_keys(self.0.as_ref().unwrap_or(&FlagSet::default()));
                let invalid: Map<String, Value> = set
                    .invalid()
                    .map(|(key, error)| (key.to_owned(), error.to_string().into()))
                    .collect();
                let answer =
                    json!({ "changed": changed, "invalid": invalid, "metadata": set.metadata });
                self.0 = Some(set);
                answer
            }
            Err(message) => {
                json!({ "error": { "code": "PARSE_ERROR", "message": message } })
            }
        };
        answer.to_string().into_bytes()
    }

    /// Takes `{"flag", "type"?, "context"?, "now"}`.
    pub fn evaluate(&self, request: &[u8]) -> Vec<u8> {
        self.answer(request).to_string().into_bytes()
    }

    fn answer(&self, request: &[u8]) -> Value {
        let mut request: Request = match serde_json::from_slice(request) {
            Ok(request) => request,
            Err(e) => return error("GENERAL", format!("invalid request: {e}")),
        };
        if request.context.is_null() {
            request.context = Value::Object(Map::new());
        }
        whole_numbers(&mut request.context);
        if !request.context.is_object() {
            return error("INVALID_CONTEXT", "the context must be an object".into());
        }
        let Some(flags) = &self.0 else {
            return error("PROVIDER_NOT_READY", "no flags are loaded".into());
        };
        match flags.evaluate(&request.flag, &request.context, request.now) {
            Err(e) => error(e.code(), e.to_string()),
            Ok(Evaluation { value: Some(value), .. }) if !request.kind.accepts(value) => {
                error("TYPE_MISMATCH", format!("flag '{}' has another type", request.flag))
            }
            Ok(evaluation) => {
                let mut answer = json!({
                    "reason": evaluation.reason.as_str(),
                    "flagMetadata": evaluation.metadata,
                });
                // Without a value the application uses its own default.
                if let Some(value) = evaluation.value {
                    answer["value"] = value.clone();
                }
                if let Some(variant) = evaluation.variant {
                    answer["variant"] = variant.into();
                }
                answer
            }
        }
    }
}

/// Turns `1.0` into `1`, as the edge does with the context of flagd providers,
/// so that a rule answers the same here: `{"var": "x"}` names the variant `1`,
/// not `1.0`.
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

fn error(code: &str, message: String) -> Value {
    json!({ "reason": "ERROR", "errorCode": code, "errorMessage": message, "flagMetadata": {} })
}
