//! The custom fields of a tracked event. They come from applications, so there are limits,
//! which the edge and the control plane both apply. `@biatec/feature-events` has the same.

use serde_json::{Map, Value};

/// Fields of one event, not counting what is inside them.
pub const MAX_FIELDS: usize = 20;
/// Bytes of the name of a field, at every level.
pub const MAX_NAME: usize = 100;
/// Levels of structures and lists, counting the fields themselves as the first.
pub const MAX_DEPTH: usize = 5;
/// Bytes of all fields of one event as JSON.
pub const MAX_BYTES: usize = 2048;

/// As JSON, empty without fields. `None` when they are beyond the limits.
pub fn write(fields: &Map<String, Value>) -> Option<String> {
    if fields.is_empty() {
        return Some(String::new());
    }
    let fits = fields.len() <= MAX_FIELDS
        && fields.iter().all(|(name, value)| name_fits(name) && value_fits(value, 2));
    if !fits {
        return None;
    }
    serde_json::to_string(fields).ok().filter(|json| json.len() <= MAX_BYTES)
}

/// Whether the text, as a component has sent it, is within the limits.
pub fn valid(json: &str) -> bool {
    json.len() <= MAX_BYTES
        && serde_json::from_str::<Map<String, Value>>(json).is_ok_and(|map| write(&map).is_some())
}

/// PostgreSQL knows no NUL in its JSON.
fn name_fits(name: &str) -> bool {
    name.len() <= MAX_NAME && !name.contains('\0')
}

fn value_fits(value: &Value, depth: usize) -> bool {
    match value {
        Value::String(text) => !text.contains('\0'),
        Value::Array(items) => {
            depth <= MAX_DEPTH && items.iter().all(|item| value_fits(item, depth + 1))
        }
        Value::Object(map) => {
            depth <= MAX_DEPTH
                && map.iter().all(|(name, item)| name_fits(name) && value_fits(item, depth + 1))
        }
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn fields(value: Value) -> Option<String> {
        write(value.as_object().unwrap())
    }

    #[test]
    fn fields_within_the_limits_are_written() {
        assert_eq!(fields(json!({})).as_deref(), Some(""));
        let all = json!({"a": true, "b": "x", "c": 1.5, "d": {"e": [{"f": [1]}]}, "g": null});
        let written = fields(all.clone()).unwrap();
        assert_eq!(serde_json::from_str::<Value>(&written).unwrap(), all);
        assert!(valid(&written));
    }

    #[test]
    fn fields_beyond_the_limits_are_not() {
        let many: Map<_, _> = (0..=MAX_FIELDS).map(|i| (i.to_string(), json!(i))).collect();
        assert_eq!(write(&many), None);
        let long = "x".repeat(MAX_NAME + 1);
        for value in [
            json!({ long.clone(): 1 }),
            json!({"a": { long: 1 }}),
            json!({"a": "x".repeat(MAX_BYTES)}),
            // The sixth level.
            json!({"a": [[[[[1]]]]]}),
            json!({"a": "\0"}),
            json!({"a": {"\0": 1}}),
        ] {
            assert_eq!(fields(value.clone()), None, "{value}");
        }
        assert!(fields(json!({"a": [[[[1]]]]})).is_some());
        assert!(!valid("[1]") && !valid("{") && !valid("{\"a\":\"\\u0000\"}"));
    }
}
