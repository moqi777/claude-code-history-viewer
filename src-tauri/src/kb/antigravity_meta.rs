//! What Antigravity itself knows about a conversation and its transcript
//! does not say: the title the user sees, the working directory, and the
//! agent name of a sub-agent conversation (`research`).
//!
//! Sources, per store (`~/.gemini/antigravity`, `~/.gemini/antigravity-cli`):
//! * `conversation_summaries.db` (`conversation_summaries`: `title`,
//!   `workspace_uris`, `agent_name`). It is a live WAL database: it is copied
//!   (with its `-wal`) into the data directory and the copy is read, and only
//!   when the files changed since the last good read. The copy may catch the
//!   database mid-write; a copy that cannot be read is skipped quietly and
//!   tried again next time.
//! * `annotations/<id>.pbtxt` (`title: "…"`), tiny, read every time.
//!
//! What was read goes into `antigravity_meta` in `kb.db` (only added to and
//! updated, never deleted), so a library restored elsewhere, or rebuilt from
//! its backups, keeps it without Antigravity. It is laid over the record the
//! indexer derives from the transcript ([`apply`]).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Transaction};

use super::config::ANTIGRAVITY_STORES;
use super::index::SessionRecord;
use super::paths::DataPaths;

const SUMMARIES_DB: &str = "conversation_summaries.db";
const ANNOTATIONS_DIR: &str = "annotations";
/// `kb.db` `meta` key prefix: size and time of the summaries files last read.
const SEEN_KEY: &str = "antigravity_summaries_seen:";

pub const TITLE_SOURCE: &str = "antigravity";
pub const AGENT_TITLE_SOURCE: &str = "agent_meta";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Native {
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub agent_name: Option<String>,
}

impl Native {
    fn is_empty(&self) -> bool {
        self.title.is_none() && self.cwd.is_none() && self.agent_name.is_none()
    }

    /// Fields this one has win; missing ones keep `other`'s.
    fn over(self, other: Self) -> Self {
        Self {
            title: self.title.or(other.title),
            cwd: self.cwd.or(other.cwd),
            agent_name: self.agent_name.or(other.agent_name),
        }
    }
}

fn non_empty(text: Option<String>) -> Option<String> {
    text.map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}

// ---------------------------------------------------------------------------
// Laying the native facts over an indexed record
// ---------------------------------------------------------------------------

/// The stored native facts of one conversation (`None` before v7 or when
/// nothing is known).
pub fn stored(conn: &Connection, session_id: &str) -> Option<Native> {
    conn.query_row(
        "SELECT title, cwd, agent_name FROM antigravity_meta WHERE session_id=?1",
        [session_id],
        |r| {
            Ok(Native {
                title: r.get(0)?,
                cwd: r.get(1)?,
                agent_name: r.get(2)?,
            })
        },
    )
    .optional()
    .ok()
    .flatten()
}

/// The record with the native facts laid over it. The title the indexer
/// derived (first prompt) stays as the fallback title.
pub fn apply(record: &mut SessionRecord, native: &Native) {
    if let Some(cwd) = &native.cwd {
        record.cwd = Some(cwd.clone());
        record.project_name = super::index::project_name(cwd);
    }
    if native.agent_name.is_some() {
        record.is_subagent = true;
    }
    let derived = record.title.clone();
    if let Some(title) = &native.title {
        record.title = Some(title.clone());
        record.title_source = Some(TITLE_SOURCE.into());
        record.fallback_title = derived;
    } else if let Some(agent) = &native.agent_name {
        record.title = Some(match &derived {
            Some(prompt) => format!("{agent}: {prompt}"),
            None => agent.clone(),
        });
        record.title_source = Some(AGENT_TITLE_SOURCE.into());
        record.fallback_title = derived;
    }
}

/// [`apply`] with whatever is stored for the record's conversation.
pub fn overlay(conn: &Connection, record: &mut SessionRecord) {
    if let Some(native) = stored(conn, &record.session_id) {
        apply(record, &native);
    }
}

// ---------------------------------------------------------------------------
// Reading Antigravity's own files
// ---------------------------------------------------------------------------

#[derive(Debug, Default)]
pub struct Loaded {
    pub by_id: HashMap<String, Native>,
    /// Per store: the summaries files' signature to remember once the read
    /// was stored, `None` when they were unchanged, absent or unreadable.
    pub seen: Vec<(String, String)>,
    /// Stores whose summaries copy could not be read this time.
    pub skipped: Vec<String>,
}

/// Size and modification time of the database and its `-wal`.
fn signature(db: &Path) -> Option<String> {
    let part = |p: &Path| {
        std::fs::metadata(p).ok().map(|m| {
            let mtime = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            format!("{}:{mtime}", m.len())
        })
    };
    let main = part(db)?;
    let wal = part(&wal_of(db)).unwrap_or_else(|| "-".into());
    Some(format!("{main}/{wal}"))
}

fn wal_of(db: &Path) -> PathBuf {
    let mut name = db.as_os_str().to_owned();
    name.push("-wal");
    PathBuf::from(name)
}

/// Read every store below `gemini`. `last_seen(store)` is the signature
/// recorded after the last good read of that store's summaries.
pub fn load(gemini: &Path, data: &DataPaths, last_seen: &dyn Fn(&str) -> Option<String>) -> Loaded {
    let mut out = Loaded::default();
    for (store, _) in ANTIGRAVITY_STORES {
        let root = gemini.join(store);
        if !root.is_dir() || super::paths::is_link_or_junction(&root) {
            continue;
        }
        let db = root.join(SUMMARIES_DB);
        if let Some(sig) = signature(&db) {
            if last_seen(store).as_deref() != Some(sig.as_str()) {
                match read_summaries(&db, data, store) {
                    Ok(rows) => {
                        for (id, native) in rows {
                            let merged = match out.by_id.remove(&id) {
                                Some(prev) => prev.over(native),
                                None => native,
                            };
                            out.by_id.insert(id, merged);
                        }
                        out.seen.push((store.to_string(), sig));
                    }
                    Err(_) => out.skipped.push(store.to_string()),
                }
            }
        }
        for (id, title) in read_annotations(&root.join(ANNOTATIONS_DIR)) {
            let native = Native {
                title: Some(title),
                ..Native::default()
            };
            let merged = match out.by_id.remove(&id) {
                Some(prev) => native.over(prev),
                None => native,
            };
            out.by_id.insert(id, merged);
        }
    }
    out
}

/// Copy the database (and `-wal`) into a work folder in the data directory,
/// read the copy, delete it. If the copy cannot be made, the original is
/// opened `immutable` (read-only, may miss what only the `-wal` holds).
fn read_summaries(
    db: &Path,
    data: &DataPaths,
    store: &str,
) -> Result<Vec<(String, Native)>, String> {
    let work = data
        .root()
        .join(format!(".antigravity-meta-{store}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let copied = (|| -> std::io::Result<PathBuf> {
        std::fs::create_dir_all(&work)?;
        let copy = work.join(SUMMARIES_DB);
        std::fs::copy(db, &copy)?;
        let wal = wal_of(db);
        if wal.is_file() {
            std::fs::copy(&wal, wal_of(&copy))?;
        }
        Ok(copy)
    })();
    let result = match copied {
        Ok(copy) => Connection::open(&copy)
            .map_err(|e| e.to_string())
            .and_then(|conn| query(&conn)),
        Err(_) => Connection::open_with_flags(
            super::index::codex_titles::sqlite_uri(db, "immutable=1"),
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
        )
        .map_err(|e| e.to_string())
        .and_then(|conn| query(&conn)),
    };
    let _ = std::fs::remove_dir_all(&work);
    result
}

fn query(conn: &Connection) -> Result<Vec<(String, Native)>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT conversation_id, title, workspace_uris, agent_name FROM conversation_summaries",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, Option<String>>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
            ))
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for row in rows {
        let (id, title, workspaces, agent) = row.map_err(|e| e.to_string())?;
        let Some(id) = non_empty(id) else { continue };
        if !super::paths::is_safe_id(&id) {
            continue;
        }
        let cwd = workspaces
            .as_deref()
            .and_then(|w| serde_json::from_str::<Vec<String>>(w).ok())
            .and_then(|list| list.into_iter().find_map(|uri| file_uri_to_path(&uri)));
        let native = Native {
            title: non_empty(title),
            cwd,
            agent_name: non_empty(agent),
        };
        if !native.is_empty() {
            out.push((id, native));
        }
    }
    Ok(out)
}

/// `annotations/<id>.pbtxt` → (id, title).
fn read_annotations(dir: &Path) -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if super::paths::is_link_or_junction(&path) {
            continue;
        }
        let Some(id) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_suffix(".pbtxt"))
            .filter(|id| super::paths::is_safe_id(id))
            .map(str::to_owned)
        else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        if let Some(title) = pbtxt_string(&text, "title").and_then(|t| non_empty(Some(t))) {
            out.push((id, title));
        }
    }
    out
}

/// The first `key: "…"` of a protobuf text file, unescaped (`\"`, `\\`,
/// `\n`, `\t`, octal `\ooo` and `\xHH` bytes, which carry UTF-8).
pub fn pbtxt_string(text: &str, key: &str) -> Option<String> {
    for line in text.lines() {
        let Some(rest) = line.trim_start().strip_prefix(key) else {
            continue;
        };
        let Some(rest) = rest.trim_start().strip_prefix(':') else {
            continue;
        };
        let rest = rest.trim();
        let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
        let body = rest[1..].strip_suffix(quote)?;
        let mut bytes = Vec::new();
        let raw = body.as_bytes();
        let mut i = 0;
        while i < raw.len() {
            if raw[i] != b'\\' || i + 1 >= raw.len() {
                bytes.push(raw[i]);
                i += 1;
                continue;
            }
            let c = raw[i + 1];
            match c {
                b'n' => bytes.push(b'\n'),
                b't' => bytes.push(b'\t'),
                b'r' => bytes.push(b'\r'),
                b'0'..=b'7' => {
                    let digits: Vec<u8> = raw[i + 1..]
                        .iter()
                        .take(3)
                        .take_while(|d| (b'0'..=b'7').contains(*d))
                        .copied()
                        .collect();
                    let value = digits
                        .iter()
                        .fold(0u32, |acc, d| acc * 8 + u32::from(d - b'0'));
                    bytes.push(u8::try_from(value & 0xFF).unwrap_or(0));
                    i += 1 + digits.len();
                    continue;
                }
                b'x' => {
                    let hex: String = raw[i + 2..]
                        .iter()
                        .take(2)
                        .take_while(|d| d.is_ascii_hexdigit())
                        .map(|d| char::from(*d))
                        .collect();
                    if let Ok(value) = u8::from_str_radix(&hex, 16) {
                        bytes.push(value);
                        i += 2 + hex.len();
                        continue;
                    }
                    bytes.push(c);
                }
                other => bytes.push(other),
            }
            i += 2;
        }
        return Some(String::from_utf8_lossy(&bytes).into_owned());
    }
    None
}

/// `file:///Users/me/proj` → `/Users/me/proj`; `file:///c%3A/x` → `C:\x`
/// on Windows (as `c:/x` elsewhere, where such a path cannot occur).
pub fn file_uri_to_path(uri: &str) -> Option<String> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let decoded = percent_decode(rest)?;
    let bytes = decoded.as_bytes();
    // `/c:/x`: a Windows drive.
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' {
        let drive = decoded[1..2].to_ascii_uppercase();
        let tail = &decoded[3..];
        #[cfg(windows)]
        return Some(format!("{drive}:{}", tail.replace('/', "\\")));
        #[cfg(not(windows))]
        return Some(format!("{drive}:{tail}"));
    }
    decoded.starts_with('/').then_some(decoded)
}

fn percent_decode(text: &str) -> Option<String> {
    let raw = text.as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            let hex = std::str::from_utf8(&raw[i + 1..i + 3]).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(raw[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

// ---------------------------------------------------------------------------
// Storing and applying
// ---------------------------------------------------------------------------

/// Store what was read: new values win, missing ones keep what is stored.
/// Returns the number of conversations whose stored facts changed.
pub fn store(tx: &Transaction<'_>, loaded: &Loaded, now: &str) -> Result<u64, String> {
    let mut changed = 0;
    for (id, native) in &loaded.by_id {
        let before = stored(tx, id).unwrap_or_default();
        let after = native.clone().over(before.clone());
        if after == before {
            continue;
        }
        tx.execute(
            "INSERT INTO antigravity_meta (session_id, title, cwd, agent_name, seen_at) \
             VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT(session_id) DO UPDATE SET title=excluded.title, cwd=excluded.cwd, \
               agent_name=excluded.agent_name, seen_at=excluded.seen_at",
            params![id, after.title, after.cwd, after.agent_name, now],
        )
        .map_err(|e| format!("store Antigravity facts: {e}"))?;
        changed += 1;
    }
    for (store, sig) in &loaded.seen {
        tx.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![format!("{SEEN_KEY}{store}"), sig],
        )
        .map_err(|e| format!("remember summaries: {e}"))?;
    }
    Ok(changed)
}

pub fn last_seen(conn: &Connection, store: &str) -> Option<String> {
    super::db::get_meta(conn, &format!("{SEEN_KEY}{store}"))
        .ok()
        .flatten()
}

/// One `antigravity_meta` row: id, title, folder, agent name, seen at.
type MetaRow = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    String,
);

/// Facts of imported conversations: an incoming row fills what is missing
/// here and wins when it was seen later.
pub fn merge_rows(target: &Connection, incoming: &Connection) -> Result<u64, String> {
    let has_table = incoming
        .prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='antigravity_meta'")
        .and_then(|mut s| s.exists([]))
        .unwrap_or(false);
    if !has_table {
        return Ok(0);
    }
    let mut stmt = incoming
        .prepare("SELECT session_id, title, cwd, agent_name, seen_at FROM antigravity_meta")
        .map_err(|e| format!("read imported Antigravity facts: {e}"))?;
    let rows: Vec<MetaRow> = stmt
        .query_map([], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })
        .and_then(Iterator::collect)
        .map_err(|e| format!("read imported Antigravity facts: {e}"))?;
    let mut n = 0;
    for (id, title, cwd, agent, seen) in rows {
        n += target
            .execute(
                "INSERT INTO antigravity_meta (session_id, title, cwd, agent_name, seen_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5) \
                 ON CONFLICT(session_id) DO UPDATE SET \
                   title=CASE WHEN excluded.seen_at > antigravity_meta.seen_at \
                     THEN COALESCE(excluded.title, antigravity_meta.title) \
                     ELSE COALESCE(antigravity_meta.title, excluded.title) END, \
                   cwd=CASE WHEN excluded.seen_at > antigravity_meta.seen_at \
                     THEN COALESCE(excluded.cwd, antigravity_meta.cwd) \
                     ELSE COALESCE(antigravity_meta.cwd, excluded.cwd) END, \
                   agent_name=CASE WHEN excluded.seen_at > antigravity_meta.seen_at \
                     THEN COALESCE(excluded.agent_name, antigravity_meta.agent_name) \
                     ELSE COALESCE(antigravity_meta.agent_name, excluded.agent_name) END, \
                   seen_at=MAX(excluded.seen_at, antigravity_meta.seen_at)",
                params![id, title, cwd, agent, seen],
            )
            .map_err(|e| format!("merge Antigravity facts: {e}"))? as u64;
    }
    Ok(n)
}

/// Bring the stored sessions in line with the stored facts. Returns how
/// many sessions changed.
pub fn apply_to_sessions(
    conn: &Connection,
    exclude_cwd_prefixes: &[String],
) -> Result<u64, String> {
    struct Row {
        id: i64,
        file_id: i64,
        session_id: String,
        cwd: Option<String>,
        project_name: Option<String>,
        title: Option<String>,
        title_source: Option<String>,
        fallback: Option<String>,
        is_subagent: bool,
        cwd_excluded: bool,
    }
    let rows: Vec<Row> = {
        let mut stmt = conn
            .prepare(
                "SELECT s.id, s.file_id, s.session_id, s.cwd, s.project_name, s.title, \
                 s.title_source, s.fallback_title, s.is_subagent, s.cwd_excluded \
                 FROM sessions s JOIN antigravity_meta m ON m.session_id = s.session_id \
                 WHERE s.source='antigravity'",
            )
            .map_err(|e| format!("read Antigravity sessions: {e}"))?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Row {
                    id: r.get(0)?,
                    file_id: r.get(1)?,
                    session_id: r.get(2)?,
                    cwd: r.get(3)?,
                    project_name: r.get(4)?,
                    title: r.get(5)?,
                    title_source: r.get(6)?,
                    fallback: r.get(7)?,
                    is_subagent: r.get::<_, i64>(8)? != 0,
                    cwd_excluded: r.get::<_, i64>(9)? != 0,
                })
            })
            .and_then(Iterator::collect)
            .map_err(|e| format!("read Antigravity sessions: {e}"))?;
        rows
    };
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("begin: {e}"))?;
    let mut changed = 0;
    for row in rows {
        let Some(native) = stored(&tx, &row.session_id) else {
            continue;
        };
        // What the indexer derived is the fallback title (or, before any
        // native title was laid over it, the title itself).
        let derived = if row.title_source.as_deref() == Some("first_message") {
            row.title.clone()
        } else {
            row.fallback.clone()
        };
        let mut record = SessionRecord {
            session_id: row.session_id.clone(),
            cwd: row.cwd.clone(),
            project_name: row.project_name.clone(),
            title: derived.clone(),
            title_source: derived.as_ref().map(|_| "first_message".to_string()),
            is_subagent: row.is_subagent,
            ..SessionRecord::default()
        };
        apply(&mut record, &native);
        let own_digest =
            native.agent_name.as_deref() == Some(super::digest::engine::ANTIGRAVITY_AGENT_NAME);
        let needs_exclude = own_digest && !row.cwd_excluded;
        if record.cwd == row.cwd
            && record.project_name == row.project_name
            && record.title == row.title
            && record.title_source == row.title_source
            && record.is_subagent == row.is_subagent
            && !needs_exclude
        {
            continue;
        }
        tx.execute(
            "UPDATE sessions SET cwd=?2, project_name=?3, title=?4, title_source=?5, \
             fallback_title=COALESCE(?6, fallback_title), is_subagent=?7 WHERE id=?1",
            params![
                row.id,
                record.cwd,
                record.project_name,
                record.title,
                record.title_source,
                record.fallback_title,
                i64::from(record.is_subagent)
            ],
        )
        .map_err(|e| format!("update Antigravity session: {e}"))?;
        super::db::apply_cwd_exclusion(
            &tx,
            row.file_id,
            record.cwd.as_deref(),
            exclude_cwd_prefixes,
        )?;
        changed += 1;
    }
    tx.commit().map_err(|e| format!("commit: {e}"))?;
    Ok(changed)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs;

    /// A summaries database like Antigravity's, in WAL mode. The returned
    /// connection keeps the `-wal` alive (rows written after `wal_rows`
    /// exist only in the `-wal` until it closes).
    pub(crate) fn summaries(store_dir: &Path, rows: &[(&str, &str, &str, &str)]) -> Connection {
        fs::create_dir_all(store_dir).unwrap();
        let conn = Connection::open(store_dir.join(SUMMARIES_DB)).unwrap();
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
             CREATE TABLE IF NOT EXISTS conversation_summaries (conversation_id text, title text NOT NULL DEFAULT '',
               preview text NOT NULL DEFAULT '', step_count integer NOT NULL DEFAULT 0,
               workspace_uris text NOT NULL DEFAULT '[]', agent_name text NOT NULL DEFAULT '',
               PRIMARY KEY (conversation_id));",
        )
        .unwrap();
        for (id, title, uris, agent) in rows {
            conn.execute(
                "INSERT OR REPLACE INTO conversation_summaries (conversation_id, title, workspace_uris, agent_name) VALUES (?1,?2,?3,?4)",
                params![id, title, uris, agent],
            )
            .unwrap();
        }
        conn
    }

    fn data(dir: &Path) -> DataPaths {
        let data = DataPaths::new(dir.join("AgentKB"));
        fs::create_dir_all(data.root()).unwrap();
        data
    }

    #[test]
    fn protobuf_text_titles_are_unescaped() {
        assert_eq!(
            pbtxt_string(
                "title: \"\\344\\277\\256\\345\\244\\215 \\\"x\\\" \\\\ ok\"\n",
                "title"
            )
            .as_deref(),
            Some("修复 \"x\" \\ ok")
        );
        assert_eq!(
            pbtxt_string("other: 1\ntitle: 'a\\x41'", "title").as_deref(),
            Some("aA")
        );
        assert_eq!(pbtxt_string("subtitle: \"x\"", "title"), None);
        assert_eq!(pbtxt_string("", "title"), None);
    }

    #[test]
    fn workspace_uris_become_paths() {
        assert_eq!(
            file_uri_to_path("file:///Users/me/My%20Proj").as_deref(),
            Some("/Users/me/My Proj")
        );
        #[cfg(not(windows))]
        assert_eq!(
            file_uri_to_path("file:///c%3A/Users/me").as_deref(),
            Some("C:/Users/me")
        );
        #[cfg(windows)]
        assert_eq!(
            file_uri_to_path("file:///c%3A/Users/me").as_deref(),
            Some("C:\\Users\\me")
        );
        assert_eq!(file_uri_to_path("https://x/y"), None);
        assert_eq!(file_uri_to_path("file://%zz"), None);
    }

    #[test]
    fn native_facts_lay_over_the_record() {
        let base = SessionRecord {
            session_id: "s".into(),
            title: Some("first prompt".into()),
            title_source: Some("first_message".into()),
            ..SessionRecord::default()
        };
        let mut titled = base.clone();
        apply(
            &mut titled,
            &Native {
                title: Some("Fix login".into()),
                cwd: Some("/Users/me/proj".into()),
                agent_name: None,
            },
        );
        assert_eq!(titled.title.as_deref(), Some("Fix login"));
        assert_eq!(titled.title_source.as_deref(), Some(TITLE_SOURCE));
        assert_eq!(titled.fallback_title.as_deref(), Some("first prompt"));
        assert_eq!(titled.cwd.as_deref(), Some("/Users/me/proj"));
        assert_eq!(titled.project_name.as_deref(), Some("proj"));
        assert!(!titled.is_subagent);

        let mut sub = base.clone();
        apply(
            &mut sub,
            &Native {
                agent_name: Some("research".into()),
                ..Native::default()
            },
        );
        assert_eq!(sub.title.as_deref(), Some("research: first prompt"));
        assert_eq!(sub.title_source.as_deref(), Some(AGENT_TITLE_SOURCE));
        assert!(sub.is_subagent);

        let mut nothing = base.clone();
        apply(&mut nothing, &Native::default());
        assert_eq!(nothing, base);
    }

    #[test]
    fn summaries_and_annotations_are_read_and_unchanged_files_are_not_read_again() {
        let dir = tempfile::tempdir().unwrap();
        let gemini = dir.path().join(".gemini");
        let data = data(dir.path());
        let cli = gemini.join("antigravity-cli");
        let live = summaries(
            &cli,
            &[
                ("a-1", "", "[\"file:///Users/me/proj\"]", ""),
                ("r-2", "", "[\"file:///Users/me/proj\"]", "research"),
            ],
        );
        // Only in the -wal so far: the copy must take the -wal along.
        assert!(wal_of(&cli.join(SUMMARIES_DB)).is_file());
        fs::create_dir_all(cli.join(ANNOTATIONS_DIR)).unwrap();
        fs::write(cli.join("annotations/a-1.pbtxt"), "title: \"Fix login\"\n").unwrap();
        fs::write(cli.join("annotations/..bad.pbtxt"), "title: \"x\"\n").unwrap();
        // The desktop store exists but has no summaries yet.
        fs::create_dir_all(gemini.join("antigravity")).unwrap();

        let loaded = load(&gemini, &data, &|_| None);
        assert_eq!(loaded.skipped, Vec::<String>::new());
        assert_eq!(loaded.seen.len(), 1);
        let a = &loaded.by_id["a-1"];
        assert_eq!(a.title.as_deref(), Some("Fix login"));
        assert_eq!(a.cwd.as_deref(), Some("/Users/me/proj"));
        assert_eq!(loaded.by_id["r-2"].agent_name.as_deref(), Some("research"));
        assert!(!loaded.by_id.contains_key("..bad"));
        assert!(
            fs::read_dir(data.root()).unwrap().next().is_none(),
            "the work copy is deleted after reading"
        );

        // Same size and time as last read: not copied, not read (the
        // annotations, tiny, are read every time).
        let sig = loaded.seen[0].1.clone();
        let again = load(&gemini, &data, &|store| {
            (store == "antigravity-cli").then(|| sig.clone())
        });
        assert_eq!(again.seen, Vec::<(String, String)>::new());
        assert!(!again.by_id.contains_key("r-2"));
        assert_eq!(again.by_id["a-1"].title.as_deref(), Some("Fix login"));
        drop(live);
    }

    #[test]
    fn a_copy_caught_mid_write_or_an_unknown_layout_is_skipped_quietly() {
        let dir = tempfile::tempdir().unwrap();
        let gemini = dir.path().join(".gemini");
        let data = data(dir.path());
        let cli = gemini.join("antigravity-cli");
        drop(summaries(&cli, &[("a-1", "T", "[]", "")]));
        // Half a database: the first page is there, the rest is not.
        let db = cli.join(SUMMARIES_DB);
        let bytes = fs::read(&db).unwrap();
        fs::write(&db, &bytes[..bytes.len().min(100)]).unwrap();
        let loaded = load(&gemini, &data, &|_| None);
        assert_eq!(loaded.skipped, vec!["antigravity-cli".to_string()]);
        assert!(loaded.seen.is_empty(), "tried again next time");
        assert!(loaded.by_id.is_empty());

        // A database whose table changed shape.
        fs::remove_file(&db).unwrap();
        let conn = Connection::open(&db).unwrap();
        conn.execute_batch("CREATE TABLE conversation_summaries (id text)")
            .unwrap();
        drop(conn);
        let loaded = load(&gemini, &data, &|_| None);
        assert_eq!(loaded.skipped.len(), 1);
        assert!(fs::read_dir(data.root()).unwrap().next().is_none());
    }

    #[test]
    fn stored_facts_are_only_ever_added_to() {
        let dir = tempfile::tempdir().unwrap();
        let conn = super::super::db::open(&dir.path().join("kb.db")).unwrap();
        let put = |native: Native| {
            let mut loaded = Loaded::default();
            loaded.by_id.insert("s".into(), native);
            let tx = conn.unchecked_transaction().unwrap();
            let n = store(&tx, &loaded, "2026-12-01T00:00:00Z").unwrap();
            tx.commit().unwrap();
            n
        };
        assert_eq!(
            put(Native {
                title: Some("T".into()),
                cwd: Some("/a".into()),
                agent_name: None
            }),
            1
        );
        // Antigravity no longer has a title: the stored one stays.
        assert_eq!(
            put(Native {
                cwd: Some("/a".into()),
                ..Native::default()
            }),
            0
        );
        assert_eq!(
            put(Native {
                cwd: Some("/b".into()),
                ..Native::default()
            }),
            1
        );
        let now = stored(&conn, "s").unwrap();
        assert_eq!(now.title.as_deref(), Some("T"));
        assert_eq!(now.cwd.as_deref(), Some("/b"));
    }
}
