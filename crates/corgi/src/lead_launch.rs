//! Opt-in lead commands. Discovery and launch use the same core connection.

use super::lead_context;
use crate::{config, lead, personas, worktree::quote};
use anyhow::{Context, Result, bail, ensure};
use hc_proto::{Client, Terminal, Transport};
use serde_json::{Value, json};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::time::timeout;

const TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, clap::Subcommand)]
pub enum Action {
    /// Print this terminal's role and the project's live leads as JSON.
    Status,
    /// Print the instructions for leading from this Codex or Claude session.
    Brief {
        #[arg(long, value_parser = agents())]
        agent: String,
    },
    /// Start an independent project lead or show how to attach to an existing one.
    Start {
        #[arg(long, value_parser = agents())]
        agent: String,
    },
}

fn agents() -> clap::builder::PossibleValuesParser {
    clap::builder::PossibleValuesParser::new(lead::AGENTS.iter().copied())
}

pub fn run(action: Action, transport: &Transport, config: Option<&Path>) -> Result<()> {
    let cwd = std::env::current_dir()?;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let output = runtime.block_on(async {
        let client = timeout(TIMEOUT, Client::connect(transport))
            .await
            .context("timed out connecting to hc")??;
        let result = execute(action, &client, transport, &cwd, config).await;
        client.close();
        result
    })?;
    println!("{output}");
    Ok(())
}

fn attach(transport: &Transport, id: &str) -> Result<String> {
    ensure!(
        id.strip_prefix('t')
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric())),
        "invalid lead terminal ID"
    );
    let option = match transport {
        Transport::Socket(path) => {
            let path = std::path::absolute(path)?;
            format!(" --socket {}", quote(path.to_str().context("non-UTF-8 socket path")?))
        }
        Transport::Spawn { env, .. } => env
            .iter()
            .find(|(k, _)| k == "HC_SESSION")
            .and_then(|(_, v)| v.to_str())
            .filter(|s| *s != "default")
            .map_or_else(String::new, |s| format!(" --session {}", quote(s))),
    };
    Ok(format!(
        "Lead {id}. From a separate shell run corgi{option} attach {id}"
    ))
}

/// Resolve all read-only outcomes before loading config or preparing personas.
fn preflight(action: &Action, ctx: &lead_context::Context, transport: &Transport) -> Result<Option<String>> {
    if matches!(action, Action::Status) {
        return Ok(Some(serde_json::to_string(ctx)?));
    }
    let brief = matches!(action, Action::Brief { .. });
    match ctx.role.as_str() {
        "worker" => bail!("a worker cannot become or start a lead"),
        "outside" => {}
        "lead" | "standalone" => {
            let id = ctx.terminal.as_deref().context("missing current terminal ID")?;
            if ctx.role == "lead" && !brief && ctx.leads.is_empty() {
                return Ok(Some(attach(transport, id)?));
            }
        }
        _ => bail!("unknown terminal role"),
    }
    let mut leads = Vec::new();
    for id in &ctx.leads {
        if !brief || ctx.terminal.as_ref() != Some(id) {
            leads.push(attach(transport, id)?);
        }
    }
    if leads.is_empty() {
        if let Action::Brief { agent } = action
            && ctx.role == "outside"
        {
            bail!("in-place promotion requires an hc terminal. Use corgi lead start --agent {agent}");
        }
        return Ok(None);
    }
    let guidance = leads.join("\n");
    if brief {
        bail!("another lead is active. {guidance}");
    }
    Ok(Some(guidance))
}

// Resolve once on the calling machine. An absolute program path also bypasses
// hc's template lookup, which could otherwise send a first message.
fn executable(agent: &str, path: &std::ffi::OsStr) -> Result<PathBuf> {
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(agent))
        .find(|file| file.is_file() && rustix::fs::access(file, rustix::fs::Access::EXEC_OK).is_ok())
        .with_context(|| format!("could not find an executable {agent} on PATH"))
}

fn params(cwd: &Path, program: &Path, args: Vec<String>) -> Result<Value> {
    // hc reserves names atomically among live terminals. Two callers in
    // different worktrees can both see an empty project before either starts.
    let mut hash = DefaultHasher::new();
    lead_context::project(cwd)?.hash(&mut hash);
    let name = format!("corgi-lead-{:016x}", hash.finish());
    let mut argv = vec![program.to_str().context("expected a UTF-8 program path")?.to_owned()];
    argv.extend(args);
    // No shell or keep fallback. The name is released when the agent exits.
    Ok(json!({
        "name": name,
        "cwd": cwd.to_str().context("expected a UTF-8 project directory")?,
        "argv": argv,
        "no_parent": true,
        "no_notify": true,
        "wait": false,
    }))
}

async fn inspect(client: &Client, cwd: &Path) -> Result<lead_context::Context> {
    timeout(TIMEOUT, lead_context::inspect(client, cwd))
        .await
        .context("timed out discovering project leads")?
}

async fn execute(
    action: Action,
    client: &Client,
    transport: &Transport,
    cwd: &Path,
    config: Option<&Path>,
) -> Result<String> {
    let ctx = inspect(client, cwd).await?;
    if let Some(output) = preflight(&action, &ctx, transport)? {
        return Ok(output);
    }
    let (agent, program) = match &action {
        Action::Brief { agent } => (agent, None),
        Action::Start { agent } => (
            agent,
            Some(executable(agent, &std::env::var_os("PATH").unwrap_or_default())?),
        ),
        Action::Status => unreachable!(),
    };
    let path = config.map_or_else(config::default_path, Path::to_owned);
    let loaded = config::load(&path).map_err(anyhow::Error::msg)?;
    let worktrees = &loaded.config.worktrees.directory;
    let dir = personas::dir();
    let personas = match personas::write(&dir, agent) {
        Ok(()) => dir.to_str(),
        Err(e) => {
            eprintln!("continuing without personas in {}: {e}", dir.display());
            None
        }
    };
    let Some(program) = program else {
        return Ok(lead::brief(agent, worktrees, personas));
    };

    let params = params(cwd, &program, lead::args(agent, worktrees, personas))?;
    let launch = client.call_as::<Terminal>("terminal.run", params);
    match timeout(TIMEOUT, launch)
        .await
        .context("launch unconfirmed. Check corgi lead status")?
    {
        Ok(t) => {
            ensure!(t.is_live(), "lead {} exited during startup", t.address);
            attach(transport, &t.address)
        }
        Err(e) if e.kind() == Some("name_taken") => {
            // Never retry a launch or recommend a terminal solely by name.
            let ctx = inspect(client, cwd).await?;
            preflight(&action, &ctx, transport)?.context("lead name in use. Check corgi lead status")
        }
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    #[derive(Parser)]
    struct Cli {
        #[command(subcommand)]
        action: Action,
    }

    #[test]
    fn only_supported_agents_and_no_task_text() {
        assert!(Cli::try_parse_from(["lead", "status"]).is_ok());
        for action in ["brief", "start"] {
            let parse = |agent| Cli::try_parse_from(["lead", action, "--agent", agent]);
            for agent in lead::AGENTS {
                assert!(parse(agent).is_ok());
            }
            assert!(parse("pi").is_err());
            assert!(parse("codex; echo bad").is_err());
            assert!(Cli::try_parse_from(["lead", action]).is_err());
            assert!(Cli::try_parse_from(["lead", action, "--agent", "claude", "a task"]).is_err());
        }
    }

    fn context(role: &str, leads: &[&str]) -> lead_context::Context {
        lead_context::Context {
            role: role.to_owned(),
            terminal: (role != "outside").then(|| "t1".into()),
            leads: leads.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn promotion_and_launch_follow_the_current_role() {
        let core = Transport::hc(None);
        let brief = Action::Brief { agent: "codex".into() };
        let start = Action::Start { agent: "claude".into() };
        let worker = context("worker", &["t2"]);
        let status = preflight(&Action::Status, &worker, &core).unwrap().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&status).unwrap(),
            json!({"role":"worker", "terminal":"t1", "leads":["t2"]})
        );
        for action in [&brief, &start] {
            assert!(preflight(action, &worker, &core).is_err());
            assert!(preflight(action, &context("unknown", &[]), &core).is_err());
            assert!(preflight(action, &context("standalone", &[]), &core).unwrap().is_none());
        }
        let outside = context("outside", &[]);
        assert!(preflight(&brief, &outside, &core).is_err());
        assert!(preflight(&start, &outside, &core).unwrap().is_none());
        let myself = context("lead", &["t1"]);
        assert!(preflight(&brief, &myself, &core).unwrap().is_none());
        for ctx in [myself, context("lead", &[])] {
            assert!(
                preflight(&start, &ctx, &core)
                    .unwrap()
                    .unwrap()
                    .contains("corgi attach t1")
            );
        }
        for ctx in [context("standalone", &["t2"]), context("lead", &["t1", "t2"])] {
            assert!(
                preflight(&brief, &ctx, &core)
                    .unwrap_err()
                    .to_string()
                    .contains("corgi attach t2")
            );
            assert!(
                preflight(&start, &ctx, &core)
                    .unwrap()
                    .unwrap()
                    .contains("corgi attach t2")
            );
        }
    }

    #[test]
    fn attach_uses_the_selected_core_and_rejects_invalid_ids() {
        assert!(
            attach(&Transport::hc(Some("work")), "t3")
                .unwrap()
                .contains("corgi --session 'work' attach t3")
        );
        let socket = Transport::Socket("/a b/it's $(id)".into());
        assert!(
            attach(&socket, "t1b")
                .unwrap()
                .contains(r"corgi --socket '/a b/it'\''s $(id)' attach t1b")
        );
        assert!(attach(&socket, "t1; echo bad").is_err());
    }

    #[test]
    fn requires_an_executable_before_starting() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("claude");
        let find = || executable("claude", dir.path().as_os_str());
        assert!(find().is_err());
        fs::write(&program, "").unwrap();
        assert!(find().is_err());
        fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(find().unwrap(), program);
    }

    #[test]
    fn independent_direct_launch_reserves_one_name_per_project() {
        let parent = tempfile::tempdir().unwrap();
        let project = parent.path().join("one ' $(id)");
        let subdir = project.join("src");
        let other = parent.path().join("two");
        fs::create_dir_all(project.join(".git")).unwrap();
        fs::create_dir_all(&subdir).unwrap();
        fs::create_dir_all(other.join(".git")).unwrap();
        let dir = "/it's my $(id) plugins";
        let worktrees = "~/it's my $(id) trees/";
        let launch = |cwd: &Path, agent| {
            let args = lead::args(agent, worktrees, Some(dir));
            params(cwd, &Path::new("/bin path").join(agent), args).unwrap()
        };
        let claude = launch(&subdir, "claude");
        let codex = launch(&project, "codex");
        assert_eq!(claude["name"], codex["name"]);
        assert_ne!(claude["name"], launch(&other, "claude")["name"]);
        let name = claude["name"].as_str().unwrap();
        assert!(name.starts_with("corgi-lead-") && name.len() <= 32);
        assert_eq!(claude["cwd"], json!(subdir));
        assert_eq!(claude["no_parent"], true);
        assert_eq!(claude["no_notify"], true);
        assert_eq!(claude["wait"], false);
        for key in ["line", "parent", "caller", "keep"] {
            assert!(claude.get(key).is_none());
        }
        let brief = lead::brief("claude", worktrees, Some(dir));
        assert!(brief.contains(&format!("{}/<repository>", quote(worktrees.trim_end_matches('/')))));
        assert_eq!(
            claude["argv"],
            json!(["/bin path/claude", "--append-system-prompt", brief, "--plugin-dir", dir])
        );
        assert_eq!(codex["argv"][0], "/bin path/codex");
        assert_eq!(codex["argv"][1], "--no-daemon");
        assert!(
            codex["argv"][2]
                .as_str()
                .unwrap()
                .starts_with(&lead::brief("codex", worktrees, Some(dir)))
        );
    }
}
