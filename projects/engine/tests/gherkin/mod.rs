//! Reads and runs the scenarios of the public flagd evaluator conformance suite, which
//! `node scripts/fetch-conformance.mjs` downloads. The tests of the engine and of the edge
//! run it, each with its own way to evaluate a flag.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

/// Expected values of superseded bucketing algorithms. flagd hashes the CBOR
/// encoding since October 2026 and the suite has no examples for it yet.
/// `tests/bucketing.rs` covers the current algorithm.
const EXCLUDED_TAGS: &[&str] = &["@fractional-v1", "@fractional-v2"];

pub fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.conformance/evaluator")
}

/// The text of one of the two sets of flags of the suite.
pub fn flags(name: &str) -> String {
    fs::read_to_string(root().join("flags").join(name))
        .expect("conformance suite is missing, run: node scripts/fetch-conformance.mjs")
}

/// What a step asks to evaluate.
pub struct Ask<'a> {
    /// Which set of flags: the one of the operators of JSON Logic, or the general one.
    pub operators: bool,
    /// `Boolean`, `String`, `Integer`, `Float` or `Object`.
    /// The engine has no types, only the edge reads it.
    #[allow(dead_code)]
    pub kind: &'a str,
    pub key: &'a str,
    pub context: &'a Map<String, Value>,
}

/// What an application hears.
#[derive(Default)]
pub struct Answer {
    /// `None` when the application takes its default value.
    pub value: Option<Value>,
    pub reason: String,
    pub error: String,
    pub metadata: Map<String, Value>,
}

fn typed(kind: &str, text: &str) -> Value {
    let text = text.replace("\\\"", "\"");
    match kind {
        "Boolean" => json!(text == "true"),
        "Integer" => json!(text.parse::<i64>().unwrap()),
        "Float" => json!(text.parse::<f64>().unwrap()),
        "Object" => serde_json::from_str(&text).unwrap(),
        _ => json!(text),
    }
}

/// Quoted arguments of a step. Escaped quotes belong to the argument.
fn quoted(step: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current: Option<String> = None;
    let mut previous = ' ';
    for c in step.chars() {
        match (&mut current, c) {
            (None, '"') => current = Some(String::new()),
            (Some(_), '"') if previous != '\\' => out.extend(current.take()),
            (Some(s), c) => s.push(c),
            _ => {}
        }
        previous = c;
    }
    out
}

fn cells(line: &str) -> Vec<String> {
    line.trim().trim_matches('|').split('|').map(|c| c.trim().to_owned()).collect()
}

#[derive(Default)]
struct World {
    operators: bool,
    kind: String,
    key: String,
    default: Value,
    context: Map<String, Value>,
    answer: Answer,
}

impl World {
    fn step(
        &mut self,
        evaluate: &mut impl FnMut(Ask) -> Answer,
        step: &str,
        table: &[Vec<String>],
    ) -> Result<(), String> {
        let args = quoted(step);
        // Numbers by their value: `10` and `10.0` are the same JSON number.
        let check = |name: &str, actual: Value, expected: Value| {
            let equal = match (actual.as_f64(), expected.as_f64()) {
                (Some(a), Some(b)) => a == b,
                _ => actual == expected,
            };
            if equal { Ok(()) } else { Err(format!("{name}: expected {expected}, got {actual}")) }
        };
        if step == "an evaluator" {
        } else if step.contains("-flag with key") {
            let kind = step.split("-flag with key").next().unwrap();
            self.kind = kind.trim_start_matches("a ").to_owned();
            self.key = args[0].clone();
            self.default = typed(&self.kind, &args[1]);
        } else if step.starts_with("a context containing a key") {
            self.context.insert(args[0].clone(), typed(&args[1], &args[2]));
        } else if step.starts_with("a context containing a nested property") {
            self.context.insert(args[0].clone(), json!({ args[1].clone(): args[2].clone() }));
        } else if step.starts_with("a context containing a targeting key") {
            self.context.insert("targetingKey".into(), json!(args[0]));
        } else if step == "the flag was evaluated with details" {
            self.answer = evaluate(Ask {
                operators: self.operators,
                kind: &self.kind,
                key: &self.key,
                context: &self.context,
            });
        } else if step.starts_with("the resolved details value should be") {
            let value = self.answer.value.clone().unwrap_or_else(|| self.default.clone());
            check("value", value, typed(&self.kind, &args[0]))?;
        } else if step.starts_with("the reason should be") {
            check("reason", json!(self.answer.reason), json!(args[0]))?;
        } else if step.starts_with("the error-code should be") {
            check("error", json!(self.answer.error), json!(args[0]))?;
        } else if step == "the resolved metadata is empty" {
            check("metadata", json!(self.answer.metadata), json!({}))?;
        } else if step == "the resolved metadata should contain" {
            for row in &table[1..] {
                check(&row[0], self.answer.metadata[&row[0]].clone(), typed(&row[1], &row[2]))?;
            }
        } else {
            return Err(format!("unknown step: {step}"));
        }
        Ok(())
    }
}

type Steps = Vec<(String, Vec<Vec<String>>)>;

#[derive(Default)]
struct Scenario {
    name: String,
    skip: bool,
    steps: Steps,
    examples: Vec<HashMap<String, String>>,
    outline: bool,
}

fn parse(text: &str) -> (Steps, Vec<Scenario>) {
    let mut background = Steps::new();
    let mut scenarios: Vec<Scenario> = Vec::new();
    let (mut in_background, mut in_examples, mut skip) = (false, false, false);
    let mut header: Option<Vec<String>> = None;
    let mut tags: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let excluded = |tags: &mut Vec<String>| {
            std::mem::take(tags).iter().any(|t| EXCLUDED_TAGS.contains(&t.as_str()))
        };
        if line.starts_with('@') {
            tags.extend(line.split_whitespace().map(str::to_owned));
        } else if line.starts_with("Feature:") {
            tags.clear();
        } else if line.starts_with("Background:") {
            in_background = true;
        } else if line.starts_with("Scenario") {
            (in_background, in_examples) = (false, false);
            scenarios.push(Scenario {
                name: line.to_owned(),
                skip: excluded(&mut tags),
                outline: line.starts_with("Scenario Outline"),
                ..Default::default()
            });
        } else if line.starts_with("Examples:") {
            in_examples = true;
            header = None;
            skip = excluded(&mut tags);
        } else if line.starts_with('|') {
            let row = cells(line);
            if in_examples {
                match &header {
                    None => header = Some(row),
                    Some(h) if !skip => {
                        let example = h.iter().cloned().zip(row).collect();
                        scenarios.last_mut().unwrap().examples.push(example);
                    }
                    Some(_) => {}
                }
            } else {
                let steps = &mut scenarios.last_mut().unwrap().steps;
                steps.last_mut().unwrap().1.push(row);
            }
        } else if let Some((word, step)) = line.split_once(' ')
            && ["Given", "When", "Then", "And", "But"].contains(&word)
        {
            let steps = match scenarios.last_mut() {
                Some(s) if !in_background => &mut s.steps,
                _ => &mut background,
            };
            steps.push((step.to_owned(), vec![]));
        }
    }
    (background, scenarios)
}

/// Runs every example of the suite that is not left out, and returns how many ran. With
/// `without_types`, the examples that expect a mismatch of types are not among them.
pub fn run(without_types: bool, mut evaluate: impl FnMut(Ask) -> Answer) -> usize {
    let (mut run, mut skipped, mut failures) = (0, 0, Vec::new());
    for file in fs::read_dir(root().join("gherkin")).unwrap() {
        let path = file.unwrap().path();
        let operators = path.ends_with("jsonlogic-operators.feature");
        let (background, scenarios) = parse(&fs::read_to_string(&path).unwrap());
        for scenario in scenarios.into_iter().filter(|s| !s.skip) {
            let examples = match scenario.outline {
                true => scenario.examples,
                false => vec![HashMap::new()],
            };
            for example in examples {
                let steps: Vec<_> = background
                    .iter()
                    .chain(&scenario.steps)
                    .map(|(step, table)| {
                        let fill =
                            |s: String, (k, v): (&String, &String)| s.replace(&format!("<{k}>"), v);
                        (example.iter().fold(step.clone(), fill), table)
                    })
                    .collect();
                if without_types && steps.iter().any(|(s, _)| s.contains("\"TYPE_MISMATCH\"")) {
                    skipped += 1;
                    continue;
                }
                run += 1;
                let mut world = World { operators, ..Default::default() };
                for (step, table) in steps {
                    if let Err(e) = world.step(&mut evaluate, &step, table) {
                        let file = path.file_name().unwrap().to_string_lossy();
                        failures.push(format!("{file} {} {example:?}\n    {e}", scenario.name));
                        break;
                    }
                }
            }
        }
    }
    println!("{run} conformance examples, {skipped} left to who knows the types");
    assert!(run > 140, "only {run} examples were found");
    assert!(failures.is_empty(), "{} of {run} failed:\n{}", failures.len(), failures.join("\n"));
    assert_eq!(skipped > 0, without_types, "the suite has examples of mismatched types");
    run
}
