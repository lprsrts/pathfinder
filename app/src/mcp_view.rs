//! The session view for MCP Apps hosts (such as Codex, Claude Desktop and VS
//! Code): an HTML page the host shows next to `pathfinder_session` and
//! `pathfinder_map` results, so a harness user sees where they are on the
//! map, what they've shown and what's still shaky, how their checks went
//! and what to do next, instead of only what the agent says about them.
//!
//! Only hosts that announce MCP Apps support in `initialize` get any of
//! this. Everyone else sees the same tools as before, so the tool list
//! sent with every model request doesn't grow.

use serde_json::{Value, json};

use crate::tool_api::{self, Effect, Host, Reach, ToolContext};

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

/// The server's side of the extension in its `initialize` result. The spec
/// asks servers to declare it, and a host may wait for that before showing
/// any page.
pub fn advertise(capabilities: &mut Value) {
    capabilities["resources"] = json!({});
    capabilities["extensions"] = json!({ EXTENSION: {} });
}

/// `defs` with the page linked from the tools it belongs to, plus the
/// page's own tool. The flat `ui/resourceUri` key is the one hosts read
/// before the extension's first stable version. A host that reads only that
/// key may ignore `visibility` and offer the page's tool to the agent too;
/// that's harmless (it gets no key, and nothing a waiting check hides), but
/// the agent's calls to it then go uncounted, like the page's.
pub fn tool_definitions(mut defs: Vec<Value>) -> Vec<Value> {
    for def in &mut defs {
        if WITH_VIEW.contains(&def["name"].as_str().unwrap_or("")) {
            def["_meta"] = json!({"ui": {"resourceUri": URI}, "ui/resourceUri": URI});
        }
    }
    defs.push(json!({
        "name": TOOL,
        "annotations": tool_api::annotations("Session view", Effect::Reads, Reach::Local),
        "description": "The session view's data: the map, concepts, log entries and check history.",
        "inputSchema": {
            "type": "object",
            "properties": {"workspace": {"type": "string"}, "session_id": {"type": "string"}}
        },
        "_meta": {"ui": {"resourceUri": URI, "visibility": ["app"]}, "ui/resourceUri": URI}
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
/// `checks_here` tells the page whether this host may run checks at all
/// (see `tool_api::Host`; a host without subagents may when the server
/// writes checks with its own model), so it doesn't send people to one that
/// would be refused.
pub fn call(ctx: &ToolContext, host: Host, args: &Value) -> Value {
    let mut view = tool_api::session_view(ctx, args);
    view["checks_here"] = json!(host != Host::WithoutSubagents || ctx.server_checks_ready());
    json!({
        "content": [{"type": "text", "text": view.to_string()}],
        "structuredContent": view,
        "isError": false
    })
}
