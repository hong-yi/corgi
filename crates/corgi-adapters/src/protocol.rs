//! Extract only the provider's session handle and the final answer. Never
//! propagate deserializer diagnostics, which can include arbitrary input.
use super::{Outcome, Provider};
use anyhow::{Result, ensure};
use serde::Deserialize;
use serde_json::Value;
use std::path::Path;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Answer {
    report: String,
    tasks: Vec<String>,
}

fn valid_text(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 4096 && !s.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
}

pub(super) fn parse(
    provider: Provider,
    planner: bool,
    bytes: &[u8],
    work: &Path,
    private: [Option<&str>; 2],
) -> Result<Outcome> {
    let invalid =
        || anyhow::anyhow!("invalid or incomplete {provider:?} result, tools and permission requests unsupported");
    let output = std::str::from_utf8(bytes).map_err(|_| invalid())?;
    let (session, answer) = match provider {
        Provider::Codex => codex(output),
        Provider::Claude => claude(output),
        Provider::Pi => pi(output, work),
    }
    .ok_or_else(invalid)?;
    ensure!(
        (1..=256).contains(&session.len())
            && session
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)),
        "invalid provider session ID"
    );
    let Answer { report, tasks } = serde_json::from_str(&answer).map_err(|_| invalid())?;
    ensure!(valid_text(&report), "expected a report of 1–4096 bytes");
    ensure!(
        tasks.len() <= 4 && tasks.iter().all(|s| valid_text(s)),
        "invalid task list"
    );
    ensure!(planner || tasks.is_empty(), "worker delegation rejected");
    for secret in private.into_iter().flatten() {
        ensure!(
            !session.contains(secret) && !report.contains(secret) && !tasks.iter().any(|s| s.contains(secret)),
            "private data in provider response"
        );
    }
    Ok(Outcome::Completed { session, report, tasks })
}

fn event(line: &str) -> Option<Value> {
    let e: Value = serde_json::from_str(line).ok()?;
    (e["error"].is_null()
        && e["is_error"] != true
        && e["failed"] != true
        && (e["status"].is_null() || e["status"] == "completed" || e["status"] == "in_progress"))
        .then_some(e)
}

fn codex(output: &str) -> Option<(String, String)> {
    let mut events = output.lines().map(event);
    let start = events.next()??;
    if start["type"] != "thread.started" || events.next()??["type"] != "turn.started" {
        return None;
    }
    let session = start["thread_id"].as_str()?.to_owned();
    let mut answer = None;
    while let Some(next) = events.next() {
        let e = next?;
        match e["type"].as_str()? {
            "item.started" | "item.updated" | "item.completed" if answer.is_none() => {
                let item = &e["item"];
                if item["failed"] == true
                    || !item["error"].is_null()
                    || (e["type"] == "item.completed" && !item["status"].is_null() && item["status"] != "completed")
                {
                    return None;
                }
                match item["type"].as_str()? {
                    "reasoning" => (),
                    "agent_message" if e["type"] != "item.completed" || item["phase"] == "commentary" => (),
                    "agent_message" if item["phase"].is_null() || item["phase"] == "final_answer" => {
                        answer = Some(item["text"].as_str()?.to_owned());
                    }
                    _ => return None,
                }
            }
            "turn.completed" if e["status"] != "in_progress" && events.next().is_none() => {
                return Some((session, answer?));
            }
            _ => return None,
        }
    }
    None
}

fn claude(output: &str) -> Option<(String, String)> {
    #[derive(Deserialize)]
    struct PrintResult {
        r#type: String,
        subtype: String,
        is_error: bool,
        error: Option<Value>,
        permission_denials: Vec<Value>,
        stop_reason: Option<String>,
        session_id: String,
        result: String,
    }
    let result: PrintResult = serde_json::from_str(output).ok()?;
    if result.r#type != "result"
        || result.subtype != "success"
        || result.is_error
        || result.error.is_some()
        || !result.permission_denials.is_empty()
        || result.stop_reason.is_some_and(|reason| reason != "end_turn")
    {
        return None;
    }
    Some((result.session_id, result.result))
}

fn assistant(message: &Value) -> Option<String> {
    if message["role"] != "assistant" || message["stopReason"] != "stop" || !message["errorMessage"].is_null() {
        return None;
    }
    let mut text = String::new();
    for block in message["content"].as_array()? {
        match block["type"].as_str()? {
            "text" => text.push_str(block["text"].as_str()?),
            "thinking" => (),
            _ => return None,
        }
    }
    Some(text)
}

fn pi(output: &str, work: &Path) -> Option<(String, String)> {
    let mut events = output.lines().map(event);
    let header = events.next()??;
    if header["type"] != "session"
        || header["cwd"].as_str()? != work.to_str()?
        || !header["parentSession"].is_null()
        || events.next()??["type"] != "agent_start"
        || events.next()??["type"] != "turn_start"
    {
        return None;
    }
    let session = header["id"].as_str()?.to_owned();
    let mut answer = None;
    while let Some(next) = events.next() {
        let e = next?;
        match e["type"].as_str()? {
            "message_start" | "message_end" if answer.is_none() => match e["message"]["role"].as_str()? {
                "user" | "system" => (),
                "assistant" if e["type"] == "message_start" => (),
                "assistant" => answer = Some(assistant(&e["message"])?),
                _ => return None,
            },
            "message_update" if answer.is_none() => match e["assistantMessageEvent"]["type"].as_str()? {
                "start" | "text_start" | "text_delta" | "text_end" | "thinking_start" | "thinking_delta"
                | "thinking_end" | "done" => (),
                _ => return None,
            },
            "turn_end" if e["toolResults"].as_array()?.is_empty() => {
                let text = answer?;
                let end = events.next()??;
                let settled = events.next()??;
                if assistant(&e["message"])? != text
                    || end["type"] != "agent_end"
                    || end["willRetry"] != false
                    || assistant(end["messages"].as_array()?.last()?)? != text
                    || settled["type"] != "agent_settled"
                    || settled["aborted"] != false
                    || events.next().is_some()
                {
                    return None;
                }
                return Some((session, text));
            }
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn accepted(session: &str, report: &str, tasks: &[&str]) -> bool {
        let result = json!({
            "type": "result", "subtype": "success", "is_error": false, "permission_denials": [],
            "session_id": session, "result": json!({"report":report,"tasks":tasks}).to_string(),
        });
        parse(
            Provider::Claude,
            true,
            result.to_string().as_bytes(),
            Path::new("."),
            [Some("private-prompt"), None],
        )
        .is_ok()
    }

    #[test]
    fn bounded_text_and_metadata() {
        let max = "é".repeat(2048);
        let over = format!("{max}a");
        assert!(accepted(&"x.-_".repeat(64), &max, &[max.as_str(); 4]));
        for id in ["", " ", "ß", "a/b", &"a".repeat(257)] {
            assert!(!accepted(id, "ok", &[]));
        }
        for invalid in ["", " \n", "bad\u{1b}[0m", &over, "echo private-prompt"] {
            assert!(!accepted("id", invalid, &[]));
            assert!(!accepted("id", "ok", &[invalid]));
        }
        assert!(!accepted("id", "ok", &["x"; 5]));
    }
}
