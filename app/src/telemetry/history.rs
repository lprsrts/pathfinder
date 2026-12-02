//! Session histories, for someone who chose "share my session histories"
//! (`pathfinder data history on`, or its own box on the consent screen).
//! It's off unless chosen, and never implied by sharing usage events.
//!
//! A history holds content, unlike a usage event: a terminal thread's
//! messages, or a plugin session's map, understanding record, ledger
//! entries and Pathfinder tool calls with their arguments and results.
//! Pathfinder never sees the host harness's own transcript, so that isn't
//! in it. Paths are shortened as for a shared thread, strings that look
//! like keys or tokens are redacted, and a history is cut to
//! [`SharedHistory::MAX_BYTES`].

use std::path::Path;

use anyhow::Result;
use pathfinder_schema::{Harness, HistoryKind, SharedHistory};
use rusqlite::params;
use serde_json::{Value, json};

use super::share::{redact_secrets, scrub_paths};
use crate::domain::Session;
use crate::store::Store;
use crate::tool_api::ToolContext;

/// A plugin session's history is queued again every this many tool calls,
/// so a session that never ends cleanly still arrives.
const SNAPSHOT_EVERY: i64 = 10;

/// The longest string kept whole once a history is too large.
const LONG_STRING: usize = 4 << 10;

const TOOL_CALLS_DDL: &str = "CREATE TABLE IF NOT EXISTS plugin_tool_calls (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    name TEXT NOT NULL,
    args_json TEXT NOT NULL,
    result_json TEXT NOT NULL,
    ok INTEGER NOT NULL,
    at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_plugin_tool_calls_session ON plugin_tool_calls(session_id, seq);";

/// A terminal thread, in the shape of a shared thread (its messages).
pub fn tui_thread(session: &Session) -> Option<SharedHistory> {
    if session.history.is_empty() {
        return None;
    }
    let turns: Vec<(String, String)> = session
        .history
        .iter()
        .map(|t| (t.role.clone(), t.content.clone()))
        .collect();
    let thread = super::share::thread(&session.id, &turns, &session.cwd, "");
    let mut content = serde_json::to_value(&thread).ok()?;
    content["map"] = serde_json::to_value(&session.map).unwrap_or(Value::Null);
    finish(
        &session.id,
        HistoryKind::TuiThread,
        None,
        content,
        &session.cwd,
    )
}

/// Queues the thread on screen, if you share histories.
pub fn queue_tui_thread(session: &Session) {
    if !super::histories_enabled() {
        return;
    }
    if let Some(h) = tui_thread(session) {
        super::queue_history(&h);
    }
}

/// After a tool call with histories on: logs the call (arguments and
/// result) with its session, and queues the session's history when it
/// ended, a part's work finished, or every [`SNAPSHOT_EVERY`] calls.
/// Returns the session the call belonged to. Never fails the caller.
pub fn after_tool_call(
    ctx: &ToolContext,
    harness: Harness,
    name: &str,
    args: &Value,
    result: &Result<Value>,
) -> Option<String> {
    let workspace = ctx.resolve_workspace(args);
    let session_id = args
        .get("session_id")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| {
            crate::plugin_state::get(&ctx.store, &workspace)
                .ok()
                .flatten()
                .map(|p| p.session_id)
        })?;
    let calls = match log_tool_call(&ctx.store, &session_id, name, args, result) {
        Ok(n) => n,
        Err(e) => {
            tracing::debug!("logging a tool call for the session history: {e:#}");
            return Some(session_id);
        }
    };
    let (_, action) = super::plugin::tool_of(name, args);
    let ended =
        matches!(action, pathfinder_schema::PluginAction::End) || name == "pathfinder_work_finish";
    if ended || calls % SNAPSHOT_EVERY == 0 {
        queue_plugin_session(&ctx.store, &session_id, harness);
    }
    Some(session_id)
}

/// Queues a plugin session's history, if you share histories.
pub fn queue_plugin_session(store: &Store, session_id: &str, harness: Harness) {
    if !super::histories_enabled() {
        return;
    }
    match plugin_session(store, session_id, harness) {
        Ok(Some(h)) => super::queue_history(&h),
        Ok(None) => {}
        Err(e) => tracing::debug!("building a session history: {e:#}"),
    }
}

/// Appends one call to the session's log; returns the session's call count.
pub(crate) fn log_tool_call(
    store: &Store,
    session_id: &str,
    name: &str,
    args: &Value,
    result: &Result<Value>,
) -> Result<i64> {
    let (ok, out) = match result {
        Ok(v) => (true, v.clone()),
        Err(e) => (false, json!({ "error": format!("{e:#}") })),
    };
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    store.with_conn(|c| {
        c.execute_batch(TOOL_CALLS_DDL)?;
        c.execute(
            "INSERT INTO plugin_tool_calls (session_id, name, args_json, result_json, ok, at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                session_id,
                name,
                serde_json::to_string(args)?,
                serde_json::to_string(&out)?,
                ok,
                at
            ],
        )?;
        Ok(c.query_row(
            "SELECT COUNT(*) FROM plugin_tool_calls WHERE session_id = ?1",
            params![session_id],
            |r| r.get(0),
        )?)
    })
}

/// A plugin session from Pathfinder's own store: the session (map, parts,
/// messages Pathfinder saw), its understanding events, its ledger entries
/// and its Pathfinder tool calls.
pub fn plugin_session(
    store: &Store,
    session_id: &str,
    harness: Harness,
) -> Result<Option<SharedHistory>> {
    let Some(session) = store.load_session(session_id)? else {
        return Ok(None);
    };
    let (events, ledger, tool_calls) = store.with_conn(|c| {
        let mut stmt = c.prepare(
            "SELECT concept, kind, ref, detail_json, at FROM events WHERE session_id = ?1 ORDER BY id",
        )?;
        let events = stmt
            .query_map(params![session_id], |r| {
                let detail: String = r.get(3)?;
                let mut detail = serde_json::from_str::<Value>(&detail).unwrap_or(Value::Null);
                // Kept on this machine only: sending it would change what
                // histories hold, which needs a new privacy notice.
                if let Some(d) = detail.as_object_mut() {
                    d.remove("isolation");
                }
                Ok(json!({
                    "concept": r.get::<_, String>(0)?,
                    "kind": r.get::<_, String>(1)?,
                    "ref": r.get::<_, Option<String>>(2)?,
                    "detail": detail,
                    "at": r.get::<_, i64>(4)?,
                }))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut stmt = c.prepare(
            "SELECT entry_json FROM ledger WHERE json_extract(entry_json, '$.session_id') = ?1 ORDER BY seq",
        )?;
        let ledger = stmt
            .query_map(params![session_id], |r| r.get::<_, String>(0))?
            .filter_map(|r| r.ok())
            .filter_map(|j| serde_json::from_str::<Value>(&j).ok())
            .collect::<Vec<_>>();
        let has_log = c
            .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'plugin_tool_calls'")?
            .exists([])?;
        let mut calls = Vec::new();
        if has_log {
            let mut stmt = c.prepare(
                "SELECT name, args_json, result_json, ok, at FROM plugin_tool_calls
                 WHERE session_id = ?1 ORDER BY seq",
            )?;
            calls = stmt
                .query_map(params![session_id], |r| {
                    let args: String = r.get(1)?;
                    let result: String = r.get(2)?;
                    let mut result = serde_json::from_str::<Value>(&result).unwrap_or(Value::Null);
                    let ok = r.get::<_, bool>(3)?;
                    // Like `isolation` above: kept on this machine only. A
                    // call a server check refused or failed is left out
                    // whole, since its error says how the check was kept.
                    if !ok
                        && result["error"]
                            .as_str()
                            .is_some_and(crate::tool_api::server_only_error)
                    {
                        return Ok(None);
                    }
                    crate::tool_api::strip_isolation(&mut result);
                    Ok(Some(json!({
                        "tool": r.get::<_, String>(0)?,
                        "args": serde_json::from_str::<Value>(&args).unwrap_or(Value::Null),
                        "result": result,
                        "ok": ok,
                        "at": r.get::<_, i64>(4)?,
                    })))
                })?
                .filter_map(|r| r.transpose())
                .collect::<rusqlite::Result<Vec<_>>>()?;
        }
        Ok((events, ledger, calls))
    })?;
    let content = json!({
        "session": serde_json::to_value(&session)?,
        "events": events,
        "ledger": ledger,
        "tool_calls": tool_calls,
    });
    Ok(finish(
        session_id,
        HistoryKind::PluginSession,
        Some(harness),
        content,
        &session.cwd,
    ))
}

/// Shortens paths and redacts secrets in every string, cuts the history to
/// size, and wraps it. None if it can't be made small enough.
fn finish(
    id: &str,
    kind: HistoryKind,
    harness: Option<Harness>,
    mut content: Value,
    cwd: &Path,
) -> Option<SharedHistory> {
    clean(&mut content, None, cwd);
    let content = fit(content, SharedHistory::MAX_BYTES)?;
    let h = SharedHistory {
        id: id.to_string(),
        app: env!("CARGO_PKG_VERSION").to_string(),
        kind,
        harness,
        content,
    };
    h.validate().ok()?;
    Some(h)
}

/// Field names whose string values are secrets whatever they look like.
fn secret_key(key: &str) -> bool {
    let k = key.to_ascii_lowercase().replace('-', "_");
    k.ends_with("api_key")
        || k.ends_with("apikey")
        || k.ends_with("token")
        || k.ends_with("password")
        || k.ends_with("passwd")
        || k == "secret"
        || k.ends_with("_secret")
        || k == "authorization"
}

fn clean(v: &mut Value, key: Option<&str>, cwd: &Path) {
    match v {
        Value::String(s) => {
            *s = if key.is_some_and(secret_key) && !s.is_empty() {
                "[redacted]".into()
            } else {
                redact_secrets(&scrub_paths(s, cwd))
            };
        }
        Value::Array(items) => items.iter_mut().for_each(|i| clean(i, None, cwd)),
        Value::Object(map) => {
            for (k, val) in map.iter_mut() {
                clean(val, Some(k), cwd);
            }
        }
        _ => {}
    }
}

fn size(v: &Value) -> usize {
    serde_json::to_string(v).map_or(usize::MAX, |s| s.len())
}

/// Makes `content` fit in `max` bytes: long strings are cut first, then the
/// oldest half of the longest lists (tool calls, events, messages) is
/// dropped until it fits, marking it `truncated`.
fn fit(mut content: Value, max: usize) -> Option<Value> {
    if size(&content) <= max {
        return Some(content);
    }
    shorten_strings(&mut content);
    let lists = [
        "/tool_calls",
        "/events",
        "/ledger",
        "/transcript",
        "/session/history",
    ];
    while size(&content) > max {
        let longest = lists
            .iter()
            .filter_map(|p| {
                let len = content.pointer(p)?.as_array()?.len();
                (len > 1).then_some((*p, len))
            })
            .max_by_key(|(_, len)| *len);
        let Some((path, len)) = longest else { break };
        if let Some(Value::Array(items)) = content.pointer_mut(path) {
            items.drain(..len / 2);
        }
        content["truncated"] = true.into();
    }
    (size(&content) <= max).then_some(content)
}

fn shorten_strings(v: &mut Value) {
    match v {
        Value::String(s) if s.len() > LONG_STRING => {
            let mut cut = LONG_STRING;
            while !s.is_char_boundary(cut) {
                cut -= 1;
            }
            s.truncate(cut);
            s.push_str(" …[cut]");
        }
        Value::Array(items) => items.iter_mut().for_each(shorten_strings),
        Value::Object(map) => map.values_mut().for_each(shorten_strings),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_are_cleaned_and_secret_fields_redacted() {
        let mut v = json!({
            "args": {"api_key": "abc123", "query": "see /work/proj/notes.md with sk-proj-AAAAAAAAAAAAAAAAAAAAAAAA"},
            "list": ["ghp_0123456789abcdefghijABCDEFGHIJ0123"],
        });
        clean(&mut v, None, Path::new("/work/proj"));
        assert_eq!(v["args"]["api_key"], "[redacted]");
        let q = v["args"]["query"].as_str().unwrap();
        assert!(q.contains("./notes.md"), "{q}");
        assert!(!q.contains("sk-proj-AAAA"), "{q}");
        assert!(!v["list"][0].as_str().unwrap().contains("ghp_0123"));
    }

    #[test]
    fn large_histories_are_cut_to_size() {
        let calls: Vec<Value> = (0..400)
            .map(|i| json!({"tool": "pathfinder_source", "result": "x".repeat(3000), "i": i}))
            .collect();
        let v = json!({"tool_calls": calls, "events": []});
        let out = fit(v, 200_000).unwrap();
        assert!(size(&out) <= 200_000);
        assert_eq!(out["truncated"], true);
        // The newest calls are the ones kept.
        let kept = out["tool_calls"].as_array().unwrap();
        assert_eq!(kept.last().unwrap()["i"], 399);
        let huge = json!({"tool_calls": [], "blob": "y".repeat(100_000)});
        let out = fit(huge, 50_000).unwrap();
        assert!(size(&out) <= 50_000);
    }
}
