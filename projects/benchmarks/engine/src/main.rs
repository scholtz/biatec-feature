//! Scenarios U1 to U7 of the suite of the flagd project:
//! https://github.com/open-feature/flagd-evaluator/blob/main/benchmarks/shared/SPEC.md
//! Prints one JSON line for each scenario and engine.

use std::hint::black_box;
use std::sync::Barrier;
use std::time::{Duration, Instant};

use biatec_engine::FlagSet;
use flagd_evaluator::{FlagEvaluator, ValidationMode};
use serde_json::{Value, json};

const FLAGS: &str = include_str!("../../flags.json");
const SAMPLES: usize = 21;
const SAMPLE_TIME: Duration = Duration::from_millis(100);

fn small() -> Value {
    json!({
        "environment": "production", "service": "checkout", "targetingKey": "user-123",
        "tier": "premium", "role": "admin", "region": "us-east", "score": 85,
    })
}

fn large() -> Value {
    let mut context = small();
    for i in 0..100 {
        context[format!("attr_{i}")] = match i % 4 {
            0 => json!(format!("value-{i}")),
            1 => json!(i * 7),
            2 => json!(i % 2 == 0),
            _ => json!(f64::from(i) * 1.5),
        };
    }
    context
}

/// Nanoseconds for one of `count` evaluations on each of `threads` threads.
fn sample(threads: usize, count: u64, evaluate: &(dyn Fn() + Sync)) -> f64 {
    let run = || {
        for _ in 0..count {
            evaluate();
        }
    };
    if threads == 1 {
        let start = Instant::now();
        run();
        return start.elapsed().as_nanos() as f64 / count as f64;
    }
    let ready = Barrier::new(threads + 1);
    let elapsed = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    // Builds the evaluator of this thread, which must not count.
                    evaluate();
                    ready.wait();
                    run();
                })
            })
            .collect();
        ready.wait();
        let start = Instant::now();
        for worker in workers {
            worker.join().unwrap();
        }
        start.elapsed()
    });
    elapsed.as_nanos() as f64 / count as f64
}

fn main() {
    let ours = FlagSet::parse(FLAGS).unwrap();
    // The evaluator of flagd cannot be shared by threads; each has its own, as in its own suite.
    thread_local! {
        static FLAGD: FlagEvaluator = {
            let mut evaluator = FlagEvaluator::new(ValidationMode::Strict);
            assert!(evaluator.update_state(FLAGS).success);
            evaluator
        };
    }
    let mut with_version = small();
    with_version["appVersion"] = json!("2.4.1");
    let scenarios = [
        ("U1", "simple-bool", json!({"environment": "production", "service": "checkout"}), 1),
        ("U2", "targeted-access", small(), 1),
        ("U3", "targeted-access", large(), 1),
        ("U4", "ab-test", small(), 1),
        ("U5", "semver-gate", with_version, 1),
        ("U6", "targeted-access", small(), 4),
        ("U7", "targeted-access", large(), 16),
    ];
    for (id, flag, context, threads) in &scenarios {
        let now = 1_800_000_000;
        let expected = ours.evaluate(flag, context, now).unwrap().value.cloned().unwrap();
        let other = FLAGD.with(|f| f.evaluate_flag(flag, context).value);
        assert_eq!(expected, other, "{id}: the engines disagree");

        let biatec = || {
            black_box(ours.evaluate(black_box(flag), black_box(context), now)).unwrap();
        };
        let flagd = || {
            FLAGD.with(|f| black_box(f.evaluate_flag(black_box(flag), black_box(context))));
        };
        let engines: [(&str, &(dyn Fn() + Sync)); 2] =
            [("biatec", &biatec), ("flagd-evaluator", &flagd)];
        let counts = engines.map(|(_, evaluate)| {
            let warm = sample(*threads, 200_000, evaluate);
            (SAMPLE_TIME.as_nanos() as f64 / warm) as u64
        });
        // Alternating, so that a change of the clock speed affects both.
        let mut times = [Vec::new(), Vec::new()];
        for _ in 0..SAMPLES {
            for (i, (_, evaluate)) in engines.iter().enumerate() {
                times[i].push(sample(*threads, counts[i], *evaluate));
            }
        }
        for (i, (engine, _)) in engines.iter().enumerate() {
            times[i].sort_by(f64::total_cmp);
            // Other programs on the computer only make a sample slower, so the best one says most.
            let (best, median) = (times[i][0], times[i][SAMPLES / 2]);
            println!(
                "{}",
                json!({"scenario": id, "engine": engine, "threads": threads, "best_ns": best, "median_ns": median})
            );
        }
    }
}
