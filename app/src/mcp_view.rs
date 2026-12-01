//! The session view for MCP Apps hosts (such as Claude Desktop and VS Code): an
//! HTML page the host shows inline next to `pathfinder_session` and
//! `pathfinder_map` results, so a harness user can see the map, their log
//! entries and their checks instead of only what the agent says about
//! them.
//!
//! Only hosts that announce MCP Apps support in `initialize` get any of
//! this. Everyone else sees the same tools as before, so the tool list
//! sent with every model request doesn't grow.

use serde_json::{Value, json};

use crate::tool_api::{self, ToolContext};

/// The MCP Apps extension's identifier and its HTML content type.
const EXTENSION: &str = "io.modelcontextprotocol/ui";
const MIME: &str = "text/html;profile=mcp-app";

pub const URI: &str = "ui://pathfinder/session.html";
/// The tool the page calls to load what it shows. Hosts keep it out of
/// the agent's tool list (visibility `app`).
pub const TOOL: &str = "pathfinder_view";

/// The tools whose results the page is shown with.
const WITH_VIEW: &[&str] = &["pathfinder_session", "pathfinder_map"];

const PAGE: &str = include_str!("mcp_view.html");

/// Whether the host's `initialize` params say it can show MCP Apps pages.
pub fn host_supports(params: &Value) -> bool {
    params
        .pointer("/capabilities/extensions")
        .and_then(|e| e.get(EXTENSION))
        .and_then(|ui| ui.get("mimeTypes"))
        .and_then(Value::as_array)
        .is_some_and(|types| types.iter().any(|t| t.as_str() == Some(MIME)))
}

/// `defs` with the page linked from the tools it belongs to, plus the
/// page's own tool.
pub fn tool_definitions(mut defs: Vec<Value>) -> Vec<Value> {
    for def in &mut defs {
        if WITH_VIEW.contains(&def["name"].as_str().unwrap_or("")) {
            def["_meta"] = json!({"ui": {"resourceUri": URI}});
        }
    }
    defs.push(json!({
        "name": TOOL,
        "description": "The session view's data: the map, log entries and check results.",
        "inputSchema": {
            "type": "object",
            "properties": {"workspace": {"type": "string"}, "session_id": {"type": "string"}}
        },
        "_meta": {"ui": {"resourceUri": URI, "visibility": ["app"]}}
    }));
    defs
}

pub fn resources_list() -> Value {
    json!({
        "resources": [{
            "uri": URI,
            "name": "session",
            "description": "The map, log entries and checks of the Pathfinder session.",
            "mimeType": MIME
        }]
    })
}

/// The page for `uri`, or None for any other URI.
pub fn resource_read(uri: &str) -> Option<Value> {
    (uri == URI).then(|| {
        json!({
            "contents": [{
                "uri": URI,
                "mimeType": MIME,
                "text": PAGE,
                "_meta": {"ui": {"prefersBorder": true}}
            }]
        })
    })
}

/// The page's tool call: what it shows, as JSON text for hosts that only
/// pass `content` on, and as `structuredContent` for the page.
pub fn call(ctx: &ToolContext, args: &Value) -> Value {
    let view = tool_api::session_view(ctx, args);
    json!({
        "content": [{"type": "text", "text": view.to_string()}],
        "structuredContent": view,
        "isError": false
    })
}
