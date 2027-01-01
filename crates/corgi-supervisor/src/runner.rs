//! An independent fake runner exchanges small private files with the writer.
//! The launch token travels in the terminal environment, outside argv and
//! mutable labels. Neither the launch record nor the runner sees request text.

use crate::state::{private, publish, read, token};
use crate::{executable, independent, path_str};
use anyhow::{Context, Result, ensure};
use corgi_tasks::{Control, Fake, Launch};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::fs::DirBuilder;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Serialize, Deserialize)]
pub(crate) struct Manifest {
    pub launch: Launch,
    pub token: String,
    pub argv: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Clone)]
pub(crate) struct Handshake {
    pub token: String,
    pub terminal: String,
    pub pid: i64,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Message<T> {
    pub runner: Handshake,
    pub value: T,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum Outcome {
    Complete,
    Cancelled,
}

fn load<T: DeserializeOwned>(dir: &Path, name: &str) -> Result<Option<T>> {
    read(&dir.join(name))?
        .map(|data| serde_json::from_slice(&data).map_err(Into::into))
        .transpose()
}

pub(crate) fn labels(launch: &Launch) -> Value {
    json!({
        "corgi.attempt":launch.attempt.0.to_string(),
        "corgi.task":launch.task.0.to_string(),
        "corgi.request":launch.request.0.to_string(),
        "corgi.project":launch.project.0.to_string()
    })
}

pub(crate) fn prepare(dir: &Path, launch: &Launch) -> Result<(Vec<String>, Value)> {
    let cwd = Path::new(&launch.root);
    ensure!(cwd.is_dir() && cwd.canonicalize()? == cwd, "project root changed");
    let argv = vec![
        executable()?,
        "task-fake-runner".into(),
        "--attempt-dir".into(),
        path_str(dir)?.into(),
    ];
    let manifest = Manifest {
        launch: launch.clone(),
        token: token()?,
        argv,
    };
    let params = independent(cwd, labels(launch), json!({"CORGI_FAKE_TOKEN":manifest.token}))?;
    DirBuilder::new().mode(0o700).create(dir)?;
    publish(dir, "launch", &serde_json::to_vec(&manifest)?, false)?;
    Ok((manifest.argv, params))
}

pub(crate) struct Evidence {
    pub manifest: Manifest,
    pub runner: Option<Handshake>,
    pub outcome: Option<Message<Outcome>>,
    pub control: Option<Message<Control>>,
}

impl Evidence {
    pub fn read(dir: &Path) -> Result<Self> {
        private(dir)?;
        Ok(Self {
            manifest: load(dir, "launch")?.context("missing launch record")?,
            runner: load(dir, "runner")?,
            outcome: load(dir, "outcome")?,
            control: load(dir, "control")?,
        })
    }
}

pub(crate) fn deliver(dir: &Path, runner: &Handshake, control: Control) -> Result<()> {
    let msg = Message {
        runner: runner.clone(),
        value: control,
    };
    publish(dir, "control", &serde_json::to_vec(&msg)?, true)
}

pub(crate) fn gate(fake: Fake) -> Option<Control> {
    match fake {
        Fake::Complete => None,
        Fake::Hold => Some(Control::Release),
        Fake::Approval => Some(Control::Approve),
    }
}

#[derive(Debug, clap::Args)]
pub struct FakeRunnerArgs {
    #[arg(long)]
    attempt_dir: PathBuf,
}

impl FakeRunnerArgs {
    /// Synchronous headless entry point. Only the supervisor creates the
    /// manifest, and a second copy cannot replace a claimed handshake.
    pub fn run(&self) -> Result<()> {
        let dir = &self.attempt_dir;
        private(dir)?;
        let manifest: Manifest = load(dir, "launch")?.context("missing launch record")?;
        let runner = Handshake {
            token: std::env::var("CORGI_FAKE_TOKEN")?,
            terminal: std::env::var("HC_TERMINAL_ID")?,
            pid: std::process::id().into(),
        };
        ensure!(
            runner.token == manifest.token && manifest.argv.last().map(String::as_str) == Some(path_str(dir)?),
            "wrong fake runner launch"
        );
        publish(dir, "runner", &serde_json::to_vec(&runner)?, false)?;
        let launch = manifest.launch;
        println!(
            "Fake {:?} · task {} · attempt {}",
            launch.fake, launch.task.0, launch.attempt.0
        );
        let outcome = loop {
            if let Some(msg) = load::<Message<Control>>(dir, "control")? {
                ensure!(msg.runner == runner, "wrong runner control");
                if msg.value == Control::Cancel {
                    break Outcome::Cancelled;
                }
                ensure!(gate(launch.fake) == Some(msg.value), "unexpected fake control");
                break Outcome::Complete;
            }
            if launch.fake == Fake::Complete {
                break Outcome::Complete;
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        println!("{outcome:?}");
        publish(
            dir,
            "outcome",
            &serde_json::to_vec(&Message { runner, value: outcome })?,
            false,
        )
    }
}
