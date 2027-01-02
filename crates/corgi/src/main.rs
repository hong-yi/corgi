//! corgi: a tmux-style terminal UI for herdr-core.

mod app;
mod chooser;
mod claude_tap;
mod clipboard;
mod codex_hook;
mod commands;
mod config;
mod copy;
mod desktop;
mod display;
mod doctor;
mod folders;
mod form;
mod hold;
mod host_notify;
// Here, in `process` and in `renderer`, what the preview will call isn't called yet.
#[allow(dead_code)]
mod image;
#[cfg(unix)]
mod init;
mod input;
mod keyhints;
mod keylist;
mod keys;
mod layout;
mod lead;
#[cfg(unix)]
mod lead_context;
#[cfg(unix)]
mod lead_launch;
mod logging;
mod machines;
mod menu;
mod migrate;
mod model;
mod nesting;
mod pane;
mod pane_title;
mod paths;
mod persist;
mod personas;
#[allow(dead_code)]
mod process;
#[allow(dead_code)]
mod renderer;
mod sidebar;
mod status;
mod status_line;
#[cfg(unix)]
mod task;
mod term;
mod theme;
mod toast;
mod tree;
mod ui;
mod usage;
mod usage_sources;
mod workers;
mod worktree;
mod worktrees;
mod zoom_strip;

use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(name = "corgi", version, about = "A tmux-style terminal UI for herdr-core")]
struct Cli {
    /// herdr-core session to use (sets HC_SESSION for the core connection).
    #[arg(long, env = "HC_SESSION", default_value = "default")]
    session: String,
    /// Connect to this core socket instead of spawning `hc connect`.
    #[arg(long, env = "HC_SOCKET")]
    socket: Option<PathBuf>,
    /// Config file (default: ~/.config/corgi/config.toml).
    #[arg(long, env = "CORGI_CONFIG")]
    config: Option<PathBuf>,
    /// Print the default config and exit.
    #[arg(long)]
    default_config: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Install the corgi-lead skill and hints in the current project.
    #[cfg(unix)]
    Init(init::Args),
    /// Check this terminal's role, print a lead brief or start a lead.
    #[cfg(unix)]
    #[command(subcommand)]
    Lead(lead_launch::Action),
    /// Manage local projects and jobs. Replies and errors are JSON.
    #[cfg(unix)]
    #[command(subcommand)]
    Task(task::Action),
    #[cfg(unix)]
    #[command(hide = true)]
    TaskSupervisor(corgi_supervisor::SupervisorArgs),
    #[cfg(unix)]
    #[command(hide = true)]
    TaskFakeRunner(corgi_supervisor::FakeRunnerArgs),
    #[cfg(unix)]
    #[command(hide = true)]
    TaskProviderRunner(corgi_supervisor::ProviderRunnerArgs),
    /// Check the connection to herdr-core and print what it reports.
    Doctor,
    /// View a specific core terminal (an address such as `t7` or `vps/t7`).
    Attach { terminal: String },
    /// Claude Code's status line, with its rate limits kept for corgi's `claude` usage
    /// segment: `corgi claude-statusline -- <your status line command>` as `statusLine`.
    ClaudeStatusline {
        /// The status line command to run with the same input (none: print nothing).
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        cmd: Vec<String>,
    },
    /// A Codex hook: reports Codex's open questions as blocked, so they show in "Needs you".
    /// Add it to `~/.codex/hooks.json` for `PreToolUse`, `UserPromptSubmit` and `Stop`.
    CodexHook,
    /// Make a corgi config from the herdr TUI's: its keys (on the herdr preset), theme,
    /// sidebar, tab bar and more; what has no counterpart is listed.
    Migrate {
        /// herdr's config (default: ~/.config/herdr/config.toml).
        #[arg(long)]
        from: Option<PathBuf>,
        /// Show it instead of writing it.
        #[arg(long)]
        print: bool,
        /// Replace a corgi config that's there (it's kept as config.toml.bak).
        #[arg(long)]
        force: bool,
    },
}

impl Cli {
    fn validate(self) -> Result<Self, clap::Error> {
        if self.default_config && self.command.is_some() {
            return Err(clap::Error::raw(
                clap::error::ErrorKind::ArgumentConflict,
                "--default-config cannot be used with a subcommand",
            ));
        }
        Ok(self)
    }
}

#[test]
fn default_config_requires_no_subcommand() {
    let parse = |args: &[&str]| Cli::try_parse_from(args).and_then(Cli::validate);
    assert!(parse(&["corgi", "--default-config"]).unwrap().default_config);
    assert!(parse(&["corgi", "--session", "test", "attach", "t1"]).is_ok());
    assert_eq!(
        parse(&["corgi", "--default-config", "doctor"]).unwrap_err().kind(),
        clap::error::ErrorKind::ArgumentConflict
    );
}

#[cfg(unix)]
#[test]
fn init_and_lead_commands() {
    let parse = |args: &[&str]| Cli::try_parse_from(args).and_then(Cli::validate).map(|cli| cli.command);
    assert!(matches!(parse(&["corgi", "init"]), Ok(Some(Command::Init(_)))));
    assert!(matches!(
        parse(&["corgi", "init", "--dry-run"]),
        Ok(Some(Command::Init(_)))
    ));
    assert!(matches!(
        parse(&["corgi", "lead", "status"]),
        Ok(Some(Command::Lead(_)))
    ));
    assert!(parse(&["corgi", "lead"]).is_err());
    for action in ["brief", "start"] {
        for agent in ["codex", "claude"] {
            assert!(matches!(
                parse(&["corgi", "lead", action, "--agent", agent]),
                Ok(Some(Command::Lead(_)))
            ));
        }
        assert!(parse(&["corgi", "lead", action]).is_err());
        assert!(parse(&["corgi", "lead", action, "--agent", "pi"]).is_err());
    }
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::try_parse().and_then(Cli::validate).unwrap_or_else(|e| {
        #[cfg(unix)]
        if e.use_stderr()
            && let Ok(m) = <Cli as clap::CommandFactory>::command()
                .ignore_errors(true)
                .try_get_matches()
            && let Some(("task", task)) = m.subcommand()
        {
            // Clap can quote a second positional argument from a split prompt.
            if task.subcommand_name() == Some("submit") && e.kind() != clap::error::ErrorKind::ArgumentConflict {
                task::error("Invalid arguments. See corgi task submit --help.".into(), e.exit_code());
            }
            task::error(e.to_string(), e.exit_code());
        }
        e.exit()
    });
    #[cfg(unix)]
    match &cli.command {
        Some(Command::TaskSupervisor(args)) => return args.run(corgi_store::SqliteStore::open),
        Some(Command::TaskFakeRunner(args)) => return args.run(),
        Some(Command::TaskProviderRunner(args)) => return args.run(),
        _ => {}
    }
    if cli.default_config {
        print!("{}", config::DEFAULT_TOML);
        return Ok(());
    }
    if let Some(Command::ClaudeStatusline { cmd }) = &cli.command {
        std::process::exit(claude_tap::run(cmd));
    }
    if let Some(Command::CodexHook) = &cli.command {
        std::process::exit(codex_hook::run());
    }
    if let Some(Command::Migrate { from, print, force }) = &cli.command {
        let to = cli.config.clone().unwrap_or_else(config::default_path);
        return run_migrate(from.clone(), &to, *print, *force);
    }
    #[cfg(unix)]
    if let Some(Command::Init(args)) = cli.command {
        return init::run(args);
    }
    if let Some(Command::Doctor) = cli.command {
        return doctor::run(&cli.session, cli.socket.as_deref());
    }
    let transport = match &cli.socket {
        #[cfg(unix)]
        Some(path) => hc_proto::Transport::Socket(path.clone()),
        #[cfg(not(unix))]
        Some(_) => anyhow::bail!("--socket is only supported on Unix; use HC_SESSION"),
        None => hc_proto::Transport::hc(Some(&cli.session)),
    };
    #[cfg(unix)]
    match cli.command {
        Some(Command::Lead(action)) => return lead_launch::run(action, &transport, cli.config.as_deref()),
        Some(Command::Task(action)) => return task::run(&transport, action),
        _ => {}
    }
    let log = logging::init()?;
    tracing::info!(pid = std::process::id(), session = %cli.session, socket = ?cli.socket, config = ?cli.config, "corgi starting");
    let attach = match cli.command {
        Some(Command::Attach { terminal }) => Some(terminal),
        _ => None,
    };
    // A broken config stops here, before the screen is taken, with the reason.
    let config_path = cli.config.clone().unwrap_or_else(config::default_path);
    let result = config::load(&config_path)
        .map_err(anyhow::Error::msg)
        .and_then(|config| {
            app::run(app::Options {
                transport,
                session: cli.session.clone(),
                attach,
                config,
                config_path,
            })
        });
    if let Err(e) = result {
        tracing::error!("{e:#}");
        eprintln!("corgi: {e:#}\nlog: {}", log.display());
        std::process::exit(1);
    }
    Ok(())
}

/// `corgi migrate`.
fn run_migrate(from: Option<PathBuf>, to: &std::path::Path, print: bool, force: bool) -> anyhow::Result<()> {
    let from = from.unwrap_or_else(|| {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map_or_else(|| paths::home().join(".config"), PathBuf::from)
            .join("herdr/config.toml")
    });
    let text = std::fs::read_to_string(&from).map_err(|e| anyhow::anyhow!("{}: {e}", from.display()))?;
    let shown = from.display().to_string();
    let shown = match shown.strip_prefix(&paths::home().display().to_string()) {
        Some(rest) => format!("~{rest}"),
        None => shown,
    };
    let m = migrate::migrate(&text, &shown).map_err(anyhow::Error::msg)?;
    if print {
        print!("{}", m.text);
        return Ok(());
    }
    if to.exists() && !force {
        anyhow::bail!(
            "{} is there already: --print shows the new one, --force replaces it (keeping it as {}.bak)",
            to.display(),
            to.display()
        );
    }
    if let Some(dir) = to.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if to.exists() {
        let bak = PathBuf::from(format!("{}.bak", to.display()));
        std::fs::copy(to, &bak)?;
        eprintln!("kept the old one as {}", bak.display());
    }
    std::fs::write(to, &m.text)?;
    eprintln!("wrote {} (from {shown})", to.display());
    if !m.notes.is_empty() {
        eprintln!("not carried over:");
        for n in &m.notes {
            eprintln!("  - {n}");
        }
    }
    Ok(())
}
