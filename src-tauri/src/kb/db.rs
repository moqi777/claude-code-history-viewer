//! `kb.db`: cursors and the session index. Disposable by design: everything in
//! it can be rebuilt from `raw/`, so it holds no user-authored data.

use std::path::Path;

use rusqlite::{params, Connection, OpenFlags, OptionalExtension, Transaction};

use super::index::messages::MsgOp;
use super::index::{tokenize, SessionRecord};
use super::Source;

/// Migration N upgrades schema version N-1 to N. Append only; never edit a
/// released entry.
const MIGRATIONS: &[&str] = &[
    // v1
    "
    CREATE TABLE meta (
      key   TEXT PRIMARY KEY,
      value TEXT NOT NULL
    );
    CREATE TABLE files (
      id             INTEGER PRIMARY KEY,
      source         TEXT NOT NULL CHECK (source IN ('claude','codex')),
      source_path    TEXT NOT NULL UNIQUE,
      mirror_rel     TEXT NOT NULL UNIQUE,
      src_size       INTEGER NOT NULL,
      src_mtime_ns   INTEGER NOT NULL,
      head_hash      BLOB    NOT NULL,
      head_len       INTEGER NOT NULL,
      mirror_offset  INTEGER NOT NULL,
      is_compressed  INTEGER NOT NULL DEFAULT 0,
      source_status  TEXT NOT NULL DEFAULT 'present' CHECK (source_status IN ('present','deleted')),
      deleted_at     TEXT,
      first_seen_at  TEXT NOT NULL,
      last_synced_at TEXT NOT NULL
    );
    CREATE TABLE sessions (
      id                 INTEGER PRIMARY KEY,
      file_id            INTEGER NOT NULL UNIQUE REFERENCES files(id) ON DELETE CASCADE,
      source             TEXT NOT NULL,
      session_id         TEXT NOT NULL,
      client             TEXT,
      cwd                TEXT,
      project_name       TEXT,
      title              TEXT,
      title_source       TEXT,
      fallback_title     TEXT,
      started_at         TEXT,
      last_activity_at   TEXT,
      message_count      INTEGER NOT NULL DEFAULT 0,
      parent_session_id  TEXT,
      is_subagent        INTEGER NOT NULL DEFAULT 0,
      indexer_state      TEXT NOT NULL DEFAULT '{}',
      unknown_types      TEXT NOT NULL DEFAULT '{}'
    );
    CREATE INDEX idx_sessions_session_id ON sessions(source, session_id);
    CREATE INDEX idx_sessions_activity   ON sessions(last_activity_at DESC);
    CREATE TABLE sync_runs (
      id            INTEGER PRIMARY KEY,
      started_at    TEXT NOT NULL,
      finished_at   TEXT,
      trigger       TEXT NOT NULL,
      summary_json  TEXT,
      ok            INTEGER
    );
    ",
    // v2: message rows and the full-text index over them (derived data).
    "
    CREATE TABLE messages (
      id         INTEGER PRIMARY KEY,
      file_id    INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
      seq        INTEGER NOT NULL,
      kind       TEXT NOT NULL CHECK (kind IN ('user','assistant','tool_use','tool_result','tool_error')),
      ts         TEXT,
      byte_off   INTEGER NOT NULL,
      msg_key    TEXT,
      text       TEXT NOT NULL,
      truncated  INTEGER NOT NULL DEFAULT 0,
      UNIQUE (file_id, seq)
    );
    CREATE VIRTUAL TABLE messages_fts USING fts5(
      body, tool,
      content='', contentless_delete=1,
      tokenize='unicode61 remove_diacritics 0'
    );
    ",
    // v3: sessions whose working directory the user excluded (kept in the
    // backup, absent from search and the session list).
    "ALTER TABLE sessions ADD COLUMN cwd_excluded INTEGER NOT NULL DEFAULT 0;",
    // v4: the AI-written notes and the digest bookkeeping. `notes`,
    // `notes_fts` and `digest_sessions` are derived from `notes/*.json`;
    // `digest_rounds` / `digest_items` are run state (retries, failures).
    // No foreign keys to `sessions`/`messages`: a reindex rebuilds those and
    // must not take the notes with them.
    "
    CREATE TABLE notes (
      id          INTEGER PRIMARY KEY,
      source      TEXT NOT NULL CHECK (source IN ('claude','codex')),
      session_id  TEXT NOT NULL,
      entry_id    TEXT NOT NULL,
      title       TEXT NOT NULL,
      problem     TEXT NOT NULL,
      cause       TEXT NOT NULL,
      solution    TEXT NOT NULL,
      conclusion  TEXT NOT NULL,
      keywords    TEXT NOT NULL,
      seq_from    INTEGER NOT NULL,
      seq_to      INTEGER NOT NULL,
      msg_key     TEXT,
      msg_at      TEXT,
      msg_kind    TEXT,
      round_id    TEXT NOT NULL,
      digested_at TEXT NOT NULL,
      engine      TEXT NOT NULL,
      model       TEXT NOT NULL,
      UNIQUE (source, session_id, entry_id)
    );
    CREATE INDEX idx_notes_session ON notes(source, session_id);
    CREATE VIRTUAL TABLE notes_fts USING fts5(
      head, kw, body,
      content='', contentless_delete=1,
      tokenize='unicode61 remove_diacritics 0'
    );
    CREATE TABLE digest_sessions (
      source        TEXT NOT NULL,
      session_id    TEXT NOT NULL,
      status        TEXT NOT NULL CHECK (status IN ('notes','nothing','partial')),
      digested_seq  INTEGER NOT NULL,
      digested_at   TEXT NOT NULL,
      note_hash     TEXT NOT NULL,
      PRIMARY KEY (source, session_id)
    );
    CREATE TABLE digest_rounds (
      round_id     TEXT PRIMARY KEY,
      kind         TEXT NOT NULL CHECK (kind IN ('daily','manual')),
      cutoff_at    TEXT NOT NULL,
      planned_at   TEXT NOT NULL,
      completed_at TEXT,
      state        TEXT NOT NULL CHECK (state IN ('open','done','superseded')),
      trigger      TEXT NOT NULL,
      engine       TEXT NOT NULL,
      model        TEXT NOT NULL
    );
    CREATE TABLE digest_items (
      round_id     TEXT NOT NULL REFERENCES digest_rounds(round_id) ON DELETE CASCADE,
      source       TEXT NOT NULL,
      session_id   TEXT NOT NULL,
      state        TEXT NOT NULL CHECK (state IN ('pending','running','done','failed','skipped')),
      attempts     INTEGER NOT NULL DEFAULT 0,
      next_try_at  TEXT,
      last_error   TEXT,
      seq_from     INTEGER,
      seq_to       INTEGER,
      input_tokens INTEGER,
      output_tokens INTEGER,
      duration_ms  INTEGER,
      finished_at  TEXT,
      -- user/assistant messages of the pieces sent, and how many of them the
      -- notes point at (the coverage of the digest, for judging it later)
      messages     INTEGER,
      covered      INTEGER,
      PRIMARY KEY (round_id, source, session_id)
    );
    ",
    // v5: sessions that came in with an import from another device. NULL =
    // collected on this machine; otherwise the name of the device. Such a
    // file has no source on this machine, which is not the same as deleted.
    "ALTER TABLE files ADD COLUMN origin TEXT;",
    // v6: the backup was compressed by us (`X.jsonl.packed.zst`, one zstd
    // stream) while the source stays plain text. `mirror_offset`, `head_*`
    // and every `byte_off` keep meaning positions in the plain text.
    // `is_compressed` keeps meaning "the source is `.zst`" (Codex).
    "ALTER TABLE files ADD COLUMN packed INTEGER NOT NULL DEFAULT 0;",
    // v7: a third source (Antigravity). SQLite cannot change a CHECK, so
    // `files` and `notes` are rebuilt without the source list; which sources
    // exist is up to `Source::parse`. Runs with foreign keys off (see
    // [`migrate`]) so dropping the old `files` does not cascade. Plus what
    // Antigravity's own database said about a conversation, kept so a backup
    // restored elsewhere does not depend on it.
    "
    CREATE TABLE files_v7 (
      id             INTEGER PRIMARY KEY,
      source         TEXT NOT NULL,
      source_path    TEXT NOT NULL UNIQUE,
      mirror_rel     TEXT NOT NULL UNIQUE,
      src_size       INTEGER NOT NULL,
      src_mtime_ns   INTEGER NOT NULL,
      head_hash      BLOB    NOT NULL,
      head_len       INTEGER NOT NULL,
      mirror_offset  INTEGER NOT NULL,
      is_compressed  INTEGER NOT NULL DEFAULT 0,
      source_status  TEXT NOT NULL DEFAULT 'present' CHECK (source_status IN ('present','deleted')),
      deleted_at     TEXT,
      first_seen_at  TEXT NOT NULL,
      last_synced_at TEXT NOT NULL,
      origin         TEXT,
      packed         INTEGER NOT NULL DEFAULT 0
    );
    INSERT INTO files_v7 (id, source, source_path, mirror_rel, src_size, src_mtime_ns, head_hash,
      head_len, mirror_offset, is_compressed, source_status, deleted_at, first_seen_at,
      last_synced_at, origin, packed)
    SELECT id, source, source_path, mirror_rel, src_size, src_mtime_ns, head_hash,
      head_len, mirror_offset, is_compressed, source_status, deleted_at, first_seen_at,
      last_synced_at, origin, packed FROM files;
    DROP TABLE files;
    ALTER TABLE files_v7 RENAME TO files;

    CREATE TABLE notes_v7 (
      id          INTEGER PRIMARY KEY,
      source      TEXT NOT NULL,
      session_id  TEXT NOT NULL,
      entry_id    TEXT NOT NULL,
      title       TEXT NOT NULL,
      problem     TEXT NOT NULL,
      cause       TEXT NOT NULL,
      solution    TEXT NOT NULL,
      conclusion  TEXT NOT NULL,
      keywords    TEXT NOT NULL,
      seq_from    INTEGER NOT NULL,
      seq_to      INTEGER NOT NULL,
      msg_key     TEXT,
      msg_at      TEXT,
      msg_kind    TEXT,
      round_id    TEXT NOT NULL,
      digested_at TEXT NOT NULL,
      engine      TEXT NOT NULL,
      model       TEXT NOT NULL,
      UNIQUE (source, session_id, entry_id)
    );
    INSERT INTO notes_v7 SELECT id, source, session_id, entry_id, title, problem, cause,
      solution, conclusion, keywords, seq_from, seq_to, msg_key, msg_at, msg_kind, round_id,
      digested_at, engine, model FROM notes;
    DROP TABLE notes;
    ALTER TABLE notes_v7 RENAME TO notes;
    CREATE INDEX idx_notes_session ON notes(source, session_id);

    CREATE TABLE antigravity_meta (
      session_id  TEXT PRIMARY KEY,
      title       TEXT,
      cwd         TEXT,
      agent_name  TEXT,
      seen_at     TEXT NOT NULL
    );
    ",
];

/// First migration that rebuilds a table other tables point to.
const REBUILDS_FROM: i64 = 7;

/// Same definition as in migration v2, for [`reset_message_index`].
const MESSAGES_FTS_DDL: &str = "CREATE VIRTUAL TABLE messages_fts USING fts5(
      body, tool,
      content='', contentless_delete=1,
      tokenize='unicode61 remove_diacritics 0'
    )";

const SYNC_RUNS_KEPT: i64 = 500;

pub fn latest_version() -> i64 {
    i64::try_from(MIGRATIONS.len()).unwrap_or(i64::MAX)
}

fn err(context: &str, e: impl std::fmt::Display) -> String {
    format!("{context}: {e}")
}

/// Open (creating if needed) and migrate. Refuses a database written by a newer
/// program version instead of guessing at it.
pub fn open(path: &Path) -> Result<Connection, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| err("cannot create data directory", e))?;
    }
    let mut conn = Connection::open(path).map_err(|e| err("cannot open kb.db", e))?;
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|e| err("busy_timeout", e))?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=ON;",
    )
    .map_err(|e| err("pragma", e))?;
    migrate(&mut conn)?;
    Ok(conn)
}

/// For GUI queries. Never migrates; `Ok(None)` when no database exists yet.
pub fn open_readonly(path: &Path) -> Result<Option<Connection>, String> {
    if !path.is_file() {
        return Ok(None);
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| err("cannot open kb.db read-only", e))?;
    conn.busy_timeout(std::time::Duration::from_secs(5))
        .map_err(|e| err("busy_timeout", e))?;
    Ok(Some(conn))
}

fn migrate(conn: &mut Connection) -> Result<(), String> {
    let current: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| err("user_version", e))?;
    if current > latest_version() {
        return Err(format!(
            "kb.db schema v{current} is newer than this program supports (v{}); \
             update the app instead of downgrading",
            latest_version()
        ));
    }
    if current == latest_version() {
        return Ok(());
    }
    if current > 0 {
        // A real upgrade of a database with history in it: keep a copy first.
        let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
        snapshot(conn, &format!("pre-v{}-{stamp}", latest_version()))?;
    }
    // Rebuilding `files` drops it: with foreign keys on, that would delete
    // every session and message first. The switch only works outside a
    // transaction; the keys are checked before the commit instead.
    let rebuild = current < REBUILDS_FROM;
    if rebuild {
        conn.execute_batch("PRAGMA foreign_keys=OFF")
            .map_err(|e| err("foreign keys off", e))?;
    }
    let result = run_migrations(conn, current);
    if rebuild {
        conn.execute_batch("PRAGMA foreign_keys=ON")
            .map_err(|e| err("foreign keys on", e))?;
    }
    result
}

fn run_migrations(conn: &mut Connection, current: i64) -> Result<(), String> {
    let tx = conn.transaction().map_err(|e| err("begin migration", e))?;
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        tx.execute_batch(sql)
            .map_err(|e| err(&format!("migration v{}", index + 1), e))?;
    }
    let broken: i64 = tx
        .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
            r.get(0)
        })
        .map_err(|e| err("foreign key check", e))?;
    if broken > 0 {
        // Dropping `tx` rolls every step back: the database stays as it was.
        return Err(format!(
            "migration to v{} left {broken} broken references; nothing was changed",
            latest_version()
        ));
    }
    tx.execute_batch(&format!("PRAGMA user_version = {}", latest_version()))
        .map_err(|e| err("set user_version", e))?;
    tx.commit().map_err(|e| err("commit migration", e))
}

/// `f.origin` when `files` has the column, `NULL` for a database that has not
/// been migrated to v5 yet (read-only queries never migrate).
pub fn origin_column(conn: &Connection) -> &'static str {
    let has = conn
        .prepare("SELECT 1 FROM pragma_table_info('files') WHERE name='origin'")
        .and_then(|mut stmt| stmt.exists([]))
        .unwrap_or(false);
    if has {
        "f.origin"
    } else {
        "NULL"
    }
}

/// The status shown to users: a present file with an origin was never on
/// this machine, which is not the same as deleted here.
pub fn status_expr(origin: &str) -> String {
    format!("CASE WHEN {origin} IS NOT NULL AND f.source_status = 'present' THEN 'elsewhere' ELSE f.source_status END")
}

/// A consistent copy of the database next to it, as `kb.db.<label>`. Existing
/// copies are never overwritten.
pub fn snapshot(conn: &Connection, label: &str) -> Result<std::path::PathBuf, String> {
    let main = conn
        .path()
        .map(std::path::PathBuf::from)
        .ok_or("the database has no file to copy")?;
    let name = main
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut target = main.with_file_name(format!("{name}.{label}"));
    let mut n = 1;
    while target.exists() {
        target = main.with_file_name(format!("{name}.{label}-{n}"));
        n += 1;
    }
    conn.execute("VACUUM INTO ?1", [target.to_string_lossy().as_ref()])
        .map_err(|e| err("cannot copy kb.db before changing it", e))?;
    Ok(target)
}

#[derive(Debug, Clone)]
pub struct FileRow {
    pub id: i64,
    pub source: Source,
    pub source_path: String,
    pub mirror_rel: String,
    pub src_size: i64,
    pub src_mtime_ns: i64,
    pub head_hash: Vec<u8>,
    pub head_len: i64,
    pub mirror_offset: i64,
    pub is_compressed: bool,
    pub deleted: bool,
    /// The device an imported file came from; `None` for files collected here.
    pub origin: Option<String>,
    /// We compressed the backup (see migration v6).
    pub packed: bool,
}

impl FileRow {
    /// Whether the backup file is a zstd stream, whoever compressed it.
    pub fn mirror_is_zst(&self) -> bool {
        self.is_compressed || self.packed
    }
}

const FILE_COLUMNS: &str = "id, source, source_path, mirror_rel, src_size, src_mtime_ns, \
     head_hash, head_len, mirror_offset, is_compressed, source_status, origin";

/// `packed` when `files` has the column, `0` for a database that has not been
/// migrated to v6 yet (read-only queries never migrate).
fn packed_column(conn: &Connection) -> &'static str {
    let has = conn
        .prepare("SELECT 1 FROM pragma_table_info('files') WHERE name='packed'")
        .and_then(|mut stmt| stmt.exists([]))
        .unwrap_or(false);
    if has {
        "packed"
    } else {
        "0"
    }
}

fn file_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<FileRow> {
    let source: String = row.get(1)?;
    let status: String = row.get(10)?;
    Ok(FileRow {
        id: row.get(0)?,
        source: Source::parse(&source).unwrap_or(Source::Claude),
        source_path: row.get(2)?,
        mirror_rel: row.get(3)?,
        src_size: row.get(4)?,
        src_mtime_ns: row.get(5)?,
        head_hash: row.get(6)?,
        head_len: row.get(7)?,
        mirror_offset: row.get(8)?,
        is_compressed: row.get::<_, i64>(9)? != 0,
        deleted: status == "deleted",
        origin: row.get(11)?,
        packed: row.get::<_, i64>(12)? != 0,
    })
}

pub fn load_files(conn: &Connection) -> Result<Vec<FileRow>, String> {
    let packed = packed_column(conn);
    let mut stmt = conn
        .prepare(&format!("SELECT {FILE_COLUMNS}, {packed} FROM files"))
        .map_err(|e| err("prepare files", e))?;
    let rows = stmt
        .query_map([], file_from_row)
        .map_err(|e| err("query files", e))?;
    rows.collect::<Result<_, _>>()
        .map_err(|e| err("read files", e))
}

/// The cursor fields that change on every sync of a file.
#[derive(Debug, Clone)]
pub struct Cursor {
    pub src_size: i64,
    pub src_mtime_ns: i64,
    pub head_hash: Vec<u8>,
    pub head_len: i64,
    pub mirror_offset: i64,
}

pub struct NewFile<'a> {
    pub source: Source,
    pub source_path: &'a str,
    pub mirror_rel: &'a str,
    pub is_compressed: bool,
}

pub fn insert_file(
    tx: &Transaction<'_>,
    file: &NewFile<'_>,
    cursor: &Cursor,
    now: &str,
) -> Result<i64, String> {
    tx.execute(
        "INSERT INTO files (source, source_path, mirror_rel, src_size, src_mtime_ns, head_hash, \
         head_len, mirror_offset, is_compressed, source_status, first_seen_at, last_synced_at) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,'present',?10,?10)",
        params![
            file.source.as_str(),
            file.source_path,
            file.mirror_rel,
            cursor.src_size,
            cursor.src_mtime_ns,
            cursor.head_hash,
            cursor.head_len,
            cursor.mirror_offset,
            i64::from(file.is_compressed),
            now
        ],
    )
    .map_err(|e| err("insert file", e))?;
    Ok(tx.last_insert_rowid())
}

/// A `files` row as an export carries it, to be inserted as it is.
#[derive(Debug, Clone)]
pub struct ImportedFile {
    pub source: Source,
    pub source_path: String,
    pub mirror_rel: String,
    pub src_size: i64,
    pub src_mtime_ns: i64,
    pub head_hash: Vec<u8>,
    pub head_len: i64,
    pub mirror_offset: i64,
    pub is_compressed: bool,
    pub source_status: String,
    pub deleted_at: Option<String>,
    pub first_seen_at: String,
    pub last_synced_at: String,
    pub origin: Option<String>,
    pub packed: bool,
}

pub fn load_imported_files(conn: &Connection) -> Result<Vec<ImportedFile>, String> {
    let packed = packed_column(conn);
    let mut stmt = conn
        .prepare(&format!(
            "SELECT source, source_path, mirror_rel, src_size, src_mtime_ns, head_hash, \
             head_len, mirror_offset, is_compressed, source_status, deleted_at, \
             first_seen_at, last_synced_at, origin, {packed} FROM files ORDER BY id"
        ))
        .map_err(|e| err("prepare files", e))?;
    let rows = stmt
        .query_map([], |r| {
            let source: String = r.get(0)?;
            Ok(ImportedFile {
                source: Source::parse(&source).unwrap_or(Source::Claude),
                source_path: r.get(1)?,
                mirror_rel: r.get(2)?,
                src_size: r.get(3)?,
                src_mtime_ns: r.get(4)?,
                head_hash: r.get(5)?,
                head_len: r.get(6)?,
                mirror_offset: r.get(7)?,
                is_compressed: r.get::<_, i64>(8)? != 0,
                source_status: r.get(9)?,
                deleted_at: r.get(10)?,
                first_seen_at: r.get(11)?,
                last_synced_at: r.get(12)?,
                origin: r.get(13)?,
                packed: r.get::<_, i64>(14)? != 0,
            })
        })
        .map_err(|e| err("query files", e))?;
    rows.collect::<Result<_, _>>()
        .map_err(|e| err("read files", e))
}

pub fn insert_imported_file(tx: &Transaction<'_>, f: &ImportedFile) -> Result<i64, String> {
    tx.execute(
        "INSERT INTO files (source, source_path, mirror_rel, src_size, src_mtime_ns, head_hash, \
         head_len, mirror_offset, is_compressed, source_status, deleted_at, first_seen_at, \
         last_synced_at, origin, packed) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15)",
        params![
            f.source.as_str(),
            f.source_path,
            f.mirror_rel,
            f.src_size,
            f.src_mtime_ns,
            f.head_hash,
            f.head_len,
            f.mirror_offset,
            i64::from(f.is_compressed),
            f.source_status,
            f.deleted_at,
            f.first_seen_at,
            f.last_synced_at,
            f.origin,
            i64::from(f.packed)
        ],
    )
    .map_err(|e| err("insert imported file", e))?;
    Ok(tx.last_insert_rowid())
}

/// A merge appended to the mirror: advance the cursor without touching the
/// status or origin (the source is not on this machine).
pub fn set_merged_cursor(
    tx: &Transaction<'_>,
    file_id: i64,
    cursor: &Cursor,
) -> Result<(), String> {
    tx.execute(
        "UPDATE files SET src_size=?2, src_mtime_ns=?3, head_hash=?4, head_len=?5, \
         mirror_offset=?6 WHERE id=?1",
        params![
            file_id,
            cursor.src_size,
            cursor.src_mtime_ns,
            cursor.head_hash,
            cursor.head_len,
            cursor.mirror_offset
        ],
    )
    .map_err(|e| err("update merged cursor", e))?;
    Ok(())
}

/// Advance a file's cursor; also marks the source present again.
pub fn update_cursor(
    tx: &Transaction<'_>,
    file_id: i64,
    cursor: &Cursor,
    now: &str,
) -> Result<(), String> {
    tx.execute(
        "UPDATE files SET src_size=?2, src_mtime_ns=?3, head_hash=?4, head_len=?5, \
         mirror_offset=?6, source_status='present', deleted_at=NULL, last_synced_at=?7, \
         origin=NULL WHERE id=?1",
        params![
            file_id,
            cursor.src_size,
            cursor.src_mtime_ns,
            cursor.head_hash,
            cursor.head_len,
            cursor.mirror_offset,
            now
        ],
    )
    .map_err(|e| err("update cursor", e))?;
    Ok(())
}

pub fn mark_present_without_content_change(
    conn: &Connection,
    file_id: i64,
    now: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE files SET source_status='present', deleted_at=NULL, last_synced_at=?2, \
         origin=NULL WHERE id=?1 AND (source_status!='present' OR origin IS NOT NULL)",
        params![file_id, now],
    )
    .map_err(|e| err("mark present", e))?;
    Ok(())
}

pub fn set_source_path(tx: &Transaction<'_>, file_id: i64, new_path: &str) -> Result<(), String> {
    tx.execute(
        "UPDATE files SET source_path=?2, source_status='present', deleted_at=NULL, origin=NULL \
         WHERE id=?1",
        params![file_id, new_path],
    )
    .map_err(|e| err("move source path", e))?;
    Ok(())
}

/// The same source file now stored another way (plain <-> `.zst`): follow it
/// to its new path and mirror, and treat it as present. Its content is read
/// again by the next pass over the file. A backup we had compressed is left
/// behind (the duplicate cleanup proves and removes it).
pub fn convert_file(
    tx: &Transaction<'_>,
    file_id: i64,
    new_path: &str,
    new_mirror_rel: &str,
    compressed: bool,
) -> Result<(), String> {
    tx.execute(
        "UPDATE files SET source_path=?2, mirror_rel=?3, is_compressed=?4, packed=0, \
         source_status='present', deleted_at=NULL, origin=NULL WHERE id=?1",
        params![file_id, new_path, new_mirror_rel, i64::from(compressed)],
    )
    .map_err(|e| err("convert file", e))?;
    Ok(())
}

/// The backup of a file now lives in `mirror_rel`, compressed by us or not.
/// Nothing else changes: positions keep meaning the plain text.
pub fn set_packed(
    tx: &Transaction<'_>,
    file_id: i64,
    mirror_rel: &str,
    packed: bool,
) -> Result<(), String> {
    tx.execute(
        "UPDATE files SET mirror_rel=?2, packed=?3 WHERE id=?1",
        params![file_id, mirror_rel, i64::from(packed)],
    )
    .map_err(|e| err("set packed", e))?;
    Ok(())
}

/// Forget one file row with its session and messages (the mirror stays on disk).
pub fn forget_file(tx: &Transaction<'_>, file_id: i64) -> Result<(), String> {
    purge_messages(tx, file_id)?;
    tx.execute("DELETE FROM files WHERE id=?1", [file_id])
        .map_err(|e| err("forget file", e))?;
    Ok(())
}

pub fn mark_deleted(tx: &Transaction<'_>, file_id: i64, now: &str) -> Result<(), String> {
    tx.execute(
        "UPDATE files SET source_status='deleted', deleted_at=?2 WHERE id=?1 \
         AND source_status='present'",
        params![file_id, now],
    )
    .map_err(|e| err("mark deleted", e))?;
    Ok(())
}

/// Indexer snapshot for one file, as stored.
pub struct StoredSession {
    pub indexer_state: String,
}

pub fn load_indexer_state(
    conn: &Connection,
    file_id: i64,
) -> Result<Option<StoredSession>, String> {
    conn.query_row(
        "SELECT indexer_state FROM sessions WHERE file_id=?1",
        [file_id],
        |r| {
            Ok(StoredSession {
                indexer_state: r.get(0)?,
            })
        },
    )
    .optional()
    .map_err(|e| err("load indexer state", e))
}

pub(super) const REDACTION_VERSION_KEY: &str = "cookie_redaction_version";

/// Apply only the new rules to existing rows. Preserve rowids (including FTS
/// rowids), evidence pointers and note file hashes. A failure rolls back both
/// indexes and the version, so the next collection retries the whole pass.
pub(super) fn migrate_cookie_redaction(conn: &Connection) -> Result<(), String> {
    if get_meta(conn, REDACTION_VERSION_KEY)?.as_deref() == Some("1") {
        return Ok(());
    }
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| err("begin redaction", e))?;
    redact_messages(&tx).map_err(|e| err("redact messages", e))?;
    super::notes::redact_stored(&tx)?;
    set_meta(&tx, REDACTION_VERSION_KEY, "1")?;
    tx.commit().map_err(|e| err("commit redaction", e))
}

fn redact_messages(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    let mut read = tx.prepare("SELECT id, kind, text FROM messages ORDER BY id")?;
    let mut update = tx.prepare("UPDATE messages SET text=?1 WHERE id=?2")?;
    let mut reindex = tx.prepare("UPDATE messages_fts SET body=?1, tool=?2 WHERE rowid=?3")?;
    let mut rows = read.query([])?;
    while let Some(row) = rows.next()? {
        let text = row.get_ref(2)?.as_str()?;
        let clean = super::redact::redact_cookies(text);
        if clean != text {
            let id: i64 = row.get(0)?;
            let kind = row.get_ref(1)?.as_str()?;
            let words = tokenize::index_text(&clean);
            let (body, tool) = if matches!(kind, "user" | "assistant") {
                (words.as_str(), "")
            } else {
                ("", words.as_str())
            };
            update.execute(params![clean, id])?;
            reindex.execute(params![body, tool, id])?;
        }
    }
    Ok(())
}

/// Apply the message changes of one file inside the caller's transaction.
/// `replace_all` first drops every stored row of the file (the extractor
/// started from byte 0, or the file was rewritten).
pub fn apply_message_ops(
    tx: &Transaction<'_>,
    file_id: i64,
    replace_all: bool,
    ops: &[MsgOp],
) -> Result<(), String> {
    if replace_all {
        purge_messages(tx, file_id)?;
    }
    for op in ops {
        match op {
            MsgOp::Remove(seq) => remove_message(tx, file_id, *seq)?,
            MsgOp::Insert(row) => {
                remove_message(tx, file_id, row.seq)?;
                tx.prepare_cached(
                    "INSERT INTO messages (file_id, seq, kind, ts, byte_off, msg_key, text, truncated) \
                     VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                )
                .and_then(|mut st| {
                    st.execute(params![
                        file_id,
                        i64::try_from(row.seq).unwrap_or(i64::MAX),
                        row.kind.as_str(),
                        row.ts,
                        i64::try_from(row.byte_off).unwrap_or(i64::MAX),
                        row.msg_key,
                        row.text,
                        i64::from(row.truncated)
                    ])
                })
                .map_err(|e| err("insert message", e))?;
                let id = tx.last_insert_rowid();
                let words = tokenize::index_text(&row.text);
                let (body, tool) = if row.kind.is_body() {
                    (words.as_str(), "")
                } else {
                    ("", words.as_str())
                };
                tx.prepare_cached("INSERT INTO messages_fts (rowid, body, tool) VALUES (?1,?2,?3)")
                    .and_then(|mut st| st.execute(params![id, body, tool]))
                    .map_err(|e| err("index message", e))?;
            }
        }
    }
    Ok(())
}

fn remove_message(tx: &Transaction<'_>, file_id: i64, seq: u64) -> Result<(), String> {
    let seq = i64::try_from(seq).unwrap_or(i64::MAX);
    let id: Option<i64> = tx
        .query_row(
            "SELECT id FROM messages WHERE file_id=?1 AND seq=?2",
            params![file_id, seq],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| err("find message", e))?;
    if let Some(id) = id {
        tx.execute("DELETE FROM messages_fts WHERE rowid=?1", [id])
            .map_err(|e| err("unindex message", e))?;
        tx.execute("DELETE FROM messages WHERE id=?1", [id])
            .map_err(|e| err("delete message", e))?;
    }
    Ok(())
}

/// Empty the whole message index. A rebuild starts from a fresh full-text
/// table because FTS5 does not give back the statistics of deleted rows, and
/// the relevance scores would otherwise drift with every rebuild.
pub fn reset_message_index(conn: &Connection) -> Result<(), String> {
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| err("begin reset", e))?;
    tx.execute_batch("DROP TABLE IF EXISTS messages_fts; DELETE FROM messages;")
        .map_err(|e| err("reset messages", e))?;
    tx.execute_batch(MESSAGES_FTS_DDL)
        .map_err(|e| err("recreate index", e))?;
    tx.commit().map_err(|e| err("commit reset", e))
}

/// Drop every message (and its index entry) of one file. The full-text table
/// is a virtual table, so the cascade of `files` cannot reach it.
pub fn purge_messages(tx: &Transaction<'_>, file_id: i64) -> Result<(), String> {
    tx.execute(
        "DELETE FROM messages_fts WHERE rowid IN (SELECT id FROM messages WHERE file_id=?1)",
        [file_id],
    )
    .map_err(|e| err("unindex file messages", e))?;
    tx.execute("DELETE FROM messages WHERE file_id=?1", [file_id])
        .map_err(|e| err("delete file messages", e))?;
    Ok(())
}

/// Whether the session's working directory is excluded (or it is one of
/// `AgentKB`'s own Antigravity digest sessions); its messages leave the search
/// index when it is.
pub fn apply_cwd_exclusion(
    tx: &Transaction<'_>,
    file_id: i64,
    cwd: Option<&str>,
    prefixes: &[String],
) -> Result<(), String> {
    let excluded = is_cwd_excluded(cwd, prefixes) || is_own_antigravity_digest(tx, file_id)?;
    tx.execute(
        "UPDATE sessions SET cwd_excluded=?2 WHERE file_id=?1",
        params![file_id, i64::from(excluded)],
    )
    .map_err(|e| err("mark excluded", e))?;
    if excluded {
        purge_messages(tx, file_id)?;
    }
    Ok(())
}

/// Whether the Antigravity session belongs to `AgentKB`'s own headless digest:
/// 1. Its first user message starts with `<!-- agentkb-digest-internal -->`.
/// 2. Its `antigravity_meta.agent_name` is `agentkb-digest`.
/// 3. Its first user message starts with the opening line of `prompt.txt`.
pub fn is_own_antigravity_digest(conn: &Connection, file_id: i64) -> Result<bool, String> {
    use super::digest::engine::{
        digest_prompt_lead, is_digest_user_text, ANTIGRAVITY_AGENT_NAME, ANTIGRAVITY_SENTINEL,
    };

    let row: Option<(String, String, Option<String>, Option<String>)> = conn
        .query_row(
            "SELECT source, session_id, title, fallback_title FROM sessions WHERE file_id=?1",
            [file_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(|e| err("read session for own-digest check", e))?;
    let Some((source, session_id, title, fallback_title)) = row else {
        return Ok(false);
    };
    if source != Source::Antigravity.as_str() {
        return Ok(false);
    }

    let agent_name: Option<String> = conn
        .query_row(
            "SELECT agent_name FROM antigravity_meta WHERE session_id=?1",
            [&session_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| err("read antigravity_meta agent_name", e))?
        .flatten();
    if agent_name.as_deref() == Some(ANTIGRAVITY_AGENT_NAME) {
        return Ok(true);
    }

    let first_user: Option<String> = conn
        .query_row(
            "SELECT text FROM messages WHERE file_id=?1 AND kind='user' ORDER BY seq LIMIT 1",
            [file_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| err("read first user message", e))?;
    if let Some(text) = first_user {
        if is_digest_user_text(&text) {
            return Ok(true);
        }
    } else {
        // When messages were already purged by an earlier exclusion pass, keep
        // recognizing the session from its stored first-message title so a
        // later metadata refresh cannot accidentally un-exclude it.
        let lead = digest_prompt_lead();
        let lead_prefix: String = lead.chars().take(50).collect();
        for candidate in [fallback_title.as_deref(), title.as_deref()]
            .into_iter()
            .flatten()
        {
            if is_digest_user_text(candidate)
                || candidate.starts_with(ANTIGRAVITY_SENTINEL)
                || (!lead_prefix.is_empty() && candidate.starts_with(&lead_prefix))
            {
                return Ok(true);
            }
        }
    }

    Ok(false)
}

/// Retroactively mark already-collected `AgentKB` Antigravity digest sessions
/// as excluded (`cwd_excluded = 1`) and drop their messages from the search
/// index. Safe and idempotent to run on existing databases upon upgrade.
pub fn exclude_own_antigravity_digests(conn: &Connection) -> Result<u64, String> {
    let file_ids: Vec<i64> = {
        let mut stmt = conn
            .prepare("SELECT file_id FROM sessions WHERE source='antigravity' AND cwd_excluded=0")
            .map_err(|e| err("list antigravity sessions", e))?;
        let rows = stmt
            .query_map([], |r| r.get(0))
            .and_then(Iterator::collect)
            .map_err(|e| err("list antigravity sessions", e))?;
        rows
    };
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| err("begin own-digest exclusion", e))?;
    let mut excluded = 0u64;
    for file_id in file_ids {
        if is_own_antigravity_digest(&tx, file_id)? {
            tx.execute(
                "UPDATE sessions SET cwd_excluded=1 WHERE file_id=?1",
                [file_id],
            )
            .map_err(|e| err("mark own digest excluded", e))?;
            purge_messages(&tx, file_id)?;
            excluded += 1;
        }
    }
    tx.commit()
        .map_err(|e| err("commit own-digest exclusion", e))?;
    Ok(excluded)
}

/// `cwd` is `prefix` or below it (compared by whole path components).
pub fn is_cwd_excluded(cwd: Option<&str>, prefixes: &[String]) -> bool {
    let Some(cwd) = cwd.filter(|c| !c.is_empty()) else {
        return false;
    };
    prefixes.iter().any(|prefix| {
        let prefix = prefix.trim_end_matches('/');
        !prefix.is_empty()
            && cwd
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

/// Insert or replace the session row of a file. Returns true when it was new.
pub fn upsert_session(
    tx: &Transaction<'_>,
    file_id: i64,
    source: Source,
    record: &SessionRecord,
    indexer_state: &str,
    unknown_types: &str,
) -> Result<bool, String> {
    let existed: bool = tx
        .query_row("SELECT 1 FROM sessions WHERE file_id=?1", [file_id], |_| {
            Ok(())
        })
        .optional()
        .map_err(|e| err("check session", e))?
        .is_some();
    tx.execute(
        "INSERT INTO sessions (file_id, source, session_id, client, cwd, project_name, title, \
         title_source, fallback_title, started_at, last_activity_at, message_count, \
         parent_session_id, is_subagent, indexer_state, unknown_types) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,COALESCE(?16,?7),?9,?10,?11,?12,?13,?14,?15) \
         ON CONFLICT(file_id) DO UPDATE SET session_id=excluded.session_id, \
           client=excluded.client, cwd=excluded.cwd, project_name=excluded.project_name, \
           fallback_title=excluded.fallback_title, \
           title=CASE WHEN sessions.title_source IN ('threads','session_index') \
                      THEN sessions.title ELSE excluded.title END, \
           title_source=CASE WHEN sessions.title_source IN ('threads','session_index') \
                      THEN sessions.title_source ELSE excluded.title_source END, \
           started_at=excluded.started_at, last_activity_at=excluded.last_activity_at, \
           message_count=excluded.message_count, parent_session_id=excluded.parent_session_id, \
           is_subagent=excluded.is_subagent, indexer_state=excluded.indexer_state, \
           unknown_types=excluded.unknown_types",
        params![
            file_id,
            source.as_str(),
            record.session_id,
            record.client,
            record.cwd,
            record.project_name,
            record.title,
            record.title_source,
            record.started_at,
            record.last_activity_at,
            i64::try_from(record.message_count).unwrap_or(i64::MAX),
            record.parent_session_id,
            i64::from(record.is_subagent),
            indexer_state,
            unknown_types,
            record.fallback_title
        ],
    )
    .map_err(|e| err("upsert session", e))?;
    Ok(!existed)
}

/// A Codex session's identity and current title, for the native-title pass.
pub struct CodexTitleRow {
    pub id: i64,
    pub session_id: String,
    pub title: Option<String>,
    pub title_source: Option<String>,
    pub fallback_title: Option<String>,
}

/// Codex sessions collected on this machine. A session imported from another
/// device keeps the title its own Codex gave it: this machine's Codex has never
/// heard of it, which must not read as "the thread was deleted".
pub fn load_codex_titles(conn: &Connection) -> Result<Vec<CodexTitleRow>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT s.id, s.session_id, s.title, s.title_source, s.fallback_title \
             FROM sessions s JOIN files f ON f.id = s.file_id \
             WHERE s.source='codex' AND f.origin IS NULL",
        )
        .map_err(|e| err("prepare titles", e))?;
    let rows = stmt
        .query_map([], |r| {
            Ok(CodexTitleRow {
                id: r.get(0)?,
                session_id: r.get(1)?,
                title: r.get(2)?,
                title_source: r.get(3)?,
                fallback_title: r.get(4)?,
            })
        })
        .map_err(|e| err("query titles", e))?;
    rows.collect::<Result<_, _>>()
        .map_err(|e| err("read titles", e))
}

pub fn set_title(
    tx: &Transaction<'_>,
    id: i64,
    title: Option<&str>,
    title_source: &str,
) -> Result<(), String> {
    tx.execute(
        "UPDATE sessions SET title=?2, title_source=?3 WHERE id=?1",
        params![id, title, title_source],
    )
    .map_err(|e| err("set title", e))?;
    Ok(())
}

pub fn get_meta(conn: &Connection, key: &str) -> Result<Option<String>, String> {
    conn.query_row("SELECT value FROM meta WHERE key=?1", [key], |r| r.get(0))
        .optional()
        .map_err(|e| err("read meta", e))
}

pub fn set_meta(conn: &Connection, key: &str, value: &str) -> Result<(), String> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value=excluded.value",
        params![key, value],
    )
    .map_err(|e| err("write meta", e))?;
    Ok(())
}

pub fn delete_meta(conn: &Connection, key: &str) -> Result<(), String> {
    conn.execute("DELETE FROM meta WHERE key=?1", [key])
        .map_err(|e| err("delete meta", e))?;
    Ok(())
}

pub fn begin_run(conn: &Connection, trigger: &str, now: &str) -> Result<i64, String> {
    conn.execute(
        "INSERT INTO sync_runs (started_at, trigger) VALUES (?1, ?2)",
        params![now, trigger],
    )
    .map_err(|e| err("begin run", e))?;
    Ok(conn.last_insert_rowid())
}

pub fn finish_run(
    conn: &Connection,
    run_id: i64,
    now: &str,
    summary_json: &str,
    ok: bool,
) -> Result<(), String> {
    conn.execute(
        "UPDATE sync_runs SET finished_at=?2, summary_json=?3, ok=?4 WHERE id=?1",
        params![run_id, now, summary_json, i64::from(ok)],
    )
    .map_err(|e| err("finish run", e))?;
    conn.execute(
        "DELETE FROM sync_runs WHERE id <= (SELECT MAX(id) FROM sync_runs) - ?1",
        [SYNC_RUNS_KEPT],
    )
    .map_err(|e| err("prune runs", e))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn upgrading_a_database_with_history_keeps_a_copy_and_a_new_one_makes_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kb.db");
        let names = |prefix: &str| -> Vec<String> {
            std::fs::read_dir(dir.path())
                .unwrap()
                .filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with(prefix))
                .collect()
        };
        super::open(&path).unwrap();
        assert!(
            names("kb.db.pre-").is_empty(),
            "a fresh database is not a copy"
        );

        let old = dir.path().join("old").join("kb.db");
        std::fs::create_dir_all(old.parent().unwrap()).unwrap();
        {
            let conn = rusqlite::Connection::open(&old).unwrap();
            for sql in &super::MIGRATIONS[..3] {
                conn.execute_batch(sql).unwrap();
            }
            conn.execute_batch("PRAGMA user_version = 3").unwrap();
            conn.execute("INSERT INTO meta VALUES ('k','v')", [])
                .unwrap();
        }
        super::open(&old).unwrap();
        let copies: Vec<_> = std::fs::read_dir(old.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("kb.db.pre-v"))
            .collect();
        assert_eq!(copies.len(), 1, "{copies:?}");
        let copy = rusqlite::Connection::open(old.with_file_name(&copies[0])).unwrap();
        let version: i64 = copy
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 3, "the copy is the database as it was");
    }

    /// A v6 (0.8.0) database with a file, its session, a message and a note.
    fn v6_database(path: &Path) {
        let conn = rusqlite::Connection::open(path).unwrap();
        for sql in &super::MIGRATIONS[..6] {
            conn.execute_batch(sql).unwrap();
        }
        conn.execute_batch(
            "PRAGMA user_version = 6;
             INSERT INTO files (id, source, source_path, mirror_rel, src_size, src_mtime_ns,
               head_hash, head_len, mirror_offset, first_seen_at, last_synced_at, packed)
               VALUES (7, 'claude', '/s/a.jsonl', 'claude/projects/p/a.jsonl', 10, 1, x'00', 1, 10,
               't', 't', 1);
             INSERT INTO sessions (file_id, source, session_id, title) VALUES (7, 'claude', 'a', 'T');
             INSERT INTO messages (file_id, seq, kind, byte_off, text) VALUES (7, 1, 'user', 0, 'hi');
             INSERT INTO notes (source, session_id, entry_id, title, problem, cause, solution,
               conclusion, keywords, seq_from, seq_to, round_id, digested_at, engine, model)
               VALUES ('codex', 'b', 'n1', 't', 'p', 'c', 's', 'k', 'w', 1, 2, 'r', 'd', 'e', 'm');",
        )
        .unwrap();
    }

    #[test]
    fn v7_lets_a_third_source_in_and_keeps_every_row_and_reference() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kb.db");
        v6_database(&path);
        let conn = super::open(&path).unwrap();
        let count = |sql: &str| -> i64 { conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("PRAGMA user_version"), super::latest_version());
        assert_eq!(
            count("SELECT COUNT(*) FROM files WHERE id=7 AND packed=1"),
            1
        );
        assert_eq!(count("SELECT COUNT(*) FROM sessions WHERE file_id=7"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM messages WHERE file_id=7"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM notes"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);
        assert_eq!(count("PRAGMA foreign_keys"), 1, "switched back on");
        conn.execute_batch(
            "INSERT INTO files (source, source_path, mirror_rel, src_size, src_mtime_ns, head_hash,
               head_len, mirror_offset, first_seen_at, last_synced_at)
               VALUES ('antigravity', '/g', 'antigravity/x', 1, 1, x'00', 1, 1, 't', 't');
             INSERT INTO notes (source, session_id, entry_id, title, problem, cause, solution,
               conclusion, keywords, seq_from, seq_to, round_id, digested_at, engine, model)
               VALUES ('antigravity', 'g', 'n1', 't', 'p', 'c', 's', 'k', 'w', 1, 2, 'r', 'd', 'e', 'm');
             INSERT INTO antigravity_meta (session_id, seen_at) VALUES ('g', 't');",
        )
        .unwrap();
        // Deleting a file still takes its session and messages along.
        conn.execute("DELETE FROM files WHERE id=7", []).unwrap();
        assert_eq!(count("SELECT COUNT(*) FROM sessions"), 0);
        assert_eq!(count("SELECT COUNT(*) FROM messages"), 0);
    }

    #[test]
    fn a_v7_upgrade_that_would_leave_broken_references_changes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kb.db");
        v6_database(&path);
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            // A message pointing at a file that is not there (written with
            // the keys off, as an old bug or a hand edit could).
            conn.execute_batch(
                "PRAGMA foreign_keys=OFF;
                 INSERT INTO messages (file_id, seq, kind, byte_off, text) VALUES (99, 1, 'user', 0, 'x');",
            )
            .unwrap();
        }
        let err = super::open(&path).map(|_| ()).unwrap_err();
        assert!(err.contains("broken references"), "{err}");
        let conn = rusqlite::Connection::open(&path).unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, 6, "rolled back");
        let has_meta: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name='antigravity_meta'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(has_meta, 0);
        let sql: String = conn
            .query_row(
                "SELECT sql FROM sqlite_master WHERE name='files'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(
            sql.contains("'claude','codex'"),
            "the old table is still there"
        );
    }

    #[test]
    fn cwd_exclusion_matches_whole_path_components_only() {
        let rules = vec!["/a/scratch/".to_string()];
        let hit = |cwd: &str| super::is_cwd_excluded(Some(cwd), &rules);
        assert!(hit("/a/scratch"));
        assert!(hit("/a/scratch/p3/agent-test"));
        assert!(!hit("/a/scratch-two"));
        assert!(!hit("/a/scr"));
        assert!(!super::is_cwd_excluded(None, &rules));
        assert!(!super::is_cwd_excluded(
            Some("/a/scratch"),
            &["/".to_string()]
        ));
        assert!(!super::is_cwd_excluded(Some("/x"), &[]));
    }

    use super::*;

    #[test]
    fn fresh_database_is_migrated_to_latest() {
        let dir = tempfile::tempdir().unwrap();
        let conn = open(&dir.path().join("kb.db")).unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version, latest_version());
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode.to_lowercase(), "wal");
    }

    #[test]
    fn reopening_is_idempotent_and_newer_schema_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("kb.db");
        drop(open(&path).unwrap());
        drop(open(&path).unwrap());

        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA user_version = 99").unwrap();
        drop(conn);
        let error = open(&path).unwrap_err();
        assert!(error.contains("newer"), "{error}");
    }

    #[test]
    fn readonly_open_of_missing_database_is_none() {
        let dir = tempfile::tempdir().unwrap();
        assert!(open_readonly(&dir.path().join("nope.db"))
            .unwrap()
            .is_none());
    }

    #[test]
    fn own_antigravity_digest_sessions_are_auto_excluded_by_all_three_rules() {
        use crate::kb::digest::engine::{
            digest_prompt_lead, ANTIGRAVITY_AGENT_NAME, ANTIGRAVITY_SENTINEL,
        };

        let dir = tempfile::tempdir().unwrap();
        let conn = open(&dir.path().join("kb.db")).unwrap();

        let insert = |id: i64, source: &str, sid: &str, agent: Option<&str>, first_user: &str| {
            conn.execute(
                "INSERT INTO files (id, source, source_path, mirror_rel, src_size, src_mtime_ns, \
                 head_hash, head_len, mirror_offset, source_status, first_seen_at, last_synced_at) \
                 VALUES (?1,?2,?3,?4,0,0,x'00',0,0,'present','2026-12-09T00:00:00Z','2026-12-09T00:00:00Z')",
                params![id, source, format!("/src/{sid}.jsonl"), format!("{source}/{sid}.jsonl")],
            )
            .unwrap();
            let title: String = first_user.chars().take(50).collect();
            conn.execute(
                "INSERT INTO sessions (file_id, source, session_id, cwd, title, fallback_title, \
                 started_at, last_activity_at, is_subagent, cwd_excluded) \
                 VALUES (?1,?2,?3,'/tmp/work',?4,?4,'2026-12-09T00:00:00Z','2026-12-09T00:00:00Z',0,0)",
                params![id, source, sid, title],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO messages (file_id, seq, kind, ts, byte_off, msg_key, text) \
                 VALUES (?1, 1, 'user', '2026-12-09T00:00:00Z', 0, 'k1', ?2)",
                params![id, first_user],
            )
            .unwrap();
            if let Some(a) = agent {
                conn.execute(
                    "INSERT INTO antigravity_meta (session_id, agent_name, seen_at) \
                     VALUES (?1, ?2, '2026-12-09T00:00:00Z')",
                    params![sid, a],
                )
                .unwrap();
            }
        };

        // 1. Sentinel prefix -> excluded
        insert(
            1,
            "antigravity",
            "rule-sentinel",
            None,
            &format!("{ANTIGRAVITY_SENTINEL}\n<session>x</session>"),
        );
        // 2. agent_name = agentkb-digest -> excluded
        insert(
            2,
            "antigravity",
            "rule-agent-name",
            Some(ANTIGRAVITY_AGENT_NAME),
            "Diagnostic test",
        );
        // 3. Legacy prompt.txt opening line -> excluded
        insert(
            3,
            "antigravity",
            "rule-prompt-lead",
            None,
            &format!("{}\n\n<messages>", digest_prompt_lead()),
        );
        // 4. Normal user session -> kept
        insert(
            4,
            "antigravity",
            "normal-user",
            None,
            "How does HikariPool leak detection work?",
        );
        // 5. Other subagent (research) -> kept
        insert(
            5,
            "antigravity",
            "normal-research",
            Some("research"),
            "Analyze the codebase",
        );
        // 6. User session mentioning sentinel mid-text -> kept
        insert(
            6,
            "antigravity",
            "mentions-sentinel",
            None,
            &format!("Please explain {ANTIGRAVITY_SENTINEL} in discover.rs"),
        );

        let count = exclude_own_antigravity_digests(&conn).unwrap();
        assert_eq!(count, 3);

        let check = |fid: i64| -> (i64, i64) {
            let excl: i64 = conn
                .query_row(
                    "SELECT cwd_excluded FROM sessions WHERE file_id=?1",
                    [fid],
                    |r| r.get(0),
                )
                .unwrap();
            let msgs: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM messages WHERE file_id=?1",
                    [fid],
                    |r| r.get(0),
                )
                .unwrap();
            (excl, msgs)
        };
        assert_eq!(check(1), (1, 0));
        assert_eq!(check(2), (1, 0));
        assert_eq!(check(3), (1, 0));
        assert_eq!(check(4), (0, 1));
        assert_eq!(check(5), (0, 1));
        assert_eq!(check(6), (0, 1));

        // Re-applying cwd exclusion with empty prefixes after messages were
        // purged must keep all 3 excluded (never flip them back to 0).
        let tx = conn.unchecked_transaction().unwrap();
        for fid in 1..=3 {
            apply_cwd_exclusion(&tx, fid, Some("/tmp/work"), &[]).unwrap();
        }
        tx.commit().unwrap();
        assert_eq!(check(1), (1, 0));
        assert_eq!(check(2), (1, 0));
        assert_eq!(check(3), (1, 0));
    }
}
