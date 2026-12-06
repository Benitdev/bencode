//! BenCode's SQLite database (`storage::db_path`), in the schema it took
//! over from MonoCode.
//!
//! A first launch copies a MonoCode install's database in
//! (`monocode_import`), so writes here still preserve what BenCode does not
//! model: unknown block fields, unknown automation definition fields, and
//! session columns it never reads.

mod artifacts;
pub(crate) mod bot_item_chats;
mod cli_sessions;
mod in_flight;
mod orchestration;
mod reminders;
mod schedule;
mod thread_sweep;
mod work_item;
mod worktree_removals;
mod writer;

pub use artifacts::{Artifact, ArtifactKind, ArtifactUpsert};
pub use in_flight::InFlightSession;
pub use orchestration::{OrchestrationSummary, OrchestrationTask, TaskTone};

pub use reminders::Reminder;
pub use work_item::{LinkedWorkItem, WorkItemKind};
pub use worktree_removals::SessionBeforeRemoval;
pub(crate) use worktree_removals::expand_home;
pub use writer::DbWriter;

pub use schedule::{ALL_PAUSED, DEFAULT_GRACE_MINUTES, INTERRUPTED, MISSED, NOT_STARTED};

use anyhow::{Result, anyhow, bail};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// MonoCode's `DEFAULT_RUNTIME_MODE` (src/features/sessions/model/session.ts).
pub const DEFAULT_SESSION_RUNTIME_MODE: &str = "supervised";
/// How long SQLite waits on a concurrent writer/checkpoint before returning
/// `SQLITE_BUSY`.
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Maximum automation runs returned by `list_automation_runs`.
const AUTOMATION_RUN_HISTORY_LIMIT: i64 = 50;
/// Most of one automation's runs since `since` that
/// `list_recent_automation_runs` returns: capped per automation, so one that
/// runs every few minutes never pushes out another's latest runs.
const RECENT_RUNS_PER_AUTOMATION_LIMIT: i64 = 200;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Note {
    pub id: String,
    pub slug: String,
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
    pub source_session_id: Option<String>,
    pub source_cwd: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoteUpsert {
    pub id: String,
    pub title: String,
    pub body: String,
    pub tags: Vec<String>,
    pub source_session_id: Option<String>,
    pub source_cwd: Option<String>,
}

/// BenCode's view of a MonoCode automation definition (`definition_json`).
///
/// Only the fields BenCode edits are modelled; everything else MonoCode stores
/// is kept in `extra`. `save_automation` patches the stored JSON rather than
/// replacing it, so stale or partial rows cannot destroy MonoCode fields.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationRow {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub harness: String,
    pub model: String,
    pub cwd: String,
    pub schedule_kind: String,
    pub time: String,
    pub minute: i64,
    pub day_of_week: i64,
    pub enabled: bool,
    pub next_run_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_status: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
    /// MonoCode's source of truth for when the automation runs (one entry
    /// per trigger, unknown keys kept). `None` on rows written before
    /// triggers existed: then the legacy fields above apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub triggers: Option<Vec<Map<String, Value>>>,
    /// The primary trigger's kind and event, kept beside `triggers` as
    /// MonoCode's `applyTriggers` does. `None` on these fields leaves the
    /// stored value alone on save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger_event: Option<String>,
    /// MonoCode `workspaceMode`: `current` or `worktree`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_mode: Option<String>,
    /// Continue the last run's thread instead of starting a new one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reuse_session: Option<bool>,
    /// The sidebar folder runs are filed in; empty for none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_folder_id: Option<String>,
    /// The access mode runs start with (`PermissionMode` ids).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missed_run_grace_minutes: Option<i64>,
    /// The thread of the last run, for `reuse_session`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_session_id: Option<String>,
    /// The occurrence the user skipped ("Skip next run"); `next_run_at` is
    /// the one after it. BenCode's own: it lapses once that time passes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skipped_run_at: Option<i64>,
    /// When set, runs launch a multi-Bot Room (`bots/rooms.rs`) on the shared
    /// worktree instead of a single model/harness thread. BenCode's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_id: Option<String>,
    /// Optional per-automation override for the Room's turn budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_turn_budget: Option<u32>,
    /// Every MonoCode field BenCode does not model (modelSettings, ...).
    #[serde(flatten, default)]
    pub extra: Map<String, Value>,
}

/// MonoCode `AutomationRunStatus`, by its stored name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    Pending,
    Running,
    Succeeded,
    Failed,
    Skipped,
    Cancelled,
}

impl RunStatus {
    pub fn id(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Cancelled => "cancelled",
        }
    }

    /// Not finished yet: its duration is still counting.
    pub fn is_live(self) -> bool {
        matches!(self, Self::Pending | Self::Running)
    }
}

/// MonoCode `AutomationRunTrigger`: what started a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunTrigger {
    Scheduled,
    Manual,
    Event,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutomationRunRow {
    pub id: String,
    pub automation_id: String,
    pub trigger: RunTrigger,
    pub scheduled_for: i64,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<i64>,
    pub status: RunStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// When the user dismissed this run from Needs you (BenCode's own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dismissed_at: Option<i64>,
    /// Short description of the event that started an event-triggered run (BenCode's own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_summary: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionRow {
    pub id: String,
    pub title: String,
    pub cwd: String,
    pub harness: String,
    pub model: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub branch: Option<String>,
    pub context_used: Option<i64>,
    pub context_window: Option<i64>,
    pub pinned: bool,
    pub archived: bool,
    /// Shared, so a snapshot for the writer copies pointers, not the
    /// transcript; a block is edited through `Arc::make_mut`.
    #[serde(default)]
    pub blocks: Vec<Arc<Block>>,
    /// Provider-side session id (e.g. for `claude --resume`).
    #[serde(default)]
    pub provider_session_id: Option<String>,
    /// MonoCode `providerAccountId`: the account profile the thread's
    /// provider session belongs to. `None` is a thread that has not run yet
    /// (or predates accounts and uses the default profile).
    #[serde(default)]
    pub provider_account_id: Option<String>,
    /// MonoCode runtime mode. `None` keeps the stored value on update and
    /// uses `DEFAULT_SESSION_RUNTIME_MODE` on insert.
    #[serde(default)]
    pub runtime_mode: Option<String>,
    /// Git worktree the thread runs in; `cwd` stays the project folder.
    #[serde(default)]
    pub worktree_cwd: Option<String>,
    /// MonoCode `modelSettings` (`effort`, `fast`, `thinking`, …). `None`
    /// keeps the stored value on update and writes `{}` on insert.
    #[serde(default)]
    pub model_settings: Option<serde_json::Map<String, Value>>,
    /// MonoCode `worktreeRemoved`: the thread's worktree was deleted; it
    /// cannot run until a branch or worktree is chosen. Written only by
    /// `reattach_session` and the worktree removal journal.
    #[serde(default)]
    pub worktree_removed: bool,
    /// MonoCode `automationId`: the automation that started the thread.
    /// Read-only here; MonoCode writes it.
    #[serde(default)]
    pub automation_id: Option<String>,
    /// MonoCode `linkedWorkItem`. Read here; written only through
    /// `set_linked_work_item`, so a session save never drops it.
    #[serde(skip)]
    pub linked_work_item: Option<LinkedWorkItem>,
    /// Identity and provider context of a Bot chat dedicated to a work item.
    #[serde(skip)]
    pub bot_item_chat: Option<bot_item_chats::BotItemChat>,
    /// MonoCode's saved orchestration summary when this thread led one.
    #[serde(skip)]
    pub orchestration: Option<OrchestrationSummary>,
    /// MonoCode `sidebarHidden`: a session a Bot started, kept out of the
    /// project's list. Written only through `set_session_sidebar_hidden`.
    #[serde(skip)]
    pub sidebar_hidden: bool,
    /// Set when `blocks_json` could not be parsed. Such rows carry an empty
    /// `blocks` vector and `upsert_session` refuses to write them back.
    #[serde(skip)]
    pub blocks_parse_failed: bool,
}

impl SessionRow {
    /// Directory the thread's agent runs in: its worktree, else `cwd`
    /// (also once the worktree was deleted).
    pub fn work_dir(&self) -> &str {
        self.worktree_cwd
            .as_deref()
            .filter(|path| !path.is_empty() && !self.worktree_removed)
            .unwrap_or(&self.cwd)
    }

    /// MonoCode `has_user_message`: the thread was ever sent a prompt.
    pub fn has_user_message(&self) -> bool {
        self.blocks.iter().any(|b| b.role == "user")
    }

    /// MonoCode `draft`: a user block still saved as a draft.
    pub fn is_draft(&self) -> bool {
        self.blocks.iter().any(|b| {
            b.role == "user" && b.extra.get("draft").and_then(Value::as_bool) == Some(true)
        })
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TurnModel {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// One transcript block, mirroring MonoCode's `Block` type
/// (src/features/sessions/model/session.ts).
///
/// Unknown MonoCode fields (attachments, approval, agentRun, draft, ...) are
/// preserved in `extra`. `text` is required by MonoCode and always serializes
/// as a string (`""` when `None`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Block {
    pub id: String,
    pub role: String,
    #[serde(default, serialize_with = "serialize_text")]
    pub text: Option<String>,
    #[serde(rename = "turnModel", default, skip_serializing_if = "Option::is_none")]
    pub turn_model: Option<TurnModel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<serde_json::Value>,
    #[serde(
        rename = "secondOpinion",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub second_opinion: Option<serde_json::Value>,
    #[serde(rename = "startedAt", default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(
        rename = "durationMs",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub duration_ms: Option<i64>,
    /// Every MonoCode block field BenCode does not model.
    #[serde(flatten, default)]
    pub extra: Map<String, Value>,
}

/// Test fixtures written as plain blocks, as a transcript holds them.
#[cfg(test)]
pub fn shared(blocks: &[Block]) -> Vec<Arc<Block>> {
    blocks.iter().cloned().map(Arc::new).collect()
}

impl Block {
    /// Convenience constructor for a plain text block.
    pub fn new(id: impl Into<String>, role: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            role: role.into(),
            text: Some(text.into()),
            ..Default::default()
        }
    }
}

fn serialize_text<S: Serializer>(text: &Option<String>, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(text.as_deref().unwrap_or(""))
}

/// MonoCode's schema for the tables BenCode touches. `IF NOT EXISTS` makes
/// this a no-op on a database that has them.
const SCHEMA_SQL: &str = "
    CREATE TABLE IF NOT EXISTS sessions (
        id TEXT PRIMARY KEY,
        cwd TEXT NOT NULL,
        harness TEXT NOT NULL,
        model TEXT NOT NULL,
        model_settings TEXT NOT NULL DEFAULT '{}',
        runtime_mode TEXT NOT NULL,
        title TEXT NOT NULL,
        provider_session_id TEXT,
        blocks_json TEXT NOT NULL DEFAULT '[]',
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL,
        branch TEXT,
        context_used INTEGER,
        context_window INTEGER,
        archived INTEGER NOT NULL DEFAULT 0,
        worktree_cwd TEXT,
        has_user_message INTEGER NOT NULL DEFAULT 0,
        pinned INTEGER NOT NULL DEFAULT 0,
        linked_work_item_json TEXT,
        provider_account_id TEXT,
        worktree_removed INTEGER NOT NULL DEFAULT 0,
        is_draft INTEGER NOT NULL DEFAULT 0,
        automation_id TEXT,
        inbox_ask TEXT
    );
    CREATE TABLE IF NOT EXISTS notes (
        id TEXT PRIMARY KEY,
        slug TEXT NOT NULL UNIQUE,
        title TEXT NOT NULL,
        body TEXT NOT NULL DEFAULT '',
        tags_json TEXT NOT NULL DEFAULT '[]',
        source_session_id TEXT,
        source_cwd TEXT,
        created_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS notes_updated_idx ON notes (updated_at DESC, id);
    CREATE TABLE IF NOT EXISTS automations (
        id TEXT PRIMARY KEY,
        definition_json TEXT NOT NULL,
        enabled INTEGER NOT NULL,
        next_run_at INTEGER NOT NULL,
        updated_at INTEGER NOT NULL
    );
    CREATE INDEX IF NOT EXISTS automations_due_idx ON automations (enabled, next_run_at);
    CREATE TABLE IF NOT EXISTS automation_runs (
        id TEXT PRIMARY KEY,
        automation_id TEXT NOT NULL REFERENCES automations(id) ON DELETE CASCADE,
        created_at INTEGER NOT NULL,
        run_json TEXT NOT NULL
    );
    CREATE INDEX IF NOT EXISTS automation_runs_history_idx ON automation_runs (automation_id, created_at DESC);
";

/// Session columns added by later MonoCode migrations. An older database
/// may lack them; where they all exist `ensure_session_columns` does
/// nothing.
const LATE_SESSION_COLUMNS: &[(&str, &str)] = &[
    ("worktree_cwd", "TEXT"),
    ("has_user_message", "INTEGER NOT NULL DEFAULT 0"),
    ("linked_work_item_json", "TEXT"),
    ("provider_account_id", "TEXT"),
    ("worktree_removed", "INTEGER NOT NULL DEFAULT 0"),
    ("is_draft", "INTEGER NOT NULL DEFAULT 0"),
    ("automation_id", "TEXT"),
    ("inbox_ask", "TEXT"),
    ("sidebar_hidden", "INTEGER NOT NULL DEFAULT 0"),
    ("bot_item_chat_json", "TEXT"),
];

/// The thread lists read newest first. It needs `inbox_ask`, which a database
/// from before that column only has once `ensure_session_columns` ran. Being
/// late, the column is stored after the transcript, so without the index a
/// list reads every thread's transcript to reach it.
const SESSION_INDEX_SQL: &str = "\
    CREATE INDEX IF NOT EXISTS sessions_recent_idx \
        ON sessions (updated_at DESC, id) WHERE inbox_ask IS NULL;\
    CREATE INDEX IF NOT EXISTS sessions_cwd_recent_idx \
        ON sessions (cwd, updated_at DESC, id) WHERE inbox_ask IS NULL;\
    CREATE INDEX IF NOT EXISTS sessions_provider_id_idx \
        ON sessions (provider_session_id) WHERE provider_session_id IS NOT NULL;\
    CREATE INDEX IF NOT EXISTS sessions_active_worktree_idx \
        ON sessions (worktree_cwd, cwd, updated_at, id) WHERE worktree_removed = 0;";

const SESSION_SELECT: &str =
    "SELECT id, title, cwd, harness, model, created_at, updated_at, branch,
        blocks_json, context_used, context_window, pinned, archived, provider_session_id,
        runtime_mode, worktree_cwd, model_settings, worktree_removed, automation_id,
        linked_work_item_json,
        (SELECT summary FROM orchestration_sidebar WHERE lead_id = sessions.id),
        provider_account_id, sidebar_hidden, bot_item_chat_json
     FROM sessions";

pub struct AppDb {
    conn: Connection,
}

impl AppDb {
    /// Opens BenCode's own database (`storage::db_path`), creating it on a
    /// first launch. See `open_fallback` for a non-failing alternative.
    pub fn open_default() -> Result<Self> {
        let path = crate::storage::db_path().ok_or_else(|| anyhow!("no home directory"))?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        Self::open_at(&path)
    }

    /// Never fails: an in-memory database, so the app still runs when its
    /// own cannot be opened. Nothing in it outlives the launch.
    pub fn open_fallback() -> Self {
        Self::open_in_memory().unwrap_or_else(|err| {
            // SQLite in-memory databases only fail on allocation failure.
            panic!("Could not open in-memory SQLite database: {err:#}")
        })
    }

    /// Opens a fresh in-memory database with MonoCode's schema.
    pub fn open_in_memory() -> Result<Self> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    /// Opens the database at `path`, creating MonoCode's schema if missing.
    pub fn open_at(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
                | rusqlite::OpenFlags::SQLITE_OPEN_CREATE
                | rusqlite::OpenFlags::SQLITE_OPEN_URI,
        )?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
        Self::from_connection(conn)
    }

    /// The database file, or `None` for an in-memory database.
    pub fn file_path(&self) -> Option<PathBuf> {
        self.conn
            .path()
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
    }

    /// A read-only connection to `path` for queries off the UI thread. It
    /// skips the schema setup: the primary connection already ran it.
    pub fn open_reader(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_URI,
        )?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        Ok(Self { conn })
    }

    /// A second read-write connection to a database whose schema and startup
    /// reconciliation have already run (used by `DbWriter` on launch).
    pub fn open_writer(path: &Path) -> Result<Self> {
        let conn = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_URI,
        )?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.execute_batch("PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;")?;
        Ok(Self { conn })
    }

    fn from_connection(conn: Connection) -> Result<Self> {
        conn.execute_batch("PRAGMA foreign_keys = ON;")?;
        conn.execute_batch(SCHEMA_SQL)?;
        ensure_session_columns(&conn)?;
        artifacts::ensure_note_columns(&conn)?;
        conn.execute_batch(SESSION_INDEX_SQL)?;
        conn.execute_batch(bot_item_chats::INDEX_SQL)?;
        conn.execute_batch(reminders::REMINDERS_SQL)?;
        conn.execute_batch(orchestration::ORCHESTRATION_SQL)?;
        conn.execute_batch(worktree_removals::WORKTREE_REMOVALS_SQL)?;
        conn.execute_batch(cli_sessions::LEFT_CLI_SESSIONS_SQL)?;
        let db = Self { conn };
        // MonoCode `SessionStore::open`: finish a deletion that was cut off.
        // A failure must not send BenCode to its fallback database; the
        // entry stays for the next launch.
        if let Err(err) = db.reconcile_worktree_removals() {
            log::error!("could not settle interrupted worktree deletions: {err:#}");
        }
        Ok(db)
    }

    pub fn list_recent_sessions(&self, limit: usize) -> Result<Vec<SessionRow>> {
        let sql = format!(
            "{SESSION_SELECT} WHERE inbox_ask IS NULL AND bot_item_chat_json IS NULL
             ORDER BY updated_at DESC LIMIT ?1"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([limit as i64], unparsed_session)?;
        Ok(sessions_from_rows(rows)?)
    }

    /// The project's `limit` most recent threads, leaving out `exclude`
    /// (threads already in memory) so their transcripts are not parsed again.
    pub fn list_sessions_for_cwd(
        &self,
        cwd: &str,
        limit: usize,
        exclude: &[String],
    ) -> Result<Vec<SessionRow>> {
        // MonoCode `list_by_project` also leaves out orchestration workers.
        let workers = " AND NOT EXISTS (SELECT 1 FROM orchestration_workers w WHERE w.session_id = sessions.id)";
        let order = "ORDER BY updated_at DESC, id ASC";
        let sql = format!(
            "{SESSION_SELECT} WHERE id IN (SELECT id FROM sessions \
             WHERE (cwd = ?1 OR (cwd >= ?2 AND cwd < ?3)) \
             AND inbox_ask IS NULL AND bot_item_chat_json IS NULL{workers} {order} LIMIT ?4) \
             AND id NOT IN (SELECT value FROM json_each(?5)) {order}"
        );
        // Sargable binary prefix range: ASCII `'0'` is `'/' + 1`.
        let base = cwd.trim_end_matches('/');
        let exact = if base.is_empty() { cwd } else { base };
        let (prefix, prefix_end) = if cwd.is_empty() {
            ("\0".to_string(), "\0".to_string())
        } else {
            (format!("{base}/"), format!("{base}0"))
        };
        let exclude = serde_json::to_string(exclude)?;
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(
            rusqlite::params![exact, prefix, prefix_end, limit as i64, exclude],
            unparsed_session,
        )?;
        Ok(sessions_from_rows(rows)?)
    }

    /// The `(id, cwd)` of every non-worker thread in `cwd` or its subfolders,
    /// without reading or parsing `blocks_json`.
    pub fn list_session_ids_for_cwd(&self, cwd: &str) -> Result<Vec<(String, String)>> {
        let sql = "SELECT id, cwd FROM sessions \
             WHERE (cwd = ?1 OR (cwd >= ?2 AND cwd < ?3)) \
             AND inbox_ask IS NULL AND bot_item_chat_json IS NULL \
             AND NOT EXISTS (SELECT 1 FROM orchestration_workers w WHERE w.session_id = sessions.id)";
        let base = cwd.trim_end_matches('/');
        let exact = if base.is_empty() { cwd } else { base };
        let (prefix, prefix_end) = if cwd.is_empty() {
            ("\0".to_string(), "\0".to_string())
        } else {
            (format!("{base}/"), format!("{base}0"))
        };
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(rusqlite::params![exact, prefix, prefix_end], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(Into::into)
    }

    /// Loads multiple sessions by ID in one query with parallel block parsing.
    pub fn get_sessions_by_ids(&self, ids: &[String]) -> Result<Vec<SessionRow>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!(
            "{SESSION_SELECT} WHERE id IN (SELECT value FROM json_each(?1)) AND inbox_ask IS NULL"
        );
        let ids_json = serde_json::to_string(ids)?;
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([ids_json], unparsed_session)?;
        Ok(sessions_from_rows(rows)?)
    }

    pub fn get_session(&self, session_id: &str) -> Result<Option<SessionRow>> {
        let sql = format!("{SESSION_SELECT} WHERE id = ?1 AND inbox_ask IS NULL");
        Ok(self
            .conn
            .query_row(&sql, [session_id], session_from_row)
            .optional()?)
    }

    /// MonoCode `WorktreePicker` pick: the thread runs again, in
    /// `worktree_cwd` (a worktree) or its project folder (`None`).
    pub fn reattach_session(&self, id: &str, worktree_cwd: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET worktree_removed = 0, worktree_cwd = ?2 WHERE id = ?1",
            rusqlite::params![id, worktree_cwd],
        )?;
        Ok(())
    }

    /// Inserts or updates a session. Columns BenCode does not model are left
    /// untouched on update and get MonoCode's defaults on insert.
    /// MonoCode `sidebar_hidden`, apart from the session's save, which
    /// leaves it as it was.
    pub fn set_session_sidebar_hidden(&self, id: &str, hidden: bool) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET sidebar_hidden = ?2 WHERE id = ?1",
            params![id, i64::from(hidden)],
        )?;
        Ok(())
    }

    pub fn upsert_session(&self, session: &SessionRow) -> Result<()> {
        if session.blocks_parse_failed {
            bail!(
                "refusing to save session {}: its stored transcript could not be parsed",
                session.id
            );
        }
        let blocks_json = serde_json::to_string(&session.blocks)?;
        let has_user_message = session.has_user_message();
        let is_draft = session.is_draft();
        let model_settings = session
            .model_settings
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let bot_item_chat = session
            .bot_item_chat
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let initial_link = if bot_item_chat.is_some() {
            session
                .linked_work_item
                .as_ref()
                .map(serde_json::to_string)
                .transpose()?
        } else {
            None
        };

        self.conn.execute(
            "INSERT INTO sessions (
                id, cwd, harness, model, title, blocks_json, created_at, updated_at,
                branch, context_used, context_window, pinned, archived,
                provider_session_id, runtime_mode, has_user_message, is_draft, worktree_cwd,
                model_settings, provider_account_id, bot_item_chat_json, linked_work_item_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                       COALESCE(?15, ?16), ?17, ?18, ?19, COALESCE(?20, '{}'), ?21, ?22, ?23)
             ON CONFLICT(id) DO UPDATE SET
                title = excluded.title,
                cwd = excluded.cwd,
                harness = excluded.harness,
                model = excluded.model,
                blocks_json = excluded.blocks_json,
                updated_at = excluded.updated_at,
                branch = excluded.branch,
                context_used = excluded.context_used,
                context_window = excluded.context_window,
                pinned = excluded.pinned,
                archived = excluded.archived,
                provider_session_id = excluded.provider_session_id,
                runtime_mode = COALESCE(?15, sessions.runtime_mode),
                has_user_message = excluded.has_user_message,
                is_draft = excluded.is_draft,
                worktree_cwd = excluded.worktree_cwd,
                model_settings = COALESCE(?20, sessions.model_settings),
                provider_account_id = excluded.provider_account_id,
                bot_item_chat_json = COALESCE(excluded.bot_item_chat_json, sessions.bot_item_chat_json)",
            params![
                session.id,
                session.cwd,
                session.harness,
                session.model,
                session.title,
                blocks_json,
                session.created_at,
                session.updated_at,
                session.branch,
                session.context_used,
                session.context_window,
                i64::from(session.pinned),
                i64::from(session.archived),
                session.provider_session_id,
                session.runtime_mode,
                DEFAULT_SESSION_RUNTIME_MODE,
                i64::from(has_user_message),
                i64::from(is_draft),
                session.worktree_cwd,
                model_settings,
                session.provider_account_id,
                bot_item_chat,
                initial_link,
            ],
        )?;
        Ok(())
    }

    pub fn toggle_pinned(&self, session_id: &str, current: bool) -> Result<()> {
        let new_val = if current { 0 } else { 1 };
        self.conn.execute(
            "UPDATE sessions SET pinned = ?1 WHERE id = ?2",
            params![new_val, session_id],
        )?;
        Ok(())
    }

    pub fn toggle_archived(&self, session_id: &str, current: bool) -> Result<()> {
        let new_val = if current { 0 } else { 1 };
        self.conn.execute(
            "UPDATE sessions SET archived = ?1 WHERE id = ?2",
            params![new_val, session_id],
        )?;
        Ok(())
    }

    pub fn delete_session(&self, session_id: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM sessions WHERE id = ?1", params![session_id])?;
        Ok(())
    }

    pub fn session_exists(&self, session_id: &str) -> Result<bool> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT 1 FROM sessions WHERE id = ?1 LIMIT 1")?;
        Ok(stmt.exists(params![session_id])?)
    }

    /// Whether a thread other than `session_id` resumes CLI session
    /// `provider_session_id`, loaded in the app or not.
    pub fn provider_session_shared(
        &self,
        session_id: &str,
        provider_session_id: &str,
    ) -> Result<bool> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT 1 FROM sessions WHERE provider_session_id = ?1 AND id != ?2 LIMIT 1",
        )?;
        Ok(stmt.exists(params![provider_session_id, session_id])?)
    }

    pub fn list_notes(&self) -> Result<Vec<Note>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, slug, title, body, tags_json, source_session_id, source_cwd, created_at, updated_at
             FROM notes
             WHERE content_kind = 'note'
             ORDER BY updated_at DESC, id ASC",
        )?;
        let rows = stmt.query_map([], |row| {
            let tags_json: String = row.get(4)?;
            let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
            Ok(Note {
                id: row.get(0)?,
                slug: row.get(1)?,
                title: row.get(2)?,
                body: row.get(3)?,
                tags,
                source_session_id: row.get(5)?,
                source_cwd: row.get(6)?,
                created_at: row.get(7)?,
                updated_at: row.get(8)?,
            })
        })?;
        let mut list = Vec::new();
        for r in rows {
            list.push(r?);
        }
        Ok(list)
    }

    pub fn get_note(&self, id: &str) -> Result<Option<Note>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, slug, title, body, tags_json, source_session_id, source_cwd, created_at, updated_at
             FROM notes
             WHERE id = ?1 AND content_kind = 'note'",
        )?;
        let mut rows = stmt.query_map(params![id], |row| {
            let tags_json: String = row.get(4)?;
            let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
            Ok(Note {
                id: row.get(0)?,
                slug: row.get(1)?,
                title: row.get(2)?,
                body: row.get(3)?,
                tags,
                source_session_id: row.get(5)?,
                source_cwd: row.get(6)?,
                created_at: row.get(7)?,
                updated_at: row.get(8)?,
            })
        })?;
        if let Some(r) = rows.next() {
            Ok(Some(r?))
        } else {
            Ok(None)
        }
    }

    pub fn upsert_note(&self, note: &NoteUpsert) -> Result<Note> {
        let now = now_millis();
        let tags_json = serde_json::to_string(&note.tags)?;
        let existing = self.get_note(&note.id)?;
        if let Some(existing) = existing {
            let updated_at = if note.title == existing.title
                && note.body == existing.body
                && note.tags == existing.tags
            {
                existing.updated_at
            } else {
                now
            };
            let project_cwd = note
                .source_cwd
                .as_deref()
                .or(existing.source_cwd.as_deref());
            self.conn.execute(
                "UPDATE notes
                 SET title = ?1, body = ?2, tags_json = ?3, updated_at = ?4, source_cwd = ?5
                 WHERE id = ?6 AND content_kind = 'note'",
                params![
                    note.title,
                    note.body,
                    tags_json,
                    updated_at,
                    project_cwd,
                    note.id
                ],
            )?;
            Ok(Note {
                id: note.id.clone(),
                slug: existing.slug,
                title: note.title.clone(),
                body: note.body.clone(),
                tags: note.tags.clone(),
                source_session_id: existing.source_session_id,
                source_cwd: project_cwd.map(str::to_string),
                created_at: existing.created_at,
                updated_at,
            })
        } else {
            let slug = unique_slug(&self.conn, &note.title)?;
            self.conn.execute(
                "INSERT INTO notes (
                     id, slug, title, body, tags_json, source_session_id, source_cwd, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    note.id,
                    slug,
                    note.title,
                    note.body,
                    tags_json,
                    note.source_session_id,
                    note.source_cwd,
                    now,
                    now,
                ],
            )?;
            Ok(Note {
                id: note.id.clone(),
                slug,
                title: note.title.clone(),
                body: note.body.clone(),
                tags: note.tags.clone(),
                source_session_id: note.source_session_id.clone(),
                source_cwd: note.source_cwd.clone(),
                created_at: now,
                updated_at: now,
            })
        }
    }

    pub fn delete_note(&self, id: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM notes WHERE id = ?1 AND content_kind = 'note'",
            params![id],
        )?;
        Ok(())
    }

    pub fn list_automations(&self) -> Result<Vec<AutomationRow>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, definition_json FROM automations ORDER BY updated_at DESC, id")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;

        let mut automations = Vec::new();
        for row in rows {
            let (id, raw) = row?;
            match serde_json::from_str::<AutomationRow>(&raw) {
                Ok(auto) => automations.push(auto),
                Err(err) => {
                    log::warn!("Skipping automation {id}: unreadable definition_json: {err}")
                }
            }
        }
        Ok(automations)
    }

    /// Saves an automation by patching the stored `definition_json` with the
    /// fields BenCode models. Unknown MonoCode fields are preserved. New
    /// automations get MonoCode's defaults for every required field.
    pub fn save_automation(&self, auto: &AutomationRow) -> Result<()> {
        let existing: Option<String> = self
            .conn
            .query_row(
                "SELECT definition_json FROM automations WHERE id = ?1",
                [&auto.id],
                |row| row.get(0),
            )
            .optional()?;
        let definition = match existing {
            Some(raw) => patch_existing_definition(&raw, auto)?,
            None => new_automation_definition(auto)?,
        };
        let json = serde_json::to_string(&Value::Object(definition))?;
        self.conn.execute(
            "INSERT INTO automations (id, definition_json, enabled, next_run_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
                 definition_json = excluded.definition_json,
                 enabled = excluded.enabled,
                 next_run_at = excluded.next_run_at,
                 updated_at = excluded.updated_at",
            params![
                auto.id,
                json,
                i64::from(auto.enabled),
                auto.next_run_at,
                auto.updated_at
            ],
        )?;
        Ok(())
    }

    pub fn delete_automation(&self, id: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM automations WHERE id = ?1", params![id])?;
        Ok(())
    }

    /// Updates the `enabled` column and the `enabled` field inside
    /// `definition_json` (MonoCode reads the latter). Enabling also moves
    /// `next_run_at` to the next occurrence after `now` (keeping a skip
    /// that still applies), so a run missed while paused does not start,
    /// or count as skipped, the moment it is back on.
    pub fn toggle_automation(
        &self,
        id: &str,
        enabled: bool,
        now: i64,
        tz: &jiff::tz::TimeZone,
    ) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let enabled_json = if enabled { "true" } else { "false" };
        self.conn.execute(
            "UPDATE automations
             SET enabled = ?1,
                 updated_at = ?2,
                 definition_json = CASE WHEN json_valid(definition_json)
                     THEN json_set(definition_json, '$.enabled', json(?3), '$.updatedAt', ?2)
                     ELSE definition_json END
             WHERE id = ?4",
            params![i64::from(enabled), now, enabled_json, id],
        )?;
        if enabled && let Some(auto) = self.automation(id)? {
            match crate::schedule::next_run_skipping(&auto, auto.skipped_run_at, now, tz) {
                Some((next, skip)) => self.set_next_run(id, next, skip)?,
                None => log::warn!("automation {id} has an unreadable schedule"),
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Automation `id`, if it is stored and readable.
    fn automation(&self, id: &str) -> Result<Option<AutomationRow>> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT definition_json FROM automations WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(raw.and_then(|raw| match serde_json::from_str(&raw) {
            Ok(auto) => Some(auto),
            Err(err) => {
                log::warn!("automation {id}: unreadable definition_json: {err}");
                None
            }
        }))
    }

    /// Sets `next_run_at`, mirrored in `definition_json` as
    /// `claim_due_automation` does, and the skip in force (`None` clears it).
    fn set_next_run(&self, id: &str, next: i64, skipped: Option<i64>) -> Result<()> {
        self.conn.execute(
            "UPDATE automations
             SET next_run_at = ?1,
                 definition_json = CASE WHEN NOT json_valid(definition_json) THEN definition_json
                     WHEN ?2 IS NULL
                     THEN json_remove(json_set(definition_json, '$.nextRunAt', ?1), '$.skippedRunAt')
                     ELSE json_set(definition_json, '$.nextRunAt', ?1, '$.skippedRunAt', ?2) END
             WHERE id = ?3",
            params![next, skipped, id],
        )?;
        Ok(())
    }

    /// "Skip next run": passes over the next occurrence after `now`
    /// without pausing. Fails when the automation is paused or that run
    /// has already been claimed.
    pub fn skip_next_automation_run(
        &self,
        id: &str,
        now: i64,
        tz: &jiff::tz::TimeZone,
    ) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let Some(auto) = self.automation(id)?.filter(|auto| auto.enabled) else {
            bail!("the automation is paused or gone");
        };
        // The occurrence the scheduler would claim next; one already due
        // belongs to it, not to the skip.
        let skipped = auto.next_run_at;
        if skipped <= now {
            bail!("the next run is already starting");
        }
        let Some(next) = crate::schedule::next_automation_run_at(&auto, skipped, tz) else {
            bail!("the automation has an unreadable schedule");
        };
        self.set_next_run(id, next, Some(skipped))?;
        tx.commit()?;
        Ok(())
    }

    /// Undoes "Skip next run" while the skipped occurrence is still ahead.
    pub fn unskip_automation_run(&self, id: &str, now: i64) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        let Some(auto) = self.automation(id)? else {
            bail!("the automation is gone");
        };
        match auto.skipped_run_at {
            Some(skipped) if skipped > now && skipped < auto.next_run_at => {
                self.set_next_run(id, skipped, None)?
            }
            _ => self.set_next_run(id, auto.next_run_at, None)?,
        }
        tx.commit()?;
        Ok(())
    }

    pub fn list_automation_runs(&self, automation_id: &str) -> Result<Vec<AutomationRunRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, run_json FROM automation_runs WHERE automation_id = ?1
             ORDER BY created_at DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(
            params![automation_id, AUTOMATION_RUN_HISTORY_LIMIT],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )?;

        let mut runs = Vec::new();
        for row in rows {
            let (id, raw) = row?;
            match serde_json::from_str::<AutomationRunRow>(&raw) {
                Ok(run) => runs.push(run),
                Err(err) => log::warn!("Skipping automation run {id}: unreadable run_json: {err}"),
            }
        }
        Ok(runs)
    }

    /// The runs the Automations overview and cards read: the latest
    /// `per_automation` of each automation, and its runs created since
    /// `since` (up to `RECENT_RUNS_PER_AUTOMATION_LIMIT`), newest first.
    pub fn list_recent_automation_runs(
        &self,
        per_automation: i64,
        since: i64,
    ) -> Result<Vec<AutomationRunRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, run_json FROM (
                 SELECT id, run_json, created_at,
                        ROW_NUMBER() OVER (
                            PARTITION BY automation_id ORDER BY created_at DESC
                        ) AS rank
                 FROM automation_runs
             )
             WHERE rank <= ?1 OR (created_at >= ?2 AND rank <= ?3)
             ORDER BY created_at DESC",
        )?;
        let rows = stmt.query_map(
            params![per_automation, since, RECENT_RUNS_PER_AUTOMATION_LIMIT],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )?;
        let mut runs = Vec::new();
        for row in rows {
            let (id, raw) = row?;
            match serde_json::from_str::<AutomationRunRow>(&raw) {
                Ok(run) => runs.push(run),
                Err(err) => log::warn!("Skipping automation run {id}: unreadable run_json: {err}"),
            }
        }
        Ok(runs)
    }

    /// Needs you › Dismiss: the run stops asking for attention.
    pub fn dismiss_automation_run(&self, run_id: &str, at: i64) -> Result<()> {
        self.patch_run(run_id, |fields| {
            fields.insert("dismissedAt".into(), Value::from(at));
        })
    }

    pub fn create_automation_run(&self, run: &AutomationRunRow) -> Result<()> {
        let json = serde_json::to_string(run)?;
        self.conn.execute(
            "INSERT INTO automation_runs (id, automation_id, created_at, run_json)
             VALUES (?1, ?2, ?3, ?4)",
            params![run.id, run.automation_id, run.created_at, json],
        )?;
        Ok(())
    }

    /// Marks a run terminal (`succeeded`, `failed` or `cancelled`), patching
    /// `run_json` in place so fields BenCode does not model survive.
    pub fn finish_automation_run(
        &self,
        run_id: &str,
        status: RunStatus,
        error: Option<&str>,
    ) -> Result<()> {
        let json: String = self.conn.query_row(
            "SELECT run_json FROM automation_runs WHERE id = ?1",
            params![run_id],
            |row| row.get(0),
        )?;
        let mut run: Value = serde_json::from_str(&json)
            .map_err(|err| anyhow!("automation run {run_id} has invalid run_json: {err}"))?;
        let Some(fields) = run.as_object_mut() else {
            bail!("automation run {run_id} is not a JSON object")
        };
        fields.insert("status".into(), Value::from(status.id()));
        fields.insert("completedAt".into(), Value::from(now_millis()));
        match error {
            Some(message) => fields.insert("error".into(), Value::from(message)),
            None => fields.remove("error"),
        };
        self.conn.execute(
            "UPDATE automation_runs SET run_json = ?1 WHERE id = ?2",
            params![run.to_string(), run_id],
        )?;
        self.note_last_run(run_id, status, error, now_millis())
    }

    /// MonoCode `automation_run_update`: the automation remembers how its
    /// latest run stands (the list shows when it last ran).
    pub(super) fn note_last_run(
        &self,
        run_id: &str,
        status: RunStatus,
        error: Option<&str>,
        now: i64,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE automations
             SET definition_json = CASE WHEN ?3 IS NULL
                 THEN json_remove(
                     json_set(definition_json, '$.lastRunAt', ?1, '$.lastRunStatus', ?2),
                     '$.lastRunError')
                 ELSE json_set(definition_json,
                     '$.lastRunAt', ?1, '$.lastRunStatus', ?2, '$.lastRunError', ?3) END
             WHERE id = (SELECT automation_id FROM automation_runs WHERE id = ?4)
               AND json_valid(definition_json)",
            params![now, status.id(), error, run_id],
        )?;
        Ok(())
    }
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn slugify(title: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in title.chars() {
        let c = ch.to_ascii_lowercase();
        if c.is_ascii_alphanumeric() {
            out.push(c);
            dash = false;
        } else if !out.is_empty() && !dash {
            out.push('-');
            dash = true;
        }
        if out.len() >= 48 {
            break;
        }
    }
    let slug = out.trim_end_matches('-').to_string();
    if slug.is_empty() { "note".into() } else { slug }
}

fn unique_slug(conn: &Connection, title: &str) -> Result<String> {
    let base = slugify(title);
    let mut candidate = base.clone();
    let mut counter = 2;
    loop {
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM notes WHERE slug = ?1",
            params![candidate],
            |row| row.get(0),
        )?;
        if count == 0 {
            return Ok(candidate);
        }
        candidate = format!("{}-{}", base, counter);
        counter += 1;
    }
}

fn ensure_session_columns(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(sessions)")?;
    let existing = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (name, decl) in LATE_SESSION_COLUMNS {
        if !existing.iter().any(|col| col == name) {
            conn.execute_batch(&format!("ALTER TABLE sessions ADD COLUMN {name} {decl};"))?;
        }
    }
    Ok(())
}

fn session_from_row(row: &Row<'_>) -> rusqlite::Result<SessionRow> {
    let (session, blocks_json) = unparsed_session(row)?;
    let parsed = serde_json::from_str::<Vec<Block>>(&blocks_json);
    Ok(with_blocks(session, parsed))
}

/// The session's transcript, or a read-only row when it does not parse.
fn with_blocks(mut session: SessionRow, parsed: serde_json::Result<Vec<Block>>) -> SessionRow {
    match parsed {
        Ok(blocks) => session.blocks = blocks.into_iter().map(Arc::new).collect(),
        Err(err) => {
            log::warn!(
                "Session {}: could not parse blocks_json ({err}); row is read-only",
                session.id
            );
            session.blocks_parse_failed = true;
        }
    }
    session
}

/// Below this much transcript, parsing on more threads costs more than
/// it saves.
const PARALLEL_PARSE_BYTES: usize = 256 * 1024;

/// Many sessions at once: the rows first, then their transcripts parsed
/// side by side. Each is a JSON document of its own, and a long history's
/// are most of what a launch or a project's first open reads.
fn sessions_from_rows(
    rows: impl Iterator<Item = rusqlite::Result<(SessionRow, String)>>,
) -> rusqlite::Result<Vec<SessionRow>> {
    let rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    let bytes: usize = rows.iter().map(|(_, json)| json.len()).sum();
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .min(rows.len());
    if bytes < PARALLEL_PARSE_BYTES || threads < 2 {
        return Ok(rows
            .into_iter()
            .map(|(session, json)| {
                let parsed = serde_json::from_str(&json);
                with_blocks(session, parsed)
            })
            .collect());
    }
    // Workers take the next row as they finish, so one long transcript
    // does not hold up a whole share.
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut parsed: Vec<Option<serde_json::Result<Vec<Block>>>> =
        rows.iter().map(|_| None).collect();
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut done = Vec::new();
                    loop {
                        let ix = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some((_, json)) = rows.get(ix) else {
                            return done;
                        };
                        done.push((ix, serde_json::from_str::<Vec<Block>>(json)));
                    }
                })
            })
            .collect();
        for worker in workers {
            let done = worker
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
            for (ix, result) in done {
                parsed[ix] = Some(result);
            }
        }
    });
    Ok(rows
        .into_iter()
        .zip(parsed)
        .map(|((session, json), result)| {
            // Every row was taken by a worker that returned.
            let result = result.unwrap_or_else(|| serde_json::from_str(&json));
            with_blocks(session, result)
        })
        .collect())
}

/// A session row with its transcript still as the stored text.
fn unparsed_session(row: &Row<'_>) -> rusqlite::Result<(SessionRow, String)> {
    let id: String = row.get(0)?;
    let blocks_json: String = row.get(8)?;
    let session = SessionRow {
        id,
        title: row.get(1)?,
        cwd: row.get(2)?,
        harness: row.get(3)?,
        model: row.get(4)?,
        created_at: row.get(5)?,
        updated_at: row.get(6)?,
        branch: row.get(7)?,
        context_used: row.get(9)?,
        context_window: row.get(10)?,
        pinned: row.get::<_, i64>(11)? != 0,
        archived: row.get::<_, i64>(12)? != 0,
        blocks: Vec::new(),
        provider_session_id: row.get(13)?,
        provider_account_id: row
            .get::<_, Option<String>>(21)?
            .filter(|id| !id.is_empty()),
        runtime_mode: row.get(14)?,
        worktree_cwd: row.get(15)?,
        model_settings: row
            .get::<_, Option<String>>(16)?
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|value| match value {
                Value::Object(map) => Some(map),
                _ => None,
            }),
        worktree_removed: row.get::<_, Option<i64>>(17)?.unwrap_or(0) != 0,
        automation_id: row
            .get::<_, Option<String>>(18)?
            .filter(|id| !id.is_empty()),
        linked_work_item: row
            .get::<_, Option<String>>(19)?
            .as_deref()
            .and_then(LinkedWorkItem::from_json),
        orchestration: row
            .get::<_, Option<String>>(20)?
            .as_deref()
            .and_then(OrchestrationSummary::from_json),
        sidebar_hidden: row.get::<_, Option<i64>>(22)?.unwrap_or(0) != 0,
        bot_item_chat: row
            .get::<_, Option<String>>(23)?
            .and_then(|text| serde_json::from_str(&text).ok()),
        blocks_parse_failed: false,
    };
    Ok((session, blocks_json))
}

/// Required MonoCode `Automation` fields BenCode does not model, with the
/// defaults of MonoCode's `newAutomationDraft` (features/automations/model).
fn monocode_automation_defaults() -> Map<String, Value> {
    let defaults = serde_json::json!({
        "modelSettings": {},
        "workspaceMode": "worktree",
        "worktreeCwd": "",
        "sessionFolderId": "",
        "reuseSession": false,
        "runtimeMode": "auto",
        "triggerKind": "time",
        "triggerEvent": "",
        "missedRunGraceMinutes": 720
    });
    match defaults {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// The fields BenCode models, as camelCase JSON (without `extra`).
fn known_automation_fields(auto: &AutomationRow) -> Result<Map<String, Value>> {
    let known = AutomationRow {
        extra: Map::new(),
        ..auto.clone()
    };
    match serde_json::to_value(known)? {
        Value::Object(map) => Ok(map),
        _ => Err(anyhow!(
            "automation {} did not serialize to an object",
            auto.id
        )),
    }
}

fn new_automation_definition(auto: &AutomationRow) -> Result<Map<String, Value>> {
    let mut definition = monocode_automation_defaults();
    definition.extend(auto.extra.clone());
    definition.extend(known_automation_fields(auto)?);
    Ok(definition)
}

fn patch_existing_definition(raw: &str, auto: &AutomationRow) -> Result<Map<String, Value>> {
    let mut definition = match serde_json::from_str::<Value>(raw) {
        Ok(Value::Object(map)) => map,
        Ok(_) => bail!(
            "refusing to overwrite automation {}: definition_json is not an object",
            auto.id
        ),
        Err(err) => bail!(
            "refusing to overwrite automation {}: unreadable definition_json: {err}",
            auto.id
        ),
    };
    // Extra fields only fill gaps: the stored values are authoritative.
    for (key, value) in &auto.extra {
        definition
            .entry(key.clone())
            .or_insert_with(|| value.clone());
    }
    let mut known = known_automation_fields(auto)?;
    // A save decides the skip (`schedule::next_run_skipping`); a lapsed one
    // is not left behind.
    if auto.skipped_run_at.is_none() {
        definition.remove("skippedRunAt");
    }
    // createdAt never changes once stored.
    if definition.contains_key("createdAt") {
        known.remove("createdAt");
    }
    definition.extend(known);
    Ok(definition)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Copied from `sqlite3 -readonly monocode.db .schema` (MonoCode's real schema).
    const MONOCODE_SCHEMA: &str = "
        CREATE TABLE sessions (
          id TEXT PRIMARY KEY,
          cwd TEXT NOT NULL,
          harness TEXT NOT NULL,
          model TEXT NOT NULL,
          model_settings TEXT NOT NULL DEFAULT '{}',
          runtime_mode TEXT NOT NULL,
          title TEXT NOT NULL,
          provider_session_id TEXT,
          blocks_json TEXT NOT NULL DEFAULT '[]',
          created_at INTEGER NOT NULL,
          updated_at INTEGER NOT NULL
        , branch TEXT, context_used INTEGER, context_window INTEGER, archived INTEGER NOT NULL DEFAULT 0, worktree_cwd TEXT, has_user_message INTEGER NOT NULL DEFAULT 0, pinned INTEGER NOT NULL DEFAULT 0, linked_work_item_json TEXT, provider_account_id TEXT, worktree_removed INTEGER NOT NULL DEFAULT 0, is_draft INTEGER NOT NULL DEFAULT 0, automation_id TEXT, inbox_ask TEXT);
        CREATE INDEX sessions_legacy_inbox ON sessions (id) WHERE inbox_ask IS NOT NULL;
        CREATE TABLE automations (
           id TEXT PRIMARY KEY,
           definition_json TEXT NOT NULL,
           enabled INTEGER NOT NULL,
           next_run_at INTEGER NOT NULL,
           updated_at INTEGER NOT NULL
         );
        CREATE INDEX automations_due_idx ON automations (enabled, next_run_at);
        CREATE TABLE automation_runs (
           id TEXT PRIMARY KEY,
           automation_id TEXT NOT NULL REFERENCES automations(id) ON DELETE CASCADE,
           created_at INTEGER NOT NULL,
           run_json TEXT NOT NULL
         );
        CREATE INDEX automation_runs_history_idx ON automation_runs (automation_id, created_at DESC);
        CREATE TABLE notes (
           id TEXT PRIMARY KEY,
           slug TEXT NOT NULL UNIQUE,
           title TEXT NOT NULL,
           body TEXT NOT NULL DEFAULT '',
           tags_json TEXT NOT NULL DEFAULT '[]',
           source_session_id TEXT,
           source_cwd TEXT,
           created_at INTEGER NOT NULL,
           updated_at INTEGER NOT NULL
         );
    ";

    pub(super) fn monocode_db() -> AppDb {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(MONOCODE_SCHEMA).unwrap();
        AppDb::from_connection(conn).unwrap()
    }

    #[test]
    fn provider_session_shared_sees_unloaded_threads() {
        let db = monocode_db();
        insert_monocode_session(&db, "s1", "[]");
        assert!(!db.provider_session_shared("s1", "prov-1").unwrap());
        insert_monocode_session(&db, "s2", "[]");
        assert!(db.provider_session_shared("s1", "prov-1").unwrap());
        assert!(!db.provider_session_shared("s1", "prov-2").unwrap());
    }

    fn insert_monocode_session(db: &AppDb, id: &str, blocks_json: &str) {
        db.conn
            .execute(
                "INSERT INTO sessions (id, cwd, harness, model, model_settings, runtime_mode, title,
                    provider_session_id, blocks_json, created_at, updated_at, worktree_cwd,
                    linked_work_item_json, provider_account_id, automation_id)
                 VALUES (?1, '/repo', 'claude', 'opus', '{\"effort\":\"high\"}', 'auto', 'T',
                    'prov-1', ?2, 1, 2, '/wt', '{\"k\":1}', 'acct', 'auto-1')",
                params![id, blocks_json],
            )
            .unwrap();
    }

    fn session(id: &str) -> SessionRow {
        SessionRow {
            id: id.into(),
            title: "New".into(),
            cwd: "/repo".into(),
            harness: "claude".into(),
            model: "opus".into(),
            created_at: 10,
            updated_at: 20,
            blocks: vec![Block::new("b1", "user", "hi").into()],
            ..Default::default()
        }
    }

    // ---- 1. Block round-trip ----

    #[test]
    fn block_preserves_unknown_fields_on_round_trip() {
        let raw = json!({
            "id": "b1", "role": "user", "text": "hello",
            "attachments": [{"name": "a.png"}], "draft": true,
            "approval": {"requestId": 3}, "turnModel": {"harness": "claude", "id": "opus", "name": "Opus"}
        });
        let block: Block = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(serde_json::to_value(&block).unwrap(), raw);
    }

    #[test]
    fn block_serializes_missing_text_as_empty_string_and_skips_none_fields() {
        let block = Block {
            id: "b".into(),
            role: "tool".into(),
            ..Default::default()
        };
        let value = serde_json::to_value(&block).unwrap();
        assert_eq!(value, json!({"id": "b", "role": "tool", "text": ""}));
    }

    #[test]
    fn session_blocks_survive_load_and_save() {
        let db = monocode_db();
        let blocks =
            r#"[{"id":"b1","role":"user","text":"x","appRequestId":"r1","btwThreads":[]}]"#;
        insert_monocode_session(&db, "s1", blocks);
        let loaded = db.get_session("s1").unwrap().unwrap();
        db.upsert_session(&loaded).unwrap();
        let stored: String = db
            .conn
            .query_row("SELECT blocks_json FROM sessions WHERE id='s1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        let stored: Value = serde_json::from_str(&stored).unwrap();
        assert_eq!(stored, serde_json::from_str::<Value>(blocks).unwrap());
    }

    // ---- 2. Automations ----

    fn monocode_automation_json() -> Value {
        json!({
            "id": "a1", "name": "Old", "prompt": "p", "harness": "claude", "model": "opus",
            "modelSettings": {"effort": "high"}, "cwd": "/repo", "workspaceMode": "existing",
            "worktreeCwd": "/wt", "sessionFolderId": "f1", "reuseSession": true,
            "runtimeMode": "supervised", "triggerKind": "time", "triggerEvent": "",
            "scheduleKind": "weekdays", "minute": 0, "time": "09:00", "dayOfWeek": 1,
            "triggers": [{"id": "t1", "kind": "time"}], "missedRunGraceMinutes": 60,
            "enabled": true, "nextRunAt": 100, "lastSessionId": "s9",
            "createdAt": 1, "updatedAt": 2
        })
    }

    #[test]
    fn save_automation_patches_existing_definition_without_losing_fields() {
        let db = monocode_db();
        let original = monocode_automation_json();
        db.conn
            .execute(
                "INSERT INTO automations VALUES ('a1', ?1, 1, 100, 2)",
                [original.to_string()],
            )
            .unwrap();
        // A partial row, as built by the UI without `extra`.
        let edit = AutomationRow {
            id: "a1".into(),
            name: "Renamed".into(),
            prompt: "new prompt".into(),
            harness: "claude".into(),
            model: "opus".into(),
            cwd: "/repo".into(),
            schedule_kind: "weekdays".into(),
            time: "10:00".into(),
            day_of_week: 1,
            enabled: true,
            next_run_at: 100,
            created_at: 999,
            updated_at: 50,
            ..Default::default()
        };
        db.save_automation(&edit).unwrap();

        let raw: String = db
            .conn
            .query_row(
                "SELECT definition_json FROM automations WHERE id='a1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let saved: Value = serde_json::from_str(&raw).unwrap();
        let mut expected = original;
        expected["name"] = json!("Renamed");
        expected["prompt"] = json!("new prompt");
        expected["time"] = json!("10:00");
        expected["updatedAt"] = json!(50);
        assert_eq!(saved, expected);

        let listed = db.list_automations().unwrap();
        assert_eq!(listed[0].workspace_mode.as_deref(), Some("existing"));
        assert_eq!(listed[0].extra["modelSettings"], json!({"effort": "high"}));
    }

    #[test]
    fn new_automation_definition_contains_monocode_required_fields() {
        let db = monocode_db();
        let auto = AutomationRow {
            id: "new".into(),
            name: "N".into(),
            schedule_kind: "daily".into(),
            time: "09:00".into(),
            enabled: true,
            ..Default::default()
        };
        db.save_automation(&auto).unwrap();
        let raw: String = db
            .conn
            .query_row(
                "SELECT definition_json FROM automations WHERE id='new'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let saved: Value = serde_json::from_str(&raw).unwrap();
        for key in [
            "id",
            "name",
            "prompt",
            "harness",
            "model",
            "cwd",
            "workspaceMode",
            "reuseSession",
            "runtimeMode",
            "scheduleKind",
            "minute",
            "time",
            "dayOfWeek",
            "missedRunGraceMinutes",
            "enabled",
            "nextRunAt",
            "createdAt",
            "updatedAt",
        ] {
            assert!(
                saved.get(key).is_some(),
                "missing required MonoCode field {key}"
            );
        }
        assert_eq!(saved["workspaceMode"], json!("worktree"));
        assert!(saved.get("lastRunAt").is_none());
    }

    /// A stored daily automation at 09:00 UTC, due at `next`.
    fn daily_automation(db: &AppDb, enabled: bool, next: i64) -> AutomationRow {
        let mut auto = AutomationRow {
            id: "daily".into(),
            name: "Morning standup".into(),
            enabled,
            next_run_at: next,
            ..Default::default()
        };
        let trigger =
            crate::schedule::new_time_trigger("t".into(), crate::schedule::ScheduleKind::Daily);
        crate::schedule::apply_triggers(&mut auto, vec![trigger]);
        db.save_automation(&auto).unwrap();
        auto
    }

    fn stored_automation(db: &AppDb, id: &str) -> (AutomationRow, i64) {
        let column: i64 = db
            .conn
            .query_row(
                "SELECT next_run_at FROM automations WHERE id = ?1",
                [id],
                |r| r.get(0),
            )
            .unwrap();
        (db.automation(id).unwrap().unwrap(), column)
    }

    fn utc_ms(text: &str) -> i64 {
        text.parse::<jiff::Timestamp>().unwrap().as_millisecond()
    }

    #[test]
    fn enabling_moves_a_missed_run_to_the_next_occurrence() {
        let db = monocode_db();
        let tz = jiff::tz::TimeZone::UTC;
        // Paused since before Monday's run; turned back on on Wednesday.
        daily_automation(&db, false, utc_ms("2026-10-26T09:00:00Z"));
        let now = utc_ms("2026-10-28T12:00:00Z");
        db.toggle_automation("daily", true, now, &tz).unwrap();
        let (auto, column) = stored_automation(&db, "daily");
        let thursday = utc_ms("2026-10-29T09:00:00Z");
        assert!(auto.enabled);
        assert_eq!((auto.next_run_at, column), (thursday, thursday));
        // Pausing leaves the schedule as it is.
        db.toggle_automation("daily", false, now + 1, &tz).unwrap();
        let (auto, column) = stored_automation(&db, "daily");
        assert!(!auto.enabled);
        assert_eq!(column, thursday);
    }

    #[test]
    fn a_skipped_run_moves_on_and_can_be_undone() {
        let db = monocode_db();
        let tz = jiff::tz::TimeZone::UTC;
        let thursday = utc_ms("2026-10-29T09:00:00Z");
        let friday = utc_ms("2026-10-30T09:00:00Z");
        daily_automation(&db, true, thursday);
        let now = utc_ms("2026-10-28T12:00:00Z");
        db.skip_next_automation_run("daily", now, &tz).unwrap();
        let (auto, column) = stored_automation(&db, "daily");
        assert_eq!((auto.skipped_run_at, column), (Some(thursday), friday));
        assert_eq!(auto.next_run_at, friday);
        // Paused and resumed before Thursday: the skip still holds.
        db.toggle_automation("daily", false, now, &tz).unwrap();
        db.toggle_automation("daily", true, now, &tz).unwrap();
        let (auto, column) = stored_automation(&db, "daily");
        assert_eq!((auto.skipped_run_at, column), (Some(thursday), friday));
        db.unskip_automation_run("daily", now).unwrap();
        let (auto, column) = stored_automation(&db, "daily");
        assert_eq!((auto.skipped_run_at, column), (None, thursday));
        // A paused automation, or a run already due, cannot be skipped.
        assert!(
            db.skip_next_automation_run("daily", thursday + 1, &tz)
                .is_err()
        );
        db.toggle_automation("daily", false, now, &tz).unwrap();
        assert!(db.skip_next_automation_run("daily", now, &tz).is_err());
    }

    #[test]
    fn a_save_without_a_skip_clears_the_stored_one() {
        let db = monocode_db();
        let thursday = utc_ms("2026-10-29T09:00:00Z");
        let mut auto = daily_automation(&db, true, thursday);
        auto.skipped_run_at = Some(thursday);
        db.save_automation(&auto).unwrap();
        assert_eq!(
            db.automation("daily").unwrap().unwrap().skipped_run_at,
            Some(thursday)
        );
        auto.skipped_run_at = None;
        db.save_automation(&auto).unwrap();
        assert_eq!(
            db.automation("daily").unwrap().unwrap().skipped_run_at,
            None
        );
    }

    #[test]
    fn save_automation_refuses_to_overwrite_unparseable_definition() {
        let db = monocode_db();
        db.conn
            .execute(
                "INSERT INTO automations VALUES ('a1', 'not json', 1, 0, 0)",
                [],
            )
            .unwrap();
        let auto = AutomationRow {
            id: "a1".into(),
            ..Default::default()
        };
        assert!(db.save_automation(&auto).is_err());
        assert!(db.list_automations().unwrap().is_empty());
    }

    #[test]
    fn toggle_automation_updates_definition_json() {
        let db = monocode_db();
        db.conn
            .execute(
                "INSERT INTO automations VALUES ('a1', ?1, 1, 100, 2)",
                [monocode_automation_json().to_string()],
            )
            .unwrap();
        db.toggle_automation("a1", false, 1, &jiff::tz::TimeZone::UTC)
            .unwrap();
        let auto = &db.list_automations().unwrap()[0];
        assert!(!auto.enabled);
        assert_eq!(auto.last_session_id.as_deref(), Some("s9"));
    }

    #[test]
    fn list_automation_runs_skips_bad_rows() {
        let db = monocode_db();
        db.conn
            .execute(
                "INSERT INTO automations VALUES ('a1', ?1, 1, 100, 2)",
                [monocode_automation_json().to_string()],
            )
            .unwrap();
        let run = AutomationRunRow {
            id: "r1".into(),
            automation_id: "a1".into(),
            trigger: RunTrigger::Manual,
            scheduled_for: 1,
            created_at: 1,
            started_at: None,
            completed_at: None,
            status: RunStatus::Pending,
            session_id: None,
            error: None,
            dismissed_at: None,
            event_summary: None,
        };
        db.create_automation_run(&run).unwrap();
        db.conn
            .execute(
                "INSERT INTO automation_runs VALUES ('r2', 'a1', 2, '{bad')",
                [],
            )
            .unwrap();
        // A status this version does not know is not guessed at.
        db.conn
            .execute(
                "INSERT INTO automation_runs VALUES ('r3', 'a1', 3, ?1)",
                [r#"{"id":"r3","automationId":"a1","trigger":"manual","scheduledFor":1,"createdAt":3,"status":"paused"}"#],
            )
            .unwrap();
        let runs = db.list_automation_runs("a1").unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].id, "r1");
    }

    #[test]
    fn recent_runs_take_each_automations_latest_and_the_week() {
        let db = monocode_db();
        let run = |id: &str, auto: &str, created: i64| AutomationRunRow {
            id: id.into(),
            automation_id: auto.into(),
            trigger: RunTrigger::Scheduled,
            scheduled_for: created,
            created_at: created,
            started_at: None,
            completed_at: None,
            status: RunStatus::Succeeded,
            session_id: None,
            error: None,
            dismissed_at: None,
            event_summary: None,
        };
        for id in ["a", "b"] {
            db.conn
                .execute(
                    "INSERT INTO automations VALUES (?1, ?2, 1, 100, 2)",
                    [id.to_string(), monocode_automation_json().to_string()],
                )
                .unwrap();
        }
        for (id, auto, created) in [
            ("a1", "a", 1),
            ("a2", "a", 2),
            ("a3", "a", 3),
            ("b1", "b", 4),
            ("a4", "a", 100),
            ("a5", "a", 101),
        ] {
            db.create_automation_run(&run(id, auto, created)).unwrap();
        }
        // The last two of each, and everything since 100.
        let ids: Vec<String> = db
            .list_recent_automation_runs(2, 100)
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(ids, ["a5", "a4", "b1"]);
        let ids: Vec<String> = db
            .list_recent_automation_runs(1, 3)
            .unwrap()
            .into_iter()
            .map(|r| r.id)
            .collect();
        assert_eq!(ids, ["a5", "a4", "b1", "a3"]);
    }

    #[test]
    fn dismissing_a_run_keeps_its_other_fields() {
        let db = monocode_db();
        db.conn
            .execute(
                "INSERT INTO automations VALUES ('a1', ?1, 1, 100, 2)",
                [monocode_automation_json().to_string()],
            )
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO automation_runs VALUES ('r1', 'a1', 1, ?1)",
                [r#"{"id":"r1","automationId":"a1","trigger":"scheduled","scheduledFor":1,"createdAt":1,"status":"failed","futureField":7}"#],
            )
            .unwrap();
        db.dismiss_automation_run("r1", 42).unwrap();
        let raw: String = db
            .conn
            .query_row(
                "SELECT run_json FROM automation_runs WHERE id = 'r1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let stored: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(stored["dismissedAt"], 42);
        assert_eq!(stored["futureField"], 7);
        let run = &db.list_automation_runs("a1").unwrap()[0];
        assert_eq!(run.dismissed_at, Some(42));
    }

    // ---- 3. Sessions: NOT NULL columns and no clobbering ----

    #[test]
    fn upsert_new_session_fills_monocode_defaults() {
        let db = monocode_db();
        db.upsert_session(&session("s1")).unwrap();
        let (runtime_mode, has_user, settings): (String, i64, String) = db
            .conn
            .query_row(
                "SELECT runtime_mode, has_user_message, model_settings FROM sessions WHERE id='s1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(runtime_mode, DEFAULT_SESSION_RUNTIME_MODE);
        assert_eq!(has_user, 1);
        assert_eq!(settings, "{}");
    }

    #[test]
    fn model_settings_round_trip_and_survive_none() {
        let db = monocode_db();
        insert_monocode_session(&db, "s1", "[]");
        let mut loaded = db.get_session("s1").unwrap().unwrap();
        assert_eq!(loaded.model_settings.as_ref().unwrap()["effort"], "high");
        loaded.model_settings = None;
        db.upsert_session(&loaded).unwrap();
        let kept = db.get_session("s1").unwrap().unwrap();
        assert_eq!(kept.model_settings.as_ref().unwrap()["effort"], "high");

        let mut changed = kept;
        changed
            .model_settings
            .as_mut()
            .unwrap()
            .insert("effort".into(), "low".into());
        db.upsert_session(&changed).unwrap();
        let saved = db.get_session("s1").unwrap().unwrap();
        assert_eq!(saved.model_settings.unwrap()["effort"], "low");
    }

    #[test]
    fn upsert_existing_session_keeps_unmodelled_columns() {
        let db = monocode_db();
        insert_monocode_session(&db, "s1", "[]");
        let mut loaded = db.get_session("s1").unwrap().unwrap();
        assert_eq!(loaded.provider_session_id.as_deref(), Some("prov-1"));
        assert_eq!(loaded.runtime_mode.as_deref(), Some("auto"));
        loaded.runtime_mode = None;
        loaded.title = "Renamed".into();
        db.upsert_session(&loaded).unwrap();

        let row: (
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
        ) = db
            .conn
            .query_row(
                "SELECT title, runtime_mode, model_settings, provider_session_id, worktree_cwd,
                        linked_work_item_json, provider_account_id, automation_id
                 FROM sessions WHERE id='s1'",
                [],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(
            row,
            (
                "Renamed".into(),
                "auto".into(),
                "{\"effort\":\"high\"}".into(),
                "prov-1".into(),
                "/wt".into(),
                "{\"k\":1}".into(),
                "acct".into(),
                "auto-1".into()
            )
        );
    }

    #[test]
    fn upsert_writes_provider_session_id() {
        let db = monocode_db();
        let mut row = session("s1");
        row.provider_session_id = Some("claude-abc".into());
        db.upsert_session(&row).unwrap();
        let loaded = db.get_session("s1").unwrap().unwrap();
        assert_eq!(loaded.provider_session_id.as_deref(), Some("claude-abc"));
    }

    // ---- 4. Parse failures must not wipe history ----

    #[test]
    fn corrupt_blocks_are_flagged_and_never_written_back() {
        let db = monocode_db();
        insert_monocode_session(&db, "s1", "{corrupt");
        let loaded = db.get_session("s1").unwrap().unwrap();
        assert!(loaded.blocks_parse_failed);
        assert!(loaded.blocks.is_empty());
        assert!(db.upsert_session(&loaded).is_err());
        let stored: String = db
            .conn
            .query_row("SELECT blocks_json FROM sessions WHERE id='s1'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(stored, "{corrupt");
    }

    // ---- 5. inbox_ask filtering ----

    #[test]
    fn session_queries_skip_inbox_ask_rows() {
        let db = monocode_db();
        insert_monocode_session(&db, "normal", "[]");
        insert_monocode_session(&db, "ask", "[]");
        db.conn
            .execute("UPDATE sessions SET inbox_ask = '{}' WHERE id = 'ask'", [])
            .unwrap();
        let ids: Vec<String> = db
            .list_recent_sessions(10)
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(ids, vec!["normal".to_string()]);
        assert!(db.get_session("ask").unwrap().is_none());
    }

    #[test]
    fn many_long_transcripts_parse_side_by_side_in_order() {
        let db = monocode_db();
        // Past `PARALLEL_PARSE_BYTES`, so the threads parse them.
        let text = "x".repeat(40 * 1024);
        for n in 0..12 {
            let blocks = serde_json::json!([
                {"id": format!("b{n}"), "role": "assistant", "text": format!("{n} {text}")}
            ]);
            insert_monocode_session(&db, &format!("s{n}"), &blocks.to_string());
            db.conn
                .execute(
                    "UPDATE sessions SET updated_at = ?2 WHERE id = ?1",
                    params![format!("s{n}"), n],
                )
                .unwrap();
        }
        insert_monocode_session(&db, "broken", "[{");
        db.conn
            .execute(
                "UPDATE sessions SET updated_at = 100 WHERE id = 'broken'",
                [],
            )
            .unwrap();
        let sessions = db.list_recent_sessions(50).unwrap();
        let ids: Vec<&str> = sessions.iter().map(|s| s.id.as_str()).collect();
        let mut expected: Vec<String> = (0..12).rev().map(|n| format!("s{n}")).collect();
        expected.insert(0, "broken".into());
        assert_eq!(ids, expected);
        for session in &sessions {
            if session.id == "broken" {
                assert!(session.blocks_parse_failed && session.blocks.is_empty());
                continue;
            }
            let n = &session.id[1..];
            assert!(!session.blocks_parse_failed);
            assert_eq!(session.blocks.len(), 1);
            assert_eq!(session.blocks[0].id, format!("b{n}"));
            let text = session.blocks[0].text.as_deref().unwrap_or_default();
            assert!(text.starts_with(&format!("{n} x")));
        }
    }

    #[test]
    fn worktree_cwd_round_trips_and_sets_work_dir() {
        let db = monocode_db();
        let mut row = session("wt");
        row.cwd = "/projects/app".to_string();
        row.worktree_cwd = Some("/projects/app-worktrees/feature".to_string());
        db.upsert_session(&row).unwrap();

        let loaded = db.get_session("wt").unwrap().unwrap();
        assert_eq!(loaded.cwd, "/projects/app");
        assert_eq!(loaded.work_dir(), "/projects/app-worktrees/feature");

        row.worktree_cwd = Some(String::new());
        assert_eq!(row.work_dir(), "/projects/app", "empty worktree falls back");
    }

    #[test]
    fn list_sessions_for_cwd_filters_by_project_and_subdirectories() {
        let db = monocode_db();
        let mut s1 = session("s1");
        s1.cwd = "/projects/app".to_string();
        let mut s2 = session("s2");
        s2.cwd = "/projects/app/backend".to_string();
        let mut s3 = session("s3");
        s3.cwd = "/projects/other".to_string();
        let mut s4 = session("s4");
        s4.cwd = "/projects/apps".to_string();
        let mut s5 = session("s5");
        s5.cwd = "/projects/app-2".to_string();

        db.upsert_session(&s1).unwrap();
        db.upsert_session(&s2).unwrap();
        db.upsert_session(&s3).unwrap();
        db.upsert_session(&s4).unwrap();
        db.upsert_session(&s5).unwrap();

        let app_sessions = db.list_sessions_for_cwd("/projects/app", 10, &[]).unwrap();
        let ids: Vec<String> = app_sessions.into_iter().map(|s| s.id).collect();
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&"s1".to_string()));
        assert!(ids.contains(&"s2".to_string()));
        assert!(!ids.contains(&"s3".to_string()));
        assert!(!ids.contains(&"s5".to_string()));

        let root_sessions = db.list_sessions_for_cwd("/", 10, &[]).unwrap();
        assert_eq!(root_sessions.len(), 5);

        let batched = db
            .get_sessions_by_ids(&["s1".into(), "s3".into(), "missing".into()])
            .unwrap();
        let batch_ids: Vec<String> = batched.into_iter().map(|s| s.id).collect();
        assert_eq!(batch_ids.len(), 2);
        assert!(batch_ids.contains(&"s1".to_string()));
        assert!(batch_ids.contains(&"s3".to_string()));

        let other_sessions = db
            .list_sessions_for_cwd("/projects/other", 10, &[])
            .unwrap();
        assert_eq!(other_sessions.len(), 1);
        assert_eq!(other_sessions[0].id, "s3");
    }

    #[test]
    fn list_sessions_for_cwd_skips_excluded_within_the_limit() {
        let db = monocode_db();
        for (id, updated_at) in [("s1", 3), ("s2", 2), ("s3", 1)] {
            let mut row = session(id);
            row.cwd = "/projects/app".to_string();
            row.updated_at = updated_at;
            db.upsert_session(&row).unwrap();
        }

        let rows = db
            .list_sessions_for_cwd("/projects/app", 2, &["s1".to_string()])
            .unwrap();

        // The limit picks s1 and s2; s1 is already loaded, so only s2 comes back.
        let ids: Vec<String> = rows.into_iter().map(|s| s.id).collect();
        assert_eq!(ids, ["s2"]);
    }

    #[test]
    fn reader_connection_sees_the_writer_rows() {
        let dir = std::env::temp_dir().join(format!("bencode-reader-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("monocode.db");
        let db = AppDb::open_at(&path).unwrap();
        let mut row = session("s1");
        row.cwd = "/projects/app".to_string();
        db.upsert_session(&row).unwrap();

        let reader = AppDb::open_reader(&db.file_path().unwrap()).unwrap();

        assert_eq!(
            reader
                .list_sessions_for_cwd("/projects/app", 5, &[])
                .unwrap()
                .len(),
            1
        );
        assert!(AppDb::open_in_memory().unwrap().file_path().is_none());
        drop((reader, db));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // ---- 6. Fallback ----

    #[test]
    fn in_memory_db_has_full_schema_and_is_usable() {
        let db = AppDb::open_in_memory().unwrap();
        db.upsert_session(&session("s1")).unwrap();
        assert_eq!(db.list_recent_sessions(5).unwrap().len(), 1);
    }

    #[test]
    fn legacy_bencode_schema_is_migrated() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE sessions (id TEXT PRIMARY KEY, cwd TEXT NOT NULL, harness TEXT NOT NULL,
                model TEXT NOT NULL, model_settings TEXT NOT NULL DEFAULT '{}',
                runtime_mode TEXT NOT NULL DEFAULT 'auto', title TEXT NOT NULL,
                provider_session_id TEXT, blocks_json TEXT NOT NULL DEFAULT '[]',
                created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL, branch TEXT,
                context_used INTEGER, context_window INTEGER,
                archived INTEGER NOT NULL DEFAULT 0, pinned INTEGER NOT NULL DEFAULT 0);",
        )
        .unwrap();
        let db = AppDb::from_connection(conn).unwrap();
        db.upsert_session(&session("s1")).unwrap();
        assert_eq!(db.list_recent_sessions(5).unwrap().len(), 1);
    }

    #[test]
    fn finish_automation_run_patches_status_and_keeps_unknown_fields() {
        let db = AppDb::open_in_memory().unwrap();
        db.save_automation(&AutomationRow {
            id: "a1".into(),
            name: "A".into(),
            ..Default::default()
        })
        .unwrap();
        db.conn
            .execute(
                "INSERT INTO automation_runs (id, automation_id, created_at, run_json) VALUES ('r1', 'a1', 1, ?1)",
                params![r#"{"id":"r1","automationId":"a1","trigger":"manual","scheduledFor":1,"createdAt":1,"status":"running","futureField":7}"#],
            )
            .unwrap();
        db.finish_automation_run("r1", RunStatus::Failed, Some("boom"))
            .unwrap();
        let json: String = db
            .conn
            .query_row(
                "SELECT run_json FROM automation_runs WHERE id = 'r1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        let run: Value = serde_json::from_str(&json).unwrap();
        assert_eq!(run["status"], "failed");
        assert_eq!(run["error"], "boom");
        assert_eq!(run["futureField"], 7);
        let auto = &db.list_automations().unwrap()[0];
        assert_eq!(auto.last_run_status.as_deref(), Some("failed"));
        assert_eq!(auto.extra["lastRunError"], "boom");
        assert!(auto.last_run_at.is_some());
        assert!(run["completedAt"].as_i64().is_some());
    }

    #[test]
    fn disk_connections_configure_busy_timeout() {
        let dir = std::env::temp_dir().join(format!("bencode-db-busy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.db");

        let rw = AppDb::open_at(&path).unwrap();
        let rw_timeout: i64 = rw
            .conn
            .query_row("PRAGMA busy_timeout;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rw_timeout, BUSY_TIMEOUT.as_millis() as i64);

        let ro = AppDb::open_reader(&path).unwrap();
        let ro_timeout: i64 = ro
            .conn
            .query_row("PRAGMA busy_timeout;", [], |r| r.get(0))
            .unwrap();
        assert_eq!(ro_timeout, BUSY_TIMEOUT.as_millis() as i64);

        drop(ro);
        drop(rw);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
