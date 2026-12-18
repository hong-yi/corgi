//! `corgi codex-hook`: a Codex hook that reports Codex's open questions as `blocked`.
//!
//! Codex reports its own status (OSC 7501), but when it asks you something with
//! `request_user_input_async` it queues the question and keeps working, and keeps reporting
//! `working`: nothing says it needs you. Codex runs its hooks with the hook's JSON on stdin,
//! so this follows the questions:
//!
//! - `PreToolUse` of `request_user_input_async` (or `request_user_input`): each question is
//!   open; report `blocked` (`kind=question`, the question as `msg`).
//! - `UserPromptSubmit` with a `<send_user_message_question_reply>`: Codex sends your answers
//!   one at a time, each naming its question (`questionItemId`: tool, call id, index). When
//!   none is left open, report `working` again.
//! - Any other prompt, `Stop`, `Interrupt` or `SessionStart`: forget them. Codex reports the
//!   turn's end itself.
//!
//! The report goes to the terminal Codex runs in (its parent's tty: hooks have no `/dev/tty`),
//! where core reads it like Codex's own. Open questions are kept per session in corgi's state
//! folder. Outside herdr-core (no `HC_TERMINAL_ID`) it does nothing. It never prints or fails:
//! Codex reads a hook's output and exit code.

use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::PathBuf;

const ASK_TOOLS: &[&str] = &["request_user_input_async", "request_user_input"];
const REPLY_TAG: &str = "<send_user_message_question_reply>";
const REPLY_END: &str = "</send_user_message_question_reply>";

/// Open questions: `<call id>:<index>` to the question's title.
pub type Open = BTreeMap<String, String>;

#[derive(Debug, PartialEq, Eq)]
pub enum Report {
    /// Waiting for you; the first open question.
    Blocked(String),
    /// Every question answered; back to the turn.
    Working,
}

/// What `input` (one hook call's JSON) changes, and what to report.
pub fn apply(open: &mut Open, input: &Value) -> Option<Report> {
    match input["hook_event_name"].as_str()? {
        "PreToolUse" => {
            let tool = input["tool_name"].as_str()?;
            if !ASK_TOOLS.contains(&tool) {
                return None;
            }
            let call = input["tool_use_id"].as_str().unwrap_or("?");
            let questions = input["tool_input"]["questions"].as_array()?;
            for (i, q) in questions.iter().enumerate() {
                let title = q["title"]
                    .as_str()
                    .or(q["question"].as_str())
                    .unwrap_or("Codex has a question");
                open.insert(format!("{call}:{i}"), title.to_string());
            }
            first(open).map(Report::Blocked)
        }
        "UserPromptSubmit" => {
            let prompt = input["prompt"].as_str().unwrap_or("");
            let Some(answered) = answered(prompt) else {
                // A new prompt of yours: whatever was asked before is behind you.
                open.clear();
                return None;
            };
            let before = open.len();
            for id in answered {
                open.remove(&id);
            }
            if open.len() == before {
                return None;
            }
            Some(first(open).map_or(Report::Working, Report::Blocked))
        }
        "Stop" | "Interrupt" | "SessionStart" => {
            open.clear();
            None
        }
        _ => None,
    }
}

fn first(open: &Open) -> Option<String> {
    open.values().next().cloned()
}

/// The questions a reply answers, as `<call id>:<index>`; `None` when it isn't a reply.
fn answered(prompt: &str) -> Option<Vec<String>> {
    let start = prompt.find(REPLY_TAG)? + REPLY_TAG.len();
    let end = prompt[start..].find(REPLY_END).map_or(prompt.len(), |e| start + e);
    let answers: Vec<Value> = serde_json::from_str(prompt[start..end].trim()).unwrap_or_default();
    Some(
        answers
            .iter()
            .filter_map(|a| {
                // `["request_user_input_async","call_…",0]`, as a string.
                let id: Value = serde_json::from_str(a["questionItemId"].as_str()?).ok()?;
                Some(format!("{}:{}", id[1].as_str()?, id[2].as_u64()?))
            })
            .collect(),
    )
}

/// The OSC 7501 sequence for a report.
pub fn sequence(r: &Report) -> String {
    match r {
        Report::Blocked(msg) => format!(
            "\x1b]7501;state=blocked:app=codex:kind=question:msg={}\x1b\\",
            crate::clipboard::base64(msg.as_bytes())
        ),
        Report::Working => "\x1b]7501;state=working:app=codex\x1b\\".to_string(),
    }
}

fn state_path(session: &str) -> PathBuf {
    let safe: String = session
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect();
    crate::paths::state_dir()
        .join("codex-questions")
        .join(format!("{safe}.json"))
}

/// The tty of the process that ran us (Codex), as `/dev/ttys012`.
fn parent_tty() -> Option<PathBuf> {
    let ppid = std::os::unix::process::parent_id();
    let out = std::process::Command::new("ps")
        .args(["-o", "tty=", "-p", &ppid.to_string()])
        .output()
        .ok()?;
    let tty = String::from_utf8(out.stdout).ok()?.trim().to_string();
    if tty.is_empty() || tty.starts_with('?') || tty == "??" {
        return None;
    }
    Some(PathBuf::from("/dev").join(tty))
}

/// Read the hook's input, follow the questions, report. Always 0.
pub fn run() -> i32 {
    let mut raw = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut raw);
    if std::env::var_os("HC_TERMINAL_ID").is_none() {
        return 0;
    }
    let Ok(input) = serde_json::from_slice::<Value>(&raw) else {
        return 0;
    };
    let Some(session) = input["session_id"].as_str() else {
        return 0;
    };
    let path = state_path(session);
    let mut open: Open = std::fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let report = apply(&mut open, &input);
    if open.is_empty() {
        let _ = std::fs::remove_file(&path);
    } else if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
        let tmp = path.with_extension(format!("json.{}", std::process::id()));
        if std::fs::write(&tmp, serde_json::to_vec(&open).unwrap_or_default()).is_ok() {
            let _ = std::fs::rename(&tmp, &path);
        }
    }
    if let (Some(r), Some(tty)) = (report, parent_tty())
        && let Ok(mut f) = std::fs::OpenOptions::new().write(true).open(tty)
    {
        // One write, so it doesn't land in the middle of one of Codex's own.
        let _ = f.write_all(sequence(&r).as_bytes());
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ask(call: &str, titles: &[&str]) -> Value {
        let qs: Vec<Value> = titles
            .iter()
            .map(|t| json!({"title": t, "options": ["a", "b"]}))
            .collect();
        json!({"hook_event_name": "PreToolUse", "tool_name": "request_user_input_async",
               "tool_use_id": call, "tool_input": {"questions": qs}})
    }

    fn reply(call: &str, idx: u64) -> Value {
        let id = json!(["request_user_input_async", call, idx]).to_string();
        let answers = json!([{"answer": "a", "question": "q", "questionItemId": id}]);
        json!({"hook_event_name": "UserPromptSubmit",
               "prompt": format!("{REPLY_TAG}\n{answers}\n{REPLY_END}")})
    }

    #[test]
    fn blocked_until_every_question_is_answered() {
        let mut open = Open::new();
        assert_eq!(
            apply(&mut open, &ask("call_1", &["Fruit?", "Drink?"])),
            Some(Report::Blocked("Fruit?".into()))
        );
        assert_eq!(
            apply(&mut open, &reply("call_1", 0)),
            Some(Report::Blocked("Drink?".into()))
        );
        assert_eq!(apply(&mut open, &reply("call_1", 1)), Some(Report::Working));
        assert!(open.is_empty());
    }

    #[test]
    fn other_tools_and_unknown_answers_change_nothing() {
        let mut open = Open::new();
        let bash = json!({"hook_event_name": "PreToolUse", "tool_name": "Bash", "tool_input": {"command": "ls"}});
        assert_eq!(apply(&mut open, &bash), None);
        apply(&mut open, &ask("call_1", &["Fruit?"]));
        assert_eq!(apply(&mut open, &reply("call_9", 0)), None);
        assert_eq!(open.len(), 1);
    }

    #[test]
    fn a_new_prompt_or_the_turns_end_forgets_them() {
        for end in [
            json!({"hook_event_name": "UserPromptSubmit", "prompt": "do something else"}),
            json!({"hook_event_name": "Stop"}),
        ] {
            let mut open = Open::new();
            apply(&mut open, &ask("call_1", &["Fruit?"]));
            assert_eq!(apply(&mut open, &end), None);
            assert!(open.is_empty());
        }
    }

    #[test]
    fn reads_codexs_reply_format() {
        let prompt = "<send_user_message_question_reply>\n[{\"answer\":\"Apple\",\"question\":\"Which fruit?\",\"questionItemId\":\"[\\\"request_user_input_async\\\",\\\"call_be8d\\\",0]\"}]\n</send_user_message_question_reply>";
        assert_eq!(answered(prompt), Some(vec!["call_be8d:0".to_string()]));
        assert_eq!(answered("hello"), None);
    }

    #[test]
    fn sequences() {
        assert_eq!(
            sequence(&Report::Blocked("Hi?".into())),
            "\x1b]7501;state=blocked:app=codex:kind=question:msg=SGk/\x1b\\"
        );
        assert_eq!(sequence(&Report::Working), "\x1b]7501;state=working:app=codex\x1b\\");
    }
}
