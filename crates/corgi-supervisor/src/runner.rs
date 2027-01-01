//! Independent runners exchange bounded private files with the writer.
//! The launch token travels in the terminal environment, outside argv and
//! mutable labels. Only explicit provider jobs carry text.

use crate::state::{check_path, private, publish, read, token, valid_id};
use crate::{executable, independent, path_str, provider};
use anyhow::{Context, Result, ensure};
use corgi_tasks::{Control, Fake, Launch, Observation, Route};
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
    /// Public, independent of the runner secret. Absent on older launches.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nonce: Option<String>,
}

pub(crate) const NONCE_LABEL: &str = "corgi.launch";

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

#[derive(Serialize, Deserialize, PartialEq, Eq)]
pub(crate) enum Outcome {
    Complete,
    Cancelled,
    Provider(Observation),
}

fn load<T: DeserializeOwned>(dir: &Path, name: &str) -> Result<Option<T>> {
    read(&dir.join(name))?
        .map(|data| serde_json::from_slice(&data).map_err(Into::into))
        .transpose()
}

impl Manifest {
    pub fn selector(&self) -> Result<Value> {
        let mut labels = json!({"corgi.attempt": self.launch.attempt.0.to_string()});
        if let Some(nonce) = &self.nonce {
            ensure!(valid_id(nonce) && nonce != &self.token, "invalid public launch ID");
            labels[NONCE_LABEL] = json!(nonce);
        }
        Ok(labels)
    }

    pub fn labels(&self) -> Result<Value> {
        let launch = &self.launch;
        let mut labels = self.selector()?;
        labels["corgi.task"] = json!(launch.task.0.to_string());
        labels["corgi.request"] = json!(launch.request.0.to_string());
        labels["corgi.project"] = json!(launch.project.0.to_string());
        if let Some(job) = &launch.job {
            labels["corgi.provider"] = json!(job.provider);
            labels["corgi.role"] = json!(if launch.route == Route::Lead {
                "planner"
            } else {
                "worker"
            });
        }
        Ok(labels)
    }
}

fn command(provider: bool) -> (&'static str, &'static str) {
    if provider {
        ("task-provider-runner", "CORGI_PROVIDER_TOKEN")
    } else {
        ("task-fake-runner", "CORGI_FAKE_TOKEN")
    }
}

fn argv(dir: &Path, provider: bool) -> Result<Vec<String>> {
    Ok(vec![
        executable()?,
        command(provider).0.into(),
        "--attempt-dir".into(),
        path_str(dir)?.into(),
    ])
}

pub(crate) fn prepare(dir: &Path, launch: &Launch) -> Result<(Vec<String>, Value)> {
    check_path(dir)?;
    let cwd = if let Some(job) = &launch.job {
        ensure!(
            launch.fake == Fake::Complete && provider::valid_job(job),
            "invalid provider job"
        );
        // Bootstrap outside the project. The runner creates a private cwd.
        Path::new("/")
    } else {
        let cwd = Path::new(&launch.root);
        ensure!(cwd.is_dir() && cwd.canonicalize()? == cwd, "project root changed");
        cwd
    };
    let real = launch.job.is_some();
    let (_, key) = command(real);
    let manifest = Manifest {
        launch: launch.clone(),
        token: token()?,
        argv: argv(dir, real)?,
        nonce: Some(token()?),
    };
    let params = independent(cwd, manifest.labels()?, json!({(key):manifest.token}))?;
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

// A second copy of the runner cannot replace a claimed handshake. The
// command, token and job kind must agree before any provider is probed.
fn claim(dir: &Path, real: bool) -> Result<(Launch, Handshake)> {
    check_path(dir)?;
    private(dir)?;
    let manifest: Manifest = load(dir, "launch")?.context("missing launch record")?;
    let runner = Handshake {
        token: std::env::var(command(real).1)?,
        terminal: std::env::var("HC_TERMINAL_ID")?,
        pid: std::process::id().into(),
    };
    ensure!(
        runner.token == manifest.token && manifest.launch.job.is_some() == real && manifest.argv == argv(dir, real)?,
        "wrong runner launch"
    );
    publish(dir, "runner", &serde_json::to_vec(&runner)?, false)?;
    Ok((manifest.launch, runner))
}

fn finish(dir: &Path, runner: Handshake, value: Outcome) -> Result<()> {
    publish(dir, "outcome", &serde_json::to_vec(&Message { runner, value })?, false)
}

#[derive(Debug, clap::Args)]
pub struct FakeRunnerArgs {
    #[arg(long)]
    attempt_dir: PathBuf,
}

impl FakeRunnerArgs {
    pub fn run(&self) -> Result<()> {
        let dir = &self.attempt_dir;
        let (launch, runner) = claim(dir, false)?;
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
        println!(
            "{}",
            if outcome == Outcome::Complete {
                "Complete"
            } else {
                "Cancelled"
            }
        );
        finish(dir, runner, outcome)
    }
}

#[derive(Debug, clap::Args)]
pub struct ProviderRunnerArgs {
    #[arg(long)]
    attempt_dir: PathBuf,
}

impl ProviderRunnerArgs {
    pub fn run(&self) -> Result<()> {
        let dir = &self.attempt_dir;
        let (launch, runner) = claim(dir, true).map_err(|_| anyhow::anyhow!("Invalid provider launch"))?;
        let job = launch.job.context("missing provider job")?;
        ensure!(
            launch.fake == Fake::Complete && provider::valid_job(&job),
            "invalid provider job"
        );
        println!(
            "{:?} {:?} · task {} · attempt {}",
            job.provider, launch.route, launch.task.0, launch.attempt.0
        );
        let observation = provider::run(&job, launch.route, &launch.root, || {
            matches!(load::<Message<Control>>(dir, "control"),
                Ok(Some(msg)) if msg.runner == runner && msg.value == Control::Cancel)
        });
        // Reports and diagnostics belong only in the private receipt.
        let status = match observation {
            Observation::Planned { .. } => "Planned",
            Observation::Completed { .. } => "Completed",
            Observation::Cancelled => "Cancelled",
            Observation::Failed { .. } => "Failed",
            _ => "Unconfirmed",
        };
        finish(dir, runner, Outcome::Provider(observation))?;
        println!("{status}");
        Ok(())
    }
}
