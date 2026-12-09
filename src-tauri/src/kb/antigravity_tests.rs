//! Antigravity end to end: collection of both stores, Antigravity's own
//! facts (titles, folders, sub-agents), appends, rebuilds, compressed
//! backups, and a summaries database that cannot be read.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use rusqlite::Connection;
use serde_json::json;

use super::antigravity_meta::tests::summaries;
use super::config::{PackConfig, SourceRoots};
use super::db;
use super::paths::DataPaths;
use super::progress::ProgressSink;
use super::search::{search_in, show_in, SearchParams, ShowParams};
use super::sync::{run_sync, KbEnv, Summary};

const CLI_ID: &str = "7c44d2f5-936f-49c4-a437-c98abf440796";
const SUB_ID: &str = "ce935a18-d873-46a1-98da-a78d491497e5";
const APP_ID: &str = "03972ae8-1329-4cd5-8d94-5629ee2bd187";

struct Sb {
    _dir: tempfile::TempDir,
    gemini: PathBuf,
    env: KbEnv,
}

fn sandbox(pack: bool) -> Sb {
    let dir = tempfile::tempdir().unwrap();
    let gemini = dir.path().join(".gemini");
    fs::create_dir_all(&gemini).unwrap();
    let env = KbEnv {
        data: DataPaths::new(dir.path().join("AgentKB")),
        roots: SourceRoots {
            antigravity: Some(gemini.clone()),
            ..SourceRoots::default()
        },
        exclude_prefixes: vec![],
        exclude_cwd_prefixes: vec![],
        mirror: None,
        progress: ProgressSink::default(),
        force_reindex: false,
        pack: PackConfig {
            enabled: pack,
            after_days: 30,
        },
    };
    Sb {
        _dir: dir,
        gemini,
        env,
    }
}

fn step(i: u64, kind: &str, extra: &serde_json::Value, day: &str) -> String {
    let mut line = json!({
        "step_index": i,
        "source": if kind == "USER_INPUT" { "USER_EXPLICIT" } else { "MODEL" },
        "type": kind,
        "status": "DONE",
        "created_at": format!("{day}T10:00:{:02}Z", i % 60),
    });
    if let (Some(map), Some(more)) = (line.as_object_mut(), extra.as_object()) {
        map.extend(more.clone());
    }
    line.to_string() + "\n"
}

/// A question, a tool call with its output, an answer — `turns` times.
fn conversation(from: u64, turns: u64, tag: &str, day: &str) -> String {
    let mut out = String::new();
    for t in 0..turns {
        let i = from + t * 4;
        out += &step(
            i,
            "USER_INPUT",
            &json!({"content": format!(
                "<USER_REQUEST>\n{tag} question {t} about the deadlock\n</USER_REQUEST>\n<ADDITIONAL_METADATA>\nThe current local time is: {day}T18:00:00+08:00.\n</ADDITIONAL_METADATA>"
            )}),
            day,
        );
        out += &step(
            i + 1,
            "PLANNER_RESPONSE",
            &json!({"tool_calls": [{"name": "run_command", "args": {"CommandLine": format!("grep -n lock {tag}.rs")}}]}),
            day,
        );
        out += &step(
            i + 2,
            "GENERIC",
            &json!({"content": format!("{tag}.rs:12: let guard = lock();")}),
            day,
        );
        out += &step(
            i + 3,
            "PLANNER_RESPONSE",
            &json!({"content": format!("{tag} answer {t}: the guard is held too long")}),
            day,
        );
    }
    out
}

impl Sb {
    fn transcript(&self, store: &str, id: &str) -> PathBuf {
        self.gemini
            .join(store)
            .join("brain")
            .join(id)
            .join(".system_generated/logs/transcript_full.jsonl")
    }

    fn write(&self, store: &str, id: &str, text: &str) -> PathBuf {
        let path = self.transcript(store, id);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        path
    }

    fn sync(&self) -> Summary {
        run_sync(&self.env, "test").unwrap()
    }

    fn conn(&self) -> Connection {
        db::open(&self.env.data.db()).unwrap()
    }

    /// `(title, title_source, cwd, project, client, is_subagent, message_count)`
    #[allow(clippy::type_complexity)]
    fn session(
        &self,
        id: &str,
    ) -> (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        bool,
        i64,
    ) {
        self.conn()
            .query_row(
                "SELECT title, title_source, cwd, project_name, client, is_subagent, message_count \
                 FROM sessions WHERE source='antigravity' AND session_id=?1",
                [id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get::<_, i64>(5)? != 0,
                        r.get(6)?,
                    ))
                },
            )
            .unwrap()
    }

    fn messages(&self, id: &str) -> Vec<(i64, String, String, Option<String>)> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT m.seq, m.kind, m.text, m.msg_key FROM messages m \
                 JOIN sessions s ON s.file_id = m.file_id \
                 WHERE s.session_id=?1 ORDER BY m.seq",
            )
            .unwrap();
        stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    fn search(&self, query: &str) -> serde_json::Value {
        serde_json::to_value(
            search_in(
                &self.env.data,
                &SearchParams {
                    query: query.into(),
                    ..SearchParams::default()
                },
            )
            .unwrap(),
        )
        .unwrap()
    }

    fn standard(&self) -> Connection {
        let cli = self.gemini.join("antigravity-cli");
        self.write(
            "antigravity-cli",
            CLI_ID,
            &conversation(0, 2, "parser", "2026-11-30"),
        );
        self.write(
            "antigravity-cli",
            SUB_ID,
            &conversation(0, 1, "research", "2026-11-30"),
        );
        self.write(
            "antigravity",
            APP_ID,
            &conversation(0, 1, "desktop", "2026-11-25"),
        );
        fs::create_dir_all(cli.join("annotations")).unwrap();
        fs::write(
            cli.join(format!("annotations/{CLI_ID}.pbtxt")),
            "title: \"Fix the parser\"\n",
        )
        .unwrap();
        summaries(
            &cli,
            &[
                (CLI_ID, "Fix the parser", "[\"file:///Users/me/proj\"]", ""),
                (SUB_ID, "", "[\"file:///Users/me/proj\"]", "research"),
            ],
        )
    }
}

#[test]
fn both_stores_are_collected_with_antigravitys_own_titles_folders_and_sub_agents() {
    let sb = sandbox(false);
    let live = sb.standard();
    let summary = sb.sync();
    assert_eq!(summary.status, "ok", "{:?}", summary.errors);
    assert_eq!(summary.new_sessions, 3);

    let (title, source, cwd, project, client, sub, count) = sb.session(CLI_ID);
    assert_eq!(title.as_deref(), Some("Fix the parser"));
    assert_eq!(source.as_deref(), Some("antigravity"));
    assert_eq!(cwd.as_deref(), Some("/Users/me/proj"));
    assert_eq!(project.as_deref(), Some("proj"));
    assert_eq!(client.as_deref(), Some("cli"));
    assert!(!sub);
    assert_eq!(count, 4, "two questions, two answers");

    let (title, source, _, _, _, sub, _) = sb.session(SUB_ID);
    assert_eq!(
        title.as_deref(),
        Some("research: research question 0 about the deadlock")
    );
    assert_eq!(source.as_deref(), Some("agent_meta"));
    assert!(sub);

    // The desktop conversation has no summaries: first prompt, no folder.
    let (title, source, cwd, _, client, _, _) = sb.session(APP_ID);
    assert_eq!(
        title.as_deref(),
        Some("desktop question 0 about the deadlock")
    );
    assert_eq!(source.as_deref(), Some("first_message"));
    assert_eq!(cwd, None);
    assert_eq!(client.as_deref(), Some("desktop"));

    let rows = sb.messages(CLI_ID);
    let kinds: Vec<&str> = rows.iter().map(|r| r.1.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "user",
            "tool_use",
            "tool_result",
            "assistant",
            "user",
            "tool_use",
            "tool_result",
            "assistant"
        ]
    );
    assert_eq!(rows[1].2, "run_command grep -n lock parser.rs");
    assert_eq!(rows[0].3.as_deref(), Some("step-0"));

    // Searchable, with the right way back into each conversation.
    let found = sb.search("guard held");
    let results = found["results"].as_array().unwrap();
    let by_id = |id: &str| {
        results
            .iter()
            .find(|r| r["session"]["session_id"] == id)
            .unwrap_or_else(|| panic!("{id} not found: {found}"))
            .clone()
    };
    #[cfg(windows)]
    let expected_resume = format!("cd '/Users/me/proj'; agy -r {CLI_ID}");
    #[cfg(not(windows))]
    let expected_resume = format!("cd '/Users/me/proj' && agy -r {CLI_ID}");
    assert_eq!(by_id(CLI_ID)["resume"]["command"], expected_resume);
    assert_eq!(by_id(APP_ID)["resume"]["available"], false);
    assert!(by_id(APP_ID)["resume"]["note"]
        .as_str()
        .unwrap()
        .contains("Antigravity app"));
    let shown = serde_json::to_value(
        show_in(
            &sb.env.data,
            &ShowParams {
                session: format!("antigravity:{CLI_ID}"),
                around: Some(rows[3].0 as u64),
                ..ShowParams::default()
            },
        )
        .unwrap(),
    )
    .unwrap();
    assert!(shown.to_string().contains("the guard is held too long"));
    drop(live);
}

#[test]
fn appends_rebuilds_and_a_vanished_summaries_database_keep_everything() {
    let mut sb = sandbox(false);
    let live = sb.standard();
    assert_eq!(sb.sync().status, "ok");
    let before = sb.messages(CLI_ID);

    // Antigravity appends a turn.
    let path = sb.transcript("antigravity-cli", CLI_ID);
    let mut text = fs::read_to_string(&path).unwrap();
    text += &conversation(8, 1, "more", "2026-11-30");
    fs::write(&path, &text).unwrap();
    assert_eq!(sb.sync().status, "ok");
    let grown = sb.messages(CLI_ID);
    assert_eq!(
        &grown[..before.len()],
        &before[..],
        "nothing already indexed changes"
    );
    assert_eq!(grown.len(), before.len() + 4);

    // Antigravity forgets the conversation (deleted there), then everything
    // is rebuilt from the backups: titles and folders are still ours.
    drop(live);
    fs::remove_dir_all(sb.gemini.join("antigravity-cli/annotations")).unwrap();
    fs::remove_file(sb.gemini.join("antigravity-cli/conversation_summaries.db")).unwrap();
    sb.env.force_reindex = true;
    assert_eq!(sb.sync().status, "ok");
    sb.env.force_reindex = false;
    assert_eq!(sb.messages(CLI_ID), grown, "a rebuild numbers the same");
    let (title, _, cwd, ..) = sb.session(CLI_ID);
    assert_eq!(title.as_deref(), Some("Fix the parser"));
    assert_eq!(cwd.as_deref(), Some("/Users/me/proj"));
    assert!(sb.session(SUB_ID).5, "still a sub-agent");
}

#[test]
fn a_summaries_copy_that_cannot_be_read_skips_quietly_and_is_read_next_time() {
    let sb = sandbox(false);
    drop(sb.standard());
    assert_eq!(sb.sync().status, "ok");
    let seen =
        |sb: &Sb| db::get_meta(&sb.conn(), "antigravity_summaries_seen:antigravity-cli").unwrap();
    let first = seen(&sb).expect("the good read was remembered");

    // Caught mid-write: half a database.
    let db_path = sb.gemini.join("antigravity-cli/conversation_summaries.db");
    let bytes = fs::read(&db_path).unwrap();
    fs::write(&db_path, &bytes[..bytes.len() / 3]).unwrap();
    let summary = sb.sync();
    assert_eq!(summary.status, "ok", "not an error: {:?}", summary.errors);
    assert_eq!(seen(&sb), Some(first.clone()), "not marked as read");
    assert_eq!(sb.session(CLI_ID).2.as_deref(), Some("/Users/me/proj"));

    // Whole again (and changed): read.
    fs::remove_file(&db_path).unwrap();
    drop(summaries(
        &sb.gemini.join("antigravity-cli"),
        &[(CLI_ID, "Renamed", "[\"file:///Users/me/other\"]", "")],
    ));
    fs::remove_dir_all(sb.gemini.join("antigravity-cli/annotations")).unwrap();
    assert_eq!(sb.sync().status, "ok");
    assert_ne!(seen(&sb), Some(first));
    let (title, _, cwd, project, ..) = sb.session(CLI_ID);
    assert_eq!(title.as_deref(), Some("Renamed"));
    assert_eq!(cwd.as_deref(), Some("/Users/me/other"));
    assert_eq!(project.as_deref(), Some("other"));
}

#[test]
fn old_antigravity_backups_are_compressed_and_read_the_same() {
    let sb = sandbox(true);
    // Long enough to be worth compressing, last active months ago.
    let path = sb.write(
        "antigravity-cli",
        CLI_ID,
        &conversation(0, 30, "old", "2026-06-01"),
    );
    let set_age = |p: &Path| {
        let file = fs::File::options().write(true).open(p).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(90 * 86_400))
            .unwrap();
    };
    set_age(&path);
    // Collected, then compressed in the same run.
    let summary = sb.sync();
    assert_eq!(summary.status, "ok", "{:?}", summary.errors);
    assert_eq!(summary.shrink.map(|s| s.packed_files), Some(1));
    let rows = sb.messages(CLI_ID);
    assert_eq!(rows.len(), 120);
    let mirror_rel: String = sb
        .conn()
        .query_row("SELECT mirror_rel FROM files", [], |r| r.get(0))
        .unwrap();
    assert!(
        mirror_rel.ends_with("transcript_full.jsonl.packed.zst"),
        "{mirror_rel}"
    );
    assert_eq!(sb.messages(CLI_ID), rows);
    let found = sb.search("guard held");
    assert_eq!(found["results"][0]["session"]["session_id"], CLI_ID);

    // Antigravity appends again: unpacked, then appended.
    let mut text = fs::read_to_string(&path).unwrap();
    text += &conversation(120, 1, "fresh", "2026-12-01");
    fs::write(&path, text).unwrap();
    let summary = sb.sync();
    assert_eq!(summary.status, "ok", "{:?}", summary.errors);
    assert_eq!(summary.unpacked_files, 1);
    assert_eq!(sb.messages(CLI_ID).len(), rows.len() + 4);
}
