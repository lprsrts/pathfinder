use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::Mutex;

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};

use crate::domain::Session;
use crate::project;
use crate::secrets::Secret;
use crate::understanding::{Concept, Event, EventKind, Misconception, NewEvent};
use crate::validate::Violation;

fn normalize_label(label: &str) -> String {
    label
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// How long after a failed copy of the store (see `migrate_projects`) the
/// next open tries again.
const BACKUP_RETRY_SECS: i64 = 3600;

/// How long a copy being written can sit untouched before it is taken to
/// be left over from a process that was stopped. SQLite writes it as it
/// goes, so a live one is never this old.
const STALE_TEMP_SECS: u64 = 600;

/// Deletes a copy cut short by a process that was stopped mid-way. It is
/// moved to a name of this process's own first, so a temp another process
/// has just made in its place is never the one deleted.
fn remove_stale_temp(backup: &Path) {
    let tmp = crate::paths::pre_projects_temp(backup);
    let stale = fs::metadata(&tmp)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age.as_secs() >= STALE_TEMP_SECS);
    if stale {
        let mut name = tmp.as_os_str().to_os_string();
        name.push(format!(
            ".{}.{}",
            std::process::id(),
            crate::understanding::now()
        ));
        let doomed = std::path::PathBuf::from(name);
        if fs::rename(&tmp, &doomed).is_ok() {
            let _ = fs::remove_file(&doomed);
        }
    }
}

/// Whether the file at `path` is still the one `mine` has open. Another
/// process may have removed it (and made a new one) while it was written.
fn still_mine(mine: &fs::File, path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        match (mine.metadata(), fs::metadata(path)) {
            (Ok(a), Ok(b)) => a.dev() == b.dev() && a.ino() == b.ino(),
            _ => false,
        }
    }
    // Windows frees a deleted file's name while handles to it are still
    // open, so a file at the path may be a new one: compare file ids.
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        fn id(file: &fs::File) -> Option<(u32, u32, u32)> {
            // SAFETY: the handle stays open for the call, and `info` is a
            // zeroed struct the call only writes into.
            let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
            if unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) } == 0 {
                return None;
            }
            Some((
                info.dwVolumeSerialNumber,
                info.nFileIndexHigh,
                info.nFileIndexLow,
            ))
        }
        let theirs = fs::File::open(path).ok();
        match (id(mine), theirs.as_ref().and_then(id)) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = mine;
        path.is_file()
    }
}

/// A copy needs about the store's size; twice that leaves room for the
/// store to go on growing meanwhile.
pub(crate) fn enough_space(store_bytes: u64, free_bytes: u64) -> bool {
    free_bytes >= store_bytes.saturating_mul(2)
}

#[cfg(unix)]
// The field types differ by platform (32-bit block counts on macOS).
#[allow(clippy::useless_conversion)]
fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: `path` is a valid C string and `stat` a zeroed struct that
    // statvfs only writes into.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(path.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    Some(u64::from(stat.f_bavail).saturating_mul(u64::from(stat.f_frsize)))
}

#[cfg(not(unix))]
fn free_bytes(_dir: &Path) -> Option<u64> {
    None
}

/// Copies that failed in this process when the failure couldn't be
/// written down, by copy path, with when.
static FAILED_COPIES: Mutex<Vec<(std::path::PathBuf, i64)>> = Mutex::new(Vec::new());

fn remember_failure(backup: &Path, now: i64) {
    let mut failed = FAILED_COPIES.lock().unwrap();
    failed.retain(|(p, _)| p != backup);
    failed.push((backup.to_path_buf(), now));
}

fn failed_lately(backup: &Path, now: i64) -> bool {
    FAILED_COPIES
        .lock()
        .unwrap()
        .iter()
        .any(|(p, t)| p == backup && now - t < BACKUP_RETRY_SECS)
}

pub struct Store {
    conn: Mutex<Connection>,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create database directory {}", parent.display()))?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("open sqlite database {}", path.display()))?;
        // Several servers often start at once (right after an update, say):
        // one waits for another's write instead of failing.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let store = Self {
            conn: Mutex::new(conn),
        };
        store.migrate()?;
        // Projects only add to what older versions wrote, and every read
        // works without them (by each folder's own string), so a store they
        // can't be set up in this time still opens.
        if let Err(err) = store.migrate_projects(Some(&crate::paths::pre_projects_backup(path))) {
            tracing::warn!("projects not set up: {err:#}");
            let conn = store.conn.lock().unwrap();
            if !Self::has_table(&conn, "project_keys")? {
                // A store that can't be written to (a read-only folder):
                // empty project tables for this connection only, so the
                // reads that join them still work.
                conn.execute_batch(&project::SCHEMA.replace("CREATE TABLE", "CREATE TEMP TABLE"))?;
            }
        }
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let store = Self {
            conn: Mutex::new(conn),
        };
        store.migrate()?;
        store.migrate_projects(None)?;
        Ok(store)
    }

    /// Sets up projects (see `project`). The first time, a store that holds
    /// anything is copied to `backup` before any project row is written, so
    /// the file as it was can be put back by hand. Until that copy exists
    /// no project row is written: reads then go by the exact string this
    /// version works out for a folder (`project::key_for`), so what an older
    /// version wrote under another string for the same folder isn't seen
    /// yet. A copy that failed is tried again an hour later, not on every
    /// open, since a full copy of a large store isn't free.
    fn migrate_projects(&self, backup: Option<&Path>) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        if let Some(backup) = backup {
            let migrated = project::migrated(&conn)?;
            if migrated {
                remove_stale_temp(backup);
            } else if Self::holds_anything(&conn)? && !Self::is_whole_copy(backup) {
                let now = crate::understanding::now();
                let failed_at = if Self::has_table(&conn, "settings")? {
                    project::setting(&conn, project::BACKUP_FAILED_AT)?
                        .and_then(|v| v.parse::<i64>().ok())
                } else {
                    None
                };
                let due = failed_at.is_none_or(|t| now - t >= BACKUP_RETRY_SECS)
                    && !failed_lately(backup, now);
                // Copied before any project row is written, so the copy is
                // the store exactly as the older version left it.
                let copied = if due {
                    Self::write_backup(&conn, backup)
                } else {
                    Ok(false)
                };
                match copied {
                    Ok(true) => {}
                    // Not due yet, or another process is making the copy.
                    Ok(false) => {
                        conn.execute_batch(project::SCHEMA)?;
                        return Ok(());
                    }
                    Err(err) => {
                        let recorded = conn
                            .execute_batch(project::SCHEMA)
                            .map_err(anyhow::Error::from)
                            .and_then(|()| {
                                project::set_setting(
                                    &conn,
                                    project::BACKUP_FAILED_AT,
                                    &now.to_string(),
                                )
                            });
                        if recorded.is_err() {
                            // A full disk or a read-only store can't keep
                            // the time either: this process remembers it,
                            // so a server doesn't copy again on each open.
                            remember_failure(backup, now);
                        }
                        recorded?;
                        return Err(err.context("copy the store before setting up projects"));
                    }
                }
            }
        }
        project::sync(&mut conn)
    }

    fn holds_anything(conn: &Connection) -> Result<bool> {
        let mut tables = vec!["sessions", "events", "ledger"];
        // Made on first use, so an older store may not have them.
        for t in ["secrets", "plugin_sessions"] {
            if Self::has_table(conn, t)? {
                tables.push(t);
            }
        }
        let sql = tables
            .iter()
            .map(|t| format!("EXISTS (SELECT 1 FROM {t})"))
            .collect::<Vec<_>>()
            .join(" OR ");
        Ok(conn.query_row(&format!("SELECT {sql}"), [], |r| r.get(0))?)
    }

    fn has_table(conn: &Connection, name: &str) -> Result<bool> {
        Ok(conn
            .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1")?
            .exists(params![name])?)
    }

    /// Whether `backup` is a whole copy of a store from before projects. A
    /// file at that name may be anything (a copy someone cut short, one
    /// put back from elsewhere), so it is checked, not trusted. Only
    /// happens while projects aren't set up, so the check's full read of
    /// the copy is paid about once. The project tables may be there, empty:
    /// an open whose copy failed or was left to another process makes them.
    fn is_whole_copy(backup: &Path) -> bool {
        if !backup.is_file() {
            return false;
        }
        let check = || -> Result<bool> {
            let copy =
                Connection::open_with_flags(backup, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let ok: String = copy.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
            if ok != "ok" || !Self::has_table(&copy, "sessions")? {
                return Ok(false);
            }
            Ok(!Self::has_table(&copy, "projects")?
                || !copy.prepare("SELECT 1 FROM projects LIMIT 1")?.exists([])?)
        };
        check().unwrap_or(false)
    }

    /// Writes the copy under a name of its own and renames it into place,
    /// so only a whole copy ever has the final name. That name is fixed and
    /// made with `create_new`, so it is private from the start and only one
    /// process copies at a time; `false` when another one is copying now.
    pub(crate) fn write_backup(conn: &Connection, backup: &Path) -> Result<bool> {
        remove_stale_temp(backup);
        let size: i64 = conn.query_row(
            "SELECT page_count * page_size FROM pragma_page_count(), pragma_page_size()",
            [],
            |r| r.get(0),
        )?;
        let dir = backup.parent().unwrap_or(Path::new("."));
        if let Some(free) = free_bytes(dir)
            && !enough_space(size.max(0).unsigned_abs(), free)
        {
            anyhow::bail!(
                "not enough free space next to the store for a copy ({free} bytes free, the store is {size})"
            );
        }
        let tmp = crate::paths::pre_projects_temp(backup);
        let mut open = fs::OpenOptions::new();
        // Read too, so Windows can tell which file the handle is (`still_mine`).
        open.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open.mode(0o600);
        }
        let mine = match open.open(&tmp) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => return Ok(false),
            Err(err) => {
                return Err(err).with_context(|| format!("make {}", tmp.display()));
            }
        };
        let result = Self::write_copy(conn, &tmp)
            .and_then(|()| Self::put_copy_in_place(&mine, &tmp, backup));
        if result.is_err() && still_mine(&mine, &tmp) {
            let _ = fs::remove_file(&tmp);
        }
        result.map(|()| true)
    }

    /// Renames the finished temp `tmp` to `backup`, but only if it is still
    /// the file this process made and a whole copy: one removed mid-way
    /// (and maybe made again, empty or by another process) never becomes
    /// the copy.
    fn put_copy_in_place(mine: &fs::File, tmp: &Path, backup: &Path) -> Result<()> {
        if !still_mine(mine, tmp) {
            anyhow::bail!("{} was removed while the copy was written", tmp.display());
        }
        if !Self::is_whole_copy(tmp) {
            anyhow::bail!("{} is not a whole copy of the store", tmp.display());
        }
        fs::rename(tmp, backup).with_context(|| format!("move the copy to {}", backup.display()))
    }

    /// Fills the empty, private file `to` with a copy of the store.
    fn write_copy(conn: &Connection, to: &Path) -> Result<()> {
        // VACUUM INTO fills an empty file, so the copy holding answer keys is
        // never readable by others, even cut short.
        conn.execute("VACUUM INTO ?1", params![to.to_string_lossy().as_ref()])
            .with_context(|| format!("copy the store to {}", to.display()))?;
        Self::strip_outboxes(to)
    }

    fn strip_outboxes(to: &Path) -> Result<()> {
        // The copy is for putting the store back by hand. What was waiting
        // to be sent is left out, so `pathfinder data delete` can't leave it
        // behind in here. Deleted pages are zeroed in place, and the journal
        // kept in memory, rather than writing the whole copy a second time.
        // Opened without CREATE: if the temp is gone, this fails rather than
        // making an empty database at its name.
        let copy = Connection::open_with_flags(
            to,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        copy.query_row("PRAGMA journal_mode = MEMORY", [], |_| Ok(()))?;
        copy.query_row("PRAGMA secure_delete = ON", [], |_| Ok(()))?;
        for t in ["telemetry_outbox", "history_outbox"] {
            if Self::has_table(&copy, t)? {
                copy.execute(&format!("DELETE FROM {t}"), [])?;
            }
        }
        Ok(())
    }

    /// The key of the project a scope string belongs to, or the string itself
    /// when it isn't listed yet.
    fn scope_of(conn: &Connection, workspace: &str) -> Result<String> {
        Ok(conn
            .query_row(
                "SELECT p.key FROM project_keys k JOIN projects p ON p.id = k.project_id \
                 WHERE k.key = ?1",
                params![workspace],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_else(|| workspace.to_string()))
    }

    /// Whether any session was moved to another project by hand.
    fn any_moved(conn: &Connection) -> Result<bool> {
        Ok(conn
            .prepare("SELECT 1 FROM session_projects WHERE moved_at IS NOT NULL LIMIT 1")?
            .exists([])?)
    }

    /// The project a call works in (see [`project::resolve`]).
    pub fn resolve_project(&self, hint: &project::Hint<'_>) -> Result<Option<project::Project>> {
        let conn = self.conn.lock().unwrap();
        project::resolve(&conn, hint)
    }

    /// The ids of the sessions in the project `cwd` belongs to, or of those
    /// started in exactly `cwd` when no project has it yet.
    pub fn project_session_ids(&self, cwd: &Path) -> Result<HashSet<String>> {
        let conn = self.conn.lock().unwrap();
        let hint = project::Hint {
            path: Some(cwd),
            ..Default::default()
        };
        if let Some(p) = project::resolve(&conn, &hint)? {
            return project::session_ids(&conn, &p.id);
        }
        let mut stmt = conn.prepare("SELECT id FROM sessions WHERE cwd = ?1")?;
        let rows = stmt.query_map(params![cwd.to_string_lossy()], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Runs `f` with exclusive access to the underlying SQLite connection.
    pub fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let conn = self.conn.lock().unwrap();
        f(&conn)
    }

    fn migrate(&self) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            CREATE TABLE IF NOT EXISTS sessions (
                id TEXT PRIMARY KEY,
                cwd TEXT NOT NULL,
                goal TEXT,
                state_json TEXT NOT NULL,
                updated_at TEXT NOT NULL DEFAULT (datetime('now'))
            );
            CREATE TABLE IF NOT EXISTS outcomes (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                item_id TEXT NOT NULL,
                title TEXT NOT NULL,
                outcome TEXT NOT NULL,
                notes TEXT,
                recorded_at TEXT NOT NULL DEFAULT (datetime('now'))
            );
            CREATE INDEX IF NOT EXISTS idx_outcomes_session ON outcomes(session_id);
            CREATE TABLE IF NOT EXISTS critic_events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                session_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                tier TEXT NOT NULL,
                accepted INTEGER NOT NULL,
                escalated INTEGER NOT NULL,
                violations_json TEXT NOT NULL,
                recorded_at TEXT NOT NULL DEFAULT (datetime('now'))
            );
            CREATE INDEX IF NOT EXISTS idx_critic_session ON critic_events(session_id);
            -- The removed Zed agent server's replay log.
            DROP TABLE IF EXISTS transcript;
            -- The understanding model (theory A4). `events` is strictly append-only.
            CREATE TABLE IF NOT EXISTS events (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                workspace TEXT NOT NULL,
                session_id TEXT NOT NULL,
                concept TEXT NOT NULL,
                kind TEXT NOT NULL,
                ref TEXT,
                detail_json TEXT NOT NULL DEFAULT 'null',
                at INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_events_concept ON events(workspace, concept, id);
            CREATE INDEX IF NOT EXISTS idx_events_concept_global ON events(concept, id);
            CREATE TRIGGER IF NOT EXISTS events_append_only_update BEFORE UPDATE ON events
                BEGIN SELECT RAISE(ABORT, 'events are append-only'); END;
            CREATE TRIGGER IF NOT EXISTS events_append_only_delete BEFORE DELETE ON events
                BEGIN SELECT RAISE(ABORT, 'events are append-only'); END;
            -- What is kept from you until your verdict (theory A6).
            CREATE TABLE IF NOT EXISTS secrets (
                id TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                kind TEXT NOT NULL,
                payload_json TEXT NOT NULL,
                probe TEXT NOT NULL,
                opened_at_turn INTEGER NOT NULL,
                status TEXT NOT NULL DEFAULT 'active',
                created_at TEXT NOT NULL DEFAULT (datetime('now'))
            );
            CREATE INDEX IF NOT EXISTS idx_secrets_session ON secrets(session_id, status);
            -- Provenance (theory A7): hash-chained per workspace, append-only.
            CREATE TABLE IF NOT EXISTS ledger (
                seq INTEGER PRIMARY KEY AUTOINCREMENT,
                workspace TEXT NOT NULL,
                id TEXT NOT NULL UNIQUE,
                entry_json TEXT NOT NULL,
                hash TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_ledger_workspace ON ledger(workspace, seq);
            CREATE TRIGGER IF NOT EXISTS ledger_append_only_update BEFORE UPDATE ON ledger
                BEGIN SELECT RAISE(ABORT, 'the ledger is append-only'); END;
            CREATE TRIGGER IF NOT EXISTS ledger_append_only_delete BEFORE DELETE ON ledger
                BEGIN SELECT RAISE(ABORT, 'the ledger is append-only'); END;
            CREATE TABLE IF NOT EXISTS misconceptions (
                id TEXT PRIMARY KEY,
                workspace TEXT NOT NULL,
                concept TEXT NOT NULL,
                statement TEXT NOT NULL,
                source TEXT NOT NULL
            );
            -- Which part a judged check or review was about, by the id its
            -- verdict events carry as `ref`. Kept out of `events` so a shared
            -- session history (telemetry/history.rs) holds what it always did.
            CREATE TABLE IF NOT EXISTS verdict_parts (
                ref TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                part_id TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS plugin_sessions (
                workspace_root TEXT PRIMARY KEY,
                session_id TEXT NOT NULL,
                active INTEGER NOT NULL DEFAULT 1,
                edit_grant_kind TEXT,
                edit_grant_part_id TEXT,
                edit_grant_base_tree TEXT,
                edit_grant_granted_at INTEGER,
                updated_at INTEGER NOT NULL
            );
            "#,
        )?;
        // Outcomes gained a `status` column next to the §8 record in `outcome`.
        let has_status: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('outcomes') WHERE name = 'status'")?
            .exists([])?;
        if !has_status {
            conn.execute("ALTER TABLE outcomes ADD COLUMN status TEXT", [])?;
        }

        // User-global concepts and prerequisites (migrated from per-workspace
        // tables without ever touching append-only `events`).
        let legacy_concepts: bool = conn
            .prepare("SELECT 1 FROM pragma_table_info('concepts') WHERE name = 'workspace'")?
            .exists([])?;
        if legacy_concepts {
            Self::migrate_concepts_to_global(&mut conn)?;
        } else {
            conn.execute_batch(
                r#"
                CREATE TABLE IF NOT EXISTS concepts (
                    id TEXT PRIMARY KEY,
                    label TEXT NOT NULL,
                    aliases_json TEXT NOT NULL DEFAULT '[]',
                    domain TEXT NOT NULL DEFAULT '',
                    created_by TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS prerequisites (
                    concept TEXT NOT NULL,
                    needs TEXT NOT NULL,
                    source TEXT NOT NULL,
                    PRIMARY KEY (concept, needs)
                );
                CREATE TABLE IF NOT EXISTS workspace_concepts (
                    workspace TEXT NOT NULL,
                    concept_id TEXT NOT NULL,
                    PRIMARY KEY (workspace, concept_id)
                );
                CREATE INDEX IF NOT EXISTS idx_workspace_concepts_concept
                    ON workspace_concepts(concept_id);
                -- Maps `(workspace, legacy_id)` to its disambiguated canonical
                -- global `concept_id` when migration renamed a colliding id.
                -- `events` is strictly append-only and never mutated; event
                -- queries join against this table to resolve legacy rows.
                CREATE TABLE IF NOT EXISTS concept_id_map (
                    workspace TEXT NOT NULL,
                    legacy_id TEXT NOT NULL,
                    concept_id TEXT NOT NULL,
                    max_event_id INTEGER NOT NULL DEFAULT 0,
                    PRIMARY KEY (workspace, legacy_id)
                );
                CREATE INDEX IF NOT EXISTS idx_concept_id_map_concept
                    ON concept_id_map(concept_id);
                "#,
            )?;
            let has_domain: bool = conn
                .prepare("SELECT 1 FROM pragma_table_info('concepts') WHERE name = 'domain'")?
                .exists([])?;
            if !has_domain {
                conn.execute(
                    "ALTER TABLE concepts ADD COLUMN domain TEXT NOT NULL DEFAULT ''",
                    [],
                )?;
            }
            let has_max_event_id: bool = conn
                .prepare(
                    "SELECT 1 FROM pragma_table_info('concept_id_map') WHERE name = 'max_event_id'",
                )?
                .exists([])?;
            if !has_max_event_id {
                conn.execute(
                    "ALTER TABLE concept_id_map ADD COLUMN max_event_id INTEGER NOT NULL DEFAULT 0",
                    [],
                )?;
            }
        }
        Ok(())
    }

    /// Migrates legacy per-workspace `concepts` and `prerequisites` tables to
    /// user-global tables in a single transaction, leaving `events` untouched:
    /// - Exact `(id, normalized_label)` matches across workspaces merge into
    ///   one global concept (preserving and deduplicating aliases).
    /// - Same `id` with a different normalized label is disambiguated with a
    ///   numeric suffix (`-2`, `-3`, ...), avoiding collisions with any
    ///   existing id, and recorded in `concept_id_map(workspace, legacy_id,
    ///   concept_id)` so append-only `events` rows continue to resolve cleanly.
    fn migrate_concepts_to_global(conn: &mut Connection) -> Result<()> {
        let tx = conn.transaction()?;

        let legacy_rows: Vec<(String, String, String, String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT workspace, id, label, aliases_json, created_by \
                 FROM concepts ORDER BY workspace, id",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };

        let legacy_prereqs_has_ws: bool = tx
            .prepare("SELECT 1 FROM pragma_table_info('prerequisites') WHERE name = 'workspace'")?
            .exists([])?;
        let legacy_prereqs: Vec<(Option<String>, String, String, String)> = if legacy_prereqs_has_ws
        {
            let mut stmt = tx.prepare(
                "SELECT workspace, concept, needs, source \
                 FROM prerequisites ORDER BY workspace, concept, needs",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok((Some(row.get(0)?), row.get(1)?, row.get(2)?, row.get(3)?))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            let mut stmt = tx.prepare(
                "SELECT concept, needs, source FROM prerequisites ORDER BY concept, needs",
            )?;
            let rows =
                stmt.query_map([], |row| Ok((None, row.get(0)?, row.get(1)?, row.get(2)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };

        // Reserve all existing legacy ids so suffixing never steals an id
        // already claimed by another workspace.
        let mut taken_ids: HashSet<String> = legacy_rows.iter().map(|r| r.1.clone()).collect();
        // (legacy_id, normalized_label) -> canonical_id
        let mut by_id_and_label: HashMap<(String, String), String> = HashMap::new();
        // canonical_id -> Concept
        let mut global_concepts: HashMap<String, Concept> = HashMap::new();
        // (workspace, legacy_id) -> canonical_id (only when renamed)
        let mut remaps: HashMap<(String, String), String> = HashMap::new();
        // (workspace, canonical_id)
        let mut ws_links: HashSet<(String, String)> = HashSet::new();

        for (workspace, legacy_id, label, aliases_json, created_by) in legacy_rows {
            let aliases: Vec<String> = serde_json::from_str(&aliases_json).unwrap_or_default();
            let norm = normalize_label(&label);
            let key = (legacy_id.clone(), norm);

            let canonical_id = if let Some(existing_id) = by_id_and_label.get(&key) {
                existing_id.clone()
            } else if !global_concepts.contains_key(&legacy_id) {
                by_id_and_label.insert(key, legacy_id.clone());
                legacy_id.clone()
            } else {
                let disambiguated = (2..)
                    .map(|n| format!("{legacy_id}-{n}"))
                    .find(|cand| !taken_ids.contains(cand))
                    .unwrap();
                taken_ids.insert(disambiguated.clone());
                by_id_and_label.insert(key, disambiguated.clone());
                disambiguated
            };

            match global_concepts.get_mut(&canonical_id) {
                Some(existing) => {
                    for a in aliases {
                        if !existing.aliases.iter().any(|x| x.eq_ignore_ascii_case(&a)) {
                            existing.aliases.push(a);
                        }
                    }
                }
                None => {
                    global_concepts.insert(
                        canonical_id.clone(),
                        Concept {
                            id: canonical_id.clone(),
                            label,
                            aliases,
                            domain: String::new(),
                            created_by,
                        },
                    );
                }
            }

            if canonical_id != legacy_id {
                remaps.insert((workspace.clone(), legacy_id), canonical_id.clone());
            }
            ws_links.insert((workspace, canonical_id));
        }

        tx.execute_batch(
            r#"
            DROP TABLE concepts;
            DROP TABLE IF EXISTS prerequisites;
            CREATE TABLE concepts (
                id TEXT PRIMARY KEY,
                label TEXT NOT NULL,
                aliases_json TEXT NOT NULL DEFAULT '[]',
                domain TEXT NOT NULL DEFAULT '',
                created_by TEXT NOT NULL
            );
            CREATE TABLE prerequisites (
                concept TEXT NOT NULL,
                needs TEXT NOT NULL,
                source TEXT NOT NULL,
                PRIMARY KEY (concept, needs)
            );
            CREATE TABLE IF NOT EXISTS workspace_concepts (
                workspace TEXT NOT NULL,
                concept_id TEXT NOT NULL,
                PRIMARY KEY (workspace, concept_id)
            );
            CREATE INDEX IF NOT EXISTS idx_workspace_concepts_concept
                ON workspace_concepts(concept_id);
            CREATE TABLE IF NOT EXISTS concept_id_map (
                workspace TEXT NOT NULL,
                legacy_id TEXT NOT NULL,
                concept_id TEXT NOT NULL,
                max_event_id INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (workspace, legacy_id)
            );
            CREATE INDEX IF NOT EXISTS idx_concept_id_map_concept
                ON concept_id_map(concept_id);
            "#,
        )?;

        let max_event_id: i64 =
            tx.query_row("SELECT COALESCE(MAX(id), 0) FROM events", [], |r| r.get(0))?;

        let mut sorted_concepts: Vec<Concept> = global_concepts.into_values().collect();
        sorted_concepts.sort_by(|a, b| a.id.cmp(&b.id));
        for c in &sorted_concepts {
            tx.execute(
                "INSERT INTO concepts (id, label, aliases_json, domain, created_by) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    c.id,
                    c.label,
                    serde_json::to_string(&c.aliases)?,
                    c.domain,
                    c.created_by
                ],
            )?;
        }

        for (workspace, concept_id) in &ws_links {
            tx.execute(
                "INSERT OR IGNORE INTO workspace_concepts (workspace, concept_id) VALUES (?1, ?2)",
                params![workspace, concept_id],
            )?;
        }

        for ((workspace, legacy_id), concept_id) in &remaps {
            tx.execute(
                "INSERT INTO concept_id_map (workspace, legacy_id, concept_id, max_event_id) \
                 VALUES (?1, ?2, ?3, ?4)",
                params![workspace, legacy_id, concept_id, max_event_id],
            )?;
            tx.execute(
                "UPDATE misconceptions SET concept = ?3 WHERE workspace = ?1 AND concept = ?2",
                params![workspace, legacy_id, concept_id],
            )?;
        }

        for (ws, concept, needs, source) in legacy_prereqs {
            let resolved_concept = ws
                .as_ref()
                .and_then(|w| remaps.get(&(w.clone(), concept.clone())))
                .cloned()
                .unwrap_or(concept);
            let resolved_needs = ws
                .as_ref()
                .and_then(|w| remaps.get(&(w.clone(), needs.clone())))
                .cloned()
                .unwrap_or(needs);
            if resolved_concept == resolved_needs {
                continue;
            }
            tx.execute(
                "INSERT OR IGNORE INTO prerequisites (concept, needs, source) VALUES (?1, ?2, ?3)",
                params![resolved_concept, resolved_needs, source],
            )?;
        }

        tx.commit()?;
        Ok(())
    }

    pub fn save_session(&self, session: &Session) -> Result<()> {
        let json = serde_json::to_string(session)?;
        let mut conn = self.conn.lock().unwrap();
        // The folder is looked up before the write lock, and only for a
        // session not placed yet (once per session).
        let folder = if project::needs_placing(&conn, &session.id)? {
            Some(project::locate(&session.cwd))
        } else {
            None
        };
        // Immediate: placing the session may make its project, which
        // another process may be making too.
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute(
            r#"
            INSERT INTO sessions (id, cwd, goal, state_json, updated_at)
            VALUES (?1, ?2, ?3, ?4, datetime('now'))
            ON CONFLICT(id) DO UPDATE SET
                cwd = excluded.cwd,
                goal = excluded.goal,
                state_json = excluded.state_json,
                updated_at = datetime('now')
            "#,
            params![
                session.id,
                session.cwd.to_string_lossy().as_ref(),
                session.goal,
                json,
            ],
        )?;
        project::place_session(
            &tx,
            &session.id,
            &session.cwd.to_string_lossy(),
            folder.as_ref(),
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn load_session(&self, id: &str) -> Result<Option<Session>> {
        let conn = self.conn.lock().unwrap();
        let raw: Option<String> = conn
            .query_row(
                "SELECT state_json FROM sessions WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?;
        match raw {
            Some(json) => match serde_json::from_str(&json) {
                Ok(session) => Ok(Some(session)),
                // Sessions saved by an older state format can't be resumed;
                // treat them as new rather than failing the thread.
                Err(err) => {
                    tracing::warn!("discarding unreadable session `{id}`: {err}");
                    Ok(None)
                }
            },
            None => Ok(None),
        }
    }

    pub fn delete_session(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM sessions WHERE id = ?1", params![id])?;
        Ok(())
    }

    pub fn rename_session(&self, id: &str, title: &str) -> Result<bool> {
        let Some(mut session) = self.load_session(id)? else {
            return Ok(false);
        };
        let trimmed = title.trim();
        session.goal = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
        self.save_session(&session)?;
        Ok(true)
    }

    pub fn record_outcome(
        &self,
        session_id: &str,
        item_id: &str,
        title: &str,
        record: &str,
        status: &str,
        notes: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            INSERT INTO outcomes (session_id, item_id, title, outcome, status, notes)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            "#,
            params![session_id, item_id, title, record, status, notes],
        )?;
        Ok(())
    }

    pub fn record_critic_event(
        &self,
        session_id: &str,
        kind: &str,
        tier: &str,
        accepted: bool,
        escalated: bool,
        violations: &[Violation],
    ) -> Result<()> {
        let json = serde_json::to_string(violations)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            r#"
            INSERT INTO critic_events (session_id, kind, tier, accepted, escalated, violations_json)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6)
            "#,
            params![
                session_id,
                kind,
                tier,
                i32::from(accepted),
                i32::from(escalated),
                json,
            ],
        )?;
        Ok(())
    }

    // The understanding model (theory A4).

    /// All user-global concepts, ordered by id.
    pub fn all_concepts(&self) -> Result<Vec<Concept>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id, label, aliases_json, domain, created_by FROM concepts ORDER BY id",
        )?;
        let rows = stmt.query_map([], |row| {
            let aliases: String = row.get(2)?;
            Ok(Concept {
                id: row.get(0)?,
                label: row.get(1)?,
                aliases: serde_json::from_str(&aliases).unwrap_or_default(),
                domain: row.get(3)?,
                created_by: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Global concepts used in the project `workspace` belongs to (linked
    /// under any of its keys or referenced by its events, honoring
    /// `concept_id_map`).
    pub fn workspace_concepts(&self, workspace: &str) -> Result<Vec<Concept>> {
        let conn = self.conn.lock().unwrap();
        let scope = Self::scope_of(&conn, workspace)?;
        let sql = Self::workspace_concepts_sql(Self::any_moved(&conn)?);
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![scope], |row| {
            let aliases: String = row.get(2)?;
            Ok(Concept {
                id: row.get(0)?,
                label: row.get(1)?,
                aliases: serde_json::from_str(&aliases).unwrap_or_default(),
                domain: row.get(3)?,
                created_by: row.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// The query behind [`Self::workspace_concepts`]. As in `events`, the
    /// per-row project test is used only when some session was moved;
    /// otherwise an event is in the project exactly when its string is
    /// listed under it, which the (workspace, concept) index answers.
    pub(crate) fn workspace_concepts_sql(moved: bool) -> String {
        let in_scope = if moved {
            format!(
                "(e.workspace IN (SELECT key FROM keys) OR e.session_id IN ( \
                 SELECT session_id FROM session_projects WHERE moved_at IS NOT NULL)) \
                 AND {} = ?1",
                project::EVENT_SCOPE_SQL
            )
        } else {
            "e.workspace IN (SELECT key FROM keys)".to_string()
        };
        format!(
            "WITH keys(key) AS ( \
                 SELECT ?1 UNION SELECT k.key FROM project_keys k \
                 JOIN projects p ON p.id = k.project_id WHERE p.key = ?1 \
             ) \
             SELECT DISTINCT c.id, c.label, c.aliases_json, c.domain, c.created_by \
             FROM concepts c \
             WHERE EXISTS ( \
                 SELECT 1 FROM workspace_concepts wc \
                 WHERE wc.workspace IN (SELECT key FROM keys) AND wc.concept_id = c.id \
             ) OR EXISTS ( \
                 SELECT 1 FROM events e \
                 WHERE {in_scope} \
                   AND ( \
                       (e.concept = c.id AND NOT EXISTS ( \
                           SELECT 1 FROM concept_id_map m \
                           WHERE m.workspace = e.workspace \
                             AND m.legacy_id = e.concept \
                             AND e.id <= m.max_event_id \
                             AND m.concept_id != c.id \
                       )) \
                       OR EXISTS ( \
                           SELECT 1 FROM concept_id_map m \
                           WHERE m.workspace = e.workspace \
                             AND m.legacy_id = e.concept \
                             AND e.id <= m.max_event_id \
                             AND m.concept_id = c.id \
                       ) \
                   ) \
             ) \
             ORDER BY c.id"
        )
    }

    /// Alias for [`Self::workspace_concepts`].
    pub fn concepts(&self, workspace: &str) -> Result<Vec<Concept>> {
        self.workspace_concepts(workspace)
    }

    /// Inserts the global concept, or merges new aliases (case-insensitively)
    /// and fills in `domain` if currently empty.
    pub fn upsert_concept(&self, concept: &Concept) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        Self::upsert_concept_conn(&conn, concept)
    }

    /// Records that `workspace` references the global `concept_id`.
    pub fn link_workspace_concept(&self, workspace: &str, concept_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO workspace_concepts (workspace, concept_id) VALUES (?1, ?2)",
            params![workspace, concept_id],
        )?;
        Ok(())
    }

    /// Upserts `concept` globally and links it to `workspace` in one call.
    pub fn upsert_workspace_concept(&self, workspace: &str, concept: &Concept) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        Self::upsert_concept_conn(&conn, concept)?;
        conn.execute(
            "INSERT OR IGNORE INTO workspace_concepts (workspace, concept_id) VALUES (?1, ?2)",
            params![workspace, concept.id],
        )?;
        Ok(())
    }

    fn upsert_concept_conn(conn: &Connection, concept: &Concept) -> Result<()> {
        let existing: Option<(String, String)> = conn
            .query_row(
                "SELECT aliases_json, domain FROM concepts WHERE id = ?1",
                params![concept.id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match existing {
            None => {
                conn.execute(
                    "INSERT INTO concepts (id, label, aliases_json, domain, created_by) \
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        concept.id,
                        concept.label,
                        serde_json::to_string(&concept.aliases)?,
                        concept.domain,
                        concept.created_by
                    ],
                )?;
            }
            Some((raw_aliases, existing_domain)) => {
                let mut aliases: Vec<String> =
                    serde_json::from_str(&raw_aliases).unwrap_or_default();
                let before = aliases.len();
                for a in &concept.aliases {
                    if !aliases.iter().any(|x| x.eq_ignore_ascii_case(a)) {
                        aliases.push(a.clone());
                    }
                }
                let new_domain = if existing_domain.is_empty() && !concept.domain.is_empty() {
                    Some(concept.domain.as_str())
                } else {
                    None
                };
                if aliases.len() != before || new_domain.is_some() {
                    let domain = new_domain.unwrap_or(existing_domain.as_str());
                    conn.execute(
                        "UPDATE concepts SET aliases_json = ?2, domain = ?3 WHERE id = ?1",
                        params![concept.id, serde_json::to_string(&aliases)?, domain],
                    )?;
                }
            }
        }
        Ok(())
    }

    pub fn add_prerequisite(&self, concept: &str, needs: &str, source: &str) -> Result<()> {
        if concept == needs {
            return Ok(());
        }
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO prerequisites (concept, needs, source) VALUES (?1, ?2, ?3)",
            params![concept, needs, source],
        )?;
        Ok(())
    }

    /// Global prerequisite graph: concept → the concepts it needs first.
    pub fn prerequisites(&self) -> Result<HashMap<String, Vec<String>>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt =
            conn.prepare("SELECT concept, needs FROM prerequisites ORDER BY concept, needs")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut out: HashMap<String, Vec<String>> = HashMap::new();
        for row in rows {
            let (c, n) = row?;
            out.entry(c).or_default().push(n);
        }
        Ok(out)
    }

    /// Appends events in one transaction, stamped with `at`; returns their ids.
    pub fn append_events(
        &self,
        workspace: &str,
        session_id: &str,
        events: &[NewEvent],
        at: i64,
    ) -> Result<Vec<i64>> {
        // Worked out before the lock: it walks the file system.
        let folder = project::locate(Path::new(workspace));
        let mut conn = self.conn.lock().unwrap();
        // Immediate, so the write lock is taken up front: a deferred
        // transaction that read first could fail with SQLITE_BUSY when it
        // came to write, and the judged result would be lost.
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let migrated = project::migrated(&tx)?;
        let before: i64 =
            tx.query_row("SELECT IFNULL(MAX(id), 0) FROM events", [], |r| r.get(0))?;
        if migrated {
            let project = project::project_for(&tx, workspace, &folder)?;
            tx.execute(
                "UPDATE projects SET last_active = ?2 WHERE id = ?1",
                params![project.id, at],
            )?;
        }
        let mut ids = Vec::new();
        for e in events {
            tx.execute(
                "INSERT INTO events (workspace, session_id, concept, kind, ref, detail_json, at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    workspace,
                    session_id,
                    e.concept,
                    e.kind.as_str(),
                    e.reference,
                    serde_json::to_string(&e.detail)?,
                    at
                ],
            )?;
            ids.push(tx.last_insert_rowid());
            tx.execute(
                "INSERT OR IGNORE INTO workspace_concepts (workspace, concept_id) VALUES (?1, ?2)",
                params![workspace, e.concept],
            )?;
        }
        if migrated && let Some(&last) = ids.last() {
            project::advance_events_mark(&tx, before, last)?;
        }
        tx.commit()?;
        Ok(ids)
    }

    /// Every event for `concepts` in every project, oldest first, each with
    /// its project's key as `workspace`.
    /// Legacy concept ids disambiguated during migration are resolved to their
    /// canonical `concept` id transparently without mutating `events`.
    pub fn events_for_concepts(&self, concepts: &[String]) -> Result<Vec<Event>> {
        let conn = self.conn.lock().unwrap();
        Self::events_for_concepts_conn(&conn, concepts)
    }

    fn events_for_concepts_conn(conn: &Connection, concepts: &[String]) -> Result<Vec<Event>> {
        let mut stmt = conn.prepare(&format!(
            "SELECT e.id, {}, e.kind, e.ref, e.detail_json, e.at \
             FROM events e \
             WHERE ( \
                 e.concept = ?1 \
                 AND NOT EXISTS ( \
                     SELECT 1 FROM concept_id_map m \
                     WHERE m.workspace = e.workspace \
                       AND m.legacy_id = e.concept \
                       AND e.id <= m.max_event_id \
                       AND m.concept_id != ?1 \
                 ) \
             ) OR EXISTS ( \
                 SELECT 1 FROM concept_id_map m \
                 WHERE m.workspace = e.workspace \
                   AND m.legacy_id = e.concept \
                   AND e.id <= m.max_event_id \
                   AND m.concept_id = ?1 \
             ) \
             ORDER BY e.id",
            project::EVENT_SCOPE_SQL
        ))?;
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for c in concepts {
            if !seen.insert(c.as_str()) {
                continue;
            }
            let rows = stmt.query_map(params![c], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })?;
            for row in rows {
                let (id, workspace, kind, reference, detail, at) = row?;
                let Some(kind) = EventKind::parse(&kind) else {
                    continue;
                };
                out.push(Event {
                    id,
                    workspace,
                    concept: c.clone(),
                    kind,
                    reference,
                    detail: serde_json::from_str(&detail).unwrap_or_default(),
                    at,
                });
            }
        }
        out.sort_by_key(|e| e.id);
        Ok(out)
    }

    /// Every event for `concepts` in the project `workspace` belongs to,
    /// oldest first. Honors `concept_id_map` for legacy disambiguated ids.
    pub fn events(&self, workspace: &str, concepts: &[String]) -> Result<Vec<Event>> {
        let conn = self.conn.lock().unwrap();
        let scope = Self::scope_of(&conn, workspace)?;
        if Self::any_moved(&conn)? {
            // A moved session's events belong where it went, whatever their
            // key, so only the per-row project test is right here.
            let mut out = Self::events_for_concepts_conn(&conn, concepts)?;
            out.retain(|e| e.workspace == scope);
            return Ok(out);
        }
        // Otherwise an event is in the project exactly when its key is
        // listed under it, which the (workspace, concept) index answers.
        let mut stmt = conn.prepare(
            "WITH keys(key) AS ( \
                 SELECT ?1 UNION SELECT k.key FROM project_keys k \
                 JOIN projects p ON p.id = k.project_id WHERE p.key = ?1 \
             ) \
             SELECT e.id, e.kind, e.ref, e.detail_json, e.at \
             FROM events e \
             WHERE e.workspace IN (SELECT key FROM keys) \
               AND ( \
                   (e.concept = ?2 AND NOT EXISTS ( \
                       SELECT 1 FROM concept_id_map m \
                       WHERE m.workspace = e.workspace \
                         AND m.legacy_id = e.concept \
                         AND e.id <= m.max_event_id \
                         AND m.concept_id != ?2 \
                   )) \
                   OR EXISTS ( \
                       SELECT 1 FROM concept_id_map m \
                       WHERE m.workspace = e.workspace \
                         AND m.legacy_id = e.concept \
                         AND e.id <= m.max_event_id \
                         AND m.concept_id = ?2 \
                   ) \
               ) \
             ORDER BY e.id",
        )?;
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for c in concepts {
            if !seen.insert(c.as_str()) {
                continue;
            }
            let rows = stmt.query_map(params![scope, c], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            })?;
            for row in rows {
                let (id, kind, reference, detail, at) = row?;
                let Some(kind) = EventKind::parse(&kind) else {
                    continue;
                };
                out.push(Event {
                    id,
                    workspace: scope.clone(),
                    concept: c.clone(),
                    kind,
                    reference,
                    detail: serde_json::from_str(&detail).unwrap_or_default(),
                    at,
                });
            }
        }
        out.sort_by_key(|e| e.id);
        Ok(out)
    }

    /// Notes which part the check or review behind `reference` was about.
    pub fn add_verdict_part(&self, reference: &str, session_id: &str, part_id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO verdict_parts (ref, session_id, part_id) VALUES (?1, ?2, ?3)",
            params![reference, session_id, part_id],
        )?;
        Ok(())
    }

    /// The part of each check and review judged in `session_id`, by `ref`.
    /// Verdicts from before this was kept have none.
    pub fn verdict_parts(&self, session_id: &str) -> Result<HashMap<String, String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt =
            conn.prepare("SELECT ref, part_id FROM verdict_parts WHERE session_id = ?1")?;
        let rows = stmt.query_map(params![session_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Ids of the verdict events (pass, fail and both review outcomes)
    /// given in `session_id`.
    pub fn verdict_event_ids(&self, session_id: &str) -> Result<HashSet<i64>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id FROM events WHERE session_id = ?1 \
             AND kind IN ('pass', 'fail', 'review_ok', 'review_missed')",
        )?;
        let rows = stmt.query_map(params![session_id], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    // The ledger (theory A7).

    /// Chains `entry` onto the workspace's ledger and appends it.
    pub fn append_ledger(
        &self,
        workspace: &str,
        mut entry: crate::ledger::Entry,
    ) -> Result<crate::ledger::Entry> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let prev: Option<String> = tx
            .query_row(
                "SELECT hash FROM ledger WHERE workspace = ?1 ORDER BY seq DESC LIMIT 1",
                params![workspace],
                |row| row.get(0),
            )
            .optional()?;
        entry.prev_hash = prev.unwrap_or_else(|| crate::ledger::GENESIS.to_string());
        entry.hash = entry.compute_hash();
        tx.execute(
            "INSERT INTO ledger (workspace, id, entry_json, hash) VALUES (?1, ?2, ?3, ?4)",
            params![
                workspace,
                entry.id,
                serde_json::to_string(&entry)?,
                entry.hash
            ],
        )?;
        tx.commit()?;
        Ok(entry)
    }

    pub fn ledger(&self, workspace: &str) -> Result<Vec<crate::ledger::Entry>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt =
            conn.prepare("SELECT entry_json FROM ledger WHERE workspace = ?1 ORDER BY seq")?;
        let rows = stmt.query_map(params![workspace], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    /// Every saved session (for the evals' evidence report).
    pub fn all_sessions(&self) -> Result<Vec<Session>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT state_json FROM sessions ORDER BY updated_at")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            if let Ok(s) = serde_json::from_str(&row?) {
                out.push(s);
            }
        }
        Ok(out)
    }

    /// Every session with the seconds since it was last saved, the oldest
    /// first.
    pub fn all_sessions_aged(&self) -> Result<Vec<(Session, u64)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT state_json, CAST(strftime('%s','now') - strftime('%s', updated_at) AS INTEGER)
             FROM sessions ORDER BY updated_at",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<i64>>(1)?))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (json, age) = row?;
            if let Ok(s) = serde_json::from_str(&json) {
                out.push((s, age.unwrap_or(0).max(0) as u64));
            }
        }
        Ok(out)
    }

    /// (concept, kind) → count of a session's events.
    pub fn event_counts(&self, session_id: &str) -> Result<HashMap<(String, String), usize>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            // A claim withdrawn by `/undo` no longer counts (§15).
            "SELECT concept, kind, COUNT(*) FROM events WHERE session_id = ?1 AND NOT (kind = 'claim' AND EXISTS (SELECT 1 FROM events r WHERE r.kind = 'retracted' AND r.workspace = events.workspace AND r.ref = CAST(events.id AS TEXT))) GROUP BY concept, kind",
        )?;
        let rows = stmt.query_map(params![session_id], |row| {
            Ok((
                (row.get::<_, String>(0)?, row.get::<_, String>(1)?),
                row.get::<_, i64>(2)? as usize,
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<HashMap<_, _>>>()?)
    }

    pub fn ledger_workspaces(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT DISTINCT workspace FROM ledger ORDER BY workspace")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    // Secrets (theory A6).

    pub fn add_secret(&self, session_id: &str, secret: &Secret) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO secrets (id, session_id, kind, payload_json, probe, opened_at_turn) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                secret.id,
                session_id,
                secret.kind,
                serde_json::to_string(&secret.payload)?,
                secret.probe,
                secret.opened_at_turn as i64
            ],
        )?;
        Ok(())
    }

    fn secrets_where(&self, clause: &str, arg: &str) -> Result<Vec<Secret>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT id, kind, payload_json, probe, opened_at_turn, status FROM secrets WHERE {clause} ORDER BY created_at, id"
        ))?;
        let rows = stmt.query_map(params![arg], |row| {
            let payload: String = row.get(2)?;
            Ok(Secret {
                id: row.get(0)?,
                kind: row.get(1)?,
                payload: serde_json::from_str(&payload).unwrap_or_default(),
                probe: row.get(3)?,
                opened_at_turn: row.get::<_, i64>(4)? as usize,
                active: row.get::<_, String>(5)? == "active",
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn secret(&self, id: &str) -> Result<Option<Secret>> {
        Ok(self.secrets_where("id = ?1", id)?.into_iter().next())
    }

    pub fn active_secrets(&self, session_id: &str) -> Result<Vec<Secret>> {
        self.secrets_where("session_id = ?1 AND status = 'active'", session_id)
    }

    /// The sessions where a check the server wrote waits for a verdict.
    pub fn server_check_sessions(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare_cached(
            "SELECT DISTINCT session_id FROM secrets WHERE status = 'active' AND json_extract(payload_json, '$.by') = 'server_model'",
        )?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Retires an active secret; false if it was already retired (another
    /// process judged it first), so a verdict is recorded once.
    pub fn claim_secret(&self, id: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let changed = conn.execute(
            "UPDATE secrets SET status = 'retired' WHERE id = ?1 AND status = 'active'",
            params![id],
        )?;
        Ok(changed == 1)
    }

    pub fn retire_secret(&self, id: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE secrets SET status = 'retired' WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    pub fn add_misconception(&self, workspace: &str, m: &Misconception) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO misconceptions (id, workspace, concept, statement, source) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![m.id, workspace, m.concept, m.statement, m.source],
        )?;
        Ok(())
    }

    pub fn misconception(&self, id: &str) -> Result<Option<Misconception>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn
            .query_row(
                "SELECT id, concept, statement, source FROM misconceptions WHERE id = ?1",
                params![id],
                |row| {
                    Ok(Misconception {
                        id: row.get(0)?,
                        concept: row.get(1)?,
                        statement: row.get(2)?,
                        source: row.get(3)?,
                    })
                },
            )
            .optional()?)
    }
}

/// The project and copy tests, which commit to stores on disk, hold this
/// shared; the hook timing test holds it alone. On Windows runners each of
/// those commits waits for a full disk flush and slows other writes, so the
/// timing test would measure them rather than the hook.
#[cfg(test)]
pub(crate) static DISK: std::sync::RwLock<()> = std::sync::RwLock::new(());

#[cfg(test)]
pub(crate) fn writing_stores() -> std::sync::RwLockReadGuard<'static, ()> {
    DISK.read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn a_temp_removed_while_the_copy_is_written_never_becomes_the_copy() {
        let _disk = writing_stores();
        let dir = std::env::temp_dir().join(format!("pf-copy-gone-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let backup = dir.join("harness.sqlite-pre-projects");
        let tmp = crate::paths::pre_projects_temp(&backup);
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE sessions (id TEXT); INSERT INTO sessions VALUES ('a');")
            .unwrap();
        let make = || fs::File::create_new(&tmp).unwrap();

        // Removed mid-copy, then written again by this copy.
        let mine = make();
        fs::remove_file(&tmp).unwrap();
        let _ = Store::write_copy(&conn, &tmp);
        assert!(Store::put_copy_in_place(&mine, &tmp, &backup).is_err());
        assert!(!backup.exists());
        fs::remove_file(&tmp).ok();

        // Removed mid-copy, and an empty file made at its name.
        let mine = make();
        fs::remove_file(&tmp).unwrap();
        fs::write(&tmp, b"").unwrap();
        assert!(Store::put_copy_in_place(&mine, &tmp, &backup).is_err());
        assert!(!backup.exists());
        fs::remove_file(&tmp).unwrap();

        // Still ours but not a whole copy.
        let mine = make();
        assert!(Store::put_copy_in_place(&mine, &tmp, &backup).is_err());
        assert!(!backup.exists());
        fs::remove_file(&tmp).unwrap();

        // A whole copy goes in place, also with the project tables made
        // empty by an earlier open whose copy failed.
        conn.execute_batch("CREATE TABLE projects (id INTEGER PRIMARY KEY);")
            .unwrap();
        let mine = make();
        Store::write_copy(&conn, &tmp).unwrap();
        Store::put_copy_in_place(&mine, &tmp, &backup).unwrap();
        assert!(Store::is_whole_copy(&backup) && !tmp.exists());
        // A store that already has projects isn't one from before them.
        conn.execute_batch("INSERT INTO projects VALUES (1);")
            .unwrap();
        fs::remove_file(&backup).unwrap();
        let mine = make();
        Store::write_copy(&conn, &tmp).unwrap();
        assert!(Store::put_copy_in_place(&mine, &tmp, &backup).is_err());
        assert!(!backup.exists());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_copy_is_reopened_without_making_a_new_file() {
        let _disk = writing_stores();
        let dir = std::env::temp_dir().join(format!("pf-copy-reopen-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let gone = dir.join("gone.tmp");
        assert!(Store::strip_outboxes(&gone).is_err());
        assert!(!gone.exists());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn round_trips_session_outcomes_and_critic_events() {
        let store = Store::open_in_memory().unwrap();
        let mut s = Session::new("s-1".into(), PathBuf::from("/tmp"));
        s.goal = Some("Understand FFT".into());
        store.save_session(&s).unwrap();

        let loaded = store.load_session("s-1").unwrap().unwrap();
        assert_eq!(loaded.id, "s-1");
        assert_eq!(loaded.goal.as_deref(), Some("Understand FFT"));

        store
            .record_outcome(
                "s-1",
                "n1",
                "Complex roots",
                "understood",
                "understood",
                Some("solid"),
            )
            .unwrap();
        store
            .record_critic_event(
                "s-1",
                "onboarding",
                "system1",
                false,
                true,
                &[Violation::new("empty_field", "`reply` must not be empty")],
            )
            .unwrap();
    }
}

#[cfg(test)]
mod understanding_tests {
    use super::*;

    /// Events come back under their folder's key (`D:\w1` on Windows).
    fn key(w: &str) -> String {
        crate::project::key_for(std::path::Path::new(w))
    }

    #[test]
    fn events_are_append_only() {
        let store = Store::open_in_memory().unwrap();
        store
            .append_events("/w", "s", &[NewEvent::new("c", EventKind::Claim)], 5)
            .unwrap();
        let events = store.events("/w", &["c".into()]).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].kind, EventKind::Claim);
        let conn = store.conn.lock().unwrap();
        assert!(conn.execute("DELETE FROM events", []).is_err());
        assert!(conn.execute("UPDATE events SET kind = 'pass'", []).is_err());
    }

    #[test]
    fn event_counts_skip_retracted_claims() {
        let store = Store::open_in_memory().unwrap();
        let ids = store
            .append_events(
                "/w",
                "s",
                &[
                    NewEvent::new("c", EventKind::Claim),
                    NewEvent::new("d", EventKind::Claim),
                    NewEvent::new("c", EventKind::Pass),
                ],
                5,
            )
            .unwrap();
        // One claim withdrawn; a retraction aimed at the pass does nothing.
        store
            .append_events(
                "/w",
                "s",
                &[
                    NewEvent::new("c", EventKind::Retracted).reference(ids[0].to_string()),
                    NewEvent::new("c", EventKind::Retracted).reference(ids[2].to_string()),
                ],
                6,
            )
            .unwrap();
        let counts = store.event_counts("s").unwrap();
        assert_eq!(counts.get(&("c".into(), "claim".into())), None);
        assert_eq!(counts.get(&("d".into(), "claim".into())), Some(&1));
        assert_eq!(counts.get(&("c".into(), "pass".into())), Some(&1));
    }

    #[test]
    fn global_concepts_domain_workspace_links_and_cross_workspace_events() {
        let store = Store::open_in_memory().unwrap();
        store
            .upsert_workspace_concept(
                "/w1",
                &Concept {
                    id: "maxwell".into(),
                    label: "Maxwell's equations".into(),
                    aliases: vec!["Maxwell".into()],
                    domain: String::new(),
                    created_by: "map".into(),
                },
            )
            .unwrap();
        // Upserting globally merges new aliases (case-insensitive) and fills empty domain.
        store
            .upsert_concept(&Concept {
                id: "maxwell".into(),
                label: "Maxwell's equations".into(),
                aliases: vec!["maxwell".into(), "EM equations".into()],
                domain: "electromagnetism".into(),
                created_by: "extractor".into(),
            })
            .unwrap();
        // A later upsert with a different domain does not clobber the existing domain.
        store
            .upsert_concept(&Concept {
                id: "maxwell".into(),
                label: "Maxwell's equations".into(),
                aliases: vec![],
                domain: "other".into(),
                created_by: "extractor".into(),
            })
            .unwrap();

        let all = store.all_concepts().unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].domain, "electromagnetism");
        assert_eq!(all[0].aliases, vec!["Maxwell", "EM equations"]);

        assert_eq!(store.workspace_concepts("/w1").unwrap().len(), 1);
        assert!(store.workspace_concepts("/w2").unwrap().is_empty());

        store
            .append_events(
                "/w1",
                "s1",
                &[NewEvent::new("maxwell", EventKind::Pass)],
                10,
            )
            .unwrap();
        store
            .append_events(
                "/w2",
                "s2",
                &[NewEvent::new("maxwell", EventKind::Revisit)],
                20,
            )
            .unwrap();

        // Appending events in /w2 links the concept to /w2.
        assert_eq!(store.workspace_concepts("/w2").unwrap().len(), 1);

        let global_events = store.events_for_concepts(&["maxwell".into()]).unwrap();
        assert_eq!(global_events.len(), 2);
        assert_eq!(global_events[0].workspace, key("/w1"));
        assert_eq!(global_events[0].kind, EventKind::Pass);
        assert_eq!(global_events[1].workspace, key("/w2"));
        assert_eq!(global_events[1].kind, EventKind::Revisit);

        let w2_events = store.events("/w2", &["maxwell".into()]).unwrap();
        assert_eq!(w2_events.len(), 1);
        assert_eq!(w2_events[0].workspace, key("/w2"));
        assert_eq!(w2_events[0].kind, EventKind::Revisit);
    }

    #[test]
    fn global_prerequisites_dedup_and_ignore_self_loops() {
        let store = Store::open_in_memory().unwrap();
        store.add_prerequisite("b", "a", "map").unwrap();
        store.add_prerequisite("b", "a", "extractor").unwrap();
        store.add_prerequisite("b", "b", "map").unwrap();
        let prereqs = store.prerequisites().unwrap();
        assert_eq!(prereqs.get("b"), Some(&vec!["a".to_string()]));
    }

    #[test]
    fn migrates_legacy_workspace_concepts_and_resolves_collisions_without_mutating_events() {
        let dir = std::env::temp_dir().join(format!(
            "pathfinder-migrate-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("state.db");

        // Build a legacy database with per-workspace concepts & prerequisites
        // and append-only triggers already installed on `events`.
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(
                r#"
                CREATE TABLE concepts (
                    workspace TEXT NOT NULL,
                    id TEXT NOT NULL,
                    label TEXT NOT NULL,
                    aliases_json TEXT NOT NULL DEFAULT '[]',
                    created_by TEXT NOT NULL,
                    PRIMARY KEY (workspace, id)
                );
                CREATE TABLE prerequisites (
                    workspace TEXT NOT NULL,
                    concept TEXT NOT NULL,
                    needs TEXT NOT NULL,
                    source TEXT NOT NULL,
                    PRIMARY KEY (workspace, concept, needs)
                );
                CREATE TABLE events (
                    id INTEGER PRIMARY KEY AUTOINCREMENT,
                    workspace TEXT NOT NULL,
                    session_id TEXT NOT NULL,
                    concept TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    ref TEXT,
                    detail_json TEXT NOT NULL DEFAULT 'null',
                    at INTEGER NOT NULL
                );
                CREATE TRIGGER events_append_only_update BEFORE UPDATE ON events
                    BEGIN SELECT RAISE(ABORT, 'events are append-only'); END;
                CREATE TRIGGER events_append_only_delete BEFORE DELETE ON events
                    BEGIN SELECT RAISE(ABORT, 'events are append-only'); END;
                CREATE TABLE misconceptions (
                    id TEXT PRIMARY KEY,
                    workspace TEXT NOT NULL,
                    concept TEXT NOT NULL,
                    statement TEXT NOT NULL,
                    source TEXT NOT NULL
                );
                "#,
            )
            .unwrap();

            // Exact (id, normalized label) match across /w1 and /w2 -> merges.
            conn.execute(
                "INSERT INTO concepts VALUES ('/w1', 'phasors', 'Phasors', '[\"phasor\"]', 'map')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO concepts VALUES ('/w2', 'phasors', '  phasors  ', '[\"Phasor\", \"complex amplitude\"]', 'map')",
                [],
            )
            .unwrap();

            // Same id, different label across /w1 and /w2; /w3 already owns `kernel-2`;
            // /w4 matches /w2's normalized label and should merge with /w2's disambiguated id (`kernel-3`).
            conn.execute(
                "INSERT INTO concepts VALUES ('/w1', 'kernel', 'Linux Kernel', '[]', 'map')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO concepts VALUES ('/w2', 'kernel', 'Kernel of a Linear Map', '[\"nullspace\"]', 'map')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO concepts VALUES ('/w3', 'kernel-2', 'Existing Kernel Two', '[]', 'map')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO concepts VALUES ('/w4', 'kernel', '  kernel of a linear map ', '[\"null space\"]', 'map')",
                [],
            )
            .unwrap();

            conn.execute(
                "INSERT INTO prerequisites VALUES ('/w2', 'kernel', 'phasors', 'map')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO misconceptions VALUES ('m-lin', '/w2', 'kernel', 'confuses kernel with image', 'judge')",
                [],
            )
            .unwrap();

            // Append-only events under legacy concept ids.
            conn.execute(
                "INSERT INTO events (workspace, session_id, concept, kind, detail_json, at) \
                 VALUES ('/w1', 's1', 'kernel', 'pass', '{\"flawed\":false}', 100)",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO events (workspace, session_id, concept, kind, detail_json, at) \
                 VALUES ('/w2', 's2', 'kernel', 'pass', '{\"flawed\":true}', 200)",
                [],
            )
            .unwrap();
        }

        // Open with Store -> triggers migration without touching `events`.
        let store = Store::open(&db_path).unwrap();

        let all = store.all_concepts().unwrap();
        let ids: Vec<&str> = all.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec!["kernel", "kernel-2", "kernel-3", "phasors"]);

        let phasors = all.iter().find(|c| c.id == "phasors").unwrap();
        assert_eq!(phasors.aliases, vec!["phasor", "complex amplitude"]);
        assert_eq!(phasors.domain, "");

        let lin_kernel = all.iter().find(|c| c.id == "kernel-3").unwrap();
        assert_eq!(lin_kernel.label, "Kernel of a Linear Map");
        assert_eq!(lin_kernel.aliases, vec!["nullspace", "null space"]);

        // Raw `events` table still has the original unmutated concept column,
        // and append-only triggers are intact.
        {
            let conn = store.conn.lock().unwrap();
            let raw: Vec<(String, String)> = conn
                .prepare("SELECT workspace, concept FROM events ORDER BY id")
                .unwrap()
                .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            assert_eq!(
                raw,
                vec![
                    ("/w1".into(), "kernel".into()),
                    ("/w2".into(), "kernel".into()),
                ]
            );
            assert!(conn.execute("DELETE FROM events", []).is_err());
            assert!(conn.execute("UPDATE events SET concept = 'x'", []).is_err());
        }

        // Global event queries cleanly separate `/w1`'s `kernel` from `/w2`'s `kernel-3`.
        let os_events = store.events_for_concepts(&["kernel".into()]).unwrap();
        assert_eq!(os_events.len(), 1);
        assert_eq!(os_events[0].workspace, key("/w1"));
        assert_eq!(os_events[0].concept, "kernel");

        let lin_events = store.events_for_concepts(&["kernel-3".into()]).unwrap();
        assert_eq!(lin_events.len(), 1);
        assert_eq!(lin_events[0].workspace, key("/w2"));
        assert_eq!(lin_events[0].concept, "kernel-3");

        // Appending a new event under canonical `kernel-3` in `/w2` joins cleanly
        // with the legacy event in both global and workspace-filtered queries.
        store
            .append_events(
                "/w2",
                "s2",
                &[NewEvent::new("kernel-3", EventKind::ReviewOk)],
                300,
            )
            .unwrap();
        let lin_w2 = store.events("/w2", &["kernel-3".into()]).unwrap();
        assert_eq!(lin_w2.len(), 2);
        assert_eq!(lin_w2[0].kind, EventKind::Pass);
        assert_eq!(lin_w2[1].kind, EventKind::ReviewOk);

        // Appending a post-migration event in `/w2` for canonical `kernel`
        // (Linux Kernel) must stay on `kernel` and NOT be remapped to `kernel-3`.
        store
            .append_events(
                "/w2",
                "s3",
                &[NewEvent::new("kernel", EventKind::Claim)],
                400,
            )
            .unwrap();
        let os_after = store.events_for_concepts(&["kernel".into()]).unwrap();
        assert_eq!(os_after.len(), 2);
        assert_eq!(os_after[0].workspace, key("/w1"));
        assert_eq!(os_after[0].kind, EventKind::Pass);
        assert_eq!(os_after[1].workspace, key("/w2"));
        assert_eq!(os_after[1].concept, "kernel");
        assert_eq!(os_after[1].kind, EventKind::Claim);
        let os_w2 = store.events("/w2", &["kernel".into()]).unwrap();
        assert_eq!(os_w2.len(), 1);
        assert_eq!(os_w2[0].kind, EventKind::Claim);
        // `kernel-3` still has only its 2 events (legacy remapped Pass + post-migration ReviewOk).
        let lin_after = store.events_for_concepts(&["kernel-3".into()]).unwrap();
        assert_eq!(lin_after.len(), 2);
        assert!(lin_after.iter().all(|e| e.concept == "kernel-3"));

        // Prerequisites and misconceptions were remapped to `kernel-3`.
        let prereqs = store.prerequisites().unwrap();
        assert_eq!(prereqs.get("kernel-3"), Some(&vec!["phasors".to_string()]));
        assert_eq!(
            store.misconception("m-lin").unwrap().unwrap().concept,
            "kernel-3"
        );

        // Re-opening the migrated DB is idempotent.
        drop(store);
        let reopened = Store::open(&db_path).unwrap();
        assert_eq!(reopened.all_concepts().unwrap().len(), 4);

        let _ = fs::remove_dir_all(&dir);
    }
}
