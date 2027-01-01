//! Only the independent provider runner waits on a model. The supervisor
//! validates the same result again when recovering a private receipt.

use anyhow::Result;
use corgi_adapters as adapter;
use corgi_tasks::{
    Job, MAX_LABEL_BYTES, MAX_PLANNED_TASKS, MAX_REPORT_BYTES, MAX_TEXT_BYTES, Observation, Provider, Route,
};
use serde_json::{Value, json};
use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

fn adapter(provider: Provider) -> adapter::Provider {
    match provider {
        Provider::Codex => adapter::Provider::Codex,
        Provider::Claude => adapter::Provider::Claude,
        Provider::Pi => adapter::Provider::Pi,
    }
}

/// Explicit CLI discovery only. A passing version probe does not test authentication.
pub fn providers() -> Value {
    let entries = [Provider::Codex, Provider::Claude, Provider::Pi]
        .map(|provider| discovery(provider, adapter::probe(adapter(provider))));
    json!({"providers":entries})
}

fn discovery(provider: Provider, result: Result<String>) -> Value {
    match result {
        Ok(version) => json!({"provider":provider, "available":true, "version":version, "login_checked":false}),
        Err(error) => json!({"provider":provider, "available":false, "error":message(error)}),
    }
}

fn text(value: &str, max: usize) -> bool {
    value.len() <= max
        && !value.trim().is_empty()
        && !value
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

pub(crate) fn valid_job(job: &Job) -> bool {
    text(&job.text, MAX_TEXT_BYTES)
}

// The adapter contract exposes user-facing diagnostics only. Never include
// the cause chain, raw streams, attempted command or request in a report.
fn message(error: anyhow::Error) -> String {
    let report = error.to_string();
    if text(&report, MAX_REPORT_BYTES) {
        report
    } else {
        "Provider failed without a valid diagnostic".into()
    }
}

fn valid_result(session: &str, report: &str) -> bool {
    (1..=MAX_LABEL_BYTES).contains(&session.len())
        && session
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && text(report, MAX_REPORT_BYTES)
}

pub(crate) fn settled(route: Route, observation: &Observation) -> bool {
    match observation {
        Observation::Planned { session, report, tasks } => {
            route == Route::Lead
                && valid_result(session, report)
                && tasks.len() <= MAX_PLANNED_TASKS
                && tasks.iter().all(|task| text(task, MAX_REPORT_BYTES))
        }
        Observation::Completed { session, report } => route == Route::Direct && valid_result(session, report),
        Observation::Failed { report } => text(report, MAX_REPORT_BYTES),
        _ => false,
    }
}

pub(crate) fn invalid() -> Observation {
    Observation::Failed {
        report: "Provider returned an invalid result for this task".into(),
    }
}

fn outcome(route: Route, response: Result<adapter::Outcome>) -> Observation {
    let observation = match response {
        Err(error) if error.is::<adapter::TerminationUnknown>() => {
            return Observation::Unknown {
                reason: "Provider termination unconfirmed. Inspect this attempt.".into(),
            };
        }
        Err(error) => Observation::Failed { report: message(error) },
        Ok(adapter::Outcome::Cancelled) => return Observation::Cancelled,
        Ok(adapter::Outcome::Completed { session, report, tasks }) => match route {
            Route::Lead => Observation::Planned { session, report, tasks },
            Route::Direct if tasks.is_empty() => Observation::Completed { session, report },
            Route::Direct => return invalid(),
        },
    };
    if settled(route, &observation) {
        observation
    } else {
        invalid()
    }
}

pub(crate) fn run(job: &Job, route: Route, root: &str, mut cancelled: impl FnMut() -> bool) -> Observation {
    if cancelled() {
        return Observation::Cancelled;
    }
    let response = (|| {
        // Ignore TMPDIR, which might point inside the project. Never use the
        // launch directory (it contains private evidence) as provider cwd.
        let tmp = Path::new("/tmp").canonicalize()?;
        anyhow::ensure!(
            !tmp.starts_with(root)
                && !std::env::var_os("HOME")
                    .is_some_and(|home| tmp.starts_with(&home) || Path::new("/tmp").starts_with(home)),
            "Cannot isolate provider working directory"
        );
        let cwd = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(tmp)?;
        // run checks the exact executable's banner with cancellation enabled.
        adapter::run(
            adapter(job.provider),
            route == Route::Lead,
            &job.text,
            cwd.path(),
            cancelled,
        )
    })();
    outcome(route, response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_reports_version_without_claiming_login() {
        assert_eq!(
            discovery(Provider::Pi, Ok("1.12.0".into())),
            json!({"provider":"pi", "available":true, "version":"1.12.0", "login_checked":false})
        );
        let error = anyhow::anyhow!("private cause").context("requires macOS");
        assert_eq!(
            discovery(Provider::Codex, Err(error)),
            json!({"provider":"codex", "available":false, "error":"requires macOS"})
        );
    }

    fn completed(route: Route, session: &str, report: &str, tasks: Vec<String>) -> Observation {
        outcome(
            route,
            Ok(adapter::Outcome::Completed {
                session: session.into(),
                report: report.into(),
                tasks,
            }),
        )
    }

    #[test]
    fn role_is_selected_by_the_reservation_even_with_no_tasks() {
        let session = "A_b-1.2";
        assert!(matches!(
            completed(Route::Lead, session, "Which?", vec![]),
            Observation::Planned { tasks, .. } if tasks.is_empty()
        ));
        assert!(matches!(
            completed(Route::Direct, session, "Done", vec![]),
            Observation::Completed { .. }
        ));
        let limit = "雪".repeat(MAX_REPORT_BYTES / 3) + "!";
        let tasks = vec![limit.clone(); MAX_PLANNED_TASKS];
        assert!(matches!(
            completed(Route::Lead, &"X".repeat(256), &limit, tasks.clone()),
            Observation::Planned { tasks: children, .. } if children == tasks
        ));
        assert_eq!(completed(Route::Direct, session, "Done", tasks), invalid());
    }

    #[test]
    fn reject_the_whole_result_before_publishing_bad_evidence() {
        for id in ["", "a/b", ".. ", "雪", &"a".repeat(257)] {
            assert_eq!(completed(Route::Direct, id, "report", vec![]), invalid());
        }
        for bad in [" \n", "escape\x1b", "nul\0", &"a".repeat(MAX_REPORT_BYTES + 1)] {
            assert_eq!(completed(Route::Direct, "id", bad, vec![]), invalid());
            assert_eq!(
                completed(Route::Lead, "id", "ok", vec!["a".into(), bad.into()]),
                invalid()
            );
        }
        assert_eq!(completed(Route::Lead, "id", "ok", vec!["a".into(); 5]), invalid());
    }

    #[test]
    fn teardown_uncertainty_cannot_become_a_settled_failure() {
        let err = anyhow::Error::new(adapter::TerminationUnknown).context("interrupted");
        assert!(matches!(outcome(Route::Lead, Err(err)), Observation::Unknown { .. }));
        assert_eq!(
            outcome(Route::Direct, Ok(adapter::Outcome::Cancelled)),
            Observation::Cancelled
        );
        let err = anyhow::anyhow!("private cause").context("Provider unavailable");
        assert!(
            matches!(outcome(Route::Direct, Err(err)), Observation::Failed { report } if report == "Provider unavailable")
        );
    }
}
