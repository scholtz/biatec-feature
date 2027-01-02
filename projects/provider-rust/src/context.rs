//! Between the evaluation context of the SDK and the JSON that the engine reads.

use std::collections::HashMap;
use std::sync::Arc;

use open_feature::{EvaluationContext, EvaluationContextFieldValue, StructValue, Value as OfValue};
use serde_json::{Map, Number, Value};
use time::OffsetDateTime;

const TARGETING_KEY: &str = "targetingKey";
const MAX_DEPTH: usize = 128;

/// The context as JSON, and whether the JSON says all of it. It does not for a value that JSON
/// cannot hold, and then the evaluation is not cached.
pub(crate) fn to_json(context: &EvaluationContext) -> (Map<String, Value>, bool) {
    let mut faithful = true;
    let mut map: Map<String, Value> = context
        .custom_fields
        .iter()
        .map(|(name, value)| (name.clone(), field(value, 0, &mut faithful)))
        .collect();
    if let Some(key) = &context.targeting_key {
        map.insert(TARGETING_KEY.to_owned(), key.clone().into());
    }
    (map, faithful)
}

fn number(value: f64, faithful: &mut bool) -> Value {
    Number::from_f64(value).map_or_else(
        || {
            *faithful = false;
            Value::Null
        },
        Value::Number,
    )
}

/// ISO 8601 in UTC with milliseconds, which is what date conditions compare.
fn date(value: OffsetDateTime, faithful: &mut bool) -> Value {
    let Some(at) = value.checked_to_offset(time::UtcOffset::UTC) else {
        *faithful = false;
        return Value::Null;
    };
    let year = at.year();
    // As ECMAScript writes years outside of four digits.
    let year = match year {
        0..=9999 => format!("{year:04}"),
        _ => format!("{year:+07}"),
    };
    format!(
        "{year}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second(),
        at.millisecond()
    )
    .into()
}

fn field(value: &EvaluationContextFieldValue, depth: usize, faithful: &mut bool) -> Value {
    match value {
        EvaluationContextFieldValue::Bool(b) => (*b).into(),
        EvaluationContextFieldValue::Int(i) => (*i).into(),
        EvaluationContextFieldValue::Float(f) => number(*f, faithful),
        EvaluationContextFieldValue::String(s) => s.clone().into(),
        EvaluationContextFieldValue::DateTime(at) => date(*at, faithful),
        EvaluationContextFieldValue::Struct(any) => structure(any.as_ref(), depth + 1, faithful),
    }
}

/// A structure of the SDK is `Any`: these types are read, others are `null`.
fn structure(any: &(dyn std::any::Any + Send + Sync), depth: usize, faithful: &mut bool) -> Value {
    if depth > MAX_DEPTH {
        *faithful = false;
        return Value::Null;
    }
    if let Some(value) = any.downcast_ref::<Value>() {
        value.clone()
    } else if let Some(value) = any.downcast_ref::<OfValue>() {
        of_value(value, depth, faithful)
    } else if let Some(value) = any.downcast_ref::<StructValue>() {
        of_struct(value, depth, faithful)
    } else if let Some(value) = any.downcast_ref::<EvaluationContextFieldValue>() {
        field(value, depth, faithful)
    } else if let Some(items) = any.downcast_ref::<Vec<EvaluationContextFieldValue>>() {
        items.iter().map(|item| field(item, depth, faithful)).collect()
    } else if let Some(map) = any.downcast_ref::<HashMap<String, EvaluationContextFieldValue>>() {
        Value::Object(map.iter().map(|(k, v)| (k.clone(), field(v, depth, faithful))).collect())
    } else {
        *faithful = false;
        Value::Null
    }
}

fn of_struct(value: &StructValue, depth: usize, faithful: &mut bool) -> Value {
    Value::Object(
        value.fields.iter().map(|(k, v)| (k.clone(), of_value(v, depth + 1, faithful))).collect(),
    )
}

fn of_value(value: &OfValue, depth: usize, faithful: &mut bool) -> Value {
    if depth > MAX_DEPTH {
        *faithful = false;
        return Value::Null;
    }
    match value {
        OfValue::Bool(b) => (*b).into(),
        OfValue::Int(i) => (*i).into(),
        OfValue::Float(f) => number(*f, faithful),
        OfValue::String(s) => s.clone().into(),
        OfValue::Array(items) => {
            items.iter().map(|item| of_value(item, depth + 1, faithful)).collect()
        }
        OfValue::Struct(value) => of_struct(value, depth, faithful),
    }
}

/// The context with the values of the edge on top of it: the edge wins.
pub(crate) fn overlay(context: &EvaluationContext, edge: &Map<String, Value>) -> EvaluationContext {
    let mut merged = context.clone();
    for (name, value) in edge {
        match value {
            Value::String(key) if name == TARGETING_KEY => {
                merged.targeting_key = Some(key.clone());
            }
            _ => {
                merged.add_custom_field(name.clone(), to_field(value));
            }
        }
    }
    merged
}

fn to_field(value: &Value) -> EvaluationContextFieldValue {
    match value {
        Value::Bool(b) => EvaluationContextFieldValue::Bool(*b),
        Value::Number(n) => n.as_i64().map_or_else(
            || EvaluationContextFieldValue::Float(n.as_f64().unwrap_or_default()),
            EvaluationContextFieldValue::Int,
        ),
        Value::String(s) => EvaluationContextFieldValue::String(s.clone()),
        other => EvaluationContextFieldValue::Struct(Arc::new(other.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_every_kind_of_field() {
        let at = OffsetDateTime::from_unix_timestamp_nanos(1_798_902_245_007_000_000)
            .unwrap()
            .to_offset(time::UtcOffset::from_hms(2, 0, 0).unwrap());
        let mut inner = StructValue::default();
        inner.add_field("list", OfValue::Array(vec![OfValue::Int(1), OfValue::Float(1.5)]));
        inner.add_field("yes", OfValue::Bool(true));
        inner.add_field("name", OfValue::String("a".into()));
        let map: HashMap<String, EvaluationContextFieldValue> =
            [("at".to_owned(), at.into())].into();
        let context = EvaluationContext::default()
            .with_targeting_key("u")
            .with_custom_field("targetingKey", "ignored")
            .with_custom_field("at", at)
            .with_custom_field("b", true)
            .with_custom_field("f", 2.5)
            .with_custom_field("s", EvaluationContextFieldValue::new_struct(inner))
            .with_custom_field("v", EvaluationContextFieldValue::new_struct(OfValue::Int(3)))
            .with_custom_field(
                "j",
                EvaluationContextFieldValue::new_struct(serde_json::json!([null])),
            )
            .with_custom_field("m", EvaluationContextFieldValue::new_struct(map))
            .with_custom_field(
                "l",
                EvaluationContextFieldValue::new_struct(vec![EvaluationContextFieldValue::Int(1)]),
            )
            .with_custom_field(
                "w",
                EvaluationContextFieldValue::new_struct(EvaluationContextFieldValue::Int(9)),
            );
        let (json, faithful) = to_json(&context);
        assert!(faithful);
        let text = "2027-01-02T15:04:05.007Z";
        assert_eq!(
            Value::Object(json),
            serde_json::json!({
                "targetingKey": "u", "at": text, "b": true, "f": 2.5, "v": 3, "j": [null],
                "s": { "list": [1, 1.5], "yes": true, "name": "a" }, "m": { "at": text },
                "l": [1], "w": 9
            })
        );
    }

    #[test]
    fn says_when_something_is_lost() {
        struct Opaque;
        for value in [
            EvaluationContextFieldValue::Float(f64::NAN),
            EvaluationContextFieldValue::new_struct(Opaque),
            EvaluationContextFieldValue::new_struct(OfValue::Float(f64::INFINITY)),
        ] {
            let (json, faithful) =
                to_json(&EvaluationContext::default().with_custom_field("x", value));
            assert!(!faithful);
            assert_eq!(json["x"], Value::Null);
        }
        let mut deep = OfValue::Int(1);
        for _ in 0..200 {
            deep = OfValue::Array(vec![deep]);
        }
        let mut nested = EvaluationContextFieldValue::Int(1);
        for _ in 0..200 {
            nested = EvaluationContextFieldValue::new_struct(nested);
        }
        for value in [EvaluationContextFieldValue::new_struct(deep), nested] {
            assert!(!to_json(&EvaluationContext::default().with_custom_field("x", value)).1);
        }
        let early = time::Date::from_calendar_date(-1, time::Month::January, 1).unwrap();
        let (json, _) = to_json(
            &EvaluationContext::default().with_custom_field("x", early.midnight().assume_utc()),
        );
        assert_eq!(json["x"], "-000001-01-01T00:00:00.000Z");
    }

    #[test]
    fn the_edge_wins() {
        let context = EvaluationContext::default()
            .with_targeting_key("app")
            .with_custom_field("region", "us")
            .with_custom_field("plan", "pro");
        let edge = serde_json::json!({
            "targetingKey": "edge", "region": "eu", "n": 1, "f": 1.5, "b": false, "o": { "a": 1 }
        });
        let merged = overlay(&context, edge.as_object().unwrap());
        assert_eq!(merged.targeting_key.as_deref(), Some("edge"));
        let (json, faithful) = to_json(&merged);
        assert!(faithful);
        assert_eq!(
            Value::Object(json),
            serde_json::json!({
                "targetingKey": "edge", "region": "eu", "plan": "pro", "n": 1, "f": 1.5,
                "b": false, "o": { "a": 1 }
            })
        );
    }
}
