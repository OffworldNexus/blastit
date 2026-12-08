//! The boot-mode → first-view-bound mapping (`blastit_scheduler::FirstViewBound`).
//!
//! Why a unit test and not a real-binary leg: only `blastit dev` may wait for a
//! first view without a bound, and a production boot needs uid 0. No
//! unprivileged real-binary production leg can hold a view's `READY` back: a
//! WSGI view is `READY` as soon as it forks (its app is imported before the
//! fork), and a Node view's `READY` waits on its entry, but a production Node
//! boot needs a Node 22+ install the runner's uid cannot provide. So the mapping
//! is pinned where it is decided, and the document round trip keeps it reaching
//! stage 1.

use blastit_scheduler::FirstViewBound;

use super::{Config, Overrides};

/// The configuration a boot mode builds, or the test fails with its error.
fn built(result: Result<Config, super::ConfigError>, mode: &str) -> Config {
    match result {
        Ok(config) => config,
        Err(error) => panic!("the {mode} configuration does not build: {error}"),
    }
}

#[test]
fn each_boot_mode_sets_its_first_view_bound() {
    let production = built(Config::from_env(None, Overrides::default()), "production");
    let dev = built(Config::for_dev(Overrides::default()), "dev");
    let check = built(Config::for_check(Overrides::default()), "check");
    assert_eq!(production.first_view_bound, FirstViewBound::Bounded);
    assert_eq!(dev.first_view_bound, FirstViewBound::Unbounded);
    assert_eq!(check.first_view_bound, FirstViewBound::Bounded);
}

#[test]
fn the_bound_survives_the_stage_one_document() {
    for (mode, config) in [
        (
            "production",
            built(Config::from_env(None, Overrides::default()), "production"),
        ),
        ("dev", built(Config::for_dev(Overrides::default()), "dev")),
    ] {
        let rebuilt = built(Config::from_json(&config.to_json()), mode);
        assert_eq!(
            rebuilt.first_view_bound, config.first_view_bound,
            "the {mode} bound reaches stage 1 unchanged"
        );
    }
}
