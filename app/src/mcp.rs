//! Stdio MCP (Model Context Protocol) JSON-RPC 2.0 server (`pathfinder mcp`).
//!
//! Speaks newline-delimited JSON-RPC 2.0 on stdin/stdout, keeping all logs and
//! diagnostics strictly on stderr so stdout remains pure JSON-RPC frames.

use std::io::{self, BufRead, Write};
use std::path::PathBuf;

use anyhow::Result;
use serde_json::{Value, json};

use crate::tool_api::{self, ToolContext};

const SUPPORTED_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
const DEFAULT_VERSION: &str = "2024-11-05";

/// Runs the stdio MCP server for `workspace`.
pub async fn run(workspace: PathBuf) -> Result<()> {
    let ctx = ToolContext::system(workspace)?;
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut out = stdout.lock();
    run_io(&ctx, stdin.lock(), &mut out).await
}

/// Drives the MCP JSON-RPC loop over arbitrary `BufRead` / `Write` streams.
pub async fn run_io<R: BufRead, W: Write>(
    ctx: &ToolContext,
    mut reader: R,
    writer: &mut W,
) -> Result<()> {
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
        if let Some(resp) = handle_line(ctx, trimmed).await {
            serde_json::to_writer(&mut *writer, &resp)?;
            writer.write_all(b"\n")?;
            writer.flush()?;
        }
    }
    Ok(())
}

/// Processes a single JSON-RPC 2.0 frame, returning `None` for notifications.
pub async fn handle_line(ctx: &ToolContext, line: &str) -> Option<Value> {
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
            match tool_api::call_tool(ctx, name, arguments).await {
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
        let ctx = ToolContext::with_runtime(rt, store, dir.clone()).unwrap();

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
        run_io(&ctx, Cursor::new(input.as_bytes()), &mut out)
            .await
            .unwrap();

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

        std::fs::remove_dir_all(&dir).ok();
    }
}
