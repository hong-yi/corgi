#![cfg(unix)]
// Run this test again with an isolated environment. No process-wide mutation
// and no fallback to an installed provider, even when a fixture is missing.
use corgi_adapters::{Outcome, Provider, probe, run};
use rustix::io::Errno;
use rustix::process::{Pid, test_kill_process};
use serde_json::{Value, json};
use std::env;
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

const FIXTURE: &str = r#"#!/bin/sh
set -eu
base=${0%/*}
test "$PWD" != "$base"
test ! -f private-project-file
test "$TMPDIR" = "$HOME/tmp"
test "$(cd "$HOME/work" && pwd -P)" = "$(pwd -P)"
if env | grep -Eq '^(CORGI_|HC_|GITHUB_|AWS_|NODE_OPTIONS|ANTHROPIC_BASE_URL|OPENAI_BASE_URL)'; then exit 31; fi
case "$*" in *secret*|*--model*|*bypass*|*'managed lead'*|*'managed worker'*) exit 32;; esac
if [ "$1" = --version ]; then
    test -z "${CODEX_API_KEY-}${OPENAI_API_KEY-}${ANTHROPIC_API_KEY-}"
    cat "$base/banner"
    exit 0
fi
printf '%s\n' "$HOME" > "$base/home"
printf '%s\n' "$@" > "$base/args"
case "${0##*/}" in
  codex) test "${CODEX_API_KEY}" = codex-secret; test -z "${ANTHROPIC_API_KEY-}${OPENAI_API_KEY-}"; test -s result.json;;
  claude) test "${ANTHROPIC_API_KEY}" = anthropic-secret; test -z "${CODEX_API_KEY-}${OPENAI_API_KEY-}";;
  pi) test "${OPENAI_API_KEY}" = openai-secret; test -z "${CODEX_API_KEY-}${ANTHROPIC_API_KEY-}";;
esac
input=$(cat)
case "$input" in *'No hc, tools'*'native subagents'*'request-secret'*) :;; *) exit 33;; esac
case "$input" in *'managed lead'*) echo lead;; *'managed worker'*) echo worker;; *) exit 34;; esac > "$base/role"
echo raw-secret >&2
case "$(cat "$base/action")" in
  hold|orphan)
    sleep 30 &
    echo "$!" > "$base/child"
    if [ "$(cat "$base/action")" = hold ]; then wait; fi;;
  flood) exec dd if=/dev/zero bs=65536 count=17;;
esac
sed "s|WORKDIR|$(pwd -P)|g" "$base/output"
if [ "$(cat "$base/action")" = fail ]; then exit 1; fi
"#;

fn stream(provider: Provider, answer: Value) -> String {
    let text = answer.to_string();
    let message = json!({"role":"assistant","content":[{"type":"thinking","thinking":"raw-secret"},
        {"type":"text","text":text}],"stopReason":"stop"});
    let events = match provider {
        Provider::Codex => vec![
            json!({"type":"thread.started","thread_id":"session-1"}),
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

fn invoke(provider: Provider, planner: bool, output: &str, action: &str) -> anyhow::Result<Outcome> {
    fs::write("output", output).unwrap();
    fs::write("action", action).unwrap();
    let start = Instant::now();
    let outcome = run(provider, planner, "request-secret", Path::new("."), || {
        assert!(start.elapsed() < Duration::from_secs(5));
        action == "hold" && fs::metadata("child").is_ok_and(|m| m.len() > 0)
    });
    if let Ok(home) = fs::read_to_string("home") {
        assert!(!Path::new(home.trim()).exists());
    }
    if matches!(action, "hold" | "orphan") {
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
    let (provider, banner, version, flags, secret) = match name {
        "codex" => (
            Provider::Codex,
            "codex-cli 0.180.0",
            "0.180.0",
            "--json --ephemeral --no-subagents multi_agent_v2 shell_tool hooks --ignore-user-config --ignore-rules --output-schema -",
            "codex-secret",
        ),
        "claude" => (
            Provider::Claude,
            "2.1.358 (Claude Code)",
            "2.1.358",
            "--print --bare --safe-mode --tools --disable-slash-commands --strict-mcp-config --no-session-persistence dontAsk json",
            "anthropic-secret",
        ),
        "pi" => (
            Provider::Pi,
            "1.12.0",
            "1.12.0",
            "--print --mode json --no-session --no-tools --no-skills --no-mcp --no-extensions --no-context-files --no-approve",
            "openai-secret",
        ),
        _ => unreachable!(),
    };
    assert!(probe(provider).is_err());
    assert!(matches!(
        run(provider, false, "request-secret", Path::new("."), || true),
        Ok(Outcome::Cancelled)
    ));
    fs::write(name, FIXTURE).unwrap();
    fs::set_permissions(name, Permissions::from_mode(0o700)).unwrap();
    fs::write("private-project-file", "secret").unwrap();
    fs::write("banner", format!("{banner}.1 raw-secret")).unwrap();
    rejected(provider, "", "");
    assert!(!Path::new("args").exists());
    fs::write("banner", banner).unwrap();
    assert_eq!(probe(provider).unwrap(), version);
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
        assert!(args.contains("--tools\n\n") && args.contains("--setting-sources\n\n"));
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
    rejected(provider, &stream(provider, json!({"report":secret,"tasks":[]})), "");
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

#[test]
fn fixtures() {
    if let Ok(name) = env::var("CORGI_ADAPTER_FIXTURE") {
        assert_eq!(env::var_os("PATH").unwrap(), env::current_dir().unwrap().as_os_str());
        exercise(&name);
        return;
    }
    for name in ["codex", "claude", "pi"] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().canonicalize().unwrap();
        let mut cmd = Command::new(env::current_exe().unwrap());
        cmd.args(["--exact", "fixtures"])
            .current_dir(&path)
            .env_clear()
            .env("PATH", &path)
            .env("CORGI_ADAPTER_FIXTURE", name)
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
            result.status.success(),
            "{name}: {} {}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
    }
}
