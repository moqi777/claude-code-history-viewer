//! Incremental indexer for Antigravity `transcript_full.jsonl` files (desktop
//! app and CLI write the same format; see `providers::antigravity_steps`).
//!
//! The transcript says nothing about the working directory or a title the
//! user gave the conversation; those come from Antigravity's own summaries
//! database ([`super::super::antigravity_meta`]) and are laid over the record
//! this indexer produces.

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::text::{fallback_title, is_injected_user_text};
use super::{lines, FileMeta, SessionRecord, UnknownTypes};
use crate::kb::config::ANTIGRAVITY_STORES;
use crate::providers::antigravity_steps::{self, StepKind};

const FALLBACK_ATTEMPTS: u32 = 50;

/// Session id from the directory (`brain/<id>/…`), client from the store the
/// file lives in (`antigravity` = desktop app, `antigravity-cli` = CLI).
pub fn file_meta(path: &Path) -> FileMeta {
    let session_id = antigravity_steps::conversation_id_of(path).unwrap_or_default();
    let parts: Vec<&str> = path.iter().filter_map(|p| p.to_str()).collect();
    let client = parts
        .iter()
        .rposition(|p| *p == antigravity_steps::BRAIN_DIR)
        .and_then(|at| at.checked_sub(1))
        .and_then(|at| parts.get(at))
        .and_then(|store| {
            ANTIGRAVITY_STORES
                .iter()
                .find(|(dir, _)| dir == store)
                .map(|(_, client)| (*client).to_owned())
        });
    FileMeta {
        session_id,
        parent_session_id: None,
        is_subagent: false,
        client,
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct AntigravityIndexer {
    #[serde(skip)]
    meta: FileMeta,
    message_count: u64,
    first_ts: Option<String>,
    last_ts: Option<String>,
    fallback: Option<String>,
    title_attempts: u32,
    pub unknown: UnknownTypes,
    pub bad_lines: u64,
}

impl AntigravityIndexer {
    pub fn new(meta: FileMeta) -> Self {
        Self {
            meta,
            ..Self::default()
        }
    }

    pub fn restore(meta: FileMeta, state: &str) -> Option<Self> {
        let mut restored: Self = serde_json::from_str(state).ok()?;
        restored.meta = meta;
        Some(restored)
    }

    pub fn feed(&mut self, chunk: &[u8]) {
        for line in lines(chunk) {
            self.feed_line(line);
        }
    }

    fn feed_line(&mut self, raw: &[u8]) {
        let Some(step) = antigravity_steps::parse_step(raw) else {
            self.bad_lines += 1;
            return;
        };
        if let Some(ts) = step.created_at.as_deref().filter(|t| !t.is_empty()) {
            if self.first_ts.is_none() {
                self.first_ts = Some(ts.to_string());
            }
            if self.last_ts.as_deref().map_or(true, |last| ts > last) {
                self.last_ts = Some(ts.to_string());
            }
        }
        match step.kind() {
            StepKind::UserInput => {
                let Some(text) = step.request() else { return };
                if is_injected_user_text(text) {
                    return;
                }
                self.message_count += 1;
                if self.fallback.is_none() && self.title_attempts < FALLBACK_ATTEMPTS {
                    self.title_attempts += 1;
                    self.fallback = fallback_title(text);
                }
            }
            StepKind::Planner => {
                if step.text().is_some() {
                    self.message_count += 1;
                }
            }
            StepKind::ToolOutput | StepKind::Bookkeeping => {}
            StepKind::Unknown => {
                let kind = if step.kind_raw.is_empty() {
                    "(none)".to_string()
                } else {
                    step.kind_raw
                };
                *self.unknown.entry(kind).or_insert(0) += 1;
            }
        }
    }

    pub fn record(&self) -> SessionRecord {
        SessionRecord {
            session_id: self.meta.session_id.clone(),
            client: self.meta.client.clone(),
            cwd: None,
            project_name: None,
            title: self.fallback.clone(),
            title_source: self.fallback.as_ref().map(|_| "first_message".to_string()),
            fallback_title: None,
            started_at: self.first_ts.clone(),
            last_activity_at: self.last_ts.clone(),
            message_count: self.message_count,
            parent_session_id: None,
            is_subagent: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "7c44d2f5-936f-49c4-a437-c98abf440796";

    fn path(store: &str) -> std::path::PathBuf {
        Path::new("/h/.gemini")
            .join(store)
            .join("brain")
            .join(ID)
            .join(".system_generated/logs/transcript_full.jsonl")
    }

    pub(crate) const SAMPLE: &str = concat!(
        r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","content":"Why does the parser fail?","created_at":"2026-11-30T13:27:39Z"}"#,
        "\n",
        r#"{"step_index":1,"source":"SYSTEM","type":"SYSTEM_MESSAGE","status":"DONE","content":"[Notice] stopped","created_at":"2026-11-30T13:27:39Z"}"#,
        "\n",
        r#"{"step_index":2,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","thinking":"look at it","tool_calls":[{"name":"read_file","args":{"Path":"/p/parser.rs"}},{"name":"run_command","args":{"CommandLine":"cargo test parser"}}],"created_at":"2026-11-30T13:27:40Z"}"#,
        "\n",
        r#"{"step_index":3,"source":"MODEL","type":"GENERIC","status":"DONE","content":"fn parse() {}","created_at":"2026-11-30T13:27:41Z"}"#,
        "\n",
        r#"{"step_index":4,"source":"MODEL","type":"GENERIC","status":"ERROR","content":"error[E0425]: cannot find value","created_at":"2026-11-30T13:27:42Z"}"#,
        "\n",
        r#"{"step_index":5,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"The parser misses a case.","created_at":"2026-11-30T13:27:43Z"}"#,
        "\n",
        r#"{"step_index":6,"source":"MODEL","type":"FUTURE_STEP","status":"DONE","content":"?"}"#,
        "\n",
        "not json\n",
        r#"{"step_index":7,"source":"SYSTEM","type":"CHECKPOINT","status":"DONE","content":"summary"}"#,
        "\n",
    );

    #[test]
    fn records_title_times_counts_and_client() {
        let mut indexer = AntigravityIndexer::new(file_meta(&path("antigravity-cli")));
        indexer.feed(SAMPLE.as_bytes());
        let record = indexer.record();
        assert_eq!(record.session_id, ID);
        assert_eq!(record.client.as_deref(), Some("cli"));
        assert_eq!(record.title.as_deref(), Some("Why does the parser fail?"));
        assert_eq!(record.title_source.as_deref(), Some("first_message"));
        assert_eq!(record.started_at.as_deref(), Some("2026-11-30T13:27:39Z"));
        assert_eq!(
            record.last_activity_at.as_deref(),
            Some("2026-11-30T13:27:43Z")
        );
        assert_eq!(record.message_count, 2, "the question and the answer");
        assert_eq!(record.cwd, None);
        assert_eq!(indexer.unknown.get("FUTURE_STEP"), Some(&1));
        assert_eq!(indexer.unknown.len(), 1, "known bookkeeping is not unknown");
        assert_eq!(indexer.bad_lines, 1);

        let desktop = file_meta(&path("antigravity"));
        assert_eq!(desktop.client.as_deref(), Some("desktop"));
        assert_eq!(desktop.session_id, ID);
    }

    #[test]
    fn feeding_in_parts_with_a_state_round_trip_equals_one_pass() {
        let mut whole = AntigravityIndexer::new(file_meta(&path("antigravity-cli")));
        whole.feed(SAMPLE.as_bytes());
        let cut = SAMPLE.match_indices('\n').nth(2).unwrap().0 + 1;
        let mut first = AntigravityIndexer::new(file_meta(&path("antigravity-cli")));
        first.feed(&SAMPLE.as_bytes()[..cut]);
        let state = serde_json::to_string(&first).unwrap();
        let mut second =
            AntigravityIndexer::restore(file_meta(&path("antigravity-cli")), &state).unwrap();
        second.feed(&SAMPLE.as_bytes()[cut..]);
        assert_eq!(second.record(), whole.record());
        assert_eq!(second.unknown, whole.unknown);
    }
}
