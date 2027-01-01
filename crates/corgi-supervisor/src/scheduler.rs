//! Reconcile every outstanding reservation before dispatching new work.
//! Only a fresh reservation enters launch. A lost RPC reply does not.

use crate::receipts::{Receipts, open_core};
use crate::reconcile::{decide, unknown};
use crate::runner::{deliver, prepare};
use crate::state::State;
use crate::{RPC, connect, now};
use anyhow::{Result, ensure};
use corgi_tasks::{AttemptId, Control, Launch, Observation, Store, TaskState};
use hc_proto::{Client, Terminal, Transport};
use serde::Deserialize;
use serde_json::json;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;
use tokio::time::{Instant, sleep, timeout};

const MAX_ACTIVE: usize = 10;

fn directory(state: &State, id: AttemptId) -> PathBuf {
    state.core.join(format!("attempt-{}", id.0))
}

async fn launch(state: &State, store: &RefCell<impl Store>, client: &Client, job: &Launch) -> Result<Observation> {
    let dir = directory(state, job.attempt);
    let Ok((argv, params)) = prepare(&dir, job) else {
        return Ok(Observation::Failed {
            report: "Could not prepare local task launch".into(),
        });
    };
    let args = argv.iter().map(String::as_str).collect::<Vec<_>>();
    // Never infer the outcome of a failed commit. Recovery reads the durable phase.
    store.borrow_mut().begin_launch(job.attempt)?;
    Ok(match timeout(RPC, client.run(&args, params)).await {
        Ok(Ok(term)) => Observation::Launched { terminal: term.address },
        Ok(Err(e)) if matches!(e.kind(), Some("usage" | "invalid_params")) => Observation::Failed {
            report: "Core rejected task launch".into(),
        },
        _ => {
            client.close();
            Observation::Unknown {
                reason: "Core did not confirm launch".into(),
            }
        }
    })
}

#[derive(Deserialize)]
struct List {
    terminals: Vec<Terminal>,
}

async fn cycle(
    state: &State,
    store: &RefCell<impl Store>,
    client: &Client,
    starting: &mut HashMap<AttemptId, Instant>,
) -> Result<bool> {
    let pending = store.borrow().active_attempts()?;
    ensure!(pending.len() <= MAX_ACTIVE, "too many unresolved attempts");
    starting.retain(|_, until| *until > Instant::now());
    let mut count = 0;
    if !pending.is_empty() {
        // No RPC could have been sent for these reservations, even if a
        // launch file exists. Resolve them before waiting on any core calls.
        for active in pending.iter().filter(|a| a.preparing) {
            let observation = if active.control == Some(Control::Cancel) {
                Observation::Cancelled
            } else {
                Observation::Failed {
                    report: "Task preparation interrupted before launch".into(),
                }
            };
            store.borrow_mut().observe(active.launch.attempt, observation, now())?;
        }
        let core = open_core(&state.core)?;
        let mut lists = HashMap::new();
        for active in pending.iter().filter(|a| !a.preparing) {
            let id = active.launch.attempt;
            let Ok((manifest, files)) = Receipts::open(&core, id) else {
                continue;
            };
            let Ok(labels) = manifest.selector() else {
                continue;
            };
            let params = json!({"all":true,"labels":labels});
            let list: List = timeout(RPC, client.call_as("terminal.list", params)).await??;
            lists.insert(id, (list.terminals, manifest, files));
        }
        let mut completed = Vec::new();
        // Intake may have committed a cancellation during the RPCs.
        let mut writer = store.borrow_mut();
        for active in writer.active_attempts()? {
            let id = active.launch.attempt;
            let dir = directory(state, id);
            let evidence = lists
                .remove(&id)
                .and_then(|(terms, manifest, files)| files.evidence(manifest).ok().map(|(e, files)| (terms, e, files)));
            let decision = match &evidence {
                Some((terms, e, _)) => decide(&active, terms, e, starting.contains_key(&id)),
                None => unknown("Missing or invalid private attempt evidence"),
            };
            for observation in decision.observations {
                if matches!(observation, Observation::Unknown { .. })
                    && matches!(active.state, TaskState::Unknown { .. })
                {
                    continue;
                }
                writer.observe(id, observation, now())?;
            }
            let Some((_, evidence, files)) = evidence else { continue };
            if decision.cleanup {
                completed.push((id, files));
            } else if let Some(control) = decision.control
                && let Some(runner) = evidence.runner
                && let Err(e) = deliver(&dir, &runner, control)
            {
                // Leave the intent pending for retry without holding up
                // unrelated attempts or reconnecting a healthy core.
                eprintln!("Could not deliver control to attempt {}: {e}", id.0);
            }
        }
        // observe commits before returning, but can ignore stale observations.
        // Use the existing capacity check to confirm the attempt really closed.
        let remaining = writer.active_attempts()?;
        count = remaining.len();
        for (id, files) in completed {
            if !remaining.iter().any(|a| a.launch.attempt == id) {
                // A failure here can only leave redundant private files.
                let _ = files.remove(&core);
            }
        }
    }

    while count < MAX_ACTIVE && client.is_open() {
        let Some(job) = store.borrow_mut().reserve_next(now())? else {
            break;
        };
        state.pin()?;
        let mut observation = launch(state, store, client, &job).await?;
        if matches!(observation, Observation::Launched { .. }) {
            starting.insert(job.attempt, Instant::now() + Duration::from_secs(3));
        } else if matches!(observation, Observation::Failed { .. })
            && store
                .borrow()
                .active_attempts()?
                .iter()
                .any(|a| a.launch.attempt == job.attempt && a.control == Some(Control::Cancel))
        {
            // A proven rejection can race a cancel during the launch RPC.
            // No runner exists to acknowledge it. Ambiguous launches stay held.
            observation = Observation::Cancelled;
        }
        store.borrow_mut().observe(job.attempt, observation, now())?;
        count += 1;
    }
    if count == 0 {
        state.unpin()?;
    }
    Ok(count != 0)
}

pub(crate) async fn run(
    state: &State,
    store: Rc<RefCell<impl Store>>,
    transport: Transport,
    mut client: Client,
    submitted: &tokio::sync::Notify,
) -> Result<()> {
    let mut starting = HashMap::new();
    loop {
        if !client.is_open() {
            match connect(&transport, &state.id).await {
                Ok(new) => client = new,
                Err(_) => {
                    sleep(Duration::from_secs(1)).await;
                    continue;
                }
            }
        }
        let delay = match cycle(state, &store, &client, &mut starting).await {
            Ok(true) => Duration::from_millis(500),
            Ok(false) => {
                tokio::select! {
                    _ = submitted.notified() => (),
                    _ = client.closed() => (),
                }
                continue;
            }
            Err(e) => {
                eprintln!("Task reconciliation paused: {e}");
                client.close();
                Duration::from_secs(1)
            }
        };
        sleep(delay).await;
    }
}
