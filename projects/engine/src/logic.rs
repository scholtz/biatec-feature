//! JsonLogic interpreter with the flagd operators.

use std::borrow::Cow;
use std::cell::Cell;
use std::cmp::Ordering;

use semver::Version;
use serde_json::{Map, Number, Value};

use crate::bucketing::fractional;
use crate::{RuleError, short};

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

/// Steps of one evaluation. A small rule can otherwise repeat work without an
/// end, for example with loops in loops.
pub const MAX_STEPS: u64 = 500_000;
/// Deepest value that a loop may build. Dropping a value uses the stack.
const MAX_VALUE_DEPTH: usize = 256;

/// Inlines `$ref`s and rejects rules that could not be evaluated safely.
///
/// Every reference copies its target. `budget` is the memory in bytes that is
/// left for the result.
pub fn prepare(
    rule: &Value,
    evaluators: &Map<String, Value>,
    budget: &mut usize,
) -> Result<Value, RuleError> {
    prepare_at(rule, evaluators, 0, budget)
}

/// Rough memory of a value without its children.
fn memory(value: &Value) -> usize {
    match value {
        Value::String(text) => 32 + text.len(),
        // A map allocates room for several entries.
        Value::Object(_) => 700,
        _ => 32,
    }
}

/// Rough memory of a value with everything in it.
pub fn memory_of(value: &Value) -> usize {
    memory(value)
        + match value {
            Value::Array(items) => items.iter().map(memory_of).sum(),
            Value::Object(map) => map.values().map(memory_of).sum(),
            _ => 0,
        }
}

fn prepare_at(
    rule: &Value,
    refs: &Map<String, Value>,
    depth: usize,
    budget: &mut usize,
) -> Result<Value, RuleError> {
    if depth > MAX_DEPTH {
        return Err(RuleError::TooDeep);
    }
    *budget = budget.checked_sub(memory(rule)).ok_or(RuleError::TooLarge)?;
    match rule {
        Value::Array(items) => items
            .iter()
            .map(|i| prepare_at(i, refs, depth + 1, budget))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Value::Object(map) => {
            if let Some(name) = map.get("$ref").and_then(Value::as_str) {
                let target =
                    refs.get(name).ok_or_else(|| RuleError::UnknownEvaluator(short(name)))?;
                return prepare_at(target, refs, depth + 1, budget);
            }
            let mut entries = map.iter();
            let (Some((op, args)), None) = (entries.next(), entries.next()) else {
                return Err(RuleError::NotOneOperator);
            };
            if !OPERATORS.contains(&op.as_str()) {
                return Err(RuleError::UnknownOperator(short(op)));
            }
            let mut out = Map::new();
            out.insert(op.clone(), prepare_at(args, refs, depth + 1, budget)?);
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
    /// Steps that are left. Without any, everything is null.
    steps: &'a Cell<u64>,
}

/// `None` if the rule needs too many steps. `left` is what all rules of a
/// request may use together.
pub fn evaluate(
    rule: &Value,
    context: &Value,
    flag_key: &str,
    now: i64,
    left: &mut u64,
) -> Option<Value> {
    evaluate_with_split(rule, context, flag_key, now, left).map(|(value, _)| value)
}

/// Also tells whether a percentage split took part in the result.
pub fn evaluate_with_split(
    rule: &Value,
    context: &Value,
    flag_key: &str,
    now: i64,
    left: &mut u64,
) -> Option<(Value, bool)> {
    let limit = MAX_STEPS.min(*left);
    let (split, steps) = (Cell::new(false), Cell::new(limit));
    let scope = Scope { data: context, flag_key, now, split: &split, steps: &steps };
    let value = scope.take(scope.eval(rule));
    *left -= limit - steps.get();
    (steps.get() > 0).then(|| (value, split.get()))
}

/// Steps to copy a value. `None` if it is nested too deep.
fn weight(value: &Value, depth: usize) -> Option<u64> {
    if depth > MAX_VALUE_DEPTH {
        return None;
    }
    Some(match value {
        Value::String(text) => 1 + text.len() as u64 / 16,
        Value::Array(items) => {
            items.iter().try_fold(1, |sum, i| Some(sum + weight(i, depth + 1)?))?
        }
        Value::Object(map) => map.iter().try_fold(1, |sum, (key, v)| {
            Some(sum + 1 + key.len() as u64 / 16 + weight(v, depth + 1)?)
        })?,
        _ => 1,
    })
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
    /// False if there are not enough steps left.
    fn spend(&self, steps: u64) -> bool {
        self.steps.set(self.steps.get().saturating_sub(steps));
        self.steps.get() > 0
    }

    /// An own copy of the value, if there are enough steps left for it.
    fn take(&self, value: Out<'_>) -> Value {
        match value {
            Cow::Owned(value) => value,
            Cow::Borrowed(value) => match weight(value, 0) {
                Some(steps) if self.spend(steps) => value.clone(),
                _ => {
                    self.steps.set(0);
                    Value::Null
                }
            },
        }
    }

    fn eval(&self, rule: &'a Value) -> Out<'a> {
        if !self.spend(1) {
            return own(Value::Null);
        }
        match rule {
            Value::Array(items) => {
                if !self.spend(items.len() as u64 / 16) {
                    return own(Value::Null);
                }
                // Large literal lists are common in `in`; do not copy them.
                if items.iter().all(|i| !i.is_object() && !i.is_array()) {
                    return Cow::Borrowed(rule);
                }
                own(items.iter().map(|i| self.take(self.eval(i))).collect::<Vec<_>>())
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
        // Operators read whole texts, and compare whole lists and objects.
        let compares = matches!(op, "==" | "!=" | "===" | "!==")
            || (op == "in" && (arg(0).is_array() || arg(0).is_object()));
        let work = args.iter().map(|a| match a.as_ref() {
            Value::String(text) => text.len() as u64 / 32,
            value if compares => weight(value, 0).unwrap_or(MAX_STEPS),
            _ => 0,
        });
        if !self.spend(work.sum()) {
            return own(Value::Null);
        }
        match op {
            "var" => self.var(args),
            "missing" => {
                let keys = match arg(0) {
                    Value::Array(_) => match self.take(Cow::Borrowed(arg(0))) {
                        Value::Array(keys) => keys,
                        _ => vec![],
                    },
                    _ => args.iter().map(|a| self.take(Cow::Borrowed(a.as_ref()))).collect(),
                };
                own(self.missing(&keys))
            }
            "missing_some" => {
                // More than fits is more than there are keys, also where `usize` has 32 bits.
                let needed =
                    arg(0).as_u64().map_or(1, |n| usize::try_from(n).unwrap_or(usize::MAX));
                let keys = match self.take(Cow::Borrowed(arg(1))) {
                    Value::Array(keys) => keys,
                    _ => vec![],
                };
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
                    match self.take(item) {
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
                (needle, Value::Array(items)) => {
                    self.spend(items.len() as u64 / 16)
                        && items.iter().any(|i| strict_eq(i, needle))
                }
                (Value::String(needle), Value::String(text)) => text.contains(needle.as_str()),
                _ => false,
            }),
            "cat" => {
                let mut out = String::new();
                for item in &args {
                    // A list can be much longer than the limit of the result.
                    if !weight(item, 0).is_some_and(|steps| self.spend(steps)) {
                        self.steps.set(0);
                        return own(Value::Null);
                    }
                    push_text(&mut out, item);
                    if out.len() > MAX_RESULT_LEN {
                        return own(Value::Null);
                    }
                }
                own(out)
            }
            "substr" if !self.spend(weight(arg(0), 0).unwrap_or(MAX_STEPS)) => own(Value::Null),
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
                // Then the group depends on the targeting key.
                let key = self.data.get("targetingKey");
                let key = key.filter(|_| arg(0).is_array()).and_then(Value::as_str);
                if !self.spend(key.map_or(0, |key| key.len() as u64 / 32)) {
                    return own(Value::Null);
                }
                let args: Vec<Value> = args.into_iter().map(|a| self.take(a)).collect();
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
            let scope = Scope { data: item, ..*self };
            scope.take(scope.eval(rule))
        };
        match op {
            "map" => own(items.iter().map(run).collect::<Vec<_>>()),
            "filter" => own(items
                .iter()
                .filter(|i| truthy(&run(i)))
                .map(|i| self.take(Cow::Borrowed(i)))
                .collect::<Vec<_>>()),
            "all" => own(!items.is_empty() && items.iter().all(|i| truthy(&run(i)))),
            "some" => own(items.iter().any(|i| truthy(&run(i)))),
            "none" => own(!items.iter().any(|i| truthy(&run(i)))),
            _ => {
                let mut acc = list.get(2).map_or(Value::Null, |i| self.take(self.eval(i)));
                for item in items {
                    let current = self.take(Cow::Borrowed(item));
                    let data = serde_json::json!({ "current": current, "accumulator": acc });
                    acc = run(&data);
                    // Each round can wrap the value of the one before.
                    if !weight(&acc, 0).is_some_and(|steps| self.spend(steps)) {
                        self.steps.set(0);
                        return own(Value::Null);
                    }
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
            Some(path) => {
                // A list or an object becomes text as a whole.
                if (path.is_array() || path.is_object())
                    && !weight(path, 0).is_some_and(|steps| self.spend(steps))
                {
                    self.steps.set(0);
                    return own(Value::Null);
                }
                to_text(path)
            }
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

    fn prepare(rule: &Value, refs: &Map<String, Value>) -> Result<Value, RuleError> {
        super::prepare(rule, refs, &mut 100_000_000)
    }

    fn run(rule: Value, data: Value) -> Value {
        try_run(rule, data).unwrap()
    }

    fn try_run(rule: Value, data: Value) -> Option<Value> {
        let rule = prepare(&rule, &Map::new()).unwrap();
        evaluate(&rule, &data, "flag", 1_700_000_000, &mut { MAX_STEPS })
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
    fn references_cannot_grow_without_an_end() {
        // Each evaluator uses the next one twice.
        let mut refs = Map::new();
        for i in 0..20 {
            let next = json!({ "$ref": format!("e{}", i + 1) });
            refs.insert(format!("e{i}"), json!({ "or": [next, next] }));
        }
        refs.insert("e20".into(), json!(true));
        let rule = json!({ "$ref": "e0" });
        assert_eq!(super::prepare(&rule, &refs, &mut 10_000_000), Err(RuleError::TooLarge));
        // The budget covers several rules.
        let (rule, mut budget) = (json!({ "$ref": "e16" }), 50_000);
        assert!(super::prepare(&rule, &refs, &mut budget).is_ok());
        assert!((0..10).any(|_| super::prepare(&rule, &refs, &mut budget).is_err()));
    }

    #[test]
    fn evaluation_has_a_limited_number_of_steps() {
        let list = |n: usize| vec![1; n];
        let twice = json!([{"var": "accumulator"}, {"var": "accumulator"}]);
        let nested = json!([{"var": "accumulator"}, 1]);
        let whole = json!({"map": [{"var": "items"}, {"var": ""}]});
        let mut loops = json!(1);
        for _ in 0..20 {
            loops = json!({"map": [list(100), loops]});
        }
        for rule in [
            json!({"reduce": [list(64), twice, 1]}),
            json!({"reduce": [list(100_000), nested, 1]}),
            json!({"reduce": [list(1_000), {"cat": [{"var": "accumulator"}, "x".repeat(60)]}, ""]}),
            json!({"map": [list(100_000), {"in": [2, list(10_000)]}]}),
            loops,
            json!({"map": [list(50_000), {"in": ["needle", "x".repeat(100_000)]}]}),
            json!({"map": [list(50_000), {"==": ["x".repeat(100_000), "x".repeat(100_000)]}]}),
            json!({"map": [list(50_000), {"sem_ver": ["1".repeat(100_000), "=", "1"]}]}),
            json!({"map": [list(50_000), {"in": [list(1_000), [list(1_000)]]}]}),
            json!({"or": vec![json!({"var": [{"var": "big"}]}); 2_000]}),
            json!({"and": vec![json!({"fractional": [["a", 1]]}); 5_000]}),
        ] {
            assert_eq!(
                try_run(rule, json!({ "big": list(50_000), "targetingKey": "x".repeat(200_000) })),
                None
            );
        }
        let data = json!({"items": list(1_000), "text": "x".repeat(200_000)});
        assert!(try_run(whole, data).is_some());
        // Long lists of a segment are fine.
        assert_eq!(run(json!({"in": [7, (0..200_000).collect::<Vec<_>>()]}), json!({})), true);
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
