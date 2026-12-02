//! Shared SQLite state for cross-harness plugin sessions (`plugin_sessions`).
//!
//! Coordinates active Pathfinder sessions and explicit edit grants (`handoff` /
//! `delegate`) between the MCP/CLI tool server and cross-harness hooks.

use std::path::Path;

use anyhow::{Result, bail};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

use crate::store::Store;
use crate::understanding;

pub const CREATE_TABLE_SQL: &str = r#"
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
"#;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginSession {
    pub workspace_root: String,
    pub session_id: String,
    pub active: bool,
    pub edit_grant_kind: Option<String>,
    pub edit_grant_part_id: Option<String>,
    pub edit_grant_base_tree: Option<String>,
    pub edit_grant_granted_at: Option<i64>,
    pub updated_at: i64,
}

pub fn ensure_table_conn(conn: &Connection) -> Result<()> {
    conn.execute_batch(CREATE_TABLE_SQL)?;
    Ok(())
}

pub fn ensure_table(store: &Store) -> Result<()> {
    store.with_conn(ensure_table_conn)
}

fn row_to_plugin_session(row: &rusqlite::Row<'_>) -> rusqlite::Result<PluginSession> {
    Ok(PluginSession {
        workspace_root: row.get(0)?,
        session_id: row.get(1)?,
        active: row.get::<_, i64>(2)? != 0,
        edit_grant_kind: row.get(3)?,
        edit_grant_part_id: row.get(4)?,
        edit_grant_base_tree: row.get(5)?,
        edit_grant_granted_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

pub fn get_by_key_conn(conn: &Connection, workspace_root: &str) -> Result<Option<PluginSession>> {
    ensure_table_conn(conn)?;
    let row = conn
        .query_row(
            "SELECT workspace_root, session_id, active, edit_grant_kind, edit_grant_part_id, \
             edit_grant_base_tree, edit_grant_granted_at, updated_at \
             FROM plugin_sessions WHERE workspace_root = ?1",
            params![workspace_root],
            row_to_plugin_session,
        )
        .optional()?;
    Ok(row)
}

/// The row the hooks find for `workspace`: the first of their candidates
/// with an active session, else the one under its key. An older version
/// may have keyed it by a subfolder (when git wasn't there to find the
/// repo), and the server must see and change the row the hooks gate by.
fn row_key(conn: &Connection, workspace: &Path) -> Result<String> {
    ensure_table_conn(conn)?;
    let mut stmt =
        conn.prepare("SELECT 1 FROM plugin_sessions WHERE workspace_root = ?1 AND active = 1")?;
    for candidate in crate::hook::workspace_candidates(workspace) {
        if stmt.exists(params![candidate])? {
            return Ok(candidate);
        }
    }
    Ok(crate::project::key_for(workspace))
}

pub fn get(store: &Store, workspace: &Path) -> Result<Option<PluginSession>> {
    store.with_conn(|conn| get_by_key_conn(conn, &row_key(conn, workspace)?))
}

/// Runs `f` in one immediate transaction, so the row hooks read and its
/// project copy change together (a hook never sees one without the other)
/// and making the project can't race another process making it. `f` gets
/// the row's key and its folder, looked up before the write lock is taken.
/// A new session goes under the folder's key; a change goes to the row the
/// hooks read (see `row_key`).
fn write<T>(
    store: &Store,
    workspace: &Path,
    new: bool,
    f: impl FnOnce(&Connection, &str, &crate::project::Folder) -> Result<T>,
) -> Result<T> {
    store.with_conn(|conn| {
        ensure_table_conn(conn)?;
        let (key, folder) = if new {
            let folder = crate::project::locate(workspace);
            (folder.key.clone(), folder)
        } else {
            let key = row_key(conn, workspace)?;
            let folder = crate::project::locate(Path::new(&key));
            (key, folder)
        };
        let tx =
            rusqlite::Transaction::new_unchecked(conn, rusqlite::TransactionBehavior::Immediate)?;
        let out = f(&tx, &key, &folder)?;
        tx.commit()?;
        Ok(out)
    })
}

pub fn activate(store: &Store, workspace: &Path, session_id: &str) -> Result<PluginSession> {
    let now = understanding::now();
    write(store, workspace, true, |conn, key, folder| {
        conn.execute(
            r#"
            INSERT INTO plugin_sessions (
                workspace_root, session_id, active,
                edit_grant_kind, edit_grant_part_id, edit_grant_base_tree, edit_grant_granted_at,
                updated_at
            )
            VALUES (?1, ?2, 1, NULL, NULL, NULL, NULL, ?3)
            ON CONFLICT(workspace_root) DO UPDATE SET
                session_id = excluded.session_id,
                active = 1,
                edit_grant_kind = CASE
                    WHEN plugin_sessions.session_id = excluded.session_id THEN plugin_sessions.edit_grant_kind
                    ELSE NULL
                END,
                edit_grant_part_id = CASE
                    WHEN plugin_sessions.session_id = excluded.session_id THEN plugin_sessions.edit_grant_part_id
                    ELSE NULL
                END,
                edit_grant_base_tree = CASE
                    WHEN plugin_sessions.session_id = excluded.session_id THEN plugin_sessions.edit_grant_base_tree
                    ELSE NULL
                END,
                edit_grant_granted_at = CASE
                    WHEN plugin_sessions.session_id = excluded.session_id THEN plugin_sessions.edit_grant_granted_at
                    ELSE NULL
                END,
                updated_at = excluded.updated_at
            "#,
            params![key, session_id, now],
        )?;
        crate::project::mirror_plugin_session(conn, key, folder)?;
        Ok(get_by_key_conn(conn, key)?.expect("plugin_session inserted"))
    })
}

pub fn deactivate(store: &Store, workspace: &Path) -> Result<bool> {
    let now = understanding::now();
    write(store, workspace, false, |conn, key, folder| {
        let changed = conn.execute(
            "UPDATE plugin_sessions \
             SET active = 0, edit_grant_kind = NULL, edit_grant_part_id = NULL, \
                 edit_grant_base_tree = NULL, edit_grant_granted_at = NULL, updated_at = ?2 \
             WHERE workspace_root = ?1",
            params![key, now],
        )?;
        if changed > 0 {
            crate::project::mirror_plugin_session(conn, key, folder)?;
        }
        Ok(changed > 0)
    })
}

pub fn grant_edit(
    store: &Store,
    workspace: &Path,
    kind: &str,
    part_id: &str,
    base_tree: Option<&str>,
) -> Result<PluginSession> {
    if !matches!(kind, "handoff" | "delegate") {
        bail!("invalid edit grant kind `{kind}`; expected `handoff` or `delegate`");
    }
    let now = understanding::now();
    write(store, workspace, false, |conn, key, folder| {
        let changed = conn.execute(
            "UPDATE plugin_sessions \
             SET active = 1, edit_grant_kind = ?2, edit_grant_part_id = ?3, \
                 edit_grant_base_tree = ?4, edit_grant_granted_at = ?5, updated_at = ?5 \
             WHERE workspace_root = ?1",
            params![key, kind, part_id, base_tree, now],
        )?;
        if changed == 0 {
            bail!(
                "no Pathfinder plugin session exists for workspace `{key}`; call pathfinder_session_start first"
            );
        }
        crate::project::mirror_plugin_session(conn, key, folder)?;
        Ok(get_by_key_conn(conn, key)?.expect("plugin_session updated"))
    })
}

pub fn clear_edit(store: &Store, workspace: &Path) -> Result<bool> {
    let now = understanding::now();
    write(store, workspace, false, |conn, key, folder| {
        let changed = conn.execute(
            "UPDATE plugin_sessions \
             SET edit_grant_kind = NULL, edit_grant_part_id = NULL, \
                 edit_grant_base_tree = NULL, edit_grant_granted_at = NULL, updated_at = ?2 \
             WHERE workspace_root = ?1",
            params![key, now],
        )?;
        if changed > 0 {
            crate::project::mirror_plugin_session(conn, key, folder)?;
        }
        Ok(changed > 0)
    })
}

/// Returns true if the given session has at least one active (unretired) secret.
pub fn has_active_secret(store: &Store, session_id: &str) -> Result<bool> {
    store.with_conn(|conn| {
        let exists: bool = conn
            .prepare("SELECT 1 FROM secrets WHERE session_id = ?1 AND status = 'active' LIMIT 1")?
            .exists(params![session_id])?;
        Ok(exists)
    })
}

/// Returns active (unretired) secret ids only (never payloads) for `session_id`.
pub fn active_secret_ids(store: &Store, session_id: &str) -> Result<Vec<String>> {
    store.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id FROM secrets WHERE session_id = ?1 AND status = 'active' ORDER BY created_at, id",
        )?;
        let rows = stmt.query_map(params![session_id], |row| row.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::Secret;

    #[test]
    fn lifecycle_activate_grant_clear_deactivate() {
        let store = Store::open_in_memory().unwrap();
        ensure_table(&store).unwrap();
        let dir =
            std::env::temp_dir().join(format!("pf-plugin-state-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();

        assert!(get(&store, &dir).unwrap().is_none());

        let s = activate(&store, &dir, "sess-1").unwrap();
        assert!(s.active);
        assert_eq!(s.session_id, "sess-1");
        assert!(s.edit_grant_kind.is_none());

        let granted = grant_edit(&store, &dir, "handoff", "part-a", Some("abc123")).unwrap();
        assert_eq!(granted.edit_grant_kind.as_deref(), Some("handoff"));
        assert_eq!(granted.edit_grant_part_id.as_deref(), Some("part-a"));
        assert_eq!(granted.edit_grant_base_tree.as_deref(), Some("abc123"));
        assert!(granted.edit_grant_granted_at.is_some());

        // Re-activating the same session keeps its grant; switching sessions clears it.
        let same = activate(&store, &dir, "sess-1").unwrap();
        assert_eq!(same.edit_grant_kind.as_deref(), Some("handoff"));

        let switched = activate(&store, &dir, "sess-2").unwrap();
        assert_eq!(switched.session_id, "sess-2");
        assert!(switched.edit_grant_kind.is_none());

        // Invalid grant kind is rejected.
        assert!(grant_edit(&store, &dir, "yolo", "part-a", None).is_err());

        grant_edit(&store, &dir, "delegate", "part-b", None).unwrap();
        assert!(clear_edit(&store, &dir).unwrap());
        let after_clear = get(&store, &dir).unwrap().unwrap();
        assert!(after_clear.active);
        assert!(after_clear.edit_grant_kind.is_none());

        assert!(deactivate(&store, &dir).unwrap());
        let after_deact = get(&store, &dir).unwrap().unwrap();
        assert!(!after_deact.active);
        assert!(after_deact.edit_grant_kind.is_none());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn active_secret_tracks_open_and_retired_secrets() {
        let store = Store::open_in_memory().unwrap();
        assert!(!has_active_secret(&store, "sess-1").unwrap());

        let sec = Secret::candidate_key("cand", false, "flaw", 0);
        store.add_secret("sess-1", &sec).unwrap();
        assert!(has_active_secret(&store, "sess-1").unwrap());
        assert_eq!(
            active_secret_ids(&store, "sess-1").unwrap(),
            vec![sec.id.clone()]
        );

        store.retire_secret(&sec.id).unwrap();
        assert!(!has_active_secret(&store, "sess-1").unwrap());
        assert!(active_secret_ids(&store, "sess-1").unwrap().is_empty());
    }
}
