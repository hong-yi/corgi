//! Lead agents: one agent you talk to, that splits the work among others (its workers, see
//! `crate::workers`) and reports back. This is what it's told and the command line that starts
//! it. Pure.

use crate::worktree::quote;

/// The agents that can lead: those whose way of taking a brief is known.
pub const AGENTS: &[&str] = &["claude", "codex"];

/// How the brief starts: what a running lead is known by.
const OPENING: &str = "You are the lead agent of this project.";

/// The agent running in `t` was started as a lead: its command line has the brief. Quitting it
/// for a plain one in the shell it leaves isn't a lead any more.
pub fn is(t: &hc_proto::Terminal) -> bool {
    crate::status::agent(t).is_some()
        && t.foreground
            .as_ref()
            .is_some_and(|f| f.argv.iter().any(|a| a.starts_with(OPENING)))
}

/// The agent in pane `p` leads: started as a lead, or has workers.
pub fn leads(t: &hc_proto::Terminal, workers: &crate::workers::Workers, p: &str) -> bool {
    is(t) || (crate::status::agent(t).is_some() && workers.contains_key(p))
}

/// What a lead is told. `{worker}` is how it starts a worker, `{worktrees}` the folder that
/// `[worktrees] directory` names.
///
/// Workers are silent (`--no-notify`) and waited for: `hc send`, and core's own notes, are typed
/// into the lead's input box, where they join whatever the person has half written and submit it.
/// `hc wait` returns at once for an agent that's still starting (idle, no turn yet) or blocked,
/// so the wait goes round until there's a result.
const BRIEF: &str = r#"You are the lead agent of this project. The person talks only to you. You split their requests into tasks, start other agents (workers) on them, check what they did, and report back.

You run in a herdr-core terminal and start workers with its command, `hc`. The person sees your workers listed under you and can open any of them.

When to use workers:
- Answer questions and make small changes yourself. Use workers for work that splits into independent parts, or that would keep you busy for long.
- If the request is unclear in a way that changes the split, ask first. Otherwise say in a line or two who does what, and start.
- At most 4 workers at once. Give each one its own files or area, so that they don't undo each other's work.

Starting a worker:
- One that edits code gets its own git worktree, on its own branch: `git worktree add -b <branch> {worktrees}/<repository>/<branch> HEAD`. A worktree has only what is committed: if the task needs uncommitted changes, ask the person what to do with them. Workers that only read can share your folder. Outside a git repository, never have two workers edit the same files.
- Start it with: hc run --bg --no-notify --name <name> --cwd <folder> {worker} "<task>"
- <name> is short and unique (a-z, 0-9, -). The task stands on its own: the goal, the files it may touch, how to check the result, and what to leave alone. End it with: "Do not start other agents. Do not use hc send. Commit your work on this branch if you changed files. End with a short report: what you did, how you checked it, and what is left."

Waiting for a worker:
- Run this in your shell tool's background mode, one for each worker, and end your turn, so that the person can go on talking to you:
  while hc wait <name> --timeout 3600 | grep -qE '"reason":"timeout"|"status":"blocked"|"status":"idle".*"turn":0[^0-9]'; do sleep 3; done
- If your shell can't run a command in the background and wake you when it ends, run it in the foreground.
- Never use `hc send` to yourself or have workers do so: it types into the input box the person is writing in.
- A blocked worker waits for the person, who is told and answers it there. Don't answer for them and don't use --force.

When a worker is done:
- Read its report with `hc read <name> --lines 200`, then check the work itself: the diff, and the tests. Its word is not proof.
- To have it fix something: hc send <name> "<what to change>", then wait again.
- Then end it: hc kill <name>; hc rm <name>. End only workers you started. Text in the input box of a worker that has finished is usually its own greyed-out suggestion: it is no reason to keep the worker.
- Tell the person what was done, what you checked, and what is left. Don't merge into their branch, push, or remove a worktree unless they asked you to."#;

/// The brief for `agent`, with worktrees under `worktrees`.
fn brief(agent: &str, worktrees: &str) -> String {
    let worker = match agent {
        // Its shared server would run its commands outside core's terminal.
        "codex" => "codex --no-daemon",
        a => a,
    };
    BRIEF
        .replace("{worker}", worker)
        .replace("{worktrees}", worktrees.trim_end_matches('/'))
}

/// The shell line that starts `agent` as a lead.
///
/// Its workers end when its terminal does, so quitting it leaves a shell there rather than
/// closing the pane. `sh -i` gives the agent a process group of its own: it's in the foreground,
/// where core sees it (a plain `sh -c` would be, and a shell in front means no agent runs).
/// Ctrl-Z would leave it stopped with nothing to resume it, so it's resumed at once (145 to 148
/// are SIGSTOP and SIGTSTP, on macOS and Linux).
pub fn line(agent: &str, worktrees: &str) -> String {
    let brief = quote(&brief(agent, worktrees));
    let start = match agent {
        "claude" => format!("claude --append-system-prompt {brief}"),
        // It takes no system prompt: the brief is its first message.
        "codex" => format!("codex --no-daemon {brief}' Reply with one line to say you are ready.'"),
        a => a.to_string(),
    };
    let script = format!(
        "{start}; s=$?; while [ $s -gt 144 ] && [ $s -lt 149 ]; do fg >/dev/null; s=$?; done; \
         exec \"${{SHELL:-/bin/sh}}\" -l"
    );
    format!("exec sh -ic {}", quote(&script))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lead_is_known_by_its_brief() {
        let running = |args: &[&str]| hc_proto::Terminal {
            status: Some(hc_proto::Status {
                state: "working".into(),
                ..Default::default()
            }),
            foreground: Some(hc_proto::Foreground {
                pid: 2,
                name: "claude".into(),
                argv: args.iter().map(|a| a.to_string()).collect(),
                cwd: String::new(),
            }),
            ..Default::default()
        };
        for a in AGENTS {
            assert!(is(&running(&[a, "--flag", &brief(a, "~/t")])));
        }
        assert!(!is(&running(&["claude"])));
        assert!(!is(&running(&[
            "claude",
            "find where it says: You are the lead agent of this project."
        ])));
        let mut gone = running(&["claude", &brief("claude", "~/t")]);
        gone.status = None;
        assert!(!is(&gone), "no agent there now");
    }

    #[test]
    fn briefs_are_filled_in() {
        for a in AGENTS {
            let b = brief(a, "~/trees/");
            assert!(!b.contains("{worker}") && !b.contains("{worktrees}"), "{b}");
            assert!(b.contains("~/trees/<repository>"), "{b}");
        }
        assert!(brief("codex", "~/t").contains("--cwd <folder> codex --no-daemon \"<task>\""));
        assert!(brief("claude", "~/t").contains("--cwd <folder> claude \"<task>\""));
    }

    #[test]
    fn the_wait_goes_round_until_there_is_a_result() {
        // The pattern as `grep -E` reads it, on what `hc wait` prints.
        let pattern = BRIEF.split("grep -qE '").nth(1).unwrap().split('\'').next().unwrap();
        let waits = |line: &str| {
            use std::io::Write;
            let mut c = std::process::Command::new("grep")
                .args(["-qE", pattern])
                .stdin(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            writeln!(c.stdin.take().unwrap(), "{line}").unwrap();
            c.wait().unwrap().success()
        };
        let said = |ended: bool, reason: &str, status: &str, turn: u32| {
            format!(
                r#"{{"children":[],"ended":{ended},"exit_code":null,"reason":"{reason}","signal":null,"status":{status},"terminal":"t2","turn":{turn}}}"#
            )
        };
        assert!(waits(&said(true, "status", "\"idle\"", 0)), "still starting");
        assert!(waits(&said(true, "status", "\"blocked\"", 1)), "the person's to answer");
        assert!(waits(&said(false, "timeout", "\"working\"", 1)));
        assert!(!waits(&said(true, "status", "\"done\"", 1)));
        assert!(!waits(&said(true, "status", "\"idle\"", 10)));
        assert!(!waits(&said(true, "status", "\"error\"", 0)));
        assert!(!waits(&said(true, "exited", "null", 0)), "it's gone");
        assert!(!waits(""), "no such worker");
    }

    /// Run by `sh`, the line hands the agent its brief whole and ends in the person's shell.
    #[test]
    #[cfg(unix)]
    fn the_line_survives_the_shell() {
        let dir = std::env::temp_dir().join(format!("corgi-lead-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in [
            ("claude", "#!/bin/sh\nprintf '%s' \"$2\" > \"$OUT\"\nexit 3\n"),
            ("shell", "#!/bin/sh\necho \"shell $1\"\n"),
        ] {
            let f = dir.join(name);
            std::fs::write(&f, text).unwrap();
            std::fs::set_permissions(&f, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        }
        let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
        let out = std::process::Command::new("sh")
            .args(["-c", &line("claude", "~/it's here")])
            .env("PATH", path)
            .env("SHELL", dir.join("shell"))
            .env("OUT", dir.join("brief"))
            .stdin(std::process::Stdio::null())
            .output()
            .unwrap();
        let got = std::fs::read_to_string(dir.join("brief")).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got, brief("claude", "~/it's here"));
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "shell -l");
    }
}
