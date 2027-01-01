//! Decide which observations and controls one core snapshot permits.
//! An address or a zero exit alone is never a completion receipt.

use crate::provider;
use crate::runner::{Evidence, NONCE_LABEL, Outcome, gate};
use corgi_tasks::{ActiveAttempt, Control, Fake, Observation, TaskState};
use hc_proto::Terminal;

#[derive(Default, Debug)]
pub(crate) struct Decision {
    pub observations: Vec<Observation>,
    pub control: Option<Control>,
    pub cleanup: bool,
}

pub(crate) fn unknown(reason: &str) -> Decision {
    Decision {
        observations: vec![Observation::Unknown { reason: reason.into() }],
        ..Decision::default()
    }
}

// hc 0.1.19 starts local IDs with a nonzero decimal digit, then uses
// its full alphabet (t19, t1b, t1c, ...). Names and remote addresses are not IDs.
fn local_terminal_id(address: &str) -> bool {
    matches!(address.as_bytes(), [b't', b'1'..=b'9', rest @ ..]
        if rest.iter().all(|b| b"0123456789bcdfghjkmnpqrstvwxyz".contains(b)))
}

pub(crate) fn decide(active: &ActiveAttempt, terms: &[Terminal], evidence: &Evidence, starting: bool) -> Decision {
    // Legacy queries can also return qualified launches from another store.
    // Never allow a qualified terminal to stand in for an unqualified one.
    let mut matches = terms
        .iter()
        .filter(|t| t.labels.get(NONCE_LABEL) == evidence.manifest.nonce.as_ref());
    let (Some(term), None) = (matches.next(), matches.next()) else {
        return unknown("Missing or duplicate attempt terminal");
    };
    let Ok(labels) = evidence.manifest.labels() else {
        return unknown("Invalid public launch ID");
    };
    let launch = &active.launch;
    let address = &term.address;
    if &evidence.manifest.launch != launch
        || launch.job.is_some() && launch.fake != Fake::Complete
        || !local_terminal_id(address)
        || active.terminal.as_ref().is_some_and(|t| t != address)
        || term.argv != evidence.manifest.argv
        || labels
            .as_object()
            .unwrap()
            .iter()
            .any(|(k, v)| term.labels.get(k).map(String::as_str) != v.as_str())
    {
        return unknown("Conflicting attempt identity");
    }

    let Some(runner) = &evidence.runner else {
        return if starting && term.is_live() && evidence.outcome.is_none() {
            Decision::default()
        } else {
            unknown("Missing runner handshake")
        };
    };
    if runner.token != evidence.manifest.token
        || &runner.terminal != address
        || Some(runner.pid) != term.pid
        || evidence.outcome.as_ref().is_some_and(|msg| &msg.runner != runner)
    {
        return unknown("Runner evidence does not match terminal");
    }

    let cancel = active.control == Some(Control::Cancel);
    let delivered = evidence.control.as_ref().map(|m| m.value);
    if let Some(msg) = &evidence.control
        && (&msg.runner != runner || (delivered != active.control && !(cancel && delivered == gate(launch.fake))))
    {
        return unknown("Conflicting runner control");
    }
    if !cancel && active.control.is_some() && active.control != gate(launch.fake) {
        return unknown("Unexpected attempt control");
    }
    let mut result = Decision::default();
    if !cancel && matches!(active.state, TaskState::Starting | TaskState::Unknown { .. }) {
        result.observations.push(Observation::Running {
            terminal: address.clone(),
        });
    }
    if term.is_live() {
        if evidence.outcome.is_none() {
            if launch.fake == Fake::Approval
                && active.control.is_none()
                && !matches!(active.state, TaskState::Blocked { .. })
            {
                result.observations.push(Observation::Blocked {
                    reason: "Fake runner requests permission".into(),
                    action: "Finish this fake task and publish its report".into(),
                });
            }
            if delivered != active.control {
                result.control = active.control;
            }
        }
        return result;
    }

    if term.state != "finished"
        || term.finished_ms.is_none()
        || !matches!(term.reason.as_deref(), Some("exited" | "killed"))
    {
        return unknown("Runner termination unconfirmed");
    }
    let clean = term.reason.as_deref() == Some("exited") && term.exit_code == Some(0) && term.signal.is_none();
    if launch.job.is_some() {
        // A dead runner alone says nothing about its provider's process
        // group. Only a settled receipt can release a reservation, even
        // when cancellation raced completion or a supervisor restart.
        let Some(Outcome::Provider(observation)) = evidence.outcome.as_ref().map(|m| &m.value) else {
            return unknown("Missing provider receipt");
        };
        if !clean || matches!(observation, Observation::Unknown { .. }) {
            return unknown("Provider termination unconfirmed. Inspect this attempt.");
        }
        let settled = provider::settled(launch.route, observation);
        if cancel && (settled || (*observation == Observation::Cancelled && delivered == active.control)) {
            // When cancellation wins a race the provider's report isn't in SQLite.
            result.cleanup = *observation == Observation::Cancelled;
            result.observations.push(Observation::Cancelled);
        } else if cancel || *observation == Observation::Cancelled {
            return unknown("Conflicting provider cancellation evidence");
        } else if settled {
            result.cleanup = true;
            result.observations.push(observation.clone());
        } else {
            result.observations.push(provider::invalid());
        }
    } else if cancel {
        // A stopped fake can satisfy cancellation without a clean receipt.
        // Keep its files in that case, even though the slot is released.
        result.cleanup = clean
            && delivered == Some(Control::Cancel)
            && evidence.outcome.as_ref().is_some_and(|m| m.value == Outcome::Cancelled);
        result.observations.push(Observation::Cancelled);
    } else if clean
        && evidence.outcome.as_ref().is_some_and(|m| m.value == Outcome::Complete)
        && active.control == gate(launch.fake)
        && delivered == active.control
    {
        result.cleanup = true;
        result.observations.push(Observation::Succeeded {
            report: format!("Fake task {} completed (attempt {})", launch.task.0, launch.attempt.0),
        });
    } else {
        return unknown("No matching completion and clean exit");
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runner::{Handshake, Manifest, Message};
    use corgi_tasks::{AttemptId, Job, Launch, ProjectId, Provider, RequestId, Route, TaskId};

    fn fixture(address: &str) -> (ActiveAttempt, Terminal, Evidence) {
        let launch = Launch {
            project: ProjectId(2),
            request: RequestId(4),
            task: TaskId(6),
            attempt: AttemptId(8),
            root: "/project".into(),
            fake: Fake::Complete,
            route: Route::Direct,
            job: None,
        };
        let runner = Handshake {
            token: "secret".into(),
            terminal: address.into(),
            pid: 731,
        };
        let manifest = Manifest {
            launch: launch.clone(),
            token: runner.token.clone(),
            argv: vec!["runner".into()],
            nonce: None,
        };
        let term = Terminal {
            address: runner.terminal.clone(),
            pid: Some(runner.pid),
            argv: manifest.argv.clone(),
            labels: serde_json::from_value(manifest.labels().unwrap()).unwrap(),
            state: "finished".into(),
            reason: Some("exited".into()),
            exit_code: Some(0),
            finished_ms: Some(321),
            ..Default::default()
        };
        let evidence = Evidence {
            manifest,
            runner: Some(runner.clone()),
            control: None,
            outcome: Some(Message {
                runner,
                value: Outcome::Complete,
            }),
        };
        let active = ActiveAttempt {
            launch,
            state: TaskState::Starting,
            preparing: false,
            terminal: None,
            control: None,
        };
        (active, term, evidence)
    }

    fn ambiguous(d: Decision) {
        assert!(!d.cleanup);
        assert_eq!(d.control, None);
        assert!(matches!(&d.observations[..], [Observation::Unknown { .. }]), "{d:?}");
    }

    fn worker() -> (ActiveAttempt, Terminal, Evidence) {
        let (mut active, mut term, mut evidence) = fixture("t2");
        active.launch.job = Some(Job {
            provider: Provider::Pi,
            text: "private".into(),
        });
        evidence.manifest.launch = active.launch.clone();
        term.labels = serde_json::from_value(evidence.manifest.labels().unwrap()).unwrap();
        evidence.outcome.as_mut().unwrap().value = Outcome::Provider(Observation::Completed {
            session: "session".into(),
            report: "done".into(),
        });
        (active, term, evidence)
    }

    #[test]
    fn private_manifest_round_trips_escaped_limits_without_exposing_input_to_core() {
        use crate::runner::prepare;
        use corgi_tasks::MAX_TEXT_BYTES;
        use std::os::unix::fs::PermissionsExt;

        let (active, _, _) = worker();
        let mut launch = active.launch;
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("attempt-8");
        launch.root = format!("/{}", "\x01".repeat(MAX_TEXT_BYTES - 1));
        launch.job.as_mut().unwrap().text = format!("jobdata{}", "\\".repeat(MAX_TEXT_BYTES - 7));
        let (argv, params) = prepare(&dir, &launch).unwrap();
        assert_eq!(argv[1], "task-provider-runner");
        assert_eq!(params["labels"]["corgi.provider"], "pi");
        assert_eq!(params["labels"]["corgi.role"], "worker");
        assert!(!serde_json::json!([argv, params]).to_string().contains("jobdata"));
        assert_eq!(
            dir.join("launch").metadata().unwrap().permissions().mode() & 0o777,
            0o600
        );
        let core = std::fs::File::open(base.path()).unwrap();
        let (evidence, _) = crate::receipts::Receipts::read(&core, launch.attempt).unwrap();
        assert!(evidence.manifest.launch == launch);
        assert!(evidence.manifest.nonce.is_some());
        assert_eq!(
            params["labels"][NONCE_LABEL],
            evidence.manifest.nonce.as_ref().unwrap().as_str()
        );
        assert!(
            !serde_json::json!([argv, params["labels"]])
                .to_string()
                .contains(&evidence.manifest.token)
        );
        assert!(prepare(&dir, &launch).is_err());
        launch.job.as_mut().unwrap().text.push('!');
        assert!(prepare(&base.path().join("oversized"), &launch).is_err());
    }

    #[test]
    fn only_one_terminal_in_the_manifest_namespace_can_match() {
        let (active, legacy, mut e) = fixture("t2");
        let old = serde_json::to_vec(&e.manifest).unwrap();
        assert!(!String::from_utf8_lossy(&old).contains("nonce"));
        e.manifest = serde_json::from_slice(&old).unwrap();
        let mut qualified = legacy.clone();
        qualified.labels.insert(NONCE_LABEL.into(), "a".repeat(32));
        let both = [legacy.clone(), qualified.clone()];
        assert!(decide(&active, &both, &e, false).cleanup);
        ambiguous(decide(&active, std::slice::from_ref(&qualified), &e, false));

        e.manifest.nonce = Some("a".repeat(32));
        assert!(decide(&active, &both, &e, false).cleanup);
        ambiguous(decide(&active, &[legacy], &e, false));
        ambiguous(decide(&active, &[qualified.clone(), qualified.clone()], &e, false));
        e.manifest.nonce = Some("b".repeat(32));
        ambiguous(decide(&active, &[qualified], &e, false));
        e.manifest.token = "b".repeat(32);
        assert!(e.manifest.selector().is_err());
    }

    #[test]
    fn recovery_requires_the_exact_job_and_revalidates_the_private_result() {
        let (active, term, mut e) = worker();
        let check = |e: &Evidence| decide(&active, std::slice::from_ref(&term), e, false);
        assert!(matches!(
            check(&e).observations.as_slice(),
            [Observation::Running { .. }, Observation::Completed { session, report }] if session == "session" && report == "done"
        ));
        assert!(check(&e).cleanup);
        e.outcome.as_mut().unwrap().value = Outcome::Provider(Observation::Planned {
            session: "session".into(),
            report: "bad".into(),
            tasks: vec!["nested".into()],
        });
        assert!(matches!(
            check(&e).observations.as_slice(),
            [_, Observation::Failed { .. }]
        ));
        assert!(!check(&e).cleanup);
        e.outcome.as_mut().unwrap().value = Outcome::Complete;
        ambiguous(check(&e));
        e.outcome.as_mut().unwrap().value = Outcome::Provider(Observation::Failed { report: "error".into() });
        assert!(check(&e).cleanup);
        e.manifest.launch.job.as_mut().unwrap().text.push('!');
        ambiguous(check(&e));
    }

    #[test]
    fn cancellation_needs_a_settled_provider_and_clean_runner_exit() {
        let (mut active, mut term, mut e) = worker();
        active.state = TaskState::Cancelling;
        active.control = Some(Control::Cancel);
        let check = |t: &Terminal, e: &Evidence| decide(&active, std::slice::from_ref(t), e, false);
        // Completion raced the cancellation before control delivery.
        assert_eq!(check(&term, &e).observations, [Observation::Cancelled]);
        assert!(!check(&term, &e).cleanup);
        let mut receipt = e.outcome.take().unwrap();
        ambiguous(check(&term, &e));
        term.state = "live".into();
        assert_eq!(check(&term, &e).control, Some(Control::Cancel));
        term.state = "finished".into();
        receipt.value = Outcome::Provider(Observation::Cancelled);
        e.outcome = Some(receipt);
        ambiguous(check(&term, &e));
        e.control = Some(Message {
            runner: e.runner.clone().unwrap(),
            value: Control::Cancel,
        });
        assert_eq!(check(&term, &e).observations, [Observation::Cancelled]);
        assert!(check(&term, &e).cleanup);
        term.signal = Some(9);
        ambiguous(check(&term, &e));
        term.signal = None;
        e.outcome.as_mut().unwrap().value = Outcome::Provider(Observation::Unknown {
            reason: "uncertain".into(),
        });
        ambiguous(check(&term, &e));
    }

    #[test]
    fn reconciles_local_core_addresses_beyond_t19() {
        for address in ["t1", "t10", "t19", "t1b", "t1c", "t9z", "t100", "t2b0y"] {
            let (mut active, term, e) = fixture(address);
            active.terminal = Some(address.into());
            let d = decide(&active, &[term], &e, false);
            assert!(
                matches!(
                    &d.observations[..],
                    [Observation::Running { terminal }, Observation::Succeeded { .. }] if terminal == address
                ),
                "{address}: {d:?}"
            );
        }
    }

    #[test]
    fn matching_evidence_cannot_turn_a_name_or_remote_address_into_a_local_id() {
        for address in [
            "", "t", "1b", "T1b", "t0", "t01", "tb", "tb1", "t1a", "t1e", "t1i", "t1l", "t1o", "t1u", "t1B", "t1-b",
            "t1b ", "t1雪", "vps/t1b", "t1b/t2",
        ] {
            let (mut active, term, e) = fixture(address);
            active.terminal = Some(address.into());
            ambiguous(decide(&active, &[term], &e, false));
        }
    }

    #[test]
    fn other_valid_ids_cannot_substitute_for_the_recorded_terminal_or_handshake() {
        let (mut active, term, mut e) = fixture("t1b");
        let terms = std::slice::from_ref(&term);
        active.terminal = Some("t1c".into());
        ambiguous(decide(&active, terms, &e, false));
        active.terminal = None;
        e.runner.as_mut().unwrap().terminal = "t1c".into();
        e.outcome.as_mut().unwrap().runner.terminal = "t1c".into();
        ambiguous(decide(&active, terms, &e, false));
    }

    #[test]
    fn finished_before_address_commit_needs_all_the_evidence() {
        let (active, term, mut e) = fixture("t1b");
        let terms = std::slice::from_ref(&term);
        assert!(matches!(
            &decide(&active, terms, &e, false).observations[..],
            [Observation::Running { .. }, Observation::Succeeded { .. }]
        ));
        ambiguous(decide(&active, &[], &e, false));
        ambiguous(decide(&active, &[term.clone(), term.clone()], &e, false));
        let mut altered = term.clone();
        altered.labels.insert("corgi.project".into(), "5".into());
        ambiguous(decide(&active, &[altered], &e, false));
        let mut killed = term.clone();
        killed.signal = Some(9);
        ambiguous(decide(&active, &[killed], &e, false));
        e.outcome.as_mut().unwrap().runner.terminal = "t13".into();
        ambiguous(decide(&active, terms, &e, false));
        e.outcome = None;
        ambiguous(decide(&active, terms, &e, false));
    }

    #[test]
    fn control_requires_a_single_live_match_and_cancellation_requires_its_exit() {
        let (mut active, mut term, mut e) = fixture("t1c");
        active.control = Some(Control::Cancel);
        active.state = TaskState::Cancelling;
        e.outcome = None;
        let finished = term.clone();
        term.state = "live".into();
        term.finished_ms = None;
        let check = |t: &Terminal, e: &Evidence| decide(&active, std::slice::from_ref(t), e, false);
        let d = check(&term, &e);
        assert_eq!(d.control, Some(Control::Cancel));
        assert!(d.observations.is_empty());
        assert_eq!(check(&finished, &e).observations, [Observation::Cancelled]);
        assert!(!check(&finished, &e).cleanup);
        assert!(!d.cleanup);
        ambiguous(decide(&active, &[term.clone(), finished], &e, false));
        term.pid = Some(732);
        ambiguous(check(&term, &e));
        e.runner = None;
        ambiguous(check(&term, &e));
    }

    #[test]
    fn approval_is_specific_and_does_not_repeat() {
        let (mut active, mut term, mut e) = fixture("t12");
        active.launch.fake = Fake::Approval;
        e.manifest.launch.fake = Fake::Approval;
        term.state = "live".into();
        e.outcome = None;
        let terms = std::slice::from_ref(&term);
        let d = decide(&active, terms, &e, false);
        let [Observation::Running { .. }, Observation::Blocked { reason, action }] = &d.observations[..] else {
            panic!("{d:?}")
        };
        active.state = TaskState::Blocked {
            reason: reason.clone(),
            action: action.clone(),
        };
        assert!(decide(&active, terms, &e, false).observations.is_empty());
        active.control = Some(Control::Release);
        ambiguous(decide(&active, terms, &e, false));
        active.control = Some(Control::Approve);
        assert_eq!(decide(&active, terms, &e, false).control, Some(Control::Approve));
        e.control = Some(Message {
            runner: e.runner.clone().unwrap(),
            value: Control::Approve,
        });
        assert_eq!(decide(&active, terms, &e, false).control, None);
        active.control = Some(Control::Cancel);
        assert_eq!(decide(&active, terms, &e, false).control, Some(Control::Cancel));
        e.runner.as_mut().unwrap().token = "stale".into();
        ambiguous(decide(&active, terms, &e, false));
    }
}
