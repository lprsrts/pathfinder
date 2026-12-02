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

use crate::mcp_view;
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
    /// The harness can show MCP Apps pages (see `mcp_view`).
    pub shows_views: bool,
}

impl Default for Connection {
    fn default() -> Self {
        Self {
            harness: None,
            started: Instant::now(),
            tool_calls: 0,
            sessions: BTreeSet::new(),
            shows_views: false,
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
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let result = run_io(
        &ctx,
        io::BufReader::new(io::stdin()),
        &mut out,
        stop_signal(),
    )
    .await;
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

/// Resolves when the harness asks the server to stop. Harnesses often
/// signal instead of closing stdin (Codex sends SIGTERM, then SIGKILL two
/// seconds later), and the default action would kill the process before
/// `closed` runs.
async fn stop_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let kinds = [
            SignalKind::terminate(),
            SignalKind::interrupt(),
            SignalKind::hangup(),
        ];
        let mut streams = Vec::new();
        for kind in kinds {
            match signal(kind) {
                Ok(s) => streams.push(s),
                Err(e) => tracing::debug!("listening for a stop signal: {e}"),
            }
        }
        if streams.is_empty() {
            return std::future::pending().await;
        }
        let waits = streams.iter_mut().map(|s| Box::pin(s.recv()));
        futures_util::future::select_all(waits).await;
    }
    #[cfg(not(unix))]
    {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Drives the MCP JSON-RPC loop over arbitrary `BufRead` / `Write` streams
/// until the reader ends or `stop` resolves; returns what the connection
/// did.
pub async fn run_io<R, W>(
    ctx: &ToolContext,
    reader: R,
    writer: &mut W,
    stop: impl Future<Output = ()>,
) -> Result<Connection>
where
    R: BufRead + Send + 'static,
    W: Write,
{
    let mut conn = Connection::default();
    let mut lines = read_lines(reader);
    let mut stop = std::pin::pin!(stop);
    loop {
        // A stop wins over frames still queued: the harness is going away.
        let line = tokio::select! {
            biased;
            () = &mut stop => break,
            line = lines.recv() => line,
        };
        let Some(line) = line else { break };
        let line = line?;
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

/// Reads `reader` line by line on its own thread, so waiting for the
/// next frame never blocks the wait for a stop signal.
fn read_lines<R: BufRead + Send + 'static>(
    reader: R,
) -> tokio::sync::mpsc::UnboundedReceiver<io::Result<String>> {
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        for line in reader.lines() {
            let failed = line.is_err();
            if tx.send(line).is_err() || failed {
                break;
            }
        }
    });
    rx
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
            conn.shows_views = mcp_view::host_supports(&params);
            let mut capabilities = json!({"tools": {"listChanged": false}});
            if conn.shows_views {
                mcp_view::advertise(&mut capabilities);
            }
            json_rpc_ok(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": capabilities,
                    "serverInfo": {
                        "name": "pathfinder",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            )
        }
        "ping" => json_rpc_ok(id, json!({})),
        "tools/list" => {
            let mut tools = tool_api::tool_definitions();
            if conn.shows_views {
                tools = mcp_view::tool_definitions(tools);
            }
            json_rpc_ok(id, json!({ "tools": tools }))
        }
        "resources/list" if conn.shows_views => json_rpc_ok(id, mcp_view::resources_list()),
        "resources/templates/list" if conn.shows_views => {
            json_rpc_ok(id, json!({"resourceTemplates": []}))
        }
        "resources/read" if conn.shows_views => {
            let uri = params.get("uri").and_then(Value::as_str).unwrap_or("");
            match mcp_view::resource_read(uri) {
                Some(r) => json_rpc_ok(id, r),
                None => json_rpc_error(id, -32002, &format!("resource not found: {uri}")),
            }
        }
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
            // The page's own call: not the agent's, so it isn't counted.
            if conn.shows_views && name == mcp_view::TOOL {
                return Some(json_rpc_ok(id, mcp_view::call(ctx, &arguments)));
            }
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
        let conn = run_io(
            &ctx,
            Cursor::new(input.into_bytes()),
            &mut out,
            std::future::pending(),
        )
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

    /// Runs `frames` through a fresh server in `dir` and returns the replies.
    async fn replies(dir: &std::path::Path, frames: &[Value]) -> (Connection, Vec<Value>) {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let rt =
            Arc::new(Runtime::new(store.clone(), Arc::new(NoEngine)).with_config(empty_config));
        let ctx = ToolContext::with_runtime(rt, store, dir.to_path_buf()).unwrap();
        let input: String = frames.iter().map(|f| f.to_string() + "\n").collect();
        let mut out = Vec::new();
        let conn = run_io(
            &ctx,
            Cursor::new(input.into_bytes()),
            &mut out,
            std::future::pending(),
        )
        .await
        .unwrap();
        let replies = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        (conn, replies)
    }

    fn init(capabilities: Value) -> Value {
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":capabilities,"clientInfo":{"name":"test"}}})
    }

    fn call(id: u32, name: &str, arguments: Value) -> Value {
        json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":name,"arguments":arguments}})
    }

    #[tokio::test]
    async fn a_host_without_mcp_apps_sees_no_view() {
        let (_, r) = replies(
            &std::env::temp_dir(),
            &[
                init(json!({})),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
                json!({"jsonrpc":"2.0","id":3,"method":"resources/list"}),
                call(4, mcp_view::TOOL, json!({})),
            ],
        )
        .await;
        assert!(r[0]["result"]["capabilities"].get("resources").is_none());
        assert!(r[0]["result"]["capabilities"].get("extensions").is_none());
        let tools = r[1]["result"]["tools"].as_array().unwrap();
        assert_eq!(tools, &tool_api::tool_definitions());
        assert_eq!(r[2]["error"]["code"], -32601);
        assert_eq!(r[3]["result"]["isError"], true);
    }

    #[tokio::test]
    async fn an_mcp_apps_host_gets_the_session_view() {
        let dir = std::env::temp_dir().join(format!("pf-view-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let ui = json!({"extensions": {"io.modelcontextprotocol/ui": {"mimeTypes": ["text/html;profile=mcp-app"]}}});
        let (conn, r) = replies(
            &dir,
            &[
                init(ui),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
                json!({"jsonrpc":"2.0","id":3,"method":"resources/list"}),
                json!({"jsonrpc":"2.0","id":4,"method":"resources/read","params":{"uri":mcp_view::URI}}),
                json!({"jsonrpc":"2.0","id":5,"method":"resources/read","params":{"uri":"ui://other"}}),
                call(6, mcp_view::TOOL, json!({})),
                call(7, "pathfinder_session", json!({"action": "start", "goal": "Learn optics"})),
                call(8, "pathfinder_map", json!({
                    "action": "set",
                    "brief": "One part.",
                    "concepts": [{"id": "snell", "label": "Snell's law", "domain": "optics"}],
                    "parts": [
                        {"id": "refr", "title": "Refraction", "concepts": ["snell"]},
                        {"id": "lens", "title": "Lenses", "depends_on": ["refr"], "concepts": ["snell"]}
                    ]
                })),
                call(9, "pathfinder_record_event", json!({"kind": "log_entry", "part_id": "refr", "text": "Light bends toward the normal in glass; they think it speeds up there."})),
                call(10, "pathfinder_check_start", json!({
                    "part_id": "refr",
                    "subagent": true,
                    "candidate": "The angle grows in the denser medium.",
                    "flawed": true,
                    "key_reason": "HIDDEN-KEY: it shrinks."
                })),
                call(11, mcp_view::TOOL, json!({})),
                json!({"jsonrpc":"2.0","id":12,"method":"resources/templates/list"}),
                call(13, "pathfinder_check_judge", json!({
                    "subagent": true,
                    "user_judgment": "Looks right to me.",
                    "pass": false,
                    "feedback": "It shrinks.",
                    "misconception": "Light speeds up in glass."
                })),
                call(14, mcp_view::TOOL, json!({})),
                call(15, "pathfinder_check_start", json!({
                    "part_id": "refr",
                    "subagent": true,
                    "candidate": "Light keeps its speed in glass.",
                    "flawed": true,
                    "key_reason": "SECOND-KEY: it slows down."
                })),
                call(16, mcp_view::TOOL, json!({})),
                call(17, "pathfinder_session", json!({"action": "end"})),
                call(18, mcp_view::TOOL, json!({})),
            ],
        )
        .await;
        assert!(conn.shows_views);
        assert_eq!(r[0]["result"]["capabilities"]["resources"], json!({}));
        assert_eq!(
            r[0]["result"]["capabilities"]["extensions"],
            json!({"io.modelcontextprotocol/ui": {}})
        );

        let tools = r[1]["result"]["tools"].as_array().unwrap();
        let linked: Vec<&str> = tools
            .iter()
            .filter(|t| t["_meta"]["ui"]["resourceUri"] == mcp_view::URI)
            .filter(|t| t["_meta"]["ui/resourceUri"] == mcp_view::URI)
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(
            linked,
            ["pathfinder_session", "pathfinder_map", mcp_view::TOOL]
        );
        let view_tool = tools.iter().find(|t| t["name"] == mcp_view::TOOL).unwrap();
        assert_eq!(view_tool["_meta"]["ui"]["visibility"], json!(["app"]));
        // Every listed tool tells the host what it does, the page's too.
        for tool in tools {
            let a = &tool["annotations"];
            assert!(a["title"].is_string(), "{} has no title", tool["name"]);
            assert!(a["readOnlyHint"].is_boolean(), "{}", tool["name"]);
        }
        assert_eq!(view_tool["annotations"]["readOnlyHint"], true);
        assert_eq!(view_tool["annotations"]["openWorldHint"], false);

        assert_eq!(r[2]["result"]["resources"][0]["uri"], mcp_view::URI);
        let page = &r[3]["result"]["contents"][0];
        assert_eq!(page["mimeType"], "text/html;profile=mcp-app");
        let html = page["text"].as_str().unwrap();
        for needed in [
            "ui/initialize",
            "ui/notifications/initialized",
            "ui/notifications/tool-result",
            mcp_view::TOOL,
        ] {
            assert!(html.contains(needed), "page lacks {needed}");
        }
        assert!(!html.contains("innerHTML"));
        assert_eq!(r[4]["error"]["code"], -32002);

        assert_eq!(r[5]["result"]["structuredContent"]["has_session"], false);

        assert_eq!(r[9]["result"]["isError"], false, "{}", r[9]);
        let view = &r[10]["result"]["structuredContent"];
        assert_eq!(view["goal"], "Learn optics");
        assert_eq!(view["active_part"], "refr");
        assert_eq!(view["parts"][0]["title"], "Refraction");
        // Notes can name the belief a check embodies, so they stay out of
        // the data until the verdict.
        assert_eq!(view["parts"][0]["log"], json!([]));
        assert_eq!(view["parts"][0]["log_count"], 0);
        assert_eq!(view["parts"][0]["has_log"], true);
        assert!(!r[10].to_string().contains("speeds up"));
        assert_eq!(view["concepts"][0]["label"], "Snell's law");
        assert_eq!(view["check_waiting"], true);
        assert_eq!(view["check_waiting_part"], "refr");
        assert_eq!(view["checks"], json!([]));
        assert!(!r[10].to_string().contains("HIDDEN-KEY"));
        assert!(!r[10].to_string().contains("grows in the denser"));
        assert_eq!(r[11]["result"]["resourceTemplates"], json!([]));

        // After the verdict: the failed check in the history, and the
        // misconception it showed in plain words.
        assert_eq!(r[12]["result"]["isError"], false, "{}", r[12]);
        let view = &r[13]["result"]["structuredContent"];
        assert_eq!(view["check_waiting"], false);
        assert_eq!(view["parts"][0]["log_count"], 1);
        assert_eq!(
            view["parts"][0]["log"],
            json!(["Light bends toward the normal in glass; they think it speeds up there."])
        );
        let checks = view["checks"].as_array().unwrap();
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0]["kind"], "check");
        assert_eq!(checks[0]["passed"], false);
        assert_eq!(checks[0]["concepts"], json!(["snell"]));
        // Lenses rests on Snell's law too, but the check was on Refraction.
        assert_eq!(checks[0]["part"], "refr");
        assert_eq!(checks[0]["this_session"], true);
        assert_eq!(view["concepts"][0]["state"], "shaky");
        assert_eq!(
            view["concepts"][0]["open_misconceptions"],
            json!(["Light speeds up in glass."])
        );

        // A new check on the same concept may embody that misconception,
        // so it stays out of the view until the verdict.
        let view = &r[15]["result"]["structuredContent"];
        assert_eq!(view["check_waiting"], true);
        assert!(view["concepts"][0].get("withheld").is_none());
        assert_eq!(view["concepts"][0]["open_misconceptions"], json!([]));
        assert_eq!(view["parts"][0]["log"], json!([]));
        assert!(!r[15].to_string().contains("speeds up"));
        assert!(!r[15].to_string().contains("SECOND-KEY"));
        assert_eq!(view["ended"], false);
        let view = &r[17]["result"]["structuredContent"];
        assert_eq!(view["has_session"], true);
        assert_eq!(view["ended"], true);
        // The page's calls aren't the agent's.
        assert_eq!(conn.tool_calls, 7);

        std::fs::remove_dir_all(&dir).ok();
    }

    /// A reader that gives one line, then waits forever like an open stdin.
    struct OpenStdin(Cursor<Vec<u8>>);
    impl io::Read for OpenStdin {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match self.0.read(buf)? {
                0 => loop {
                    std::thread::park();
                },
                n => Ok(n),
            }
        }
    }

    /// Collects what the server writes and says when the first reply is out.
    struct Replies {
        out: Vec<u8>,
        first: Option<tokio::sync::oneshot::Sender<()>>,
    }
    impl Write for Replies {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.out.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            if let Some(tx) = self.first.take() {
                let _ = tx.send(());
            }
            Ok(())
        }
    }

    #[tokio::test]
    async fn a_stop_ends_the_connection_while_stdin_stays_open() {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let rt =
            Arc::new(Runtime::new(store.clone(), Arc::new(NoEngine)).with_config(empty_config));
        let ctx = ToolContext::with_runtime(rt, store, std::env::temp_dir()).unwrap();
        let init = json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"clientInfo":{"name":"codex-mcp-client"}}}).to_string() + "\n";
        let reader = io::BufReader::new(OpenStdin(Cursor::new(init.into_bytes())));
        let (replied, first_reply) = tokio::sync::oneshot::channel();
        let mut out = Replies {
            out: Vec::new(),
            first: Some(replied),
        };
        // The stop comes once initialize is answered, while stdin stays open.
        let stop = async {
            let _ = first_reply.await;
        };

        let conn =
            tokio::time::timeout(Duration::from_secs(5), run_io(&ctx, reader, &mut out, stop))
                .await
                .expect("the stop ends the loop")
                .unwrap();
        assert_eq!(conn.harness, Some(Harness::Codex));
        assert_eq!(String::from_utf8(out.out).unwrap().lines().count(), 1);
    }
}
