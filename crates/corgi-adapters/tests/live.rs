//! Release validation only. Never run as part of the ordinary test suite.
#![cfg(all(target_os = "macos", not(feature = "fixture-providers")))]
use corgi_adapters::{Outcome, Provider, TerminationUnknown, run};

fn arithmetic(provider: Provider) {
    assert!(
        std::env::var("CORGI_LIVE_LOGIN").as_deref() == Ok("1"),
        "explicit login opt-in required"
    );
    let scratch = tempfile::tempdir_in("/tmp").unwrap();
    match run(
        provider,
        false,
        "What is 2 + 3? Put just the decimal digit in report.",
        scratch.path(),
        || false,
    ) {
        Ok(Outcome::Completed { report, tasks, .. }) if report.trim() == "5" && tasks.is_empty() => (),
        Ok(_) => panic!("missing or unexpected arithmetic answer"),
        Err(e) if e.is::<TerminationUnknown>() => panic!("unconfirmed teardown, stop and inspect"),
        Err(e) => panic!("{e}"),
    }
}

#[test]
#[ignore = "uses local Codex login and inference"]
fn codex() {
    arithmetic(Provider::Codex);
}
#[test]
#[ignore = "uses local Claude login and inference"]
fn claude() {
    arithmetic(Provider::Claude);
}
#[test]
#[ignore = "uses local Pi login and inference"]
fn pi() {
    arithmetic(Provider::Pi);
}
