//! Stdio MCP (Model Context Protocol) JSON-RPC 2.0 server (`pathfinder mcp`).
//!
//! Speaks newline-delimited JSON-RPC 2.0 on stdin/stdout, keeping all logs and
//! diagnostics strictly on stderr so stdout remains pure JSON-RPC frames.
//!
//! With usage events on, the server counts its tool calls and its
//! connection (which harness, how long, how many calls). It is the one
//! long-lived plugin process, so it also uploads: once at start (what
//! hooks and `pathfinder tool` queued since), every few minutes, and on
//! the way out. It also runs the daily check for a new version, so a
//! session start can tell a harness user about it.

use std::collections::BTreeSet;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::Result;
use pathfinder_schema::{Event, Harness, Surface, ToolVia};
use serde_json::{Value, json};

use crate::telemetry;
use crate::tool_api::{self, ToolContext};

/// How long a tool call may wait for the outbox before its event is
/// dropped: the server answers the harness first.
const OUTBOX_WAIT: Duration = Duration::from_millis(250);

/// One harness connection: who it is and what it did.
#[derive(Debug)]
pub struct Connection {
    /// From `initialize`; None until then.
    pub harness: Option<Harness>,
    pub started: Instant,
    pub tool_calls: u32,
    /// Sessions the calls touched, for their histories on the way out.
    pub sessions: BTreeSet<String>,
}

impl Default for Connection {
    fn default() -> Self {
        Self {
            harness: None,
            started: Instant::now(),
            tool_calls: 0,
            sessions: BTreeSet::new(),
        }
    }
}

impl Connection {
    fn harness(&self) -> Harness {
        self.harness.unwrap_or(Harness::Other)
    }
}

const SUPPORTED_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
const DEFAULT_VERSION: &str = "2024-11-05";

/// Runs the stdio MCP server for `workspace`.
pub async fn run(workspace: PathBuf) -> Result<()> {
    let ctx = ToolContext::system(workspace)?;
    if telemetry::init_quick(&crate::config::Config::load().db_path, OUTBOX_WAIT) {
        telemetry::spawn_uploader_from(true);
    }
    // The same daily check as the TUI's; a session start reads what it found.
    tokio::spawn(crate::update::available());
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let result = run_io(&ctx, stdin.lock(), &mut out).await;
    if let Ok(conn) = &result {
        closed(&ctx, conn);
    }
    let _ = tokio::time::timeout(telemetry::FLUSH_ON_EXIT, telemetry::flush()).await;
    result.map(|_| ())
}

/// The harness hung up: counts the connection and queues the histories of
/// the sessions it touched (both only if you share them).
fn closed(ctx: &ToolContext, conn: &Connection) {
    let Some(harness) = conn.harness else { return };
    telemetry::emit(Event::PluginSessionEnd {
        harness,
        secs: conn.started.elapsed().as_secs(),
        tool_calls: conn.tool_calls,
    });
    for id in &conn.sessions {
        telemetry::history::queue_plugin_session(&ctx.store, id, harness);
    }
}

/// Drives the MCP JSON-RPC loop over arbitrary `BufRead` / `Write` streams;
/// returns what the connection did.
pub async fn run_io<R: BufRead, W: Write>(
    ctx: &ToolContext,
    mut reader: R,
    writer: &mut W,
) -> Result<Connection> {
    let mut conn = Connection::default();
    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(resp) = handle_line(ctx, &mut conn, trimmed).await {
            serde_json::to_writer(&mut *writer, &resp)?;
            writer.write_all(b"\n")?;
            writer.flush()?;
        }
    }
    Ok(conn)
}

/// Processes a single JSON-RPC 2.0 frame, returning `None` for notifications.
pub async fn handle_line(ctx: &ToolContext, conn: &mut Connection, line: &str) -> Option<Value> {
    let req: Value = match serde_json::from_str(line) {
        Ok(v) => v,
        Err(e) => {
            return Some(json_rpc_error(
                Value::Null,
                -32700,
                &format!("parse error: {e}"),
            ));
        }
    };

    let id = req.get("id").cloned();
    let Some(method) = req.get("method").and_then(Value::as_str) else {
        return id.map(|id| json_rpc_error(id, -32600, "invalid request: missing method"));
    };
    let params = req.get("params").cloned().unwrap_or_else(|| json!({}));

    // Notifications carry no `id` and must not receive a response.
    if id.is_none() {
        tracing::debug!(method, "received MCP notification");
        return None;
    }
    let id = id.unwrap();

    let resp = match method {
        "initialize" => {
            let requested = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_VERSION);
            let version = if SUPPORTED_VERSIONS.contains(&requested) {
                requested
            } else {
                DEFAULT_VERSION
            };
            // Only the harness's kind is kept, from the name it gives.
            let harness = telemetry::plugin::harness_from_client(
                params
                    .pointer("/clientInfo/name")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            );
            if conn.harness.is_none() {
                telemetry::emit(Event::SessionStart {
                    surface: Surface::Plugin(harness),
                });
            }
            conn.harness = Some(harness);
            json_rpc_ok(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {
                        "tools": {
                            "listChanged": false
                        }
                    },
                    "serverInfo": {
                        "name": "pathfinder",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            )
        }
        "ping" => json_rpc_ok(id, json!({})),
        "tools/list" => json_rpc_ok(
            id,
            json!({
                "tools": tool_api::tool_definitions()
            }),
        ),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Some(json_rpc_error(
                    id,
                    -32602,
                    "invalid params: missing tool `name`",
                ));
            };
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            conn.tool_calls += 1;
            let for_history = telemetry::histories_enabled().then(|| arguments.clone());
            let result =
                telemetry::plugin::call_tool(ctx, name, arguments, conn.harness(), ToolVia::Mcp)
                    .await;
            if let Some(args) = for_history
                && let Some(id) = session_of(ctx, &args)
            {
                conn.sessions.insert(id);
            }
            match result {
                Ok(value) => {
                    let text =
                        serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
                    json_rpc_ok(
                        id,
                        json!({
                            "content": [
                                {
                                    "type": "text",
                                    "text": text
                                }
                            ],
                            "isError": false
                        }),
                    )
                }
                Err(e) => {
                    let err_text = serde_json::to_string_pretty(&json!({
                        "error": format!("{e:#}")
                    }))
                    .unwrap_or_else(|_| format!("{e:#}"));
                    json_rpc_ok(
                        id,
                        json!({
                            "content": [
                                {
                                    "type": "text",
                                    "text": err_text
                                }
                            ],
                            "isError": true
                        }),
                    )
                }
            }
        }
        other => json_rpc_error(id, -32601, &format!("method not found: {other}")),
    };

    Some(resp)
}

/// The Pathfinder session a call's arguments point at, if any.
fn session_of(ctx: &ToolContext, args: &Value) -> Option<String> {
    if let Some(id) = args.get("session_id").and_then(Value::as_str) {
        return Some(id.to_string());
    }
    crate::plugin_state::get(&ctx.store, &ctx.resolve_workspace(args))
        .ok()
        .flatten()
        .map(|p| p.session_id)
}

fn json_rpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn json_rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::Arc;

    use anyhow::bail;
    use futures_util::future::BoxFuture;

    use super::*;
    use crate::config::Config;
    use crate::engine::{Engine, EngineRequest, StreamSink};
    use crate::runtime::Runtime;
    use crate::store::Store;

    struct NoEngine;
    impl Engine for NoEngine {
        fn run_text<'a>(
            &'a self,
            _req: &'a EngineRequest,
            _sink: StreamSink,
        ) -> BoxFuture<'a, Result<String>> {
            Box::pin(async { bail!("no engine") })
        }
    }

    fn empty_config() -> Config {
        Config {
            models: vec![],
            discover: false,
            ..Config::default()
        }
    }

    #[tokio::test]
    async fn mcp_handles_initialize_notification_list_and_call() {
        let dir = std::env::temp_dir().join(format!("pf-mcp-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Arc::new(Store::open_in_memory().unwrap());
        let rt =
            Arc::new(Runtime::new(store.clone(), Arc::new(NoEngine)).with_config(empty_config));
        let ctx = ToolContext::with_runtime(rt, store.clone(), dir.clone()).unwrap();

        let input = [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}}).to_string(),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string(),
            json!({"jsonrpc":"2.0","id":2,"method":"ping"}).to_string(),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}).to_string(),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"pathfinder_session_start","arguments":{"goal":"Study Maxwell"}}}).to_string(),
            json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"pathfinder_record_event","arguments":{"kind":"pass","concept":"c"}}}).to_string(),
            json!({"jsonrpc":"2.0","id":6,"method":"unknown/method"}).to_string(),
        ]
        .join("\n")
            + "\n";

        let mut out = Vec::new();
        let conn = run_io(&ctx, Cursor::new(input.as_bytes()), &mut out)
            .await
            .unwrap();
        // The harness is known from `initialize`; both tool calls count.
        assert_eq!(conn.harness, Some(Harness::Other));
        assert_eq!(conn.tool_calls, 2);

        let output_str = String::from_utf8(out).unwrap();
        let responses: Vec<Value> = output_str
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        // 6 responses (notification produces no response).
        assert_eq!(responses.len(), 6);

        assert_eq!(responses[0]["id"], 1);
        assert_eq!(responses[0]["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(responses[0]["result"]["serverInfo"]["name"], "pathfinder");

        assert_eq!(responses[1]["id"], 2);
        assert_eq!(responses[1]["result"], json!({}));

        assert_eq!(responses[2]["id"], 3);
        assert_eq!(
            responses[2]["result"]["tools"].as_array().unwrap().len(),
            11
        );

        assert_eq!(responses[3]["id"], 4);
        assert_eq!(responses[3]["result"]["isError"], false);
        let start_payload: Value = serde_json::from_str(
            responses[3]["result"]["content"][0]["text"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(start_payload["active"], true);
        assert_eq!(start_payload["goal"], "Study Maxwell");

        // Tool error returns isError: true rather than JSON-RPC protocol error.
        assert_eq!(responses[4]["id"], 5);
        assert_eq!(responses[4]["result"]["isError"], true);

        // Unknown method returns JSON-RPC -32601 error.
        assert_eq!(responses[5]["id"], 6);
        assert_eq!(responses[5]["error"]["code"], -32601);

        // A plugin session's history: the session, its tool calls with their
        // arguments, paths shortened and secrets redacted.
        let session = crate::plugin_state::get(&store, &dir).unwrap().unwrap();
        let id = session.session_id;
        // The workspace as the session stores it (resolved: Windows' temp
        // folder can come as an 8.3 short name like RUNNER~1), as an agent
        // would pass it back.
        let root = session.workspace_root;
        let args = json!({"action": "find", "query": format!("{root}/notes.md"), "api_key": "abc123secret"});
        crate::telemetry::history::log_tool_call(
            &store,
            &id,
            "pathfinder_source",
            &args,
            &Ok(json!({"note": "token=supersecretvalue"})),
        )
        .unwrap();
        let h = crate::telemetry::history::plugin_session(&store, &id, Harness::Codex)
            .unwrap()
            .unwrap();
        assert_eq!(h.kind, pathfinder_schema::HistoryKind::PluginSession);
        assert_eq!(h.harness, Some(Harness::Codex));
        assert_eq!(h.content["session"]["goal"], "Study Maxwell");
        let call = &h.content["tool_calls"][0];
        assert_eq!(call["tool"], "pathfinder_source");
        assert_eq!(call["args"]["api_key"], "[redacted]");
        assert_eq!(call["args"]["query"], "./notes.md");
        assert!(!call["result"].to_string().contains("supersecretvalue"));
        assert!(!h.content.to_string().contains(&root));

        std::fs::remove_dir_all(&dir).ok();
    }
}
