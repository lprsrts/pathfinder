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

/// Settings keys in the `settings` table.
const MIGRATED_AT: &str = "projects_migrated_at";
const DEFAULT_PROJECT: &str = "default_project";

pub(crate) const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS projects (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL UNIQUE COLLATE NOCASE,
    key TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    last_active INTEGER NOT NULL,
    archived INTEGER NOT NULL DEFAULT 0
);
-- Folders a project is linked to.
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

/// Every distinct scope string the older tables carry.
const SCOPE_STRINGS_SQL: &str = "SELECT workspace AS w FROM events \
    UNION SELECT workspace FROM ledger \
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

/// The one key for a folder: its real path (links resolved through the
/// longest part that still exists), then the enclosing git root, if any.
/// Without a subprocess, so it is cheap enough for every read. A project's
/// `key` is always this function's output, and `key_for(key) == key`.
pub fn key_for(path: &Path) -> String {
    let real = resolve_through_existing_ancestor(path);
    let root = real
        .ancestors()
        .find(|d| d.join(".git").exists())
        .unwrap_or(&real);
    let mut s = root.to_string_lossy().into_owned();
    while s.len() > 1 && (s.ends_with('/') || s.ends_with('\\')) {
        // Keep a Windows drive root like `C:\`.
        if s.len() == 3 && s.as_bytes()[1] == b':' {
            break;
        }
        s.pop();
    }
    s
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
/// first time a key is seen. Variants of one folder land in one project.
pub(crate) fn project_for_key(conn: &Connection, raw: &str) -> Result<Project> {
    if let Some(p) = by_key(conn, raw)? {
        return Ok(p);
    }
    let key = key_for(Path::new(raw));
    let project = match by_key(conn, &key)? {
        Some(p) => p,
        None => create(conn, &key)?,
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

fn create(conn: &Connection, key: &str) -> Result<Project> {
    let id = format!("p_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let name = free_name(conn, &base_name(key))?;
    let now = understanding::now();
    conn.execute(
        "INSERT INTO projects (id, name, key, created_at, last_active) VALUES (?1, ?2, ?3, ?4, ?4)",
        params![id, name, key, now],
    )?;
    conn.execute(
        "INSERT OR IGNORE INTO project_keys (key, project_id) VALUES (?1, ?2)",
        params![key, id],
    )?;
    if linkable(Path::new(key)) {
        conn.execute(
            "INSERT OR IGNORE INTO project_roots (root, project_id, kind) VALUES (?1, ?2, 'linked')",
            params![key, id],
        )?;
    }
    Ok(Project {
        id,
        name,
        key: key.to_string(),
    })
}

/// A folder may be linked as a project's root unless it is the home folder
/// or a filesystem root: those would take in every folder below them once
/// roots are matched by prefix (theory A4).
fn linkable(dir: &Path) -> bool {
    dir.is_dir()
        && dir.parent().is_some()
        && crate::paths::home().is_none_or(|h| dunce::canonicalize(&h).unwrap_or(h) != dir)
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
/// on every open: when nothing is new it only reads.
pub(crate) fn sync(conn: &mut Connection) -> Result<()> {
    conn.execute_batch(SCHEMA)?;
    if !needs_sync(conn)? {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let unlisted: Vec<String> = {
        let mut stmt = tx.prepare(&format!(
            "SELECT w FROM ({SCOPE_STRINGS_SQL}) \
             WHERE w NOT IN (SELECT key FROM project_keys) ORDER BY w"
        ))?;
        stmt.query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?
    };
    for raw in &unlisted {
        project_for_key(&tx, raw)?;
    }
    tx.execute(
        "INSERT OR IGNORE INTO session_projects (session_id, project_id) \
         SELECT s.id, k.project_id FROM sessions s JOIN project_keys k ON k.key = s.cwd",
        [],
    )?;
    tx.execute(
        "INSERT INTO project_sessions (project_id, session_id, active, edit_grant_kind, \
             edit_grant_part_id, edit_grant_base_tree, edit_grant_granted_at, updated_at) \
         SELECT k.project_id, ps.session_id, ps.active, ps.edit_grant_kind, ps.edit_grant_part_id, \
             ps.edit_grant_base_tree, ps.edit_grant_granted_at, ps.updated_at \
         FROM plugin_sessions ps JOIN project_keys k ON k.key = ps.workspace_root \
         WHERE true ORDER BY ps.updated_at \
         ON CONFLICT(project_id) DO UPDATE SET \
             session_id = excluded.session_id, active = excluded.active, \
             edit_grant_kind = excluded.edit_grant_kind, \
             edit_grant_part_id = excluded.edit_grant_part_id, \
             edit_grant_base_tree = excluded.edit_grant_base_tree, \
             edit_grant_granted_at = excluded.edit_grant_granted_at, \
             updated_at = excluded.updated_at \
         WHERE excluded.updated_at > project_sessions.updated_at",
        [],
    )?;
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

fn needs_sync(conn: &Connection) -> Result<bool> {
    if setting(conn, MIGRATED_AT)?.is_none() {
        return Ok(true);
    }
    let unlisted = conn
        .prepare(&format!(
            "SELECT 1 FROM ({SCOPE_STRINGS_SQL}) \
             WHERE w NOT IN (SELECT key FROM project_keys) LIMIT 1"
        ))?
        .exists([])?;
    let sessions = conn
        .prepare(
            "SELECT 1 FROM sessions WHERE id NOT IN (SELECT session_id FROM session_projects) \
             LIMIT 1",
        )?
        .exists([])?;
    let active = conn
        .prepare(
            "SELECT 1 FROM plugin_sessions ps JOIN project_keys k ON k.key = ps.workspace_root \
             LEFT JOIN project_sessions s ON s.project_id = k.project_id \
             WHERE s.project_id IS NULL OR ps.updated_at > s.updated_at LIMIT 1",
        )?
        .exists([])?;
    Ok(unlisted || sessions || active)
}

/// Whether the projects have been set up in this store, so the backup taken
/// before that is no longer needed.
pub(crate) fn migrated(conn: &Connection) -> Result<bool> {
    let has_settings = conn
        .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'settings'")?
        .exists([])?;
    Ok(has_settings && setting(conn, MIGRATED_AT)?.is_some())
}

fn setting(conn: &Connection, k: &str) -> Result<Option<String>> {
    Ok(conn
        .query_row("SELECT v FROM settings WHERE k = ?1", params![k], |r| {
            r.get(0)
        })
        .optional()?)
}

fn set_setting(conn: &Connection, k: &str, v: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO settings (k, v) VALUES (?1, ?2) ON CONFLICT(k) DO UPDATE SET v = excluded.v",
        params![k, v],
    )?;
    Ok(())
}

/// Puts a session in the project of its folder, unless it has one.
pub(crate) fn place_session(conn: &Connection, session_id: &str, cwd: &str) -> Result<()> {
    let placed = conn
        .prepare("SELECT 1 FROM session_projects WHERE session_id = ?1")?
        .exists(params![session_id])?;
    if !placed {
        let project = project_for_key(conn, cwd)?;
        conn.execute(
            "INSERT OR IGNORE INTO session_projects (session_id, project_id) VALUES (?1, ?2)",
            params![session_id, project.id],
        )?;
    }
    Ok(())
}

/// Copies the `plugin_sessions` row for `workspace_root` to its project's
/// `project_sessions` row, so the two stay the same while both are kept.
pub(crate) fn mirror_plugin_session(conn: &Connection, workspace_root: &str) -> Result<()> {
    let project = project_for_key(conn, workspace_root)?;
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

/// The project a call works in: the one it names, else its session's, else
/// the one its folder belongs to (made when the folder is new), else the
/// store's default. An unknown name is an error that lists the names.
pub fn resolve(conn: &Connection, hint: &Hint<'_>) -> Result<Project> {
    if let Some(name) = hint.project {
        if let Some(p) = conn
            .query_row(
                "SELECT id, name, key FROM projects WHERE id = ?1 OR name = ?1",
                params![name],
                row_to_project,
            )
            .optional()?
        {
            return Ok(p);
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
            return Ok(p);
        }
        let cwd: Option<String> = conn
            .query_row("SELECT cwd FROM sessions WHERE id = ?1", params![id], |r| {
                r.get(0)
            })
            .optional()?;
        if let Some(cwd) = cwd {
            place_session(conn, id, &cwd)?;
            return project_for_key(conn, &cwd);
        }
    }
    if let Some(path) = hint.path {
        return project_for_key(conn, &key_for(path));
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
        return Ok(p);
    }
    bail!("there is no project yet")
}

fn names(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt =
        conn.prepare("SELECT name FROM projects WHERE archived = 0 ORDER BY name COLLATE NOCASE")?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The ids of the sessions in a project.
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
    const LEGACY_TABLES: [&str; 8] = [
        "sessions",
        "events",
        "ledger",
        "misconceptions",
        "workspace_concepts",
        "concept_id_map",
        "plugin_sessions",
        "concepts",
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

    /// A store file as an older version left it: the same tables, none of
    /// the project ones.
    fn legacy_db(path: &Path) -> Connection {
        drop(Store::open(path).unwrap());
        let conn = Connection::open(path).unwrap();
        for t in PROJECT_TABLES.iter().chain(&["settings"]) {
            conn.execute(&format!("DROP TABLE {t}"), []).unwrap();
        }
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
        let default = store.resolve_project(&Hint::default()).unwrap();
        assert_eq!(default.id, b.id);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn an_empty_store_gets_no_projects_and_no_copy() {
        let dir = temp_dir("empty");
        let db = dir.join("harness.sqlite");
        let store = Store::open(&db).unwrap();
        assert_eq!(count(&store, "SELECT COUNT(*) FROM projects"), 0);
        assert!(store.with_conn(migrated).unwrap());
        assert!(!crate::paths::pre_projects_backup(&db).exists());
        assert!(store.resolve_project(&Hint::default()).is_err());
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn setting_up_projects_changes_no_older_row_and_runs_once() {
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
        let dir = temp_dir("fold");
        let a = repo(&dir.join("a"));
        let b = dir.join("b");
        fs::create_dir_all(&b).unwrap();
        let gone = s(&dir.join("gone"));
        let workspaces = [s(&a), s(&b), gone.clone(), "/w-legacy".to_string()];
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
        let dir = temp_dir("resolve");
        let a = repo(&dir.join("alpha"));
        let b = repo(&dir.join("beta"));
        let store = Store::open_in_memory().unwrap();
        let mut sb = Session::new("sb".into(), b.clone());
        sb.goal = Some("g".into());
        store.save_session(&sb).unwrap();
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
            .unwrap();
        let pb = project_of(&store, &s(&b));
        assert_eq!(pa.name, "alpha");

        let by_name = store
            .resolve_project(&Hint {
                project: Some("BETA"),
                session_id: Some("nope"),
                path: Some(&a),
            })
            .unwrap();
        assert_eq!(by_name.id, pb.id);
        let by_id = store
            .resolve_project(&Hint {
                project: Some(pa.id.as_str()),
                ..Default::default()
            })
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
            .unwrap();
        assert_eq!(by_session.id, pb.id);
        // Nothing named: no default was ever set in a store made empty.
        assert!(store.resolve_project(&Hint::default()).is_err());
        store
            .with_conn(|c| set_setting(c, DEFAULT_PROJECT, &pa.id))
            .unwrap();
        assert_eq!(store.resolve_project(&Hint::default()).unwrap().id, pa.id);
        fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_active_session_is_kept_in_both_tables() {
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
        fs::remove_dir_all(&dir).ok();
    }
}
