//! Decide which observations and controls one core snapshot permits.
//! An address or a zero exit alone is never a completion receipt.

use crate::runner::{Evidence, Outcome, gate, labels};
use corgi_tasks::{ActiveAttempt, Control, Fake, Observation, TaskState};
use hc_proto::Terminal;

#[derive(Default, Debug)]
pub(crate) struct Decision {
    pub observations: Vec<Observation>,
    pub control: Option<Control>,
}

pub(crate) fn unknown(reason: &str) -> Decision {
    Decision {
        observations: vec![Observation::Unknown { reason: reason.into() }],
        control: None,
    }
}

pub(crate) fn decide(active: &ActiveAttempt, terms: &[Terminal], evidence: &Evidence, starting: bool) -> Decision {
    let [term] = terms else {
        return unknown("Missing or duplicate attempt terminal");
    };
    let launch = &active.launch;
    let address = &term.address;
    if &evidence.manifest.launch != launch
        || !address
            .strip_prefix('t')
            .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        || active.terminal.as_ref().is_some_and(|t| t != address)
        || term.argv != evidence.manifest.argv
        || labels(launch)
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
    if cancel {
        result.observations.push(Observation::Cancelled);
    } else if term.reason.as_deref() == Some("exited")
        && term.exit_code == Some(0)
        && term.signal.is_none()
        && evidence.outcome.as_ref().is_some_and(|m| m.value == Outcome::Complete)
        && active.control == gate(launch.fake)
        && delivered == active.control
    {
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
    use corgi_tasks::{AttemptId, Launch, ProjectId, RequestId, Route, TaskId};

    fn fixture() -> (ActiveAttempt, Terminal, Evidence) {
        let launch = Launch {
            project: ProjectId(2),
            request: RequestId(4),
            task: TaskId(6),
            attempt: AttemptId(8),
            root: "/project".into(),
            fake: Fake::Complete,
            route: Route::Direct,
        };
        let runner = Handshake {
            token: "secret".into(),
            terminal: "t12".into(),
            pid: 731,
        };
        let term = Terminal {
            address: runner.terminal.clone(),
            pid: Some(runner.pid),
            argv: vec!["runner".into()],
            labels: serde_json::from_value(labels(&launch)).unwrap(),
            state: "finished".into(),
            reason: Some("exited".into()),
            exit_code: Some(0),
            finished_ms: Some(321),
            ..Default::default()
        };
        let evidence = Evidence {
            manifest: Manifest {
                launch: launch.clone(),
                token: runner.token.clone(),
                argv: term.argv.clone(),
            },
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
            terminal: None,
            control: None,
        };
        (active, term, evidence)
    }

    fn ambiguous(d: Decision) {
        assert_eq!(d.control, None);
        assert!(matches!(&d.observations[..], [Observation::Unknown { .. }]), "{d:?}");
    }

    #[test]
    fn finished_before_address_commit_needs_all_the_evidence() {
        let (active, term, mut e) = fixture();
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
        let (mut active, mut term, mut e) = fixture();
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
        ambiguous(decide(&active, &[term.clone(), finished], &e, false));
        term.pid = Some(732);
        ambiguous(check(&term, &e));
        e.runner = None;
        ambiguous(check(&term, &e));
    }

    #[test]
    fn approval_is_specific_and_does_not_repeat() {
        let (mut active, mut term, mut e) = fixture();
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
