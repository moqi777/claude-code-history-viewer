//! One step (one line) of an Antigravity `transcript_full.jsonl`, as both the
//! viewer (`antigravity_cli.rs`) and `AgentKB`'s indexer read it.
//!
//! The desktop app (`~/.gemini/antigravity`) and the CLI
//! (`~/.gemini/antigravity-cli`) write the same format:
//! `brain/<conversation id>/.system_generated/logs/transcript_full.jsonl`,
//! one JSON object per finished step, appended and never rewritten.
//!
//! A step's `tool_calls` carry no id, and the `GENERIC` steps that follow
//! carry the tools' output without saying which call they answer. They come
//! in order (n calls, then n results), so results are paired with calls by
//! position: [`ToolPairing`]. Both readers use it, so the viewer and the index
//! agree on which output belongs to which call.

use std::collections::VecDeque;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Path of the full transcript below a conversation directory.
pub const TRANSCRIPT_DIR: [&str; 2] = [".system_generated", "logs"];
pub const TRANSCRIPT_FILE: &str = "transcript_full.jsonl";
/// The directory that holds one folder per conversation.
pub const BRAIN_DIR: &str = "brain";

/// What a step is, by its `type` (and `source`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StepKind {
    /// What the user typed (`USER_INPUT`, or any `USER_EXPLICIT` step).
    UserInput,
    /// The model's answer: text, and/or tool calls (`PLANNER_RESPONSE`).
    Planner,
    /// A tool's output (`GENERIC`), answering the oldest waiting call.
    ToolOutput,
    /// Known bookkeeping with no conversation content (system messages,
    /// error notices, checkpoints, replayed history).
    Bookkeeping,
    /// Anything else. Readers keep going.
    Unknown,
}

/// Step types that are known and carry no conversation content.
const BOOKKEEPING: &[&str] = &[
    "SYSTEM_MESSAGE",
    "ERROR_MESSAGE",
    "CHECKPOINT",
    "CONVERSATION_HISTORY",
];

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub name: String,
    /// An object in `transcript_full.jsonl` (a JSON string in the short
    /// `transcript.jsonl`, which is not read).
    pub args: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub step_index: Option<u64>,
    pub source: String,
    pub kind_raw: String,
    pub status: String,
    pub content: Option<String>,
    pub thinking: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    pub created_at: Option<String>,
}

fn str_field(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// Parse one line; `None` for anything that is not a JSON object. Fields of
/// an unexpected type read as missing (the format is not documented).
pub fn parse_step(line: &[u8]) -> Option<Step> {
    let value: Value = serde_json::from_slice(line).ok()?;
    if !value.is_object() {
        return None;
    }
    let tool_calls = value
        .get("tool_calls")
        .and_then(Value::as_array)
        .map(|calls| {
            calls
                .iter()
                .filter_map(|call| {
                    let name = call.get("name").and_then(Value::as_str)?.to_owned();
                    let args = match call.get("args") {
                        // The short transcript stores arguments as JSON text.
                        Some(Value::String(s)) => {
                            serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.clone()))
                        }
                        Some(other) => other.clone(),
                        None => Value::Null,
                    };
                    Some(ToolCall { name, args })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Step {
        step_index: value.get("step_index").and_then(Value::as_u64),
        source: str_field(&value, "source").unwrap_or_default(),
        kind_raw: str_field(&value, "type").unwrap_or_default(),
        status: str_field(&value, "status").unwrap_or_default(),
        content: str_field(&value, "content"),
        thinking: str_field(&value, "thinking"),
        tool_calls,
        created_at: str_field(&value, "created_at"),
    })
}

impl Step {
    pub fn kind(&self) -> StepKind {
        match self.kind_raw.as_str() {
            "USER_INPUT" => StepKind::UserInput,
            "PLANNER_RESPONSE" => StepKind::Planner,
            "GENERIC" => StepKind::ToolOutput,
            k if BOOKKEEPING.contains(&k) => StepKind::Bookkeeping,
            _ if self.source == "USER_EXPLICIT" => StepKind::UserInput,
            _ => StepKind::Unknown,
        }
    }

    /// Non-empty text content.
    pub fn text(&self) -> Option<&str> {
        self.content.as_deref().filter(|c| !c.trim().is_empty())
    }

    /// A user step's request without Antigravity's wrapper ([`user_text`]).
    pub fn request(&self) -> Option<&str> {
        self.text().map(user_text).filter(|c| !c.trim().is_empty())
    }

    /// The step failed (a tool's output step marked `ERROR`).
    pub fn is_error(&self) -> bool {
        self.status == "ERROR"
    }
}

/// What the user typed. Antigravity wraps it: `<USER_REQUEST>…</USER_REQUEST>`
/// followed by `<ADDITIONAL_METADATA>` (local time) and sometimes
/// `<USER_SETTINGS_CHANGE>`; only the request is the user's. Text without the
/// wrapper is returned as it is.
pub fn user_text(content: &str) -> &str {
    const OPEN: &str = "<USER_REQUEST>";
    const CLOSE: &str = "</USER_REQUEST>";
    content
        .find(OPEN)
        .map(|at| &content[at + OPEN.len()..])
        .and_then(|rest| rest.find(CLOSE).map(|end| &rest[..end]))
        .map_or(content, str::trim)
}

/// The command line of a `run_command` call (used to spot `AgentKB` calls).
pub fn command_line(call: &ToolCall) -> Option<&str> {
    call.args.get("CommandLine").and_then(Value::as_str)
}

/// Pairs tool outputs with tool calls by position. Call ids are made up from
/// the planner step and the call's position in it: `<step>.<n>`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolPairing {
    waiting: VecDeque<String>,
}

impl ToolPairing {
    /// The ids for a planner step's calls. Calls still waiting for an output
    /// are given up: their outputs were never written (an interrupted step).
    pub fn calls(&mut self, step_index: u64, count: usize) -> Vec<String> {
        self.waiting.clear();
        let ids: Vec<String> = (0..count).map(|n| format!("{step_index}.{n}")).collect();
        self.waiting.extend(ids.iter().cloned());
        ids
    }

    /// The id of the call a tool output answers; `None` when no call waits.
    pub fn output(&mut self) -> Option<String> {
        self.waiting.pop_front()
    }
}

/// The conversation id of a transcript path: the directory right below
/// `brain/` (the file name is the same for every conversation).
pub fn conversation_id_of(path: &Path) -> Option<String> {
    let parts: Vec<&str> = path.iter().filter_map(|p| p.to_str()).collect();
    let at = parts.iter().rposition(|p| *p == BRAIN_DIR)?;
    parts
        .get(at + 1)
        .filter(|id| !id.is_empty() && **id != TRANSCRIPT_FILE)
        .map(|id| (*id).to_owned())
}

/// Same for a `/`-separated relative path (`AgentKB`'s `mirror_rel`).
pub fn conversation_id_of_rel(rel: &str) -> Option<String> {
    let parts: Vec<&str> = rel.split('/').collect();
    let at = parts.iter().rposition(|p| *p == BRAIN_DIR)?;
    parts
        .get(at + 1)
        .filter(|id| !id.is_empty())
        .map(|id| (*id).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_parse_leniently() {
        let step = parse_step(
            br#"{"step_index":4,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","tool_calls":[{"name":"run_command","args":{"CommandLine":"ls","WaitMsBeforeAsync":500}},{"name":"read_file","args":"{\"Path\":\"/a\"}"},{"args":{}}],"created_at":"2026-11-30T13:28:09Z"}"#,
        )
        .unwrap();
        assert_eq!(step.kind(), StepKind::Planner);
        assert_eq!(step.step_index, Some(4));
        assert_eq!(step.tool_calls.len(), 2, "a call without a name is dropped");
        assert_eq!(command_line(&step.tool_calls[0]), Some("ls"));
        assert_eq!(
            step.tool_calls[1].args["Path"], "/a",
            "string args are decoded"
        );
        assert!(step.text().is_none());

        assert!(parse_step(b"not json").is_none());
        assert!(parse_step(b"[1,2]").is_none());
        let odd = parse_step(br#"{"step_index":"x","type":7,"content":5}"#).unwrap();
        assert_eq!(odd.step_index, None);
        assert_eq!(odd.kind(), StepKind::Unknown);
        assert!(odd.content.is_none());
    }

    #[test]
    fn the_users_request_is_taken_out_of_antigravitys_wrapper() {
        let wrapped = "<USER_REQUEST>\n为什么 parser 卡住\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: 2026-11-30T21:28:08+08:00.\n</ADDITIONAL_METADATA>\n<USER_SETTINGS_CHANGE>\nmode\n</USER_SETTINGS_CHANGE>";
        assert_eq!(user_text(wrapped), "为什么 parser 卡住");
        assert_eq!(user_text("plain words"), "plain words");
        assert_eq!(user_text("<USER_REQUEST>no end"), "<USER_REQUEST>no end");
        let step = parse_step(
            serde_json::json!({"type": "USER_INPUT", "content": wrapped})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        assert_eq!(step.request(), Some("为什么 parser 卡住"));
        let empty =
            parse_step(br#"{"type":"USER_INPUT","content":"<USER_REQUEST> </USER_REQUEST>"}"#)
                .unwrap();
        assert_eq!(empty.request(), None);
    }

    #[test]
    fn step_kinds() {
        let kind = |t: &str, s: &str| {
            parse_step(format!(r#"{{"type":"{t}","source":"{s}"}}"#).as_bytes())
                .unwrap()
                .kind()
        };
        assert_eq!(kind("USER_INPUT", "USER_EXPLICIT"), StepKind::UserInput);
        assert_eq!(kind("SOMETHING", "USER_EXPLICIT"), StepKind::UserInput);
        assert_eq!(kind("GENERIC", "MODEL"), StepKind::ToolOutput);
        assert_eq!(kind("ERROR_MESSAGE", "SYSTEM"), StepKind::Bookkeeping);
        assert_eq!(kind("CHECKPOINT", "SYSTEM"), StepKind::Bookkeeping);
        assert_eq!(kind("SEARCH_WEB", "MODEL"), StepKind::Unknown);
    }

    #[test]
    fn outputs_pair_with_calls_in_order_and_stale_calls_are_dropped() {
        let mut pairing = ToolPairing::default();
        assert_eq!(pairing.calls(4, 2), vec!["4.0", "4.1"]);
        assert_eq!(pairing.output().as_deref(), Some("4.0"));
        // A new planner step while 4.1 still waits: 4.1 is given up.
        assert_eq!(pairing.calls(7, 1), vec!["7.0"]);
        assert_eq!(pairing.output().as_deref(), Some("7.0"));
        assert_eq!(pairing.output(), None);
        // The state survives a round trip (AgentKB stores it between runs).
        pairing.calls(9, 1);
        let json = serde_json::to_string(&pairing).unwrap();
        let mut back: ToolPairing = serde_json::from_str(&json).unwrap();
        assert_eq!(back.output().as_deref(), Some("9.0"));
    }

    #[test]
    fn conversation_ids_come_from_the_directory() {
        let id = "7c44d2f5-936f-49c4-a437-c98abf440796";
        let path = Path::new("/h/.gemini/antigravity-cli/brain")
            .join(id)
            .join(".system_generated/logs/transcript_full.jsonl");
        assert_eq!(conversation_id_of(&path).as_deref(), Some(id));
        let rel = format!(
            "antigravity/antigravity-cli/brain/{id}/.system_generated/logs/transcript_full.imported-ab12cd34.jsonl"
        );
        assert_eq!(conversation_id_of_rel(&rel).as_deref(), Some(id));
        assert_eq!(conversation_id_of(Path::new("/x/y.jsonl")), None);
        assert_eq!(conversation_id_of_rel("antigravity/brain"), None);
    }
}
