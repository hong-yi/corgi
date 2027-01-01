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

async fn launch(state: &State, client: &Client, job: &Launch) -> Observation {
    let dir = directory(state, job.attempt);
    let (argv, params) = match prepare(&dir, job) {
        Ok(args) => args,
        Err(_) if dir.exists() => {
            return Observation::Unknown {
                reason: "Cannot establish unique launch evidence".into(),
            };
        }
        Err(_) => {
            return Observation::Failed {
                report: "Could not prepare local task launch".into(),
            };
        }
    };
    let args = argv.iter().map(String::as_str).collect::<Vec<_>>();
    match timeout(RPC, client.run(&args, params)).await {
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
    }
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
    let mut lists = HashMap::new();
    // Fetch only outstanding IDs, including finished terminals. A core
    // with a long history must not send it all on each poll.
    for active in &pending {
        let id = active.launch.attempt;
        let params = json!({"all":true,"labels":{"corgi.attempt":id.0.to_string()}});
        let list: List = timeout(RPC, client.call_as("terminal.list", params)).await??;
        lists.insert(id, list.terminals);
    }
    let mut count = 0;
    if !pending.is_empty() {
        let core = open_core(&state.core)?;
        let mut completed = Vec::new();
        // Intake may have committed a cancellation during the RPCs.
        let mut writer = store.borrow_mut();
        for active in writer.active_attempts()? {
            let id = active.launch.attempt;
            let dir = directory(state, id);
            let evidence = Receipts::read(&core, id);
            let decision = match (&evidence, lists.get(&id)) {
                (Ok((e, _)), Some(terms)) => decide(&active, terms, e, starting.contains_key(&id)),
                _ => unknown("Missing or invalid private attempt evidence"),
            };
            for observation in decision.observations {
                if matches!(observation, Observation::Unknown { .. })
                    && matches!(active.state, TaskState::Unknown { .. })
                {
                    continue;
                }
                writer.observe(id, observation, now())?;
            }
            if decision.cleanup {
                completed.push((id, evidence?.1));
            } else if let Some(control) = decision.control
                && let Some(runner) = evidence?.0.runner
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
        let mut observation = launch(state, client, &job).await;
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
