//! Usage events from Pathfinder used inside other harnesses: the MCP
//! server, `pathfinder tool`, the hooks, setup and doctor. Like every
//! usage event they are names from closed sets, counts and timings: never
//! a tool's arguments or results, a path, a prompt or a concept.

use std::time::Instant;

use anyhow::Result;
use pathfinder_schema::{Event, Harness, PluginAction, PluginTool, ToolError, ToolVia};
use serde_json::Value;

use crate::tool_api::{self, Host, ToolContext};

/// The harness behind an MCP client, from the `clientInfo.name` it sends
/// with `initialize` (e.g. `claude-code`, `claude-ai`, `codex-mcp-client`).
pub fn harness_from_client(name: &str) -> Harness {
    let n = name.trim().to_ascii_lowercase();
    if n.contains("claude") {
        // Claude Desktop introduces itself as `claude-ai`.
        if n.contains("desktop") || n == "claude-ai" {
            Harness::ClaudeDesktop
        } else {
            Harness::Claude
        }
    } else if n.contains("codex") {
        Harness::Codex
    } else if n.contains("cursor") {
        Harness::Cursor
    } else if n.contains("gemini") {
        Harness::Gemini
    } else if n.contains("antigravity") {
        Harness::Antigravity
    } else if n.contains("opencode") {
        Harness::Opencode
    } else if n == "pi" || n.starts_with("pi-") {
        Harness::Pi
    } else {
        Harness::Other
    }
}

/// A harness named on the command line (`pathfinder hook <harness>`, a
/// setup target), by the names those commands accept.
pub fn harness_from_name(name: &str) -> Harness {
    match name.trim().to_ascii_lowercase().as_str() {
        "claude" | "claude-code" => Harness::Claude,
        "claude-desktop" | "claudedesktop" | "claude_desktop" => Harness::ClaudeDesktop,
        "codex" => Harness::Codex,
        "cursor" => Harness::Cursor,
        "gemini" | "gemini-cli" => Harness::Gemini,
        "antigravity" | "agy" => Harness::Antigravity,
        "opencode" => Harness::Opencode,
        "pi" | "pi-coding-agent" => Harness::Pi,
        _ => Harness::Other,
    }
}

/// `PATHFINDER_HARNESS`, when a plugin sets it: OpenCode's plugin and Pi's
/// extension run `pathfinder hook claude`, so the argument alone can't
/// tell them apart.
pub fn harness_override() -> Option<Harness> {
    crate::envvar::get("PATHFINDER_HARNESS")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(|v| harness_from_name(&v))
}

/// The harness running `pathfinder tool`: the override, else Claude Code
/// (which marks its commands with `CLAUDECODE`), else unknown.
pub fn harness_from_env() -> Harness {
    if let Some(h) = harness_override() {
        return h;
    }
    if crate::envvar::get_os("CLAUDECODE").is_some() {
        return Harness::Claude;
    }
    Harness::Other
}

/// The tool and action a call chose, from its name and selector argument.
pub fn tool_of(name: &str, args: &Value) -> (PluginTool, PluginAction) {
    let selector = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .map(|s| action_of(&s.trim().to_ascii_lowercase()))
            .unwrap_or(PluginAction::None)
    };
    use PluginAction as A;
    use PluginTool as T;
    match name {
        "pathfinder_session" => (T::Session, selector("action")),
        "pathfinder_map" => (T::Map, selector("action")),
        "pathfinder_source" => (T::Source, selector("action")),
        "pathfinder_report" => (T::Report, selector("view")),
        "pathfinder_work_begin" => (T::WorkBegin, selector("kind")),
        "pathfinder_record_event" => (T::RecordEvent, A::None),
        "pathfinder_check_start" => (T::CheckStart, A::None),
        "pathfinder_check_secret_for_judge" => (T::CheckSecretForJudge, A::None),
        "pathfinder_check_judge" => (T::CheckJudge, A::None),
        "pathfinder_gate_check" => (T::GateCheck, A::None),
        "pathfinder_work_finish" => (T::WorkFinish, A::None),
        // The names from 0.5, with the action each one stands for.
        "pathfinder_session_start" => (T::Legacy, A::Start),
        "pathfinder_session_end" => (T::Legacy, A::End),
        "pathfinder_session_status" => (T::Legacy, A::Status),
        "pathfinder_map_set" => (T::Legacy, A::Set),
        "pathfinder_map_change" => (T::Legacy, A::Change),
        "pathfinder_part_focus" => (T::Legacy, A::Focus),
        "pathfinder_source_find" => (T::Legacy, A::Find),
        "pathfinder_source_open" => (T::Legacy, A::Open),
        "pathfinder_source_verify_quotes" => (T::Legacy, A::Verify),
        "pathfinder_web_search" => (T::Legacy, A::Web),
        "pathfinder_why" => (T::Legacy, A::Why),
        "pathfinder_handoff_begin" => (T::Legacy, A::Handoff),
        "pathfinder_delegate_begin" => (T::Legacy, A::Delegate),
        "pathfinder_coverage" => (T::Legacy, A::Coverage),
        _ => (T::Other, A::None),
    }
}

fn action_of(s: &str) -> PluginAction {
    use PluginAction as A;
    match s {
        "" => A::None,
        "start" => A::Start,
        "status" => A::Status,
        "end" => A::End,
        "set" => A::Set,
        "change" => A::Change,
        "focus" => A::Focus,
        "find" => A::Find,
        "open" => A::Open,
        "verify" => A::Verify,
        "web" => A::Web,
        "why" => A::Why,
        "coverage" => A::Coverage,
        "handoff" => A::Handoff,
        "delegate" => A::Delegate,
        _ => A::Other,
    }
}

/// A failed call's error as a class. The message itself is never sent: it
/// can hold paths and names.
pub fn error_of(err: &anyhow::Error) -> ToolError {
    if let Some(e) = err.chain().find_map(|c| c.downcast_ref::<reqwest::Error>()) {
        return if e.is_timeout() {
            ToolError::Timeout
        } else {
            ToolError::Network
        };
    }
    let text = format!("{err:#}").to_ascii_lowercase();
    if text.contains("timed out") {
        ToolError::Timeout
    } else if text.contains("no pathfinder session")
        || text.contains("session_start first")
        || text.contains("no active session")
    {
        ToolError::NoSession
    } else if text.contains("not found")
        || text.contains("unknown part")
        || text.contains("unknown session")
        || text.contains("no pending candidate")
    {
        ToolError::NotFound
    } else if text.contains("is required")
        || text.contains("unknown")
        || text.contains("invalid")
        || text.contains("must ")
        || text.contains("expected")
        || text.contains("parsing")
    {
        ToolError::BadInput
    } else {
        ToolError::Other
    }
}

/// Runs a Pathfinder tool for `harness` and counts it: the tool, its
/// action, whether it worked and how long it took. With session histories
/// on, the call (arguments and result) also joins the session's history.
pub async fn call_tool(
    ctx: &ToolContext,
    host: Host,
    name: &str,
    args: Value,
    harness: Harness,
    via: ToolVia,
) -> Result<Value> {
    let (tool, action) = tool_of(name, &args);
    let for_history = super::histories_enabled().then(|| args.clone());
    let started = Instant::now();
    let result = tool_api::call_tool_on(ctx, host, name, args).await;
    super::emit(Event::ToolCall {
        harness,
        via,
        tool,
        action,
        error: result.as_ref().err().map(error_of),
        ms: started.elapsed().as_millis() as u64,
    });
    if let Some(args) = for_history {
        super::history::after_tool_call(ctx, harness, name, &args, &result);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn clients_map_to_harnesses() {
        assert_eq!(harness_from_client("claude-code"), Harness::Claude);
        assert_eq!(harness_from_client("claude-ai"), Harness::ClaudeDesktop);
        assert_eq!(harness_from_client("codex-mcp-client"), Harness::Codex);
        assert_eq!(harness_from_client("cursor-vscode"), Harness::Cursor);
        assert_eq!(
            harness_from_client("gemini-cli-mcp-client"),
            Harness::Gemini
        );
        assert_eq!(harness_from_client("opencode"), Harness::Opencode);
        assert_eq!(harness_from_client("my own thing"), Harness::Other);
        assert_eq!(harness_from_name("agy"), Harness::Antigravity);
        assert_eq!(harness_from_name("pi"), Harness::Pi);
    }

    #[test]
    fn tools_and_actions_are_named_from_closed_sets() {
        assert_eq!(
            tool_of("pathfinder_session", &json!({"action": "Start"})),
            (PluginTool::Session, PluginAction::Start)
        );
        assert_eq!(
            tool_of("pathfinder_report", &json!({"view": "coverage"})),
            (PluginTool::Report, PluginAction::Coverage)
        );
        assert_eq!(
            tool_of(
                "pathfinder_source",
                &json!({"action": "my notes on entropy"})
            ),
            (PluginTool::Source, PluginAction::Other)
        );
        assert_eq!(
            tool_of("pathfinder_source_open", &json!({})),
            (PluginTool::Legacy, PluginAction::Open)
        );
        assert_eq!(
            tool_of("rm -rf", &json!({})),
            (PluginTool::Other, PluginAction::None)
        );
    }

    #[test]
    fn errors_become_classes() {
        let e = anyhow::anyhow!("`action` is required");
        assert_eq!(error_of(&e), ToolError::BadInput);
        let e = anyhow::anyhow!(
            "no Pathfinder session exists for workspace `/Users/x`; call pathfinder_session_start first"
        );
        assert_eq!(error_of(&e), ToolError::NoSession);
        let e = anyhow::anyhow!("unknown part `flux`");
        assert_eq!(error_of(&e), ToolError::NotFound);
    }
}
