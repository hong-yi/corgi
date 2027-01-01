//! Admission and evidence rules for one-shot fake jobs. Time is metadata.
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

/// The two queues share intake order but never head-of-line block one another.
pub(super) fn ready(leads: i64, workers: i64, lead: Option<i64>, direct: Option<i64>) -> Option<RequestId> {
    let planning = lead.filter(|_| leads < LEAD_SLOTS as i64);
    let working = direct.filter(|_| workers < WORKER_SLOTS as i64);
    planning.into_iter().chain(working).min().map(RequestId)
}

pub(super) fn control(current: &ActiveAttempt, intent: Control) -> Result<()> {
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

/// Update a copy of the active reservation. A report is present only for a
/// definitive success or failure. The caller discards unchanged copies.
pub(super) fn observe(job: &mut ActiveAttempt, observation: Observation) -> Result<Option<String>> {
    let cancelling = job.control == Some(Control::Cancel);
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
            job.state = TaskState::Failed;
            return Ok(Some(report));
        }
        Observation::Succeeded { report } if !cancelling => {
            evidence("report", &report)?;
            let allowed = match job.launch.fake {
                Fake::Complete => true,
                Fake::Hold => job.control == Some(Control::Release),
                Fake::Approval => job.control == Some(Control::Approve),
            };
            if allowed {
                job.state = TaskState::Succeeded;
                return Ok(Some(report));
            }
        }
        // Only confirmed termination satisfies a pending cancellation.
        Observation::Cancelled | Observation::Failed { .. } | Observation::Succeeded { .. } => {}
    }
    Ok(None)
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
