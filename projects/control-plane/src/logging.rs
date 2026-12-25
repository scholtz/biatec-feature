use tracing_subscriber::EnvFilter;

/// What the program logs. `wanted` has the form of `RUST_LOG`. Without a usable one, all
/// messages from `info` on. The crates in `quiet` log only when `wanted` names them.
pub fn filter(wanted: &str, quiet: &[&str]) -> EnvFilter {
    let usable = !wanted.trim().is_empty() && EnvFilter::try_new(wanted).is_ok();
    let mut directives = String::from(if usable { wanted } else { "info" });
    for quiet in quiet {
        if !names(&directives, quiet) {
            directives.push_str(&format!(",{quiet}=off"));
        }
    }
    EnvFilter::new(directives)
}

/// Whether a directive is for this whole crate. One for a module or a span of it also works
/// while the rest is off.
fn names(directives: &str, name: &str) -> bool {
    directives.split(',').any(|directive| directive.trim().split('=').next() == Some(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stored_values_are_logged_only_on_purpose() {
        for (wanted, filters) in [
            ("", vec!["info", "driver=off", "pool=off"]),
            // With a mistake.
            ("biatec_control_plane=verbose", vec!["info", "driver=off", "pool=off"]),
            ("debug,driver=warn", vec!["debug", "driver=warn", "pool=off"]),
            ("debug", vec!["debug", "driver=off", "pool=off"]),
            ("info,a::driver=debug", vec!["info", "a::driver=debug", "driver=off", "pool=off"]),
            (
                "info,driver::token=warn",
                vec!["info", "driver::token=warn", "driver=off", "pool=off"],
            ),
            (
                "info,driver[execute]=debug",
                vec!["info", "driver[execute]=debug", "driver=off", "pool=off"],
            ),
        ] {
            let filter = filter(wanted, &["driver", "pool"]).to_string();
            let mut found: Vec<&str> = filter.split(',').collect();
            let mut expected = filters;
            found.sort_unstable();
            expected.sort_unstable();
            assert_eq!(found, expected, "{wanted:?}");
        }
    }
}
