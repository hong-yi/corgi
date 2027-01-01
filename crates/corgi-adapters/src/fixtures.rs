//! Exercise all routes with executable fixtures under a fresh private PATH.
// Run this test again with an isolated environment. No fallback to an
// installed provider, even when a fixture is missing.
use super::{Outcome, Provider};
#[cfg(feature = "fixture-providers")]
use super::{probe, run};
use rustix::io::Errno;
use rustix::process::{Pid, test_kill_process};
use serde_json::{Value, json};
use std::env;
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

#[cfg(not(feature = "fixture-providers"))]
fn run(
    provider: Provider,
    planner: bool,
    text: &str,
    _: &Path,
    mut cancelled: impl FnMut() -> bool,
) -> anyhow::Result<Outcome> {
    super::run_with(
        provider,
        planner,
        text,
        super::fixture_login::executable,
        super::fixture_login::command,
        &mut cancelled,
    )
}

#[cfg(not(feature = "fixture-providers"))]
fn probe(provider: Provider) -> anyhow::Result<String> {
    super::checked(provider, &super::fixture_login::executable(provider)?, &mut || false)?;
    Ok(provider.info().1.into())
}
const FIXTURE: &str = r#"#!/bin/sh
set -eu
base=${0%/*}
test "$PWD" != "$base"
test ! -f private-project-file
test "$TMPDIR" = "$HOME/tmp"
test "$(cd "$HOME/work" && pwd -P)" = "$(pwd -P)"
test "$CODEX_HOME" = "$HOME"
test "$CLAUDE_CONFIG_DIR" = "$HOME"
test "$PI_CODING_AGENT_DIR" = "$HOME"
test -z "${CODEX_API_KEY-}${OPENAI_API_KEY-}${ANTHROPIC_API_KEY-}${CLAUDE_CODE_OAUTH_TOKEN-}"
test -z "${CORGI_TOKEN-}${HC_SOCKET-}${AWS_PROFILE-}${GITHUB_TOKEN-}${NODE_OPTIONS-}${OPENAI_BASE_URL-}${ANTHROPIC_BASE_URL-}"
case "$*" in *secret*|*--model*|*bypass*|*'managed lead'*|*'managed worker'*) exit 32;; esac
if [ "$1" = --version ]; then
    test "$#" = 1
    if read -r unexpected || test -n "$unexpected"; then exit 35; fi
    cat "$base/${0##*/}.banner"
    exit 0
fi
printf '%s\n' "$HOME" > "$base/home"
printf '%s\n' "$@" > "$base/args"
if [ "${0##*/}" = codex ]; then test -s result.json; fi
input=$(cat)
case "$input" in *'No hc, tools'*'native subagents'*'request-secret'*) :;; *) exit 33;; esac
case "$input" in *'managed lead'*) echo lead;; *'managed worker'*) echo worker;; *) exit 34;; esac > "$base/role"
echo raw-secret >&2
action=$(cat "$base/action")
case "$action" in
  hold|orphan)
    sleep 30 &
    echo "$!" > "$base/child"
    if [ "$action" = hold ]; then wait; fi;;
  no_login) echo "not logged in raw-secret" >&2; exit 1;;
  diagnostics) exec dd if=/dev/zero bs=65536 count=2 >&2;;
  flood) exec dd if=/dev/zero bs=65536 count=17;;
esac
sed "s|WORKDIR|$(pwd -P)|g" "$base/output"
if [ "$action" = fail ]; then exit 1; fi
"#;

fn stream(provider: Provider, answer: Value) -> String {
    let text = answer.to_string();
    let message = json!({"role":"assistant","content":[{"type":"thinking","thinking":"raw-secret"},
        {"type":"text","text":text}],"stopReason":"stop"});
    let events = match provider {
        Provider::Codex => vec![
            json!({"type":"thread.started","thread_id":"session-1"}),
            json!({"type":"item.completed","item":{"id":"warning","type":"error","message":
                "Code Mode is unavailable because code-mode host is disabled. Code mode will fail closed; enable `features.code_mode_host` and install `codex-code-mode-host`."}}),
            json!({"type":"turn.started"}),
            json!({"type":"item.completed","item":{"id":"item_0","type":"reasoning","text":"raw-secret"}}),
            json!({"type":"item.completed","item":{"id":"item_1","type":"agent_message","phase":"final_answer","text":text}}),
            json!({"type":"turn.completed","usage":{"input_tokens":10,"output_tokens":20}}),
        ],
        Provider::Claude => vec![
            json!({"type":"result","subtype":"success","is_error":false,"stop_reason":"end_turn","result":text,
                "session_id":"session-1","permission_denials":[],"num_turns":1,"duration_ms":128}),
        ],
        Provider::Pi => vec![
            json!({"type":"session","version":3,"id":"session-1","cwd":"WORKDIR"}),
            json!({"type":"agent_start"}),
            json!({"type":"turn_start"}),
            json!({"type":"message_start","message":{"role":"system"}}),
            json!({"type":"message_end","message":{"role":"system"}}),
            json!({"type":"message_start","message":{"role":"user","content":"request-secret"}}),
            json!({"type":"message_end","message":{"role":"user","content":"request-secret"}}),
            json!({"type":"message_start","message":{"role":"assistant","content":[]}}),
            json!({"type":"message_update","assistantMessageEvent":{"type":"text_delta","delta":text}}),
            json!({"type":"message_end","message":message}),
            json!({"type":"turn_end","message":message,"toolResults":[]}),
            json!({"type":"agent_end","messages":[{"role":"user"},message],"willRetry":false}),
            json!({"type":"agent_settled","aborted":false}),
        ],
    };
    events.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")
}

// Container PID 1 may leave orphans as zombies, keeping their process group
// alive. Adopt only in this isolated test process and wait for the synthetic
// sleep by PID. The adapter must still kill it and reap its own leader.
#[cfg(target_os = "linux")]
fn reap_helper() -> std::thread::JoinHandle<()> {
    use rustix::process::{WaitOptions, set_child_subreaper, waitpid};

    set_child_subreaper(Some(Pid::INIT)).unwrap();
    std::thread::spawn(|| {
        let start = Instant::now();
        loop {
            if let Ok(text) = fs::read_to_string("child")
                && let Some(pid) = text.trim().parse().ok().and_then(Pid::from_raw)
                && let Ok(Some(_)) = waitpid(Some(pid), WaitOptions::NOHANG)
            {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(5), "fixture helper survived");
            std::thread::sleep(Duration::from_millis(5));
        }
    })
}

fn invoke(provider: Provider, planner: bool, output: &str, action: &str) -> anyhow::Result<Outcome> {
    fs::write("output", output).unwrap();
    fs::write("action", action).unwrap();
    #[cfg(target_os = "linux")]
    let reaper = matches!(action, "hold" | "orphan").then(reap_helper);
    let start = Instant::now();
    let outcome = run(provider, planner, "request-secret", Path::new("."), || {
        assert!(start.elapsed() < Duration::from_secs(5));
        action == "hold" && fs::metadata("child").is_ok_and(|m| m.len() > 0)
    });
    if let Ok(home) = fs::read_to_string("home") {
        assert!(!Path::new(home.trim()).exists());
    }
    if matches!(action, "hold" | "orphan") {
        #[cfg(target_os = "linux")]
        reaper.unwrap().join().unwrap();
        let child = fs::read_to_string("child").unwrap().trim().parse().unwrap();
        assert_eq!(test_kill_process(Pid::from_raw(child).unwrap()), Err(Errno::SRCH));
        fs::remove_file("child").unwrap();
    }
    outcome
}

fn rejected(provider: Provider, output: &str, action: &str) {
    let err = invoke(provider, false, output, action)
        .err()
        .expect("expected rejection");
    let message = format!("{err:#}");
    assert!(message.len() < 256 && !message.contains("secret"), "{message}");
}

fn exercise(name: &str) {
    let (provider, banner, version, flags) = match name {
        "codex" => (
            Provider::Codex,
            "codex-cli 0.180.0",
            "0.180.0",
            "--json --ephemeral --no-subagents multi_agent_v2 shell_tool hooks --ignore-user-config --ignore-rules --output-schema -",
        ),
        "claude" => (
            Provider::Claude,
            "2.1.358 (Claude Code)",
            "2.1.358",
            "", // Check the entire argument list, including empty arguments, below.
        ),
        "pi" => (
            Provider::Pi,
            "1.12.0",
            "1.12.0",
            "--print --mode json --no-session --no-tools --no-skills --no-mcp --no-extensions --no-context-files --no-approve",
        ),
        _ => unreachable!(),
    };
    assert!(probe(provider).is_err());
    assert!(matches!(
        run(provider, false, "request-secret", Path::new("."), || true),
        Ok(Outcome::Cancelled)
    ));
    std::os::unix::fs::symlink("/bin/true", name).unwrap();
    assert!(probe(provider).is_err());
    fs::remove_file(name).unwrap();
    fs::write(name, FIXTURE).unwrap();
    fs::set_permissions(name, Permissions::from_mode(0o700)).unwrap();
    fs::write("private-project-file", "secret").unwrap();
    fs::write(format!("{name}.banner"), format!("{banner}.1 raw-secret")).unwrap();
    rejected(provider, "", "");
    assert!(!Path::new("args").exists());
    fs::write(format!("{name}.banner"), banner).unwrap();
    // Even a matching banner cannot enable native turns on Linux. Exercise
    // both public entry points only inside this private fixture PATH.
    #[cfg(all(not(feature = "fixture-providers"), not(target_os = "macos")))]
    {
        let error = super::probe(provider).unwrap_err().to_string();
        assert!(error.contains("requires macOS"));
        let turn = super::run(provider, false, "request-secret", Path::new("."), || false);
        assert_eq!(turn.err().unwrap().to_string(), error);
    }
    assert_eq!(probe(provider).unwrap(), version);
    for invalid in ["", " ", "bad\0input", &"a".repeat(16385)] {
        assert!(run(provider, false, invalid, Path::new("."), || false).is_err());
    }
    assert!(!Path::new("args").exists());
    let no_login = invoke(provider, false, "", "no_login").err().unwrap();
    assert!(no_login.to_string().contains("login unavailable") && !format!("{no_login:#}").contains("secret"));
    let worker = stream(provider, json!({"report":"done","tasks":[]}));
    let lead = stream(provider, json!({"report":"planned","tasks":["one","two"]}));
    for (planner, output, expected, role) in [
        (true, &lead, "planned", "lead"),
        (false, &worker, "done", "worker"),
        (true, &worker, "done", "lead"),
    ] {
        let Outcome::Completed { session, report, tasks } = invoke(provider, planner, output, "").unwrap() else {
            panic!("unexpected cancellation");
        };
        assert_eq!(session, "session-1");
        assert_eq!(report, expected);
        if expected == "planned" {
            assert_eq!(tasks, ["one", "two"]);
        } else {
            assert!(tasks.is_empty());
        }
        assert_eq!(fs::read_to_string("role").unwrap().trim(), role);
    }
    let args = fs::read_to_string("args").unwrap();
    for flag in flags.split_whitespace() {
        assert!(args.lines().any(|arg| arg == flag), "{flag}");
    }
    if provider == Provider::Claude {
        assert_eq!(
            args.lines().collect::<Vec<_>>(),
            [
                "--print",
                "--restricted",
                "--safe-mode",
                "--setting-sources",
                "",
                "--settings",
                r#"{"disableAllHooks":true}"#,
                "--tools",
                "",
                "--disallowedTools",
                "mcp__*",
                "--disable-slash-commands",
                "--strict-mcp-config",
                "--no-chrome",
                "--permission-mode",
                "dontAsk",
                "--permission-prompts",
                "none",
                "--no-session-persistence",
                "--output-format",
                "json",
            ]
        );
    }
    if provider == Provider::Codex {
        assert!(args.starts_with("--ask-for-approval\nnever\nexec\n"));
        assert!(args.contains("--web-search\ndisabled\n") && args.ends_with("\n-\n"));
        assert!(args.contains("cli_auth_credentials_store=\"file\""));
        for name in [
            "multi_agent",
            "multi_agent_v2",
            "plugins",
            "hooks",
            "apps",
            "shell_tool",
            "code_mode_host",
        ] {
            assert!(args.contains(&format!("--disable\n{name}\n")));
        }
    }
    if provider == Provider::Pi {
        assert_eq!(
            args.lines().collect::<Vec<_>>(),
            [
                "--print",
                "--mode",
                "json",
                "--no-session",
                "--no-approve",
                "--no-tools",
                "--no-extensions",
                "--no-mcp",
                "--no-skills",
                "--no-prompt-templates",
                "--no-themes",
                "--no-context-files",
                "--offline",
            ]
        );
    }
    let auth_error = match provider {
        Provider::Codex => json!({"type":"error","message":"401 unauthorized raw-secret"}),
        Provider::Claude => json!({"type":"result","is_error":true,"result":"Not logged in raw-secret"}),
        Provider::Pi => {
            json!({"type":"message_end","message":{"role":"assistant","stopReason":"error","errorMessage":"OAuth refresh failed raw-secret"}})
        }
    };
    for action in ["", "fail"] {
        let err = invoke(provider, false, &auth_error.to_string(), action).err().unwrap();
        assert!(err.to_string().contains("login") && !format!("{err:#}").contains("secret"));
    }
    rejected(provider, &lead, "");
    rejected(provider, &worker, "fail");
    rejected(provider, &worker.replace("session-1", ""), "");
    rejected(provider, &worker.replace("session-1", "bad/id"), "");
    rejected(provider, &format!("{worker}\n{worker}"), "");
    rejected(
        provider,
        &stream(provider, json!({"report":"ok","tasks":[],"session_id":"forged"})),
        "",
    );
    rejected(provider, "raw-secret {", "");
    rejected(provider, &worker, "flood");
    rejected(provider, &worker, "diagnostics");

    rejected(
        provider,
        &stream(provider, json!({"report":"x","tasks":[],"provider":"other"})),
        "",
    );
    let denied = match provider {
        Provider::Codex => worker.replace("reasoning", "command_execution"),
        Provider::Claude => worker.replace(
            "\"permission_denials\":[]",
            "\"permission_denials\":[{\"tool_name\":\"Bash\"}]",
        ),
        Provider::Pi => worker.replace("text_delta", "toolcall_start"),
    };
    rejected(provider, &denied, "");
    let failed = match provider {
        Provider::Codex => worker.replace("turn.completed", "turn.failed"),
        Provider::Claude => worker.replace("\"is_error\":false", "\"is_error\":true"),
        Provider::Pi => worker.replace("\"aborted\":false", "\"aborted\":true"),
    };
    rejected(provider, &failed, "");
    if provider == Provider::Claude {
        rejected(
            provider,
            &worker.replace("\"is_error\":false", "\"is_error\":true,\"is_error\":false"),
            "",
        );
    }
    if provider == Provider::Codex {
        rejected(provider, &worker.replace("final_answer", "commentary"), "");
        rejected(
            provider,
            &worker.replace("Code mode will fail closed", "Authentication failed"),
            "",
        );
        rejected(
            provider,
            &worker.replace("code-mode host is disabled", "unknown error"),
            "",
        );
        rejected(
            provider,
            &worker.replace(
                "\"type\":\"turn.completed\"",
                "\"type\":\"turn.completed\",\"status\":\"failed\"",
            ),
            "",
        );
    }
    if provider != Provider::Claude {
        rejected(provider, worker.rsplit_once('\n').unwrap().0, "");
        rejected(provider, &format!("{worker}\n{{\"type\":\"error\"}}"), "");
    }
    if provider == Provider::Pi {
        rejected(provider, &worker.replace("WORKDIR", "/"), "");
        rejected(
            provider,
            &worker.replace("\"messages\":[", "\"messages\":[{\"role\":\"toolResult\"},"),
            "",
        );
        rejected(provider, &worker.replace("stop", "length"), "");
        rejected(
            provider,
            &worker.replace("\"willRetry\":false", "\"willRetry\":true"),
            "",
        );
    }
    rejected(provider, "malformed", "orphan");
    assert!(matches!(
        invoke(provider, false, "", "hold").unwrap(),
        Outcome::Cancelled
    ));
}

fn routes() {
    let providers = [Provider::Codex, Provider::Claude, Provider::Pi];
    for p in providers {
        let (name, _, banner) = p.info();
        fs::write(name, FIXTURE).unwrap();
        fs::set_permissions(name, Permissions::from_mode(0o700)).unwrap();
        fs::write(format!("{name}.banner"), banner).unwrap();
    }
    for lead in providers {
        let plan = stream(lead, json!({"report":"planned","tasks":["request-secret"]}));
        let Outcome::Completed { tasks, .. } = invoke(lead, true, &plan, "").unwrap() else {
            panic!("planner cancelled");
        };
        assert_eq!(tasks, ["request-secret"]);
        for worker in providers {
            let result = stream(worker, json!({"report":"answer","tasks":[]}));
            fs::write("output", result).unwrap();
            let outcome = run(worker, false, &tasks[0], Path::new("private-project"), || false).unwrap();
            assert!(matches!(outcome, Outcome::Completed {report,tasks,..} if report == "answer" && tasks.is_empty()));
            assert_eq!(fs::read_to_string("role").unwrap().trim(), "worker");
        }
    }
}

#[test]
fn fixtures() {
    if let Ok(name) = env::var("CORGI_ADAPTER_FIXTURE") {
        assert_eq!(env::var_os("PATH").unwrap(), env::current_dir().unwrap().as_os_str());
        assert_eq!(env::var_os("HOME").unwrap(), env::current_dir().unwrap().as_os_str());
        assert!(
            env::current_dir()
                .unwrap()
                .starts_with(Path::new("/tmp").canonicalize().unwrap())
        );
        assert!(fs::read_dir(".").unwrap().next().is_none());
        if name == "routes" {
            routes();
        } else {
            exercise(&name);
        }
        return;
    }
    for name in ["codex", "claude", "pi", "routes"] {
        let dir = tempfile::Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in("/tmp")
            .unwrap();
        let path = dir.path().canonicalize().unwrap();
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.args(["--exact", "fixtures::fixtures"])
            .current_dir(&path)
            .env_clear()
            .env("PATH", &path)
            .env("CORGI_ADAPTER_FIXTURE", name)
            .env("HOME", &path)
            .env("CODEX_HOME", &path)
            .env("CLAUDE_CONFIG_DIR", &path)
            .env("PI_CODING_AGENT_DIR", &path)
            .env("CLAUDE_CODE_OAUTH_TOKEN", "synthetic")
            .env("HC_SOCKET", "secret")
            .env("CORGI_TOKEN", "secret")
            .env("AWS_PROFILE", "secret")
            .env("GITHUB_TOKEN", "secret")
            .env("NODE_OPTIONS", "secret")
            .env("OPENAI_BASE_URL", "secret")
            .env("ANTHROPIC_BASE_URL", "secret")
            .env("CODEX_API_KEY", "codex-secret");
        if name != "claude" {
            cmd.env("OPENAI_API_KEY", "openai-secret");
        }
        if name != "pi" {
            cmd.env("ANTHROPIC_API_KEY", "anthropic-secret");
        }
        let result = cmd.output().unwrap();
        assert!(
            path.join("role").is_file() || !result.status.success(),
            "fixture test did not execute"
        );
        assert!(
            result.status.success(),
            "{name}: {} {}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }
}
