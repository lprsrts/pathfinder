//! Projects: the named scope local evidence folds by (theory A4, A5).
//!
//! A project replaces the folder a record used to belong to. Older versions
//! keyed `events`, `misconceptions`, `workspace_concepts`, `concept_id_map`,
//! `ledger` and `plugin_sessions` by a folder string, worked out three
//! slightly different ways, so one repo could end up split across keys (a
//! symlinked path, a subfolder). Those strings are never rewritten: each one
//! is listed in `project_keys` under the project it belongs to, and reads
//! fold by project through that table. Older binaries ignore the new tables
//! and keep working on the same file.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, params};

use crate::understanding;

/// The longest project name made from a folder name.
const MAX_NAME_CHARS: usize = 40;

// Kept in `settings`, not in their own columns, so adding one later needs no
// schema change an older binary would trip over.
const MIGRATED_AT: &str = "projects_migrated_at";
const DEFAULT_PROJECT: &str = "default_project";
/// How far the last sync read the older tables (see `high_water`).
const SYNCED_TO: &str = "projects_synced_to";
/// When copying the store before setting up projects last failed.
pub(crate) const BACKUP_FAILED_AT: &str = "projects_backup_failed_at";

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS projects (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE,
    key TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    last_active INTEGER NOT NULL,
    archived INTEGER NOT NULL DEFAULT 0
);
-- Repo roots (and later folders the user links), so a hook's folder can be
-- matched to its project without walking up for `.git` each time.
CREATE TABLE IF NOT EXISTS project_roots (
    root TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(id),
    kind TEXT NOT NULL
);
-- Every scope string found in the older tables, with the project it is in.
CREATE TABLE IF NOT EXISTS project_keys (
    key TEXT PRIMARY KEY,
    project_id TEXT NOT NULL REFERENCES projects(id)
);
CREATE INDEX IF NOT EXISTS idx_project_keys_project ON project_keys(project_id);
-- The project each session is in. `moved_at` is set when a session was
-- moved by hand; its events then follow the session, not their key.
CREATE TABLE IF NOT EXISTS session_projects (
    session_id TEXT PRIMARY KEY,
    project_id TEXT NOT NULL,
    moved_at INTEGER
);
CREATE INDEX IF NOT EXISTS idx_session_projects_project ON session_projects(project_id);
-- The active session and edit grant per project. `plugin_sessions` stays
-- the table hooks read until every install reads this one.
CREATE TABLE IF NOT EXISTS project_sessions (
    project_id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL,
    active INTEGER NOT NULL DEFAULT 1,
    edit_grant_kind TEXT,
    edit_grant_part_id TEXT,
    edit_grant_base_tree TEXT,
    edit_grant_granted_at INTEGER,
    updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS settings (
    k TEXT PRIMARY KEY,
    v TEXT NOT NULL
);
"#;

/// The project an event belongs to, as its key, for an event row aliased `e`:
/// the project its session was moved to, else the project its scope string
/// is listed under, else the string itself (written by an older binary since
/// this store was last opened).
pub(crate) const EVENT_SCOPE_SQL: &str = "COALESCE( \
    (SELECT p.key FROM session_projects sp JOIN projects p ON p.id = sp.project_id \
     WHERE sp.session_id = e.session_id AND sp.moved_at IS NOT NULL), \
    (SELECT p.key FROM project_keys k JOIN projects p ON p.id = k.project_id \
     WHERE k.key = e.workspace), \
    e.workspace)";

/// Every distinct scope string the older tables carry, reading `events` and
/// `ledger` (append-only, and the big ones) only past the ids in `?1` and
/// `?2`, which the last sync had listed.
const SCOPE_STRINGS_SQL: &str = "SELECT workspace AS w FROM events WHERE id > ?1 \
    UNION SELECT workspace FROM ledger WHERE seq > ?2 \
    UNION SELECT workspace FROM misconceptions \
    UNION SELECT workspace FROM workspace_concepts \
    UNION SELECT workspace FROM concept_id_map \
    UNION SELECT workspace_root FROM plugin_sessions \
    UNION SELECT cwd FROM sessions";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub id: String,
    pub name: String,
    /// The scope string new events in this project are written under.
    pub key: String,
}

/// Where a folder belongs, worked out from the file system. Callers that
/// write work this out before they take the write lock, since a slow or
/// unmounted folder can make the walk take a while.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Folder {
    pub key: String,
    /// Whether `key` is a repo root, so the project is linked to it.
    pub repo: bool,
}

/// The one key for a folder: its real path (links resolved through the
/// longest part that still exists), then the enclosing git root, if any.
/// Without a subprocess, so it is cheap enough for every read. A project's
/// `key` is always this function's output, and `key_for(key) == key`.
pub fn key_for(path: &Path) -> String {
    locate(path).key
}

pub(crate) fn locate(path: &Path) -> Folder {
    let home = crate::paths::home().map(|h| dunce::canonicalize(&h).unwrap_or(h));
    locate_with_home(path, home.as_deref())
}

/// The home folder and a filesystem root are never a repo root here, even
/// with a `.git` in them (dotfiles kept in a repo): that would put every
/// folder under them in one project.
fn locate_with_home(path: &Path, home: Option<&Path>) -> Folder {
    let real = resolve_through_existing_ancestor(path);
    let found = real
        .ancestors()
        .find(|d| d.parent().is_some() && Some(*d) != home && d.join(".git").exists());
    let root = found.unwrap_or(&real);
    let mut s = root.to_string_lossy().into_owned();
    while s.len() > 1 && (s.ends_with('/') || s.ends_with('\\')) {
        // Keep a Windows drive root like `C:\`.
        if s.len() == 3 && s.as_bytes()[1] == b':' {
            break;
        }
        s.pop();
    }
    Folder {
        key: s,
        repo: found.is_some(),
    }
}

/// Resolves links through the longest existing ancestor, so a linked folder
/// followed by a part that doesn't exist (yet, or any more) still resolves to
/// its real place.
pub fn resolve_through_existing_ancestor(path: &Path) -> PathBuf {
    let mut tail = Vec::new();
    let mut cur = path.to_path_buf();
    loop {
        if let Ok(canon) = dunce::canonicalize(&cur) {
            let mut out = canon;
            for part in tail.into_iter().rev() {
                out.push(part);
            }
            return out;
        }
        let Some(name) = cur.file_name().map(|n| n.to_os_string()) else {
            return path.to_path_buf();
        };
        tail.push(name);
        if !cur.pop() {
            return path.to_path_buf();
        }
    }
}

/// The project `raw` (a scope string from any table) belongs to, made the
/// first time a key is seen; `folder` is `locate(raw)`, worked out before
/// the write lock was taken. Variants of one folder land in one project.
/// Writes, so callers hold an immediate transaction: another process may be
/// making the same project.
pub(crate) fn project_for(conn: &Connection, raw: &str, folder: &Folder) -> Result<Project> {
    if let Some(p) = by_key(conn, raw)? {
        return Ok(p);
    }
    let project = match by_key(conn, &folder.key)? {
        Some(p) => p,
        None => create(conn, folder)?,
    };
    conn.execute(
        "INSERT OR IGNORE INTO project_keys (key, project_id) VALUES (?1, ?2)",
        params![raw, project.id],
    )?;
    Ok(project)
}

fn by_key(conn: &Connection, key: &str) -> Result<Option<Project>> {
    Ok(conn
        .query_row(
            "SELECT p.id, p.name, p.key FROM project_keys k JOIN projects p ON p.id = k.project_id \
             WHERE k.key = ?1",
            params![key],
            row_to_project,
        )
        .optional()?)
}

fn row_to_project(row: &rusqlite::Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: row.get(0)?,
        name: row.get(1)?,
        key: row.get(2)?,
    })
}

/// Makes the project for `key`, or returns the one another process made
/// for it first.
fn create(conn: &Connection, folder: &Folder) -> Result<Project> {
    let key = folder.key.as_str();
    let now = understanding::now();
    // A few tries, since another process can take the free name between
    // the look and the insert.
    for _ in 0..4 {
        let id = format!("p_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let name = free_name(conn, &base_name(key))?;
        let added = conn.execute(
            "INSERT OR IGNORE INTO projects (id, name, key, created_at, last_active) \
             VALUES (?1, ?2, ?3, ?4, ?4)",
            params![id, name, key, now],
        )?;
        let Some(project) = conn
            .query_row(
                "SELECT id, name, key FROM projects WHERE key = ?1",
                params![key],
                row_to_project,
            )
            .optional()?
        else {
            continue;
        };
        conn.execute(
            "INSERT OR IGNORE INTO project_keys (key, project_id) VALUES (?1, ?2)",
            params![key, project.id],
        )?;
        // Only a repo root is linked on its own: any other folder
        // (Downloads, a temp folder) is just where a session happened to
        // start.
        if added > 0 && folder.repo {
            conn.execute(
                "INSERT OR IGNORE INTO project_roots (root, project_id, kind) \
                 VALUES (?1, ?2, 'linked')",
                params![key, project.id],
            )?;
        }
        return Ok(project);
    }
    bail!("could not find a free project name for {key}")
}

fn base_name(key: &str) -> String {
    let name: String = Path::new(key)
        .file_name()
        .map(|n| n.to_string_lossy().replace('/', "-"))
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "project".to_string())
        .chars()
        .take(MAX_NAME_CHARS)
        .collect();
    name.trim().to_string()
}

/// `base`, or `base-2`, `base-3`… when another project has that name.
fn free_name(conn: &Connection, base: &str) -> Result<String> {
    let taken = |name: &str| -> Result<bool> {
        Ok(conn
            .prepare("SELECT 1 FROM projects WHERE name = ?1")?
            .exists(params![name])?)
    };
    if !taken(base)? {
        return Ok(base.to_string());
    }
    for n in 2.. {
        let suffix = format!("-{n}");
        let stem: String = base
            .chars()
            .take(MAX_NAME_CHARS.saturating_sub(suffix.len()))
            .collect();
        let name = format!("{stem}{suffix}");
        if !taken(&name)? {
            return Ok(name);
        }
    }
    unreachable!("an unbounded range always finds a free name")
}

/// Brings the project tables up to date with the older ones, in one
/// transaction: a project for every scope string not listed yet, a project
/// for every session, and the active sessions an older binary may have
/// changed. On the first run it also picks the default project. Safe to run
/// on every open: when nothing is new it only reads, or at most moves the
/// mark of what it has read.
pub(crate) fn sync(conn: &mut Connection) -> Result<()> {
    conn.execute_batch(SCHEMA)?;
    match needs_sync(conn)? {
        Sync::Done => return Ok(()),
        Sync::MoveMark(mark) => {
            // Events an older binary wrote under listed strings. Only saves
            // the next open from reading them again, so a failure (a
            // read-only store) changes nothing else.
            if let Err(err) = set_setting(conn, SYNCED_TO, &mark) {
                tracing::debug!("sync mark not moved: {err}");
            }
            return Ok(());
        }
        Sync::Needed => {}
    }
    // The folders are looked up before the write lock is taken: another
    // process (an older one waits for nothing) must not wait on a slow or
    // unmounted folder. A string that shows up in between sends us round
    // again.
    let mut folders = std::collections::HashMap::new();
    for _ in 0..3 {
        for raw in unlisted(conn)? {
            folders
                .entry(raw)
                .or_insert_with_key(|raw| locate(Path::new(raw)));
        }
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let unlisted = unlisted(&tx)?;
        if unlisted.iter().all(|raw| folders.contains_key(raw)) {
            for raw in &unlisted {
                project_for(&tx, raw, &folders[raw])?;
            }
            return finish_sync(tx);
        }
    }
    bail!("the store kept changing while projects were brought up to date")
}

/// Scope strings in the older tables not listed in `project_keys` yet.
fn unlisted(conn: &Connection) -> Result<Vec<String>> {
    let (events, ledger) = synced_to(conn)?;
    let mut stmt = conn.prepare(&format!(
        "SELECT w FROM ({SCOPE_STRINGS_SQL}) \
         WHERE w NOT IN (SELECT key FROM project_keys) ORDER BY w"
    ))?;
    let rows = stmt.query_map(params![events, ledger], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The newest `plugin_sessions` row of each project. Several rows can be
/// in one project (older versions keyed a repo different ways); comparing
/// only the newest keeps two that disagree from being copied over each
/// other on every open. On a tie the row under the project's own key wins.
const NEWEST_PLUGIN_SESSIONS: &str = "newest AS ( \
    SELECT * FROM ( \
        SELECT k.project_id, ps.*, ROW_NUMBER() OVER ( \
            PARTITION BY k.project_id \
            ORDER BY ps.updated_at DESC, ps.workspace_root = p.key DESC, ps.workspace_root DESC \
        ) AS n \
        FROM plugin_sessions ps JOIN project_keys k ON k.key = ps.workspace_root \
        JOIN projects p ON p.id = k.project_id \
    ) WHERE n = 1)";

fn finish_sync(tx: rusqlite::Transaction<'_>) -> Result<()> {
    tx.execute(
        "INSERT OR IGNORE INTO session_projects (session_id, project_id) \
         SELECT s.id, k.project_id FROM sessions s JOIN project_keys k ON k.key = s.cwd",
        [],
    )?;
    // `updated_at` is in seconds, so a row an older binary changed in the
    // same second as the copy still counts as newer when anything differs.
    tx.execute(
        &format!(
            "WITH {NEWEST_PLUGIN_SESSIONS} \
         INSERT INTO project_sessions (project_id, session_id, active, edit_grant_kind, \
             edit_grant_part_id, edit_grant_base_tree, edit_grant_granted_at, updated_at) \
         SELECT project_id, session_id, active, edit_grant_kind, edit_grant_part_id, \
             edit_grant_base_tree, edit_grant_granted_at, updated_at \
         FROM newest WHERE true \
         ON CONFLICT(project_id) DO UPDATE SET \
             session_id = excluded.session_id, active = excluded.active, \
             edit_grant_kind = excluded.edit_grant_kind, \
             edit_grant_part_id = excluded.edit_grant_part_id, \
             edit_grant_base_tree = excluded.edit_grant_base_tree, \
             edit_grant_granted_at = excluded.edit_grant_granted_at, \
             updated_at = excluded.updated_at \
         WHERE excluded.updated_at > project_sessions.updated_at \
            OR (excluded.updated_at = project_sessions.updated_at AND ({}))",
            mirror_differs("excluded", "project_sessions")
        ),
        [],
    )?;
    set_setting(&tx, SYNCED_TO, &high_water(&tx)?)?;
    if setting(&tx, MIGRATED_AT)?.is_none() {
        let latest: Option<String> = tx
            .query_row(
                &format!("SELECT {EVENT_SCOPE_SQL} FROM events e ORDER BY e.id DESC LIMIT 1"),
                [],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(key) = latest
            && let Some(p) = by_key(&tx, &key)?
        {
            set_setting(&tx, DEFAULT_PROJECT, &p.id)?;
        }
        set_setting(&tx, MIGRATED_AT, &understanding::now().to_string())?;
    }
    tx.commit()?;
    Ok(())
}

/// SQL that is true when the `plugin_sessions` row `a` and the
/// `project_sessions` row `b` say different things.
fn mirror_differs(a: &str, b: &str) -> String {
    [
        "session_id",
        "active",
        "edit_grant_kind",
        "edit_grant_part_id",
        "edit_grant_base_tree",
        "edit_grant_granted_at",
    ]
    .iter()
    .map(|c| format!("{a}.{c} IS NOT {b}.{c}"))
    .collect::<Vec<_>>()
    .join(" OR ")
}

/// The last `events` id and `ledger` seq whose scope strings are all
/// listed in `project_keys`.
fn synced_to(conn: &Connection) -> Result<(i64, i64)> {
    let mark = setting(conn, SYNCED_TO)?.unwrap_or_default();
    let mut parts = mark.split(':').map(|p| p.parse::<i64>().unwrap_or(0));
    Ok((parts.next().unwrap_or(0), parts.next().unwrap_or(0)))
}

fn high_water(conn: &Connection) -> Result<String> {
    Ok(conn.query_row(
        "SELECT (SELECT IFNULL(MAX(id), 0) FROM events) || ':' || \
             (SELECT IFNULL(MAX(seq), 0) FROM ledger)",
        [],
        |r| r.get(0),
    )?)
}

/// Moves the mark past events this binary just wrote under a listed key,
/// as long as nothing unlisted came before them, so the next open doesn't
/// read them again.
pub(crate) fn advance_events_mark(conn: &Connection, before: i64, last: i64) -> Result<()> {
    let (events, ledger) = synced_to(conn)?;
    if events == before {
        set_setting(conn, SYNCED_TO, &format!("{last}:{ledger}"))?;
    }
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
enum Sync {
    Done,
    /// Nothing to do, but rows past the mark were read: move it here.
    MoveMark(String),
    Needed,
}

/// Only reads, and only what changed since the last sync in the big
/// tables, so an open with nothing new costs about the same at 50 events
/// or 50,000.
fn needs_sync(conn: &Connection) -> Result<Sync> {
    if setting(conn, MIGRATED_AT)?.is_none() {
        return Ok(Sync::Needed);
    }
    // Read before the look below, so the rows up to here were all looked
    // at even if another process writes more meanwhile.
    let high = high_water(conn)?;
    let (events, ledger) = synced_to(conn)?;
    let unlisted = conn
        .prepare(&format!(
            "SELECT 1 FROM ({SCOPE_STRINGS_SQL}) \
             WHERE w NOT IN (SELECT key FROM project_keys) LIMIT 1"
        ))?
        .exists(params![events, ledger])?;
    let unplaced = conn
        .prepare(
            "SELECT 1 FROM sessions WHERE id NOT IN (SELECT session_id FROM session_projects) \
             LIMIT 1",
        )?
        .exists([])?;
    if unlisted || unplaced {
        return Ok(Sync::Needed);
    }
    // One row per folder a session was started in, so this stays small. An
    // older binary updates these rows in place. (A row under an unlisted
    // string was found above.)
    let changed = conn
        .prepare(&format!(
            "WITH {NEWEST_PLUGIN_SESSIONS} \
             SELECT 1 FROM newest ps LEFT JOIN project_sessions s ON s.project_id = ps.project_id \
             WHERE s.project_id IS NULL OR ps.updated_at > s.updated_at \
                OR (ps.updated_at = s.updated_at AND ({})) LIMIT 1",
            mirror_differs("ps", "s")
        ))?
        .exists([])?;
    if changed {
        return Ok(Sync::Needed);
    }
    Ok(if high == format!("{events}:{ledger}") {
        Sync::Done
    } else {
        Sync::MoveMark(high)
    })
}

/// Whether the projects have been set up in this store. Until then nothing
/// writes a project row: the copy of the store must come first.
pub(crate) fn migrated(conn: &Connection) -> Result<bool> {
    let has_settings = conn
        .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'settings'")?
        .exists([])?;
    Ok(has_settings && setting(conn, MIGRATED_AT)?.is_some())
}

pub(crate) fn setting(conn: &Connection, k: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT v FROM settings WHERE k = ?1", params![k], |r| {
            r.get(0)
        })
        .optional()?)
}

pub(crate) fn set_setting(conn: &Connection, k: &str, v: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO settings (k, v) VALUES (?1, ?2) ON CONFLICT(k) DO UPDATE SET v = excluded.v",
        params![k, v],
    )?;
    Ok(())
}

/// Whether `place_session` would have anything to do, so the caller knows
/// to look up the folder before it takes the write lock.
pub(crate) fn needs_placing(conn: &Connection, session_id: &str) -> Result<bool> {
    Ok(migrated(conn)?
        && !conn
            .prepare("SELECT 1 FROM session_projects WHERE session_id = ?1")?
            .exists(params![session_id])?)
}

/// Puts a session in the project of its folder (`folder` is `locate(cwd)`),
/// unless it has one or the projects aren't set up yet. Without `folder`
/// it is left for the next open's sync to place.
pub(crate) fn place_session(
    conn: &Connection,
    session_id: &str,
    cwd: &str,
    folder: Option<&Folder>,
) -> Result<()> {
    let Some(folder) = folder else {
        return Ok(());
    };
    if needs_placing(conn, session_id)? {
        let project = project_for(conn, cwd, folder)?;
        conn.execute(
            "INSERT OR IGNORE INTO session_projects (session_id, project_id) VALUES (?1, ?2)",
            params![session_id, project.id],
        )?;
    }
    Ok(())
}

/// Copies the `plugin_sessions` row for `workspace_root` to its project's
/// `project_sessions` row, so the two stay the same while both are kept.
/// `folder` is `locate(workspace_root)`, worked out before the write lock.
pub(crate) fn mirror_plugin_session(
    conn: &Connection,
    workspace_root: &str,
    folder: &Folder,
) -> Result<()> {
    if !migrated(conn)? {
        return Ok(());
    }
    let project = project_for(conn, workspace_root, folder)?;
    conn.execute(
        "INSERT INTO project_sessions (project_id, session_id, active, edit_grant_kind, \
             edit_grant_part_id, edit_grant_base_tree, edit_grant_granted_at, updated_at) \
         SELECT ?2, session_id, active, edit_grant_kind, edit_grant_part_id, \
             edit_grant_base_tree, edit_grant_granted_at, updated_at \
         FROM plugin_sessions WHERE workspace_root = ?1 \
         ON CONFLICT(project_id) DO UPDATE SET \
             session_id = excluded.session_id, active = excluded.active, \
             edit_grant_kind = excluded.edit_grant_kind, \
             edit_grant_part_id = excluded.edit_grant_part_id, \
             edit_grant_base_tree = excluded.edit_grant_base_tree, \
             edit_grant_granted_at = excluded.edit_grant_granted_at, \
             updated_at = excluded.updated_at",
        params![workspace_root, project.id],
    )?;
    Ok(())
}

/// What a call says about where it works. Fields are tried in order.
#[derive(Debug, Default, Clone, Copy)]
pub struct Hint<'a> {
    /// A project's name or id.
    pub project: Option<&'a str>,
    pub session_id: Option<&'a str>,
    /// A folder: a hook's `cwd`, a tool's `workspace`, the app's folder.
    pub path: Option<&'a Path>,
}

/// The project `raw` (a scope string or a folder) is in, without making one.
pub(crate) fn lookup(conn: &Connection, raw: &str) -> Result<Option<Project>> {
    if let Some(p) = by_key(conn, raw)? {
        return Ok(Some(p));
    }
    let key = key_for(Path::new(raw));
    if key == raw {
        return Ok(None);
    }
    by_key(conn, &key)
}

/// The project a call works in: the one it names, else its session's, else
/// the one its folder belongs to, else the store's default. Only reads, so
/// a folder no project has seen yet gives `None` (callers then go by the
/// exact folder, as before projects). An unknown name is an error that
/// lists the names.
pub fn resolve(conn: &Connection, hint: &Hint<'_>) -> Result<Option<Project>> {
    if let Some(name) = hint.project {
        if let Some(p) = conn
            .query_row(
                "SELECT id, name, key FROM projects WHERE id = ?1 OR name = ?1",
                params![name],
                row_to_project,
            )
            .optional()?
        {
            return Ok(Some(p));
        }
        let names = names(conn)?;
        bail!(
            "no project named `{name}`; the projects are: {}",
            if names.is_empty() {
                "none yet".to_string()
            } else {
                names.join(", ")
            }
        );
    }
    if let Some(id) = hint.session_id {
        if let Some(p) = conn
            .query_row(
                "SELECT p.id, p.name, p.key FROM session_projects sp \
                 JOIN projects p ON p.id = sp.project_id WHERE sp.session_id = ?1",
                params![id],
                row_to_project,
            )
            .optional()?
        {
            return Ok(Some(p));
        }
        let cwd: Option<String> = conn
            .query_row("SELECT cwd FROM sessions WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .optional()?;
        if let Some(cwd) = cwd {
            return lookup(conn, &cwd);
        }
    }
    if let Some(path) = hint.path {
        return lookup(conn, &path.to_string_lossy());
    }
    if let Some(id) = setting(conn, DEFAULT_PROJECT)?
        && let Some(p) = conn
            .query_row(
                "SELECT id, name, key FROM projects WHERE id = ?1",
                params![id],
                row_to_project,
            )
            .optional()?
    {
        return Ok(Some(p));
    }
    Ok(None)
}

fn names(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt =
        conn.prepare("SELECT name FROM projects WHERE archived = 0 ORDER BY name COLLATE NOCASE")?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Read from `session_projects`, not by matching each session's folder, so
/// a session moved by hand counts where it was moved to.
pub(crate) fn session_ids(conn: &Connection, project_id: &str) -> Result<HashSet<String>> {
    let mut stmt = conn.prepare("SELECT session_id FROM session_projects WHERE project_id = ?1")?;
    let rows = stmt.query_map(params![project_id], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::fs;

    use super::*;
    use crate::domain::Session;
    use crate::store::Store;
    use crate::understanding::{Event, EventKind, views_in_workspace};

    const PROJECT_TABLES: [&str; 5] = [
        "projects",
        "project_roots",
        "project_keys",
        "session_projects",
        "project_sessions",
    ];

    /// The tables an older version wrote, which setting up projects must
    /// leave exactly as they were.
    const LEGACY_TABLES: [&str; 9] = [
        "sessions",
        "events",
        "ledger",
        "misconceptions",
        "workspace_concepts",
        "concept_id_map",
        "plugin_sessions",
        "concepts",
        "plugin_tool_calls",
    ];

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("pf-{tag}-{}", uuid::Uuid::new_v4().simple()));
        fs::create_dir_all(&dir).unwrap();
        dunce::canonicalize(&dir).unwrap()
    }

    fn repo(dir: &Path) -> PathBuf {
        fs::create_dir_all(dir.join(".git")).unwrap();
        dir.to_path_buf()
    }

    fn s(p: &Path) -> String {
        p.to_string_lossy().into_owned()
    }

    /// A store file as 0.8.0 left it, from that version's schema.
    fn legacy_db(path: &Path) -> Connection {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch(include_str!("testdata/schema-0.8.0.sql"))
            .unwrap();
        conn
    }

    fn add_session(conn: &Connection, id: &str, cwd: &str) {
        let json = serde_json::to_string(&Session::new(id.into(), PathBuf::from(cwd))).unwrap();
        conn.execute(
            "INSERT INTO sessions (id, cwd, state_json) VALUES (?1, ?2, ?3)",
            params![id, cwd, json],
        )
        .unwrap();
    }

    fn add_event(conn: &Connection, ws: &str, session: &str, concept: &str, kind: &str, at: i64) {
        let detail = if kind == "pass" {
            r#"{"flawed":false}"#
        } else {
            "null"
        };
        conn.execute(
            "INSERT INTO events (workspace, session_id, concept, kind, detail_json, at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![ws, session, concept, kind, detail, at],
        )
        .unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO workspace_concepts (workspace, concept_id) VALUES (?1, ?2)",
            params![ws, concept],
        )
        .unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO concepts (id, label, created_by) VALUES (?1, ?1, 'map')",
            params![concept],
        )
        .unwrap();
    }

    fn add_ledger(conn: &Connection, ws: &str, id: &str) {
        conn.execute(
            "INSERT INTO ledger (workspace, id, entry_json, hash) VALUES (?1, ?2, '{}', 'h')",
            params![ws, id],
        )
        .unwrap();
    }

    fn add_plugin_session(conn: &Connection, root: &str, session: &str, at: i64) {
        conn.execute(
            "INSERT INTO plugin_sessions (workspace_root, session_id, active, edit_grant_kind, \
             updated_at) VALUES (?1, ?2, 1, 'handoff', ?3)",
            params![root, session, at],
        )
        .unwrap();
    }

    /// Every row of every legacy table, as text, in a fixed order.
    fn legacy_rows(conn: &Connection) -> Vec<String> {
        let mut out = Vec::new();
        for t in LEGACY_TABLES {
            let mut stmt = conn
                .prepare(&format!("SELECT * FROM {t} ORDER BY 1, 2"))
                .unwrap();
            let n = stmt.column_count();
            let rows = stmt
                .query_map([], |r| {
                    let mut cells = vec![t.to_string()];
                    for i in 0..n {
                        let v: rusqlite::types::Value = r.get(i)?;
                        cells.push(format!("{v:?}"));
                    }
                    Ok(cells.join("|"))
                })
                .unwrap();
            for row in rows {
                out.push(row.unwrap());
            }
        }
        out
    }

    fn project_of(store: &Store, key: &str) -> Project {
        store
            .with_conn(|conn| Ok(by_key(conn, key)?.expect("key is listed")))
            .unwrap()
    }

    fn count(store: &Store, sql: &str) -> i64 {
        store
            .with_conn(|conn| Ok(conn.query_row(sql, [], |r| r.get(0))?))
            .unwrap()
    }

    /// What older versions folded: every event with the scope string it was
    /// written under.
    fn raw_events(conn: &Connection) -> Vec<Event> {
        let mut stmt = conn
            .prepare(
                "SELECT id, workspace, concept, kind, ref, detail_json, at FROM events \
                 ORDER BY id",
            )
            .unwrap();
        stmt.query_map([], |r| {
            Ok(Event {
                id: r.get(0)?,
                workspace: r.get(1)?,
                concept: r.get(2)?,
                kind: EventKind::parse(&r.get::<_, String>(3)?).unwrap(),
                reference: r.get(4)?,
                detail: serde_json::from_str(&r.get::<_, String>(5)?).unwrap(),
                at: r.get(6)?,
            })
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
    }

    #[test]
    fn key_for_trims_trailing_slashes_and_finds_the_repo() {
        let _disk = crate::store::writing_stores();
        let a = key_for(Path::new("/nonexistent/pf-trail///"));
        let b = key_for(Path::new("/nonexistent/pf-trail"));
        assert_eq!(a, b);
        assert!(!a.ends_with(['/', '\\']));
        let cwd = std::env::current_dir().unwrap();
        let fs_root = cwd.ancestors().last().unwrap();
        assert_eq!(Path::new(&key_for(fs_root)), fs_root);

        let dir = temp_dir("key");
        let root = repo(&dir.join("repo"));
        fs::create_dir_all(root.join("src")).unwrap();
        assert_eq!(key_for(&root.join("src")), s(&root));
        // A folder that is gone still belongs to the repo around it.
        assert_eq!(key_for(&root.join("gone").join("deeper")), s(&root));
        assert_eq!(key_for(Path::new(&key_for(&root))), key_for(&root));
        fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn variants_of_one_repo_become_one_project_and_fold_together() {
        let _disk = crate::store::writing_stores();
        let dir = temp_dir("mixed");
        let root = repo(&dir.join("real").join("repo"));
        fs::create_dir_all(root.join("src")).unwrap();
        std::os::unix::fs::symlink(dir.join("real"), dir.join("link")).unwrap();
        let linked = dir.join("link").join("repo");
        let db = dir.join("harness.sqlite");
        let conn = legacy_db(&db);
        // The three ways older versions keyed one repo: the walk-up key
        // through the link, the canonical root, and the git root.
        add_session(&conn, "tui", &s(&linked.join("src")));
        add_session(&conn, "mcp", &s(&root));
        add_event(&conn, &s(&linked), "tui", "ohm", "pass", 100);
        add_event(&conn, &s(&root), "mcp", "ohm", "pass", 200);
        add_ledger(&conn, &s(&root), "l1");
        add_plugin_session(&conn, &s(&root), "mcp", 300);
        drop(conn);

        let store = Store::open(&db).unwrap();
        assert_eq!(count(&store, "SELECT COUNT(*) FROM projects"), 1);
        let p = project_of(&store, &s(&linked));
        assert_eq!(p.key, s(&root));
        assert_eq!(p.name, "repo");
        for key in [s(&linked), s(&root), s(&linked.join("src"))] {
            assert_eq!(project_of(&store, &key).id, p.id, "{key}");
        }
        assert_eq!(
            count(
                &store,
                "SELECT COUNT(*) FROM project_roots WHERE kind = 'linked'"
            ),
            1
        );
        // Both sessions are in it, so the subfolder's threads list finds both.
        let ids = store.project_session_ids(&root.join("src")).unwrap();
        assert_eq!(ids, HashSet::from(["tui".to_string(), "mcp".to_string()]));
        // Both passes count here, wherever they were written.
        let events = store.events(&s(&linked), &["ohm".into()]).unwrap();
        assert_eq!(events.len(), 2);
        assert!(events.iter().all(|e| e.workspace == p.key));
        assert_eq!(store.workspace_concepts(&s(&root)).unwrap().len(), 1);
        // The active session moved over as it was.
        let copied: (String, String) = store
            .with_conn(|c| {
                Ok(c.query_row(
                    "SELECT session_id, edit_grant_kind FROM project_sessions WHERE project_id = ?1",
                    params![p.id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )?)
            })
            .unwrap();
        assert_eq!(copied, ("mcp".to_string(), "handoff".to_string()));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_deleted_folder_keeps_its_own_project_and_names_stay_unique() {
        let _disk = crate::store::writing_stores();
        let dir = temp_dir("gone");
        let live = repo(&dir.join("a").join("notes"));
        let gone = dir.join("b").join("notes");
        let db = dir.join("harness.sqlite");
        let conn = legacy_db(&db);
        add_session(&conn, "s1", &s(&live));
        add_session(&conn, "s2", &s(&gone));
        add_event(&conn, &s(&live), "s1", "x", "claim", 1);
        add_event(&conn, &s(&gone), "s2", "x", "pass", 2);
        drop(conn);

        let store = Store::open(&db).unwrap();
        let a = project_of(&store, &s(&live));
        let b = project_of(&store, &s(&gone));
        assert_ne!(a.id, b.id);
        assert_eq!(b.key, s(&gone));
        let mut names = vec![a.name, b.name];
        names.sort();
        assert_eq!(names, ["notes", "notes-2"]);
        // A folder that doesn't exist is not linked as a root.
        assert_eq!(count(&store, "SELECT COUNT(*) FROM project_roots"), 1);
        // The most recent event's project is the default.
        let default = store.resolve_project(&Hint::default()).unwrap().unwrap();
        assert_eq!(default.id, b.id);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_empty_store_gets_no_projects_and_no_copy() {
        let _disk = crate::store::writing_stores();
        let dir = temp_dir("empty");
        let db = dir.join("harness.sqlite");
        let store = Store::open(&db).unwrap();
        assert_eq!(count(&store, "SELECT COUNT(*) FROM projects"), 0);
        assert!(store.with_conn(migrated).unwrap());
        assert!(!crate::paths::pre_projects_backup(&db).exists());
        assert!(store.resolve_project(&Hint::default()).unwrap().is_none());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn setting_up_projects_changes_no_older_row_and_runs_once() {
        let _disk = crate::store::writing_stores();
        let dir = temp_dir("once");
        let w1 = repo(&dir.join("one"));
        let db = dir.join("harness.sqlite");
        let conn = legacy_db(&db);
        add_session(&conn, "s1", &s(&w1));
        add_event(&conn, &s(&w1), "s1", "x", "pass", 1);
        add_event(&conn, "/elsewhere/old", "s0", "y", "fail", 2);
        conn.execute(
            "INSERT INTO misconceptions (id, workspace, concept, statement, source) \
             VALUES ('m1', '/elsewhere/old', 'y', 'wrong', 'judge')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO concept_id_map (workspace, legacy_id, concept_id, max_event_id) \
             VALUES ('/elsewhere/older', 'z', 'z-2', 1)",
            [],
        )
        .unwrap();
        add_ledger(&conn, &s(&w1), "l1");
        add_plugin_session(&conn, &s(&w1), "s1", 5);
        conn.execute(
            "INSERT INTO plugin_tool_calls (session_id, name, args_json, result_json, ok, at) \
             VALUES ('s1', 'pathfinder_check', '{}', '{}', 1, 6)",
            [],
        )
        .unwrap();
        let before = legacy_rows(&conn);
        drop(conn);

        let store = Store::open(&db).unwrap();
        assert_eq!(store.with_conn(|c| Ok(legacy_rows(c))).unwrap(), before);
        let backup = crate::paths::pre_projects_backup(&db);
        assert!(backup.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&backup).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // Every scope string got a project; the copy holds the store as it
        // was, without them.
        assert_eq!(count(&store, "SELECT COUNT(*) FROM projects"), 3);
        let copy = Connection::open(&backup).unwrap();
        let has_projects: bool = copy
            .prepare("SELECT 1 FROM sqlite_master WHERE name = 'projects'")
            .unwrap()
            .exists([])
            .unwrap();
        assert!(!has_projects);
        let copied_events: i64 = copy
            .query_row("SELECT COUNT(*) FROM events", [], |r| r.get(0))
            .unwrap();
        assert_eq!(copied_events, 2);
        drop(copy);

        let snapshot = |store: &Store| {
            store
                .with_conn(|c| {
                    let mut out = Vec::new();
                    for t in PROJECT_TABLES {
                        let n: i64 =
                            c.query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))?;
                        out.push(n);
                    }
                    let ids: String = c.query_row(
                        "SELECT group_concat(id || name || key, ',') FROM \
                         (SELECT * FROM projects ORDER BY id)",
                        [],
                        |r| r.get(0),
                    )?;
                    Ok((out, ids))
                })
                .unwrap()
        };
        let first = snapshot(&store);
        store
            .append_events(
                &s(&w1),
                "s1",
                &[crate::understanding::NewEvent::new("x", EventKind::Fail)],
                9,
            )
            .unwrap();
        let backup_bytes = fs::read(&backup).unwrap();
        drop(store);

        // Opening again changes nothing and leaves the copy alone.
        let store = Store::open(&db).unwrap();
        assert_eq!(snapshot(&store), first);
        assert_eq!(fs::read(&backup).unwrap(), backup_bytes);
        drop(store);
        // Even when the copy was deleted after the first time.
        fs::remove_file(&backup).unwrap();
        drop(Store::open(&db).unwrap());
        assert!(!backup.exists());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn every_concept_state_is_the_same_after_as_before() {
        let _disk = crate::store::writing_stores();
        let dir = temp_dir("fold");
        let a = repo(&dir.join("a"));
        let b = dir.join("b");
        fs::create_dir_all(&b).unwrap();
        let gone = s(&dir.join("gone"));
        // A folder at the filesystem root, in the platform's own form
        // (`/w-legacy`, or `D:\w-legacy` on Windows).
        let legacy = s(&std::path::absolute("/w-legacy").unwrap());
        let workspaces = [s(&a), s(&b), gone.clone(), legacy];
        let db = dir.join("harness.sqlite");
        let conn = legacy_db(&db);
        // Interleaved evidence on shared and local concepts: passes, fails,
        // claims, revisits and misconceptions shown, so local state, `prior`
        // and fast promotion all come into play.
        let kinds = [
            "pass",
            "claim",
            "fail",
            "pass",
            "misconception_shown",
            "revisit",
            "pass",
            "touched",
        ];
        let concepts = ["ohm", "kirchhoff", "phasor"];
        let mut at = 1_000;
        for round in 0..3 {
            for (wi, ws) in workspaces.iter().enumerate() {
                for (ci, c) in concepts.iter().enumerate() {
                    let kind = kinds[(round + wi * 3 + ci) % kinds.len()];
                    at += 60;
                    add_event(&conn, ws, &format!("s{wi}"), c, kind, at);
                }
            }
        }
        for (wi, ws) in workspaces.iter().enumerate() {
            add_session(&conn, &format!("s{wi}"), ws);
        }
        let now = at + 3600;
        let ids: Vec<String> = concepts.iter().map(|c| c.to_string()).collect();

        let before: HashMap<String, _> = {
            let events = raw_events(&conn);
            workspaces
                .iter()
                .map(|ws| {
                    let local: Vec<i64> = events
                        .iter()
                        .filter(|e| &e.workspace == ws)
                        .map(|e| e.id)
                        .collect();
                    (ws.clone(), (views_in_workspace(&events, ws, now), local))
                })
                .collect()
        };
        drop(conn);

        let store = Store::open(&db).unwrap();
        let all = store.events_for_concepts(&ids).unwrap();
        for ws in &workspaces {
            let scope = key_for(Path::new(ws));
            let (views, local) = &before[ws];
            assert_eq!(&views_in_workspace(&all, &scope, now), views, "{ws}");
            let after: Vec<i64> = store
                .events(ws, &ids)
                .unwrap()
                .iter()
                .map(|e| e.id)
                .collect();
            assert_eq!(&after, local, "{ws}");
            assert_eq!(store.workspace_concepts(ws).unwrap().len(), concepts.len());
        }
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_moved_session_takes_its_evidence_along() {
        let store = Store::open_in_memory().unwrap();
        store
            .append_events(
                "/p/one",
                "s1",
                &[crate::understanding::NewEvent::new("x", EventKind::Claim)],
                1,
            )
            .unwrap();
        store
            .append_events(
                "/p/two",
                "s2",
                &[crate::understanding::NewEvent::new("y", EventKind::Claim)],
                2,
            )
            .unwrap();
        let two = project_of(&store, "/p/two");
        store
            .with_conn(|c| {
                c.execute(
                    "INSERT INTO concepts (id, label, created_by) VALUES ('x', 'x', 'map'), \
                     ('y', 'y', 'map')",
                    [],
                )?;
                c.execute(
                    "INSERT INTO session_projects (session_id, project_id, moved_at) \
                     VALUES ('s1', ?1, 3)",
                    params![two.id],
                )?;
                Ok(())
            })
            .unwrap();
        assert!(store.events("/p/one", &["x".into()]).unwrap().is_empty());
        assert_eq!(store.events("/p/two", &["x".into()]).unwrap().len(), 1);
        let used: Vec<String> = store
            .workspace_concepts("/p/two")
            .unwrap()
            .into_iter()
            .map(|c| c.id)
            .collect();
        assert_eq!(used, ["x", "y"]);
    }

    #[test]
    fn resolve_tries_name_then_session_then_folder_then_default() {
        let _disk = crate::store::writing_stores();
        let dir = temp_dir("resolve");
        let a = repo(&dir.join("alpha"));
        let b = repo(&dir.join("beta"));
        let store = Store::open_in_memory().unwrap();
        let mut sb = Session::new("sb".into(), b.clone());
        sb.goal = Some("g".into());
        store.save_session(&sb).unwrap();
        store
            .save_session(&Session::new("sa".into(), a.clone()))
            .unwrap();
        store
            .append_events(
                &s(&b),
                "sb",
                &[crate::understanding::NewEvent::new("x", EventKind::Claim)],
                1,
            )
            .unwrap();
        let pa = store
            .resolve_project(&Hint {
                path: Some(&a.join("src")),
                ..Default::default()
            })
            .unwrap()
            .unwrap();
        let pb = project_of(&store, &s(&b));
        assert_eq!(pa.name, "alpha");

        let by_name = store
            .resolve_project(&Hint {
                project: Some("BETA"),
                session_id: Some("nope"),
                path: Some(&a),
            })
            .unwrap()
            .unwrap();
        assert_eq!(by_name.id, pb.id);
        let by_id = store
            .resolve_project(&Hint {
                project: Some(pa.id.as_str()),
                ..Default::default()
            })
            .unwrap()
            .unwrap();
        assert_eq!(by_id.id, pa.id);
        let err = store
            .resolve_project(&Hint {
                project: Some("gamma"),
                path: Some(&a),
                ..Default::default()
            })
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("gamma") && err.contains("alpha, beta"),
            "{err}"
        );
        let by_session = store
            .resolve_project(&Hint {
                session_id: Some("sb"),
                path: Some(&a),
                ..Default::default()
            })
            .unwrap()
            .unwrap();
        assert_eq!(by_session.id, pb.id);
        // Nothing named: no default was ever set in a store made empty.
        assert!(store.resolve_project(&Hint::default()).unwrap().is_none());
        store
            .with_conn(|c| set_setting(c, DEFAULT_PROJECT, &pa.id))
            .unwrap();
        assert_eq!(
            store.resolve_project(&Hint::default()).unwrap().unwrap().id,
            pa.id
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_active_session_is_kept_in_both_tables() {
        let _disk = crate::store::writing_stores();
        let dir = temp_dir("dual");
        let root = repo(&dir.join("r"));
        let db = dir.join("harness.sqlite");
        let store = Store::open(&db).unwrap();
        crate::plugin_state::activate(&store, &root.join("sub"), "s1").unwrap();
        crate::plugin_state::grant_edit(&store, &root, "delegate", "part-a", None).unwrap();
        let p = project_of(&store, &s(&root));
        let row = |store: &Store| -> (String, Option<String>) {
            store
                .with_conn(|c| {
                    Ok(c.query_row(
                        "SELECT session_id, edit_grant_kind FROM project_sessions \
                         WHERE project_id = ?1",
                        params![p.id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )?)
                })
                .unwrap()
        };
        assert_eq!(row(&store), ("s1".into(), Some("delegate".into())));
        crate::plugin_state::clear_edit(&store, &root).unwrap();
        assert_eq!(row(&store), ("s1".into(), None));
        // An older binary changes only `plugin_sessions`; the next open
        // catches up.
        store
            .with_conn(|c| {
                c.execute(
                    "UPDATE plugin_sessions SET session_id = 's2', updated_at = updated_at + 10",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        drop(store);
        let store = Store::open(&db).unwrap();
        assert_eq!(row(&store), ("s2".into(), None));
        // Also when it changed the row within the same second.
        store
            .with_conn(|c| {
                c.execute("UPDATE plugin_sessions SET session_id = 's3'", [])?;
                Ok(())
            })
            .unwrap();
        drop(store);
        let store = Store::open(&db).unwrap();
        assert_eq!(row(&store), ("s3".into(), None));
        fs::remove_dir_all(&dir).ok();
    }

    fn table_count(path: &Path, table: &str) -> i64 {
        Connection::open(path)
            .unwrap()
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn the_copy_is_whole_and_leaves_out_what_was_waiting_to_be_sent() {
        let _disk = crate::store::writing_stores();
        let dir = temp_dir("copy");
        let w = repo(&dir.join("w"));
        let db = dir.join("harness.sqlite");
        let conn = legacy_db(&db);
        add_event(&conn, &s(&w), "s1", "x", "pass", 1);
        conn.execute("INSERT INTO telemetry_outbox (json) VALUES ('{}')", [])
            .unwrap();
        conn.execute(
            "INSERT INTO history_outbox (id, json) VALUES ('h', '{}')",
            [],
        )
        .unwrap();
        drop(conn);
        // Something already at the copy's name (a copy cut short) is
        // replaced by a whole one, not trusted.
        let backup = crate::paths::pre_projects_backup(&db);
        fs::write(&backup, b"cut short").unwrap();
        store_write_backup(&db, &backup);
        assert_eq!(table_count(&backup, "events"), 1);
        assert_eq!(table_count(&backup, "telemetry_outbox"), 0);
        assert_eq!(table_count(&backup, "history_outbox"), 0);
        // No temporary copy is left next to it.
        let names: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains("pre-projects"))
            .collect();
        assert_eq!(names, ["harness.sqlite-pre-projects"]);
        crate::paths::remove_pre_projects_backup(&db);
        assert!(!backup.exists());
        fs::remove_dir_all(&dir).ok();
    }

    fn store_write_backup(db: &Path, backup: &Path) {
        let conn = Connection::open(db).unwrap();
        assert!(Store::write_backup(&conn, backup).unwrap());
    }

    #[test]
    fn a_store_holding_only_an_active_session_is_copied_too() {
        let _disk = crate::store::writing_stores();
        let dir = temp_dir("only-active");
        let w = repo(&dir.join("w"));
        let db = dir.join("harness.sqlite");
        let conn = legacy_db(&db);
        add_plugin_session(&conn, &s(&w), "s1", 5);
        drop(conn);
        drop(Store::open(&db).unwrap());
        assert!(crate::paths::pre_projects_backup(&db).is_file());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn without_the_copy_no_project_is_written_and_it_is_retried_later() {
        let _disk = crate::store::writing_stores();
        let dir = temp_dir("no-copy");
        let w = repo(&dir.join("w"));
        let db = dir.join("harness.sqlite");
        let conn = legacy_db(&db);
        add_session(&conn, "s1", &s(&w));
        add_event(&conn, &s(&w), "s1", "x", "pass", 1);
        drop(conn);
        // A folder in the copy's place makes the copy fail.
        let backup = crate::paths::pre_projects_backup(&db);
        fs::create_dir_all(backup.join("in-the-way")).unwrap();
        let projects = |store: &Store| {
            count(
                store,
                "SELECT (SELECT COUNT(*) FROM projects) + (SELECT COUNT(*) FROM project_keys) \
                 + (SELECT COUNT(*) FROM session_projects)",
            )
        };

        let store = Store::open(&db).unwrap();
        assert!(!store.with_conn(migrated).unwrap());
        assert_eq!(projects(&store), 0);
        // Writes go on without projects; reads go by the older keys.
        store
            .append_events(
                &s(&w),
                "s1",
                &[crate::understanding::NewEvent::new("x", EventKind::Fail)],
                2,
            )
            .unwrap();
        store
            .save_session(&Session::new("s2".into(), w.clone()))
            .unwrap();
        crate::plugin_state::activate(&store, &w, "s2").unwrap();
        assert_eq!(projects(&store), 0);
        assert_eq!(store.events(&s(&w), &["x".into()]).unwrap().len(), 2);
        drop(store);

        // The next open soon after doesn't try again.
        fs::remove_dir_all(&backup).unwrap();
        let store = Store::open(&db).unwrap();
        assert!(!backup.exists());
        assert_eq!(projects(&store), 0);
        // An hour later it does, and picks up what was written meanwhile.
        store
            .with_conn(|c| set_setting(c, BACKUP_FAILED_AT, "0"))
            .unwrap();
        drop(store);
        let store = Store::open(&db).unwrap();
        assert!(backup.is_file());
        assert!(store.with_conn(migrated).unwrap());
        assert_eq!(
            store.project_session_ids(&w).unwrap(),
            HashSet::from(["s1".to_string(), "s2".to_string()])
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn looking_at_a_new_folder_writes_nothing() {
        let _disk = crate::store::writing_stores();
        let dir = temp_dir("read");
        let w = repo(&dir.join("w"));
        let plain = dir.join("downloads");
        fs::create_dir_all(&plain).unwrap();
        let db = dir.join("harness.sqlite");
        let conn = legacy_db(&db);
        add_session(&conn, "s1", &s(&w));
        add_session(&conn, "here", &s(&plain));
        drop(conn);
        let store = Store::open(&db).unwrap();
        let fresh = repo(&dir.join("fresh"));
        let before = count(&store, "SELECT total_changes()");
        let hint = Hint {
            path: Some(&fresh.join("src")),
            ..Default::default()
        };
        assert!(store.resolve_project(&hint).unwrap().is_none());
        assert!(store.project_session_ids(&fresh).unwrap().is_empty());
        assert!(store.events(&s(&fresh), &["x".into()]).unwrap().is_empty());
        assert!(store.workspace_concepts(&s(&fresh)).unwrap().is_empty());
        assert_eq!(count(&store, "SELECT total_changes()"), before);
        // A folder that isn't a repo gets a project for its sessions but is
        // not linked as a root.
        let roots: Vec<String> = store
            .with_conn(|c| {
                let mut stmt = c.prepare("SELECT root FROM project_roots")?;
                let rows = stmt.query_map([], |r| r.get(0))?;
                Ok(rows.collect::<rusqlite::Result<_>>()?)
            })
            .unwrap();
        assert_eq!(roots, [s(&w)]);
        assert_eq!(
            store.project_session_ids(&plain).unwrap(),
            HashSet::from(["here".to_string()])
        );
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn making_a_project_another_process_just_made_returns_that_one() {
        let store = Store::open_in_memory().unwrap();
        let (made, existing) = store
            .with_conn(|c| {
                // Committed by another process between our look and our insert.
                c.execute(
                    "INSERT INTO projects (id, name, key, created_at, last_active) \
                     VALUES ('p_other', 'w', '/x/w', 1, 1)",
                    [],
                )?;
                let folder = Folder {
                    key: "/x/w".into(),
                    repo: false,
                };
                Ok((create(c, &folder)?, by_key(c, "/x/w")?))
            })
            .unwrap();
        assert_eq!(made.id, "p_other");
        assert_eq!(existing.unwrap().id, "p_other");
    }

    #[test]
    fn a_result_is_written_while_another_process_holds_the_write_lock() {
        let _disk = crate::store::writing_stores();
        let dir = temp_dir("busy");
        let db = dir.join("harness.sqlite");
        let store = Store::open(&db).unwrap();
        store
            .append_events(
                "/x/w",
                "s1",
                &[crate::understanding::NewEvent::new("x", EventKind::Claim)],
                1,
            )
            .unwrap();
        let other = Connection::open(&db).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let writer = std::thread::spawn(move || {
            rx.recv().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(300));
            other
                .execute(
                    "INSERT INTO sessions (id, cwd, state_json) VALUES ('o', '/x/w', '{}')",
                    [],
                )
                .unwrap();
            other.execute_batch("COMMIT").unwrap();
        });
        tx.send(()).unwrap();
        // Waits for the other writer instead of failing, so the judged
        // result isn't lost.
        store
            .append_events(
                "/x/w",
                "s1",
                &[crate::understanding::NewEvent::new("x", EventKind::Pass)],
                2,
            )
            .unwrap();
        writer.join().unwrap();
        assert_eq!(store.events("/x/w", &["x".into()]).unwrap().len(), 2);
        fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn a_store_that_cannot_be_written_still_opens_and_reads() {
        let _disk = crate::store::writing_stores();
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("read-only");
        let w = repo(&dir.join("w"));
        let db = dir.join("harness.sqlite");
        // As 0.8.0 left it after its own first open.
        drop(Store::open(&db).unwrap());
        let conn = Connection::open(&db).unwrap();
        for t in PROJECT_TABLES.iter().chain(&["settings"]) {
            conn.execute(&format!("DROP TABLE {t}"), []).unwrap();
        }
        add_event(&conn, &s(&w), "s1", "x", "pass", 1);
        drop(conn);
        // Only the file: in a read-only folder the store never opened, as
        // the WAL needs its `-shm` file beside it.
        fs::set_permissions(&db, fs::Permissions::from_mode(0o444)).unwrap();
        let before = fs::read(&db).unwrap();
        // Root writes anyway, so there is nothing to prove there.
        let writable = Connection::open(&db)
            .unwrap()
            .execute_batch("CREATE TABLE probe (x)")
            .is_ok();
        if !writable {
            let store = Store::open(&db).unwrap();
            assert_eq!(store.events(&s(&w), &["x".into()]).unwrap().len(), 1);
            assert!(store.project_session_ids(&w).unwrap().is_empty());
            // The project tables are this connection's own empty ones.
            assert_eq!(
                count(
                    &store,
                    "SELECT COUNT(*) FROM sqlite_temp_master WHERE name = 'project_keys'"
                ),
                1
            );
            drop(store);
            assert_eq!(fs::read(&db).unwrap(), before);
        }
        fs::set_permissions(&db, fs::Permissions::from_mode(0o644)).unwrap();
        fs::remove_dir_all(&dir).ok();
    }

    #[cfg(unix)]
    #[test]
    fn evidence_under_a_subfolder_or_a_link_now_counts_for_the_repo() {
        let _disk = crate::store::writing_stores();
        // Older versions kept each of these strings apart: a pass written
        // from a subfolder or through a link didn't count at the repo root.
        // Projects fold them together, a change the changelog states.
        let dir = temp_dir("strings");
        let root = repo(&dir.join("real"));
        fs::create_dir_all(root.join("src")).unwrap();
        std::os::unix::fs::symlink(&root, dir.join("link")).unwrap();
        let db = dir.join("harness.sqlite");
        let conn = legacy_db(&db);
        let stored = [
            s(&root.join("src")),
            s(&dir.join("link")),
            s(&dir.join("link").join("src")),
        ];
        for (i, ws) in stored.iter().enumerate() {
            add_event(&conn, ws, "s", "ohm", "pass", i as i64);
        }
        assert!(stored.iter().all(|w| *w != s(&root)));
        drop(conn);
        let store = Store::open(&db).unwrap();
        for ws in stored.iter().chain([&s(&root)]) {
            let events = store.events(ws, &["ohm".into()]).unwrap();
            assert_eq!(events.len(), 3, "{ws}");
            assert!(events.iter().all(|e| e.workspace == s(&root)));
        }
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_home_folder_kept_in_git_is_not_a_repo_root() {
        let _disk = crate::store::writing_stores();
        // Dotfiles kept in a repo put a `.git` in the home folder.
        let home = repo(&temp_dir("home"));
        let notes = home.join("notes");
        fs::create_dir_all(&notes).unwrap();
        let code = repo(&home.join("code").join("app"));
        fs::create_dir_all(code.join("src")).unwrap();
        let at = |p: &Path| locate_with_home(p, Some(&home));
        assert_eq!(
            at(&notes),
            Folder {
                key: s(&notes),
                repo: false
            }
        );
        assert_eq!(at(&home).key, s(&home));
        assert!(!at(&home).repo);
        // A repo inside it is still its own root.
        assert_eq!(
            at(&code.join("src")),
            Folder {
                key: s(&code),
                repo: true
            }
        );
        fs::remove_dir_all(&home).ok();
    }

    #[test]
    fn a_stale_copy_in_progress_is_removed_and_a_live_one_left_alone() {
        let _disk = crate::store::writing_stores();
        let dir = temp_dir("stale");
        let w = repo(&dir.join("w"));
        let db = dir.join("harness.sqlite");
        let conn = legacy_db(&db);
        add_event(&conn, &s(&w), "s1", "x", "pass", 1);
        drop(conn);
        let backup = crate::paths::pre_projects_backup(&db);
        let tmp = crate::paths::pre_projects_temp(&backup);

        // Another process is writing the copy right now: this open leaves
        // it to that one and writes no project.
        fs::write(&tmp, b"half").unwrap();
        let store = Store::open(&db).unwrap();
        assert!(!store.with_conn(migrated).unwrap());
        assert!(tmp.exists() && !backup.exists());
        drop(store);

        // A process stopped half way left it there long ago.
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        fs::File::options()
            .write(true)
            .open(&tmp)
            .unwrap()
            .set_modified(old)
            .unwrap();
        let store = Store::open(&db).unwrap();
        assert!(store.with_conn(migrated).unwrap());
        assert!(!tmp.exists());
        assert_eq!(table_count(&backup, "events"), 1);
        drop(store);

        // Deleting the copy takes one cut short too.
        fs::write(&tmp, b"half").unwrap();
        assert_eq!(
            crate::paths::remove_pre_projects_backup(&db),
            vec![backup.clone(), tmp.clone()]
        );
        assert!(!tmp.exists() && !backup.exists());
        // Only what was there is named.
        fs::write(&tmp, b"half").unwrap();
        assert_eq!(
            crate::paths::remove_pre_projects_backup(&db),
            vec![tmp.clone()]
        );
        assert!(crate::paths::remove_pre_projects_backup(&db).is_empty());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_file_already_at_the_copy_name_is_checked_not_trusted() {
        let _disk = crate::store::writing_stores();
        let dir = temp_dir("planted");
        let w = repo(&dir.join("w"));
        let db = dir.join("harness.sqlite");
        let conn = legacy_db(&db);
        add_event(&conn, &s(&w), "s1", "x", "pass", 1);
        drop(conn);
        let backup = crate::paths::pre_projects_backup(&db);
        fs::write(&backup, b"cut short").unwrap();
        let store = Store::open(&db).unwrap();
        assert!(store.with_conn(migrated).unwrap());
        assert_eq!(table_count(&backup, "events"), 1);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn what_was_waiting_to_be_sent_is_not_left_in_the_copy_file() {
        let _disk = crate::store::writing_stores();
        let dir = temp_dir("scrub");
        let w = repo(&dir.join("w"));
        let db = dir.join("harness.sqlite");
        let conn = legacy_db(&db);
        add_event(&conn, &s(&w), "s1", "x", "pass", 1);
        conn.execute(
            "INSERT INTO history_outbox (id, json) VALUES ('h', ?1)",
            params![format!("{{\"q\":\"{}\"}}", "waiting-to-send ".repeat(300))],
        )
        .unwrap();
        drop(conn);
        drop(Store::open(&db).unwrap());
        let bytes = fs::read(crate::paths::pre_projects_backup(&db)).unwrap();
        let needle = b"waiting-to-send";
        assert!(!bytes.windows(needle.len()).any(|w| w == needle));
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_sync_mark_moves_past_what_an_older_version_wrote() {
        let _disk = crate::store::writing_stores();
        let dir = temp_dir("mark");
        let w = repo(&dir.join("w"));
        let db = dir.join("harness.sqlite");
        let store = Store::open(&db).unwrap();
        store
            .append_events(
                &s(&w),
                "s1",
                &[crate::understanding::NewEvent::new("x", EventKind::Claim)],
                1,
            )
            .unwrap();
        // An older version writes under the listed string, and its own
        // ledger entry, without moving the mark.
        store
            .with_conn(|c| {
                add_event(c, &s(&w), "s1", "x", "pass", 2);
                add_ledger(c, &s(&w), "l1");
                Ok(())
            })
            .unwrap();
        drop(store);
        let store = Store::open(&db).unwrap();
        let (mark, high) = store
            .with_conn(|c| Ok((setting(c, SYNCED_TO)?.unwrap(), high_water(c)?)))
            .unwrap();
        assert_eq!(mark, high);
        assert_eq!(store.with_conn(needs_sync).unwrap(), Sync::Done);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn two_rows_of_one_project_that_disagree_are_synced_once() {
        let _disk = crate::store::writing_stores();
        let dir = temp_dir("tie");
        let root = repo(&dir.join("r"));
        fs::create_dir_all(root.join("sub")).unwrap();
        let db = dir.join("harness.sqlite");
        let conn = legacy_db(&db);
        // Two versions keyed the one repo two ways, in the same second.
        add_plugin_session(&conn, &s(&root), "a", 50);
        add_plugin_session(&conn, &s(&root.join("sub")), "b", 50);
        drop(conn);
        let store = Store::open(&db).unwrap();
        assert_eq!(store.with_conn(needs_sync).unwrap(), Sync::Done);
        // The row under the project's own key wins the tie.
        let session: String = store
            .with_conn(|c| {
                Ok(c.query_row("SELECT session_id FROM project_sessions", [], |r| r.get(0))?)
            })
            .unwrap();
        assert_eq!(session, "a");
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_session_in_a_parent_folder_is_not_the_repos_session() {
        let _disk = crate::store::writing_stores();
        let dir = temp_dir("parentrow");
        let root = repo(&dir.join("r"));
        let store = Store::open(&dir.join("harness.sqlite")).unwrap();
        // A session started in the plain folder above the repo.
        crate::plugin_state::activate(&store, &dir, "parent").unwrap();
        for at in [root.clone(), PathBuf::from(key_for(&root))] {
            assert!(crate::plugin_state::get(&store, &at).unwrap().is_none());
            assert!(!crate::plugin_state::deactivate(&store, &at).unwrap());
            assert!(!crate::plugin_state::clear_edit(&store, &at).unwrap());
            assert!(crate::plugin_state::grant_edit(&store, &at, "handoff", "p1", None).is_err());
        }
        // The parent's session is untouched.
        let row = crate::plugin_state::get(&store, &dir).unwrap().unwrap();
        assert_eq!(row.session_id, "parent");
        assert!(row.active);
        assert_eq!(row.edit_grant_part_id, None);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn workspace_concepts_uses_the_events_index_unless_a_session_moved() {
        let store = Store::open_in_memory().unwrap();
        let plan = |moved: bool| -> String {
            store
                .with_conn(|c| {
                    let sql = format!(
                        "EXPLAIN QUERY PLAN {}",
                        Store::workspace_concepts_sql(moved)
                    );
                    let mut stmt = c.prepare(&sql)?;
                    let rows = stmt.query_map(params!["/w"], |r| r.get::<_, String>(3))?;
                    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?.join("\n"))
                })
                .unwrap()
        };
        let fast = plan(false);
        assert!(fast.contains("idx_events_concept "), "{fast}");
        assert!(!fast.contains("SCAN e"), "{fast}");
    }

    #[test]
    fn enough_space_wants_twice_the_store() {
        assert!(crate::store::enough_space(100, 200));
        assert!(!crate::store::enough_space(100, 199));
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_copy_that_cannot_be_recorded_is_not_retried_by_the_same_process() {
        let _disk = crate::store::writing_stores();
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("unrecorded");
        let w = repo(&dir.join("w"));
        let db = dir.join("harness.sqlite");
        drop(Store::open(&db).unwrap());
        let conn = Connection::open(&db).unwrap();
        for t in PROJECT_TABLES.iter().chain(&["settings"]) {
            conn.execute(&format!("DROP TABLE {t}"), []).unwrap();
        }
        add_event(&conn, &s(&w), "s1", "x", "pass", 1);
        drop(conn);
        // The copy fails (a folder is in its place) and the store can't
        // be written to keep the time of the failure.
        let backup = crate::paths::pre_projects_backup(&db);
        fs::create_dir_all(backup.join("in-the-way")).unwrap();
        fs::set_permissions(&db, fs::Permissions::from_mode(0o444)).unwrap();
        let writable = Connection::open(&db)
            .unwrap()
            .execute_batch("CREATE TABLE probe (x)")
            .is_ok();
        if !writable {
            drop(Store::open(&db).unwrap());
            fs::remove_dir_all(&backup).unwrap();
            // The way is clear now, but this process doesn't try again
            // until the hour is up.
            drop(Store::open(&db).unwrap());
            assert!(!backup.exists());
        }
        fs::set_permissions(&db, fs::Permissions::from_mode(0o644)).unwrap();
        fs::remove_dir_all(&dir).ok();
    }
}
