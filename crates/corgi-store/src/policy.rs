//! Admission and evidence rules for one-shot jobs. Time is metadata.
//! Only verified evidence advances a reservation, never age or a polling timeout.

use anyhow::{Result, ensure};
use corgi_tasks::*;

pub(super) fn label(field: &str, value: &str) -> Result<()> {
    ensure!(
        !value.trim().is_empty() && value.len() <= MAX_LABEL_BYTES && !value.contains('\0'),
        "invalid {field} (maximum {MAX_LABEL_BYTES} bytes)"
    );
    Ok(())
}

fn evidence(field: &str, value: &str) -> Result<()> {
    ensure!(
        !value.trim().is_empty() && value.len() <= MAX_REPORT_BYTES,
        "invalid {field} (maximum {MAX_REPORT_BYTES} bytes)"
    );
    Ok(())
}

// Disallow terminal controls. Ordinary multiline text at most doubles in JSON,
// keeping even a pending request with five provider results within its budget.
pub(super) fn provider_text(field: &str, value: &str) -> Result<()> {
    ensure!(
        !value.trim().is_empty()
            && !value
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')),
        "invalid {field} text"
    );
    Ok(())
}

fn provider_result(session: &str, report: &str) -> Result<()> {
    ensure!(
        (1..=MAX_LABEL_BYTES).contains(&session.len())
            && session
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')),
        "invalid provider session ID"
    );
    evidence("report", report)?;
    provider_text("report", report)
}

/// The two queues share intake order but never head-of-line block one another.
pub(super) fn ready(leads: i64, workers: i64, lead: Option<i64>, direct: Option<i64>) -> Option<RequestId> {
    let planning = lead.filter(|_| leads < LEAD_SLOTS as i64);
    let working = direct.filter(|_| workers < WORKER_SLOTS as i64);
    planning.into_iter().chain(working).min().map(RequestId)
}

pub(super) fn control(current: &ActiveAttempt, intent: Control) -> Result<()> {
    ensure!(
        current.launch.job.is_none() || intent == Control::Cancel,
        "unsupported provider control"
    );
    ensure!(
        current.control != Some(Control::Cancel),
        "cancellation already requested"
    );
    match intent {
        Control::Approve => ensure!(
            current.launch.fake == Fake::Approval && matches!(current.state, TaskState::Blocked { .. }),
            "attempt is not awaiting approval"
        ),
        Control::Release => ensure!(current.launch.fake == Fake::Hold, "attempt is not held"),
        Control::Cancel => {}
    }
    Ok(())
}

#[derive(Default)]
pub(super) struct Outcome {
    pub report: Option<String>,
    pub session: Option<String>,
    pub tasks: Vec<String>,
}

/// Update a copy of the active reservation. Validate the entire outcome before
/// the caller persists any report, session or child task.
pub(super) fn observe(job: &mut ActiveAttempt, observation: Observation) -> Result<Outcome> {
    let cancelling = job.control == Some(Control::Cancel);
    let real = job.launch.job.is_some();
    let mut outcome = Outcome::default();
    match observation {
        Observation::Launched { terminal } => {
            label("terminal", &terminal)?;
            // A late address can help reconciliation but cannot undo a handshake.
            if job.terminal.is_none() {
                job.terminal = Some(terminal);
            } else if job.state == TaskState::Starting && job.terminal.as_ref() != Some(&terminal) {
                job.state = conflict();
            }
        }
        Observation::Running { terminal } => {
            label("terminal", &terminal)?;
            if job.terminal.as_ref().is_some_and(|t| t != &terminal) {
                job.state = conflict();
            } else {
                job.terminal = Some(terminal);
                if cancelling {
                    job.state = TaskState::Cancelling;
                } else if !matches!(job.state, TaskState::Blocked { .. }) || job.control == Some(Control::Approve) {
                    job.state = TaskState::Running;
                }
            }
        }
        Observation::Blocked { reason, action } => {
            ensure!(!real, "provider approvals are unsupported");
            evidence("reason", &reason)?;
            evidence("action", &action)?;
            // Only the approval fake has a question. A late poll must not
            // replace it or reopen it after the user has answered.
            if job.launch.fake == Fake::Approval
                && job.control.is_none()
                && matches!(job.state, TaskState::Running | TaskState::Unknown { .. })
            {
                job.state = TaskState::Blocked { reason, action };
            }
        }
        Observation::Unknown { reason } => {
            evidence("reason", &reason)?;
            job.state = TaskState::Unknown { reason };
        }
        Observation::Cancelled if cancelling => job.state = TaskState::Cancelled,
        Observation::Failed { report } if !cancelling => {
            evidence("report", &report)?;
            if real {
                provider_text("report", &report)?;
            }
            job.state = TaskState::Failed;
            outcome.report = Some(report);
        }
        Observation::Succeeded { report } if !cancelling => {
            ensure!(!real, "provider success requires a session and role-specific outcome");
            evidence("report", &report)?;
            let allowed = match job.launch.fake {
                Fake::Complete => true,
                Fake::Hold => job.control == Some(Control::Release),
                Fake::Approval => job.control == Some(Control::Approve),
            };
            if allowed {
                job.state = TaskState::Succeeded;
                outcome.report = Some(report);
            }
        }
        Observation::Planned { session, report, tasks } if !cancelling => {
            ensure!(real && job.launch.route == Route::Lead, "only a provider lead can plan");
            provider_result(&session, &report)?;
            ensure!(tasks.len() <= MAX_PLANNED_TASKS, "too many planned tasks");
            for text in &tasks {
                evidence("planned task", text)?;
                provider_text("planned task", text)?;
            }
            job.state = TaskState::Succeeded;
            outcome.report = Some(report);
            outcome.session = Some(session);
            outcome.tasks = tasks;
        }
        Observation::Completed { session, report } if !cancelling => {
            ensure!(
                real && job.launch.route == Route::Direct,
                "only a provider worker can complete"
            );
            provider_result(&session, &report)?;
            job.state = TaskState::Succeeded;
            outcome.report = Some(report);
            outcome.session = Some(session);
        }
        // Only confirmed termination satisfies a pending cancellation.
        Observation::Cancelled
        | Observation::Failed { .. }
        | Observation::Succeeded { .. }
        | Observation::Planned { .. }
        | Observation::Completed { .. } => {}
    }
    Ok(outcome)
}

fn conflict() -> TaskState {
    TaskState::Unknown {
        reason: "conflicting terminal addresses".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oldest_ready_request_wins_across_independent_routes() {
        assert_eq!(ready(0, 0, Some(2), Some(1)), Some(RequestId(1)));
        assert_eq!(ready(0, 0, Some(1), Some(2)), Some(RequestId(1)));
        assert_eq!(ready(1, 3, Some(1), Some(2)), Some(RequestId(2)));
        assert_eq!(ready(0, 4, Some(2), Some(1)), Some(RequestId(2)));
        assert_eq!(ready(1, 4, Some(1), Some(2)), None);
        assert_eq!(ready(1, 0, Some(1), None), None);
    }
}
