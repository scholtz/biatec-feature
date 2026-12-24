//! JsonLogic interpreter with the flagd operators.

use std::borrow::Cow;
use std::cell::Cell;
use std::cmp::Ordering;

use semver::Version;
use serde_json::{Map, Number, Value};

use crate::RuleError;
use crate::bucketing::fractional;

/// Deepest accepted rule nesting. Bounds recursion during evaluation.
pub const MAX_DEPTH: usize = 64;
/// Longest string or list a rule may build.
const MAX_RESULT_LEN: usize = 64 * 1024;

const OPERATORS: &[&str] = &[
    "var",
    "missing",
    "missing_some",
    "if",
    "?:",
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
    "fractional",
    "sem_ver",
    "starts_with",
    "ends_with",
];

/// Inlines `$ref`s and rejects rules that could not be evaluated safely.
pub fn prepare(rule: &Value, evaluators: &Map<String, Value>) -> Result<Value, RuleError> {
    prepare_at(rule, evaluators, 0)
}

fn prepare_at(rule: &Value, refs: &Map<String, Value>, depth: usize) -> Result<Value, RuleError> {
    if depth > MAX_DEPTH {
        return Err(RuleError::TooDeep);
    }
    match rule {
        Value::Array(items) => items
            .iter()
            .map(|i| prepare_at(i, refs, depth + 1))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Value::Object(map) => {
            if let Some(name) = map.get("$ref").and_then(Value::as_str) {
                let target =
                    refs.get(name).ok_or_else(|| RuleError::UnknownEvaluator(name.to_owned()))?;
                return prepare_at(target, refs, depth + 1);
            }
            let mut entries = map.iter();
            let (Some((op, args)), None) = (entries.next(), entries.next()) else {
                return Err(RuleError::NotOneOperator);
            };
            if !OPERATORS.contains(&op.as_str()) {
                return Err(RuleError::UnknownOperator(op.clone()));
            }
            let mut out = Map::new();
            out.insert(op.clone(), prepare_at(args, refs, depth + 1)?);
            Ok(Value::Object(out))
        }
        literal => Ok(literal.clone()),
    }
}

struct Scope<'a> {
    data: &'a Value,
    flag_key: &'a str,
    now: i64,
    /// Set when a percentage split put the user into a group.
    split: &'a Cell<bool>,
}

pub fn evaluate(rule: &Value, context: &Value, flag_key: &str, now: i64) -> Value {
    evaluate_with_split(rule, context, flag_key, now).0
}

/// Also tells whether a percentage split took part in the result.
pub fn evaluate_with_split(
    rule: &Value,
    context: &Value,
    flag_key: &str,
    now: i64,
) -> (Value, bool) {
    let split = Cell::new(false);
    let value = Scope { data: context, flag_key, now, split: &split }.eval(rule).into_owned();
    (value, split.get())
}

type Out<'a> = Cow<'a, Value>;

fn own<'a>(value: impl Into<Value>) -> Out<'a> {
    Cow::Owned(value.into())
}

fn num<'a>(n: f64) -> Out<'a> {
    // Integral results stay integers so that they print and compare naturally.
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 {
        return own(n as i64);
    }
    Cow::Owned(Number::from_f64(n).map_or(Value::Null, Value::Number))
}

impl<'a> Scope<'a> {
    fn eval(&self, rule: &'a Value) -> Out<'a> {
        match rule {
            Value::Array(items) => {
                // Large literal lists are common in `in`; do not copy them.
                if items.iter().all(|i| !i.is_object() && !i.is_array()) {
                    return Cow::Borrowed(rule);
                }
                own(items.iter().map(|i| self.eval(i).into_owned()).collect::<Vec<_>>())
            }
            Value::Object(map) => match map.iter().next() {
                Some((op, args)) => self.apply(op, args),
                None => Cow::Borrowed(rule),
            },
            literal => Cow::Borrowed(literal),
        }
    }

    fn apply(&self, op: &str, args: &'a Value) -> Out<'a> {
        let list: &'a [Value] = match args {
            Value::Array(items) => items,
            single => std::slice::from_ref(single),
        };
        // Operators that control evaluation of their arguments.
        match op {
            "if" | "?:" => return self.branch(list),
            "and" => {
                let mut last = own(Value::Null);
                for item in list {
                    last = self.eval(item);
                    if !truthy(&last) {
                        break;
                    }
                }
                return last;
            }
            "or" => {
                let mut last = own(Value::Null);
                for item in list {
                    last = self.eval(item);
                    if truthy(&last) {
                        break;
                    }
                }
                return last;
            }
            "map" | "filter" | "reduce" | "all" | "none" | "some" => return self.iterate(op, list),
            _ => {}
        }

        // An operator with a single, non-list argument may produce the list.
        let args: Vec<Out<'a>> = list.iter().map(|i| self.eval(i)).collect();
        let arg = |i: usize| args.get(i).map_or(&Value::Null, |a| a.as_ref());
        match op {
            "var" => self.var(args),
            "missing" => {
                let keys = match arg(0) {
                    Value::Array(keys) => keys.clone(),
                    _ => args.iter().map(|a| a.as_ref().clone()).collect(),
                };
                own(self.missing(&keys))
            }
            "missing_some" => {
                let needed = arg(0).as_u64().unwrap_or(1) as usize;
                let keys = arg(1).as_array().cloned().unwrap_or_default();
                let missing = self.missing(&keys);
                own(if keys.len() - missing.len() >= needed { vec![] } else { missing })
            }
            "==" => own(loose_eq(arg(0), arg(1))),
            "!=" => own(!loose_eq(arg(0), arg(1))),
            "===" => own(strict_eq(arg(0), arg(1))),
            "!==" => own(!strict_eq(arg(0), arg(1))),
            "!" => own(!truthy(arg(0))),
            "!!" => own(truthy(arg(0))),
            "<" | "<=" | ">" | ">=" => {
                let holds = |a: &Value, b: &Value| match (compare(a, b), op) {
                    (Some(o), "<") => o == Ordering::Less,
                    (Some(o), "<=") => o != Ordering::Greater,
                    (Some(o), ">") => o == Ordering::Greater,
                    (Some(o), _) => o != Ordering::Less,
                    (None, _) => false,
                };
                own(args.len() >= 2 && args.windows(2).all(|w| holds(&w[0], &w[1])))
            }
            "+" => fold(&args, 0.0, |a, b| a + b),
            "*" => fold(&args, 1.0, |a, b| a * b),
            "-" if args.len() == 1 => number(arg(0)).map_or(own(Value::Null), |n| num(-n)),
            "-" => binary(arg(0), arg(1), |a, b| a - b),
            "/" => binary(arg(0), arg(1), |a, b| a / b),
            "%" => binary(arg(0), arg(1), |a, b| a % b),
            "max" | "min" if args.is_empty() => own(Value::Null),
            "max" => fold(&args, f64::NEG_INFINITY, f64::max),
            "min" => fold(&args, f64::INFINITY, f64::min),
            "merge" => {
                let mut out = Vec::new();
                for item in args {
                    match item.into_owned() {
                        Value::Array(items) => out.extend(items),
                        other => out.push(other),
                    }
                    if out.len() > MAX_RESULT_LEN {
                        return own(Value::Null);
                    }
                }
                own(out)
            }
            "in" => own(match (arg(0), arg(1)) {
                (needle, Value::Array(items)) => items.iter().any(|i| strict_eq(i, needle)),
                (Value::String(needle), Value::String(text)) => text.contains(needle.as_str()),
                _ => false,
            }),
            "cat" => {
                let mut out = String::new();
                for item in &args {
                    push_text(&mut out, item);
                    if out.len() > MAX_RESULT_LEN {
                        return own(Value::Null);
                    }
                }
                own(out)
            }
            "substr" => own(substr(arg(0), arg(1), args.get(2).map(|a| a.as_ref()))),
            "starts_with" | "ends_with" => match (args.len(), arg(0), arg(1)) {
                (2, Value::String(text), Value::String(part)) if op == "starts_with" => {
                    own(text.starts_with(part.as_str()))
                }
                (2, Value::String(text), Value::String(part)) => own(text.ends_with(part.as_str())),
                _ => own(Value::Null),
            },
            "sem_ver" => own(sem_ver(&args).map_or(Value::Null, Value::Bool)),
            "fractional" => {
                let args: Vec<Value> = args.into_iter().map(Cow::into_owned).collect();
                let group = fractional(&args, self.flag_key, self.data.get("targetingKey"));
                self.split.set(self.split.get() || group.is_some());
                own(group.unwrap_or(Value::Null))
            }
            // Unreachable: `prepare` rejects unknown operators.
            _ => own(Value::Null),
        }
    }

    fn branch(&self, list: &'a [Value]) -> Out<'a> {
        let (pairs, rest) = list.as_chunks::<2>();
        for [condition, result] in pairs {
            if truthy(&self.eval(condition)) {
                return self.eval(result);
            }
        }
        rest.first().map_or(own(Value::Null), |last| self.eval(last))
    }

    fn iterate(&self, op: &str, list: &'a [Value]) -> Out<'a> {
        let (Some(source), Some(rule)) = (list.first(), list.get(1)) else {
            return own(Value::Null);
        };
        let source = self.eval(source);
        let items = source.as_array().map_or(&[][..], Vec::as_slice);
        let run = |item: &Value| {
            let (value, split) = evaluate_with_split(rule, item, self.flag_key, self.now);
            self.split.set(self.split.get() || split);
            value
        };
        match op {
            "map" => own(items.iter().map(run).collect::<Vec<_>>()),
            "filter" => own(items.iter().filter(|i| truthy(&run(i))).cloned().collect::<Vec<_>>()),
            "all" => own(!items.is_empty() && items.iter().all(|i| truthy(&run(i)))),
            "some" => own(items.iter().any(|i| truthy(&run(i)))),
            "none" => own(!items.iter().any(|i| truthy(&run(i)))),
            _ => {
                let mut acc = list.get(2).map_or(Value::Null, |i| self.eval(i).into_owned());
                for item in items {
                    let data = serde_json::json!({ "current": item, "accumulator": acc });
                    acc = run(&data);
                }
                Cow::Owned(acc)
            }
        }
    }

    fn var(&self, mut args: Vec<Out<'a>>) -> Out<'a> {
        let default = if args.len() > 1 { args.swap_remove(1) } else { own(Value::Null) };
        let path = match args.first().map(|a| a.as_ref()) {
            None | Some(Value::Null) => return Cow::Borrowed(self.data),
            Some(Value::String(s)) if s.is_empty() => return Cow::Borrowed(self.data),
            Some(path) => to_text(path),
        };
        self.lookup(&path).filter(|v| !v.is_null()).unwrap_or(default)
    }

    fn lookup(&self, path: &str) -> Option<Out<'a>> {
        match path {
            "$flagd.flagKey" => return Some(own(self.flag_key)),
            "$flagd.timestamp" => return Some(own(self.now)),
            _ => {}
        }
        // Attribute names may contain dots, so an exact match wins.
        if let Some(value) = self.data.get(path) {
            return Some(Cow::Borrowed(value));
        }
        path.split('.')
            .try_fold(self.data, |value, part| match value {
                Value::Object(map) => map.get(part),
                Value::Array(items) => items.get(part.parse::<usize>().ok()?),
                _ => None,
            })
            .map(Cow::Borrowed)
    }

    fn missing(&self, keys: &[Value]) -> Vec<Value> {
        keys.iter()
            .filter(|k| match self.lookup(&to_text(k)) {
                None => true,
                Some(v) => v.is_null() || v.as_str() == Some(""),
            })
            .cloned()
            .collect()
    }
}

pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64() != Some(0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(_) => true,
    }
}

fn number(value: &Value) -> Option<f64> {
    match value {
        Value::Null => Some(0.0),
        Value::Bool(b) => Some(f64::from(u8::from(*b))),
        Value::Number(n) => n.as_f64(),
        Value::String(s) if s.trim().is_empty() => Some(0.0),
        Value::String(s) => s.trim().parse().ok(),
        Value::Array(_) | Value::Object(_) => None,
    }
}

fn fold<'a>(args: &[Out<'_>], start: f64, f: fn(f64, f64) -> f64) -> Out<'a> {
    args.iter().try_fold(start, |acc, a| Some(f(acc, number(a)?))).map_or(own(Value::Null), num)
}

fn binary<'a>(a: &Value, b: &Value, f: fn(f64, f64) -> f64) -> Out<'a> {
    match (number(a), number(b)) {
        (Some(a), Some(b)) => num(f(a, b)),
        _ => own(Value::Null),
    }
}

fn strict_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        _ => a == b,
    }
}

fn loose_eq(a: &Value, b: &Value) -> bool {
    use Value::{Array, Null, Object};
    if std::mem::discriminant(a) == std::mem::discriminant(b) {
        return strict_eq(a, b);
    }
    match (a, b) {
        (Null, _) | (_, Null) | (Array(_) | Object(_), _) | (_, Array(_) | Object(_)) => false,
        _ => matches!((number(a), number(b)), (Some(a), Some(b)) if a == b),
    }
}

fn compare(a: &Value, b: &Value) -> Option<Ordering> {
    if let (Value::String(a), Value::String(b)) = (a, b) {
        return Some(a.cmp(b));
    }
    number(a)?.partial_cmp(&number(b)?)
}

fn push_text(out: &mut String, value: &Value) {
    match value {
        Value::Null => {}
        Value::String(s) => out.push_str(s),
        Value::Number(n) if n.is_f64() => {
            // The same notation as JavaScript, which JsonLogic is defined by.
            let n = n.as_f64().unwrap_or_default();
            out.push_str(&match n.abs() {
                0.0 | 1e-6..1e21 => n.to_string(),
                1e21.. => format!("{n:e}").replace('e', "e+"),
                _ => format!("{n:e}"),
            });
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                push_text(out, item);
            }
        }
        other => out.push_str(&other.to_string()),
    }
}

fn to_text(value: &Value) -> String {
    let mut out = String::new();
    push_text(&mut out, value);
    out
}

fn substr(text: &Value, start: &Value, length: Option<&Value>) -> String {
    let chars: Vec<char> = to_text(text).chars().collect();
    let len = chars.len() as i64;
    let start = start.as_f64().unwrap_or(0.0) as i64;
    let start = if start < 0 { len.saturating_add(start).max(0) } else { start.min(len) };
    let end = match length.and_then(Value::as_f64).map(|l| l as i64) {
        None => len,
        Some(l) if l < 0 => len.saturating_add(l).max(start),
        Some(l) => start.saturating_add(l).min(len),
    };
    chars[start as usize..end as usize].iter().collect()
}

fn sem_ver(args: &[Out<'_>]) -> Option<bool> {
    let [actual, op, target] = args else { return None };
    let (a, b) = (version(actual)?, version(target)?);
    // Build metadata does not take part in precedence.
    let order = (a.major, a.minor, a.patch, &a.pre).cmp(&(b.major, b.minor, b.patch, &b.pre));
    Some(match op.as_str()? {
        "=" => order.is_eq(),
        "!=" => order.is_ne(),
        "<" => order.is_lt(),
        "<=" => order.is_le(),
        ">" => order.is_gt(),
        ">=" => order.is_ge(),
        "^" => a.major == b.major,
        "~" => (a.major, a.minor) == (b.major, b.minor),
        _ => return None,
    })
}

/// Accepts a `v` prefix and partial versions such as `1.2`.
fn version(value: &Value) -> Option<Version> {
    if !value.is_string() && !value.is_number() {
        return None;
    }
    let text = to_text(value);
    let text = text.strip_prefix(['v', 'V']).unwrap_or(&text);
    let numeric = text.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    let full = match text.matches('.').count() {
        0 if numeric => format!("{text}.0.0"),
        1 if numeric => format!("{text}.0"),
        _ => text.to_owned(),
    };
    Version::parse(&full).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(rule: Value, data: Value) -> Value {
        let rule = prepare(&rule, &Map::new()).unwrap();
        evaluate(&rule, &data, "flag", 1_700_000_000)
    }

    #[test]
    fn javascript_like_coercion() {
        assert_eq!(run(json!({"==": [1, "1"]}), json!({})), true);
        assert_eq!(run(json!({"===": [1, "1"]}), json!({})), false);
        assert_eq!(run(json!({"==": [null, 0]}), json!({})), false);
        assert_eq!(run(json!({"<": [1, 2, 3]}), json!({})), true);
        assert_eq!(run(json!({">": ["abc", 1]}), json!({})), false);
        assert_eq!(run(json!({"/": [1, 0]}), json!({})), Value::Null);
    }

    #[test]
    fn iteration_and_nested_access() {
        let data = json!({"items": [{"n": 1}, {"n": 5}], "a": {"b": "x"}, "c.d": 7});
        assert_eq!(
            run(json!({"some": [{"var": "items"}, {">": [{"var": "n"}, 4]}]}), data.clone()),
            true
        );
        assert_eq!(run(json!({"var": "items.1.n"}), data.clone()), 5);
        assert_eq!(run(json!({"var": "c.d"}), data.clone()), 7);
        assert_eq!(run(json!({"var": ["nope", "dflt"]}), data.clone()), "dflt");
        let sum = json!({"reduce": [{"var": "items"}, {"+": [{"var": "accumulator"}, {"var": "current.n"}]}, 0]});
        assert_eq!(run(sum, data), 6);
    }

    #[test]
    fn hostile_rules_are_rejected_or_bounded() {
        let mut deep = json!(true);
        for _ in 0..100 {
            deep = json!({"!": [deep]});
        }
        assert_eq!(prepare(&deep, &Map::new()), Err(RuleError::TooDeep));
        assert!(prepare(&json!({"exec": 1}), &Map::new()).is_err());
        assert!(prepare(&json!({"==": [], "!=": []}), &Map::new()).is_err());

        let refs = json!({"loop": {"!": [{"$ref": "loop"}]}});
        assert!(prepare(&json!({"$ref": "loop"}), refs.as_object().unwrap()).is_err());

        let items = vec![1; 64];
        let double = json!({"reduce": [items, {"cat": [{"var": "accumulator"}, {"var": "accumulator"}]}, "x"]});
        assert_eq!(run(double, json!({})), "");
    }

    #[test]
    fn substr_handles_every_range() {
        for start in -8..8 {
            for len in -8..8 {
                run(json!({"substr": ["žluťa", start, len]}), json!({}));
            }
        }
        assert_eq!(run(json!({"substr": ["jsonlogic", -5]}), json!({})), "logic");
        assert_eq!(run(json!({"substr": ["jsonlogic", 4, -2]}), json!({})), "log");
    }
}
