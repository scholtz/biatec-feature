//! Results of evaluations in memory (docs/PROVIDERS.md, section 7). It knows nothing of the
//! flags: whoever loads other flags clears it.

use std::collections::{BTreeMap, HashMap};

use serde_json::{Map, Value};

use crate::flags::{Answer, Kind};

/// A longer context is rarely repeated, and would fill the memory.
const MAX_KEY: usize = 4096;
const MAX_DEPTH: usize = 32;

pub(crate) type Key = (Kind, String, String);

#[derive(Debug)]
pub(crate) struct Cache {
    max: usize,
    /// By key, with the moment of the last use.
    entries: HashMap<Key, (u64, Answer)>,
    /// By the moment of the last use: the first one is the next to be dropped.
    used: BTreeMap<u64, Key>,
    moment: u64,
}

/// Writes `value` with the names of maps sorted, or gives up at the first limit.
fn write(value: &Value, text: &mut String, depth: usize) -> bool {
    match value {
        Value::Object(map) => depth < MAX_DEPTH && write_map(map, text, depth),
        Value::Array(items) => {
            if depth >= MAX_DEPTH {
                return false;
            }
            text.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    text.push(',');
                }
                if !write(item, text, depth + 1) {
                    return false;
                }
            }
            text.push(']');
            text.len() <= MAX_KEY
        }
        Value::String(s) if s.len() > MAX_KEY => false,
        other => {
            text.push_str(&other.to_string());
            text.len() <= MAX_KEY
        }
    }
}

fn write_map(map: &Map<String, Value>, text: &mut String, depth: usize) -> bool {
    // Another crate of the application may keep the order of insertion in serde_json.
    let mut names: Vec<&String> = map.keys().collect();
    names.sort_unstable();
    text.push('{');
    for (index, name) in names.into_iter().enumerate() {
        if index > 0 {
            text.push(',');
        }
        if name.len() > MAX_KEY {
            return false;
        }
        text.push_str(&Value::from(name.as_str()).to_string());
        text.push(':');
        if text.len() > MAX_KEY || !write(&map[name], text, depth + 1) {
            return false;
        }
    }
    text.push('}');
    text.len() <= MAX_KEY
}

impl Cache {
    pub fn new(max: usize) -> Self {
        Self { max, entries: HashMap::new(), used: BTreeMap::new(), moment: 0 }
    }

    /// What an evaluation is kept under, or nothing if it cannot be kept.
    pub fn key(kind: Kind, flag: &str, context: &Map<String, Value>) -> Option<Key> {
        let mut text = String::new();
        write_map(context, &mut text, 0).then(|| (kind, flag.to_owned(), text))
    }

    pub fn get(&mut self, key: &Key) -> Option<Answer> {
        let (moment, answer) = self.entries.get_mut(key)?;
        self.used.remove(moment);
        self.moment += 1;
        *moment = self.moment;
        self.used.insert(self.moment, key.clone());
        Some(answer.clone())
    }

    pub fn set(&mut self, key: Key, answer: Answer) {
        if self.max == 0 {
            return;
        }
        if let Some((moment, _)) = self.entries.remove(&key) {
            self.used.remove(&moment);
        } else if self.entries.len() >= self.max
            && let Some((_, oldest)) = self.used.pop_first()
        {
            self.entries.remove(&oldest);
        }
        self.moment += 1;
        self.used.insert(self.moment, key.clone());
        self.entries.insert(key, (self.moment, answer));
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.used.clear();
    }
}

#[cfg(test)]
mod tests {
    use biatec_engine::Reason;
    use serde_json::json;

    use super::*;

    fn context(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    fn key(value: Value) -> Option<Key> {
        Cache::key(Kind::Boolean, "f", &context(value))
    }

    fn answer(n: i64) -> Answer {
        Answer {
            value: Some(n.into()),
            variant: Some("v".into()),
            reason: Reason::Static,
            metadata: Map::new(),
            cached: false,
        }
    }

    #[test]
    fn writes_the_context_canonically() {
        let text =
            key(json!({ "b": [1, "x", null, true, {}], "a": { "d": 1, "c": 2.5 } })).unwrap().2;
        assert_eq!(text, r#"{"a":{"c":2.5,"d":1},"b":[1,"x",null,true,{}]}"#);
    }

    #[test]
    fn does_not_keep_long_or_deep_contexts() {
        assert!(key(json!({ "a": "x".repeat(4087) })).is_some());
        assert!(key(json!({ "a": "x".repeat(4089) })).is_none());
        assert!(key(json!({ "a": "x".repeat(5000) })).is_none());
        assert!(key(json!({ "x".repeat(5000): 1 })).is_none());
        assert!(key(json!({ "a": vec![1; 3000] })).is_none());
        assert!(key(json!({ "a": "\"".repeat(3000) })).is_none());
        let nested = |levels: usize, list: bool| {
            let mut value = json!(1);
            for _ in 0..levels {
                value = if list { json!([value]) } else { json!({ "a": value }) };
            }
            key(json!({ "a": value }))
        };
        for list in [true, false] {
            assert!(nested(31, list).is_some(), "32 levels with the context");
            assert!(nested(32, list).is_none(), "33 levels");
        }
    }

    #[test]
    fn drops_the_one_that_was_not_used_the_longest() {
        let mut cache = Cache::new(2);
        let keys: Vec<Key> = (0..3).map(|i| key(json!({ "i": i })).unwrap()).collect();
        cache.set(keys[0].clone(), answer(0));
        cache.set(keys[1].clone(), answer(1));
        assert_eq!(cache.get(&keys[0]), Some(answer(0)));
        cache.set(keys[2].clone(), answer(2));
        assert_eq!(cache.get(&keys[1]), None);
        cache.set(keys[2].clone(), answer(3));
        assert_eq!(cache.get(&keys[0]), Some(answer(0)));
        assert_eq!(cache.get(&keys[2]), Some(answer(3)));
        cache.clear();
        assert_eq!(cache.get(&keys[0]), None);
        let mut none = Cache::new(0);
        none.set(keys[0].clone(), answer(0));
        assert_eq!(none.get(&keys[0]), None);
    }
}
