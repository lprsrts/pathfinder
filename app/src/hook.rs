//! Cross-harness lifecycle hook engine (`pathfinder hook <harness>`).
//!
//! Hooks stay completely dormant (fast allow / no-op) during normal coding when
//! no Pathfinder session is active for the workspace in SQLite. Only when a
//! workspace has an active row in `plugin_sessions` do hooks:
//! - Protect Pathfinder's SQLite database, config, and private directories
//!   (`PreToolUse` / `BeforeTool` / `beforeShellExecution` / `beforeReadFile`),
//!   even when an edit grant is active.
//! - Gate workspace file edits and mutating shell commands until the user has
//!   authorized a `/handoff` or `/delegate` (`pathfinder_work_begin`), or
//!   ended the session.
//! - Surface concise, non-blocking provenance reminders on `PostToolUse` when
//!   edits occur under an active edit grant.
//! - Inject concise system/context reminders on `UserPromptSubmit` /
//!   `BeforeAgent` / `beforeSubmitPrompt` when an active secret is waiting or
//!   the user invokes `/tell`, `/why`, `/map`, `/coverage`, `/handoff`, or
//!   `/delegate`.
//!
//! With usage events on, a hook inside an active session also counts its
//! decision (the harness, the step, allow/deny/inject and a reason class),
//! appended to the outbox within a few milliseconds or not at all. Outside
//! a session nothing is recorded, and nothing is ever uploaded from here.

use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use pathfinder_schema::{HookKind, HookReason, HookVerdict};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json};

use crate::config::Config;
use crate::ledger;
use crate::paths::{self, Private};
use crate::project::resolve_through_existing_ancestor;

/// Exact shared DDL for `plugin_sessions` (shared with the MCP/tool server).
pub const PLUGIN_SESSIONS_DDL: &str = r#"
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

const HOOK_USAGE: &str = "Usage:
  pathfinder hook <claude|antigravity|codex|gemini|cursor> [--event <event>]";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Harness {
    Claude,
    Antigravity,
    Codex,
    Gemini,
    Cursor,
}

impl Harness {
    pub fn parse(name: &str) -> Result<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" => Ok(Self::Claude),
            "antigravity" | "agy" => Ok(Self::Antigravity),
            "codex" => Ok(Self::Codex),
            "gemini" | "gemini-cli" => Ok(Self::Gemini),
            "cursor" => Ok(Self::Cursor),
            other => bail!("unknown hook harness `{other}`\n\n{HOOK_USAGE}"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Antigravity => "antigravity",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
            Self::Cursor => "cursor",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookEvent {
    PreToolUse,
    PostToolUse,
    UserPromptSubmit,
    Stop,
    SessionStart,
    Other(String),
}

impl HookEvent {
    fn from_raw(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pretooluse"
            | "pre_tool_use"
            | "beforetool"
            | "before_tool"
            | "beforeshellexecution"
            | "before_shell_execution"
            | "beforereadfile"
            | "before_read_file"
            | "beforemcpexecution"
            | "before_mcp_execution" => Self::PreToolUse,
            "posttooluse"
            | "post_tool_use"
            | "aftertool"
            | "after_tool"
            | "afterfileedit"
            | "after_file_edit"
            | "aftertabfileedit"
            | "after_tab_file_edit"
            | "aftermcpexecution"
            | "after_mcp_execution"
            | "aftershellexecution"
            | "after_shell_execution" => Self::PostToolUse,
            "userpromptsubmit"
            | "user_prompt_submit"
            | "beforeagent"
            | "before_agent"
            | "beforesubmitprompt"
            | "before_submit_prompt"
            | "preinvocation"
            | "pre_invocation" => Self::UserPromptSubmit,
            "stop" | "afteragent" | "after_agent" | "postinvocation" | "post_invocation" => {
                Self::Stop
            }
            "sessionstart" | "session_start" => Self::SessionStart,
            other => Self::Other(other.to_string()),
        }
    }

    fn canonical_name(&self, harness: Harness, raw_event: Option<&str>) -> String {
        if let Some(raw) = raw_event
            && !raw.trim().is_empty()
        {
            return raw.trim().to_string();
        }
        match (harness, self) {
            (Harness::Gemini, Self::PreToolUse) => "BeforeTool".into(),
            (Harness::Gemini, Self::PostToolUse) => "AfterTool".into(),
            (Harness::Gemini, Self::UserPromptSubmit) => "BeforeAgent".into(),
            (Harness::Gemini, Self::Stop) => "AfterAgent".into(),
            (Harness::Antigravity, Self::UserPromptSubmit) => "PreInvocation".into(),
            (Harness::Cursor, Self::PreToolUse) => "preToolUse".into(),
            (Harness::Cursor, Self::PostToolUse) => "afterFileEdit".into(),
            (Harness::Cursor, Self::UserPromptSubmit) => "beforeSubmitPrompt".into(),
            (_, Self::PreToolUse) => "PreToolUse".into(),
            (_, Self::PostToolUse) => "PostToolUse".into(),
            (_, Self::UserPromptSubmit) => "UserPromptSubmit".into(),
            (_, Self::Stop) => "Stop".into(),
            (_, Self::SessionStart) => "SessionStart".into(),
            (_, Self::Other(s)) => s.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookResponse {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: u8,
}

#[derive(Debug, Clone)]
struct ActivePluginSession {
    edit_grant_kind: Option<String>,
    edit_grant_part_id: Option<String>,
    has_active_secret: bool,
}

#[derive(Debug, Clone)]
struct ParsedPayload {
    event: HookEvent,
    raw_event: Option<String>,
    cwd: Option<PathBuf>,
    tool_name: Option<String>,
    tool_input: Value,
    prompt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HookDecision {
    Allow,
    Deny(String),
    InjectContext(String),
}

/// CLI entrypoint for `pathfinder hook <harness> [--event <event>]`.
pub fn run(args: &[String]) -> Result<HookResponse> {
    if args.is_empty() || matches!(args[0].as_str(), "help" | "--help" | "-h") {
        return Ok(HookResponse {
            stdout: format!("{HOOK_USAGE}\n"),
            stderr: String::new(),
            exit_code: 0,
        });
    }

    let mut harness_arg: Option<&str> = None;
    let mut event_override: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--event" | "-e" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    bail!("missing value for --event\n\n{HOOK_USAGE}");
                };
                event_override = Some(val.clone());
            }
            arg if arg.starts_with("--event=") => {
                event_override = Some(arg["--event=".len()..].to_string());
            }
            arg if arg.starts_with('-') => {
                bail!("unknown flag `{arg}`\n\n{HOOK_USAGE}");
            }
            arg => {
                if harness_arg.is_none() {
                    harness_arg = Some(arg);
                } else {
                    bail!("unexpected argument `{arg}`\n\n{HOOK_USAGE}");
                }
            }
        }
        i += 1;
    }

    let harness = Harness::parse(harness_arg.context(format!("missing harness\n\n{HOOK_USAGE}"))?)?;
    let mut stdin_buf = String::new();
    io::stdin()
        .read_to_string(&mut stdin_buf)
        .context("read hook payload from stdin")?;

    let started = std::time::Instant::now();
    let cfg = Config::load();
    let private = paths::private_paths_for(&cfg.db_path);
    let (resp, decided) = evaluate_counted(
        harness,
        event_override.as_deref(),
        &stdin_buf,
        &cfg.db_path,
        &private,
    );
    if let Some(decided) = decided {
        record(
            &decided,
            harness,
            started,
            &cfg.db_path,
            &crate::telemetry::Consent::load(),
        );
    }
    Ok(resp)
}

/// What a hook decided inside an active session, for its usage event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decided {
    pub event: HookKind,
    pub decision: HookVerdict,
    pub reason: Option<HookReason>,
}

/// Counts a decision if `consent` is collecting: appended to the outbox
/// within [`crate::telemetry::QUICK_WAIT`], or skipped. Returns whether it
/// was recorded. Never slows or fails the hook beyond that wait.
pub fn record(
    decided: &Decided,
    harness: Harness,
    started: std::time::Instant,
    db_path: &Path,
    consent: &crate::telemetry::Consent,
) -> bool {
    let harness = crate::telemetry::plugin::harness_override()
        .unwrap_or_else(|| crate::telemetry::plugin::harness_from_name(harness.as_str()));
    crate::telemetry::record_now(
        db_path,
        consent,
        pathfinder_schema::Event::Hook {
            harness,
            event: decided.event,
            decision: decided.decision,
            reason: decided.reason,
            ms: started.elapsed().as_millis() as u64,
        },
        crate::telemetry::QUICK_WAIT,
    )
}

/// Pure, testable evaluation entrypoint for a hook invocation.
pub fn evaluate(
    harness: Harness,
    event_override: Option<&str>,
    stdin_json: &str,
    db_path: &Path,
    private: &Private,
) -> HookResponse {
    evaluate_counted(harness, event_override, stdin_json, db_path, private).0
}

/// [`evaluate`], plus what was decided when a session was active (None
/// in the dormant case, which is never counted).
pub fn evaluate_counted(
    harness: Harness,
    event_override: Option<&str>,
    stdin_json: &str,
    db_path: &Path,
    private: &Private,
) -> (HookResponse, Option<Decided>) {
    let parsed = parse_payload(event_override, stdin_json);
    let cwd = parsed
        .cwd
        .clone()
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default();

    let session = match lookup_active_session(db_path, &cwd) {
        Ok(Some(s)) => s,
        // Fast dormancy path: no active session (or DB doesn't exist yet).
        Ok(None) => return (format_response(harness, &parsed, HookDecision::Allow), None),
        // Never crash a user's coding harness on transient DB/IO hiccups;
        // surface diagnostic on stderr and fail open when lookup itself fails.
        Err(e) => {
            let mut resp = format_response(harness, &parsed, HookDecision::Allow);
            resp.stderr = format!("pathfinder hook warning: {e:#}\n");
            return (resp, None);
        }
    };

    let (decision, reason) = evaluate_active(&parsed, &cwd, &session, private);
    let decided = Decided {
        event: match parsed.event {
            HookEvent::PreToolUse => HookKind::PreTool,
            HookEvent::PostToolUse => HookKind::PostTool,
            HookEvent::UserPromptSubmit => HookKind::Prompt,
            HookEvent::Stop => HookKind::Stop,
            HookEvent::SessionStart => HookKind::SessionStart,
            HookEvent::Other(_) => HookKind::Other,
        },
        decision: match decision {
            HookDecision::Allow => HookVerdict::Allow,
            HookDecision::Deny(_) => HookVerdict::Deny,
            HookDecision::InjectContext(_) => HookVerdict::Inject,
        },
        reason,
    };
    (format_response(harness, &parsed, decision), Some(decided))
}

fn parse_payload(event_override: Option<&str>, stdin_json: &str) -> ParsedPayload {
    let root: Value = serde_json::from_str(stdin_json.trim()).unwrap_or_else(|_| json!({}));

    let raw_event = event_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            first_str(
                &root,
                &[
                    &["hook_event_name"],
                    &["hookEventName"],
                    &["event_name"],
                    &["eventName"],
                    &["event"],
                ],
            )
        });

    let cwd = first_str(
        &root,
        &[
            &["cwd"],
            &["workspace_root"],
            &["workspaceRoot"],
            &["project_dir"],
            &["projectDir"],
        ],
    )
    .or_else(|| {
        first_array_str(
            &root,
            &[
                "workspacePaths",
                "workspace_paths",
                "workspace_roots",
                "workspaceRoots",
            ],
        )
    })
    .map(PathBuf::from);

    let mut tool_name = first_str(
        &root,
        &[
            &["tool_name"],
            &["toolName"],
            &["toolCall", "name"],
            &["tool_call", "name"],
            &["tool"],
        ],
    );

    let mut tool_input = first_value(
        &root,
        &[
            &["tool_input"],
            &["toolInput"],
            &["toolCall", "args"],
            &["tool_call", "args"],
            &["tool_args"],
            &["toolArgs"],
            &["input"],
            &["args"],
        ],
    )
    .unwrap_or_else(|| json!({}));

    // Cursor `beforeShellExecution` / `beforeReadFile` / `afterFileEdit` place
    // fields like `command` and `file_path` at top level without a tool_name.
    if let Some(obj) = root.as_object() {
        let mut merged = tool_input.as_object().cloned().unwrap_or_default();
        for key in [
            "command",
            "CommandLine",
            "file_path",
            "filePath",
            "path",
            "TargetFile",
            "AbsolutePath",
        ] {
            if !merged.contains_key(key)
                && let Some(val) = obj.get(key)
            {
                merged.insert(key.to_string(), val.clone());
            }
        }
        if !merged.is_empty() {
            tool_input = Value::Object(merged);
        }
    }

    let prompt = first_str(
        &root,
        &[
            &["prompt"],
            &["user_prompt"],
            &["userPrompt"],
            &["lastUserInput"],
            &["last_user_input"],
            &["message"],
        ],
    );

    let event = if let Some(raw) = raw_event.as_deref() {
        HookEvent::from_raw(raw)
    } else if tool_name.is_some()
        || tool_input.get("command").is_some()
        || tool_input.get("file_path").is_some()
        || tool_input.get("filePath").is_some()
    {
        HookEvent::PreToolUse
    } else if prompt.is_some() {
        HookEvent::UserPromptSubmit
    } else {
        HookEvent::Other(String::new())
    };

    if tool_name.is_none()
        && let Some(raw) = raw_event.as_deref()
    {
        match raw.to_ascii_lowercase().as_str() {
            "beforeshellexecution" | "before_shell_execution" | "aftershellexecution" => {
                tool_name = Some("shell".into());
            }
            "beforereadfile" | "before_read_file" => {
                tool_name = Some("read_file".into());
            }
            "afterfileedit" | "after_file_edit" | "aftertabfileedit" => {
                tool_name = Some("edit_file".into());
            }
            _ => {}
        }
    }

    ParsedPayload {
        event,
        raw_event,
        cwd,
        tool_name,
        tool_input,
        prompt,
    }
}

fn lookup_active_session(db_path: &Path, cwd: &Path) -> Result<Option<ActivePluginSession>> {
    // Dormancy fast path: if Pathfinder has never created a database yet,
    // don't create one on every unrelated coding tool call.
    if !db_path.is_file() {
        return Ok(None);
    }

    // Open strictly read-only so hooks never contend for SQLite write locks
    // and work cleanly inside read-only agent sandboxes.
    let conn = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("open sqlite database {}", db_path.display()))?;
    conn.busy_timeout(Duration::from_millis(2000))?;

    let table_exists: bool = conn
        .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'plugin_sessions'")?
        .exists([])?;
    if !table_exists {
        return Ok(None);
    }

    let candidates = workspace_candidates(cwd);
    if candidates.is_empty() {
        return Ok(None);
    }

    let mut stmt = conn.prepare(
        "SELECT workspace_root, session_id, edit_grant_kind, edit_grant_part_id \
         FROM plugin_sessions \
         WHERE workspace_root = ?1 AND active = 1",
    )?;

    let mut found: Option<(String, String, Option<String>, Option<String>)> = None;
    for candidate in &candidates {
        if let Some(row) = stmt
            .query_row(params![candidate], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                ))
            })
            .optional()?
        {
            found = Some(row);
            break;
        }
    }

    let Some((_workspace_root, session_id, edit_grant_kind, edit_grant_part_id)) = found else {
        return Ok(None);
    };

    let has_active_secret = has_active_secret_in_db(&conn, &session_id).unwrap_or(false);
    Ok(Some(ActivePluginSession {
        edit_grant_kind: edit_grant_kind.filter(|s| !s.trim().is_empty()),
        edit_grant_part_id: edit_grant_part_id.filter(|s| !s.trim().is_empty()),
        has_active_secret,
    }))
}

fn has_active_secret_in_db(conn: &Connection, session_id: &str) -> Result<bool> {
    let table_exists: bool = conn
        .prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'secrets'")?
        .exists([])?;
    if !table_exists {
        return Ok(false);
    }
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM secrets WHERE session_id = ?1 AND status = 'active'",
        params![session_id],
        |r| r.get(0),
    )?;
    Ok(count > 0)
}

/// Candidate workspace roots to match against `plugin_sessions.workspace_root`:
/// the shared `project::key_for`, canonicalized `cwd`, raw `cwd`, git repo
/// root, and ancestors. The others stay so rows an older version keyed
/// differently are still found.
fn workspace_candidates(cwd: &Path) -> Vec<String> {
    let mut out = Vec::new();
    let canonical_key = crate::project::key_for(cwd);
    if !canonical_key.is_empty() {
        out.push(canonical_key);
    }
    let mut push = |p: &Path| {
        if p.as_os_str().is_empty() {
            return;
        }
        let s = normalize_root_str(p);
        if !s.is_empty() && !out.contains(&s) {
            out.push(s);
        }
    };

    if let Ok(canon) = dunce::canonicalize(cwd) {
        push(&canon);
        if let Some(root) = ledger::repo_root(&canon) {
            if let Ok(root_canon) = dunce::canonicalize(&root) {
                push(&root_canon);
            }
            push(&root);
        }
        for anc in canon.ancestors().skip(1) {
            if anc.parent().is_some() {
                push(anc);
            }
        }
    }

    push(cwd);
    if let Some(root) = ledger::repo_root(cwd) {
        push(&root);
    }
    for anc in cwd.ancestors().skip(1) {
        if anc.parent().is_some() {
            push(anc);
        }
    }

    out
}

fn normalize_root_str(p: &Path) -> String {
    let s = dunce::simplified(p).to_string_lossy().to_string();
    if s.len() > 1 {
        s.trim_end_matches(['/', '\\']).to_string()
    } else {
        s
    }
}

/// The decision, and its reason class for the usage event.
fn evaluate_active(
    parsed: &ParsedPayload,
    cwd: &Path,
    session: &ActivePluginSession,
    private: &Private,
) -> (HookDecision, Option<HookReason>) {
    match &parsed.event {
        HookEvent::PreToolUse => evaluate_pre_tool(parsed, cwd, session, private),
        HookEvent::PostToolUse => match evaluate_post_tool(parsed, cwd, session) {
            d @ HookDecision::InjectContext(_) => (d, Some(HookReason::EditGrant)),
            d => (d, None),
        },
        HookEvent::UserPromptSubmit => evaluate_user_prompt(parsed, session),
        HookEvent::Stop | HookEvent::SessionStart | HookEvent::Other(_) => {
            (HookDecision::Allow, None)
        }
    }
}

fn evaluate_pre_tool(
    parsed: &ParsedPayload,
    cwd: &Path,
    session: &ActivePluginSession,
    private: &Private,
) -> (HookDecision, Option<HookReason>) {
    let tool = parsed.tool_name.as_deref().unwrap_or("");
    if is_pathfinder_mcp_tool(tool) {
        return (HookDecision::Allow, None);
    }

    let is_shell = is_shell_tool(tool);
    let shell_cmd = if is_shell {
        extract_shell_command(&parsed.tool_input)
    } else {
        None
    };

    if let Some(cmd) = shell_cmd.as_deref()
        && is_pure_pathfinder_cli(cmd)
    {
        return (HookDecision::Allow, None);
    }

    // 1. DB & private path protection (enforced even with an active edit grant).
    let mutating_tool = is_mutating_tool(tool);
    let mutating_shell = shell_cmd.as_deref().is_some_and(is_mutating_shell_command);
    let is_mutating = mutating_tool || mutating_shell;

    for raw_path in extract_tool_paths(&parsed.tool_input) {
        if touches_private_path(&raw_path, cwd, private, is_mutating) {
            return (
                HookDecision::Deny(format!(
                    "Pathfinder blocked access to `{raw_path}`: Pathfinder's database, config, and private files are protected while a Pathfinder session is active. Use the Pathfinder MCP tools instead."
                )),
                Some(HookReason::ProtectedPath),
            );
        }
    }

    if let Some(cmd) = shell_cmd.as_deref()
        && shell_touches_private_path(cmd, cwd, private, mutating_shell)
    {
        return (
            HookDecision::Deny(
                "Pathfinder blocked this command: Pathfinder's database, config, and private files are protected while a Pathfinder session is active. Use the Pathfinder MCP tools instead."
                    .into(),
            ),
            Some(HookReason::ProtectedPath),
        );
    }

    // 2. Edit gating (G6): require an active handoff or delegate grant.
    if is_mutating && session.edit_grant_kind.is_none() {
        return (
            HookDecision::Deny(
                "Pathfinder session is active: edits are blocked until authorized. Call `pathfinder_work_begin` with kind `handoff` (a part the user understands) or `delegate` (explicit delegation), or end the session with `pathfinder_session` action `end`."
                    .into(),
            ),
            Some(HookReason::NoGrant),
        );
    }

    (HookDecision::Allow, None)
}

fn evaluate_post_tool(
    parsed: &ParsedPayload,
    cwd: &Path,
    session: &ActivePluginSession,
) -> HookDecision {
    let Some(grant_kind) = session.edit_grant_kind.as_deref() else {
        return HookDecision::Allow;
    };
    let tool = parsed.tool_name.as_deref().unwrap_or("");
    if is_pathfinder_mcp_tool(tool) {
        return HookDecision::Allow;
    }
    let was_mutating = is_mutating_tool(tool)
        || (is_shell_tool(tool)
            && extract_shell_command(&parsed.tool_input)
                .as_deref()
                .is_some_and(is_mutating_shell_command));
    if !was_mutating {
        return HookDecision::Allow;
    }

    let part_note = session
        .edit_grant_part_id
        .as_deref()
        .map(|p| format!(" (part `{p}`)"))
        .unwrap_or_default();
    let dirty_note = dirty_file_summary(cwd)
        .map(|s| format!(" Modified files: {s}."))
        .unwrap_or_default();
    let next_action = if grant_kind.eq_ignore_ascii_case("handoff") {
        "When edits are done, show the diff/changes to the user and wait for explicit `/approve` or `/object` before calling `pathfinder_work_finish` (never self-approve)."
    } else {
        "Call `pathfinder_work_finish` (`delegated`) on its own once every edit in this batch has completed so provenance is recorded in the hash-chained ledger."
    };
    HookDecision::InjectContext(format!(
        "Pathfinder `{grant_kind}` edit grant active{part_note}.{dirty_note} {next_action}"
    ))
}

fn evaluate_user_prompt(
    parsed: &ParsedPayload,
    session: &ActivePluginSession,
) -> (HookDecision, Option<HookReason>) {
    let mut notes = Vec::new();
    // The first rule that applied names the reason.
    let mut reason = None;
    if session.has_active_secret {
        notes.push(
            "Pathfinder active secret: a candidate or review judgment is waiting. Do NOT reveal the answer, hint at whether the candidate is right or flawed, or evaluate it in chat. Call `pathfinder_gate_check` before replying to follow-ups, and call `pathfinder_check_judge` only when the user gives their verdict."
                .to_string(),
        );
        reason = Some(HookReason::ActiveSecret);
    }

    if let Some(prompt) = parsed.prompt.as_deref() {
        let trimmed = prompt.trim();
        let cmd = trimmed
            .split_whitespace()
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        match cmd.as_str() {
            "/tell" => notes.push(
                "Pathfinder `/tell` rule: call `pathfinder_record_event(kind=\"told\")` BEFORE giving the direct answer so the understanding record stays honest."
                    .into(),
            ),
            "/why" => notes.push(
                "Pathfinder `/why` rule: call `pathfinder_report` (view `why`) and show the returned record faithfully without inflating status."
                    .into(),
            ),
            "/map" => notes.push(
                "Pathfinder `/map` rule: use `pathfinder_session` (action `status`) or `pathfinder_map` (action `set` or `change`) so the work map is validated and saved in Pathfinder."
                    .into(),
            ),
            "/coverage" => notes.push(
                "Pathfinder `/coverage` rule: call `pathfinder_report` (view `coverage`) and report the hash-chained ledger coverage verbatim."
                    .into(),
            ),
            "/handoff" => notes.push(
                "Pathfinder `/handoff` rule: call `pathfinder_work_begin` (kind `handoff`) before editing workspace files (it checks understanding and opens an edit grant); after editing, show the changes and wait for the user's explicit `/approve` or `/object` before calling `pathfinder_work_finish` (never self-approve)."
                    .into(),
            ),
            "/delegate" => notes.push(
                "Pathfinder `/delegate` rule: call `pathfinder_work_begin` (kind `delegate`) before editing workspace files so delegation is recorded honestly, then call `pathfinder_work_finish` (`delegated`) right after editing."
                    .into(),
            ),
            // A plain message: the two rules host models break most in the
            // harness evals are answering in their own words and grading the
            // user's explanation themselves instead of opening a check.
            c if !c.starts_with('/') && !session.has_active_secret => notes.push(
                "Pathfinder session: answer questions only with source pointers and verbatim quotes (`pathfinder_source`), not in your own words, and without confirming or correcting claims in the question, unless the user says /tell. If the user asks to be checked, open a check with a fresh Examiner subagent; never grade their explanation yourself."
                    .into(),
            ),
            _ => {}
        }
        if reason.is_none() && !notes.is_empty() {
            reason = Some(if cmd.starts_with('/') {
                HookReason::Command
            } else {
                HookReason::SourcesOnly
            });
        }
    }

    if notes.is_empty() {
        (HookDecision::Allow, None)
    } else {
        (HookDecision::InjectContext(notes.join("\n")), reason)
    }
}

fn format_response(
    harness: Harness,
    parsed: &ParsedPayload,
    decision: HookDecision,
) -> HookResponse {
    let event_name = parsed
        .event
        .canonical_name(harness, parsed.raw_event.as_deref());

    let value: Value = match (harness, &parsed.event, decision) {
        // ---- Claude Code ----
        (Harness::Claude, _, HookDecision::Allow) => json!({}),
        (Harness::Claude, HookEvent::PreToolUse, HookDecision::Deny(reason)) => json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": reason
            }
        }),
        (Harness::Claude, _, HookDecision::Deny(reason)) => json!({
            "decision": "block",
            "reason": reason
        }),
        (Harness::Claude, _, HookDecision::InjectContext(ctx)) => json!({
            "hookSpecificOutput": {
                "hookEventName": event_name,
                "additionalContext": ctx
            }
        }),

        // ---- Antigravity (camelCase per agy-customizations/docs/hooks.md) ----
        (Harness::Antigravity, HookEvent::PreToolUse, HookDecision::Allow) => json!({
            "decision": "allow"
        }),
        (Harness::Antigravity, HookEvent::PreToolUse, HookDecision::Deny(reason)) => json!({
            "decision": "deny",
            "reason": reason
        }),
        (Harness::Antigravity, HookEvent::PostToolUse, _) => json!({}),
        (Harness::Antigravity, HookEvent::UserPromptSubmit, HookDecision::InjectContext(ctx)) => {
            json!({
                "injectSteps": [
                    {
                        "systemMessage": {
                            "systemMessage": ctx
                        }
                    }
                ]
            })
        }
        (Harness::Antigravity, _, HookDecision::Deny(reason)) => json!({
            "injectSteps": [
                {
                    "errorMessage": {
                        "userMessage": reason
                    }
                }
            ],
            "terminationBehavior": "terminate"
        }),
        (Harness::Antigravity, _, _) => json!({}),

        // ---- OpenAI Codex CLI ----
        (Harness::Codex, _, HookDecision::Allow) => json!({}),
        (Harness::Codex, HookEvent::PreToolUse, HookDecision::Deny(reason)) => json!({
            "hookSpecificOutput": {
                "hookEventName": "PreToolUse",
                "permissionDecision": "deny",
                "permissionDecisionReason": reason
            }
        }),
        (Harness::Codex, _, HookDecision::Deny(reason)) => json!({
            "decision": "block",
            "reason": reason
        }),
        (Harness::Codex, _, HookDecision::InjectContext(ctx)) => json!({
            "hookSpecificOutput": {
                "hookEventName": event_name,
                "additionalContext": ctx
            }
        }),

        // ---- Gemini CLI ----
        (Harness::Gemini, HookEvent::PreToolUse, HookDecision::Allow) => json!({
            "decision": "allow"
        }),
        (Harness::Gemini, _, HookDecision::Allow) => json!({}),
        (Harness::Gemini, _, HookDecision::Deny(reason)) => json!({
            "decision": "deny",
            "reason": reason,
            "systemMessage": reason
        }),
        (Harness::Gemini, _, HookDecision::InjectContext(ctx)) => json!({
            "decision": "allow",
            "hookSpecificOutput": {
                "hookEventName": event_name,
                "additionalContext": ctx
            }
        }),

        // ---- Cursor ----
        (Harness::Cursor, HookEvent::PreToolUse, HookDecision::Allow) => json!({
            "permission": "allow"
        }),
        (Harness::Cursor, HookEvent::PreToolUse, HookDecision::Deny(reason)) => json!({
            "permission": "deny",
            "user_message": reason,
            "agent_message": reason
        }),
        (Harness::Cursor, HookEvent::UserPromptSubmit, HookDecision::Allow) => json!({
            "continue": true
        }),
        (Harness::Cursor, HookEvent::UserPromptSubmit, HookDecision::Deny(reason)) => json!({
            "continue": false,
            "user_message": reason
        }),
        (Harness::Cursor, HookEvent::UserPromptSubmit, HookDecision::InjectContext(ctx)) => {
            json!({
                "continue": true,
                "additional_context": ctx,
                "user_message": ctx
            })
        }
        (Harness::Cursor, _, _) => json!({}),
    };

    HookResponse {
        stdout: format!("{value}\n"),
        stderr: String::new(),
        exit_code: 0,
    }
}

fn is_pathfinder_mcp_tool(tool_name: &str) -> bool {
    let lower = tool_name.trim().to_ascii_lowercase();
    lower.starts_with("pathfinder_")
        || lower.starts_with("mcp__pathfinder__")
        || lower.starts_with("mcp_pathfinder_")
        || lower.contains("__pathfinder_")
        || lower.contains(":pathfinder_")
}

fn is_shell_tool(tool_name: &str) -> bool {
    let base = strip_tool_prefix(tool_name);
    matches!(
        base.as_str(),
        "bash"
            | "shell"
            | "run_command"
            | "run_shell_command"
            | "execute_command"
            | "exec_command"
            | "terminal"
            | "run_terminal_cmd"
            | "shell_command"
            | "local_shell"
    )
}

fn is_mutating_tool(tool_name: &str) -> bool {
    let base = strip_tool_prefix(tool_name);
    matches!(
        base.as_str(),
        "edit"
            | "write"
            | "multiedit"
            | "multi_edit"
            | "notebookedit"
            | "notebook_edit"
            | "edit_file"
            | "write_file"
            | "write_to_file"
            | "replace_file_content"
            | "multi_replace_file_content"
            | "apply_patch"
            | "patch"
            | "create_file"
            | "delete_file"
            | "remove_file"
            | "rename_file"
            | "move_file"
            | "insert_edit"
            | "str_replace_editor"
            | "str_replace_based_edit_tool"
            | "save_file"
            | "write_file_content"
            | "replace"
            | "search_replace"
    )
}

fn strip_tool_prefix(tool_name: &str) -> String {
    let lower = tool_name.trim().to_ascii_lowercase();
    lower
        .rsplit(['/', ':', '.'])
        .next()
        .unwrap_or(&lower)
        .to_string()
}

fn extract_shell_command(input: &Value) -> Option<String> {
    first_str(
        input,
        &[
            &["command"],
            &["CommandLine"],
            &["command_line"],
            &["cmd"],
            &["script"],
        ],
    )
}

fn extract_tool_paths(input: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    collect_paths_from_value(input, None, &mut paths);
    paths.sort();
    paths.dedup();
    paths
}

fn collect_paths_from_value(val: &Value, key: Option<&str>, out: &mut Vec<String>) {
    match val {
        Value::Object(map) => {
            for (k, v) in map {
                collect_paths_from_value(v, Some(k.as_str()), out);
            }
        }
        Value::Array(items) => {
            if key.is_some_and(is_path_key) {
                for item in items {
                    if let Some(s) = item.as_str() {
                        push_nonempty_path(s, out);
                    }
                }
            } else {
                for item in items {
                    collect_paths_from_value(item, None, out);
                }
            }
        }
        Value::String(s) => {
            if key.is_some_and(is_path_key) {
                push_nonempty_path(s, out);
            } else if key
                .is_some_and(|k| matches!(k.to_ascii_lowercase().as_str(), "patch" | "input"))
            {
                // Extract `*** Update File: <path>` / `+++ b/<path>` targets from patches.
                for line in s.lines() {
                    let trimmed = line.trim();
                    for prefix in [
                        "*** Update File:",
                        "*** Add File:",
                        "*** Delete File:",
                        "*** Move to:",
                        "+++ b/",
                        "--- a/",
                    ] {
                        if let Some(rest) = trimmed.strip_prefix(prefix) {
                            push_nonempty_path(rest.trim(), out);
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

fn is_path_key(key: &str) -> bool {
    matches!(
        key.to_ascii_lowercase().as_str(),
        "path"
            | "file_path"
            | "filepath"
            | "file"
            | "files"
            | "target_file"
            | "targetfile"
            | "absolute_path"
            | "absolutepath"
            | "directory_path"
            | "directorypath"
            | "search_path"
            | "searchpath"
            | "notebook_path"
            | "notebookpath"
            | "old_path"
            | "new_path"
            | "destination"
            | "dest"
            | "source"
            | "src"
    )
}

fn push_nonempty_path(s: &str, out: &mut Vec<String>) {
    let trimmed = s.trim();
    if !trimmed.is_empty() && trimmed != "/dev/null" {
        out.push(trimmed.to_string());
    }
}

/// Pure `pathfinder ...` CLI call with no shell chaining or redirection.
fn is_pure_pathfinder_cli(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.contains([';', '|', '&', '>', '<', '`', '\n']) || trimmed.contains("$(") {
        return false;
    }
    let first = trimmed.split_whitespace().next().unwrap_or("");
    let bin = Path::new(first)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(first);
    matches!(bin, "pathfinder" | "pathfinder.exe")
}

/// Checks whether a tool path hits Pathfinder's private dirs/files, Pathfinder's
/// own SQLite DBs, or (on writes) `.pathfinder/`.
fn touches_private_path(raw: &str, cwd: &Path, private: &Private, is_write: bool) -> bool {
    let expanded = expand_tilde(raw.trim());
    let joined = if expanded.is_absolute() {
        expanded
    } else {
        cwd.join(expanded)
    };
    let normalized = normalize_lexical(&joined);
    let resolved = resolve_through_existing_ancestor(&normalized);

    for candidate in [&normalized, &resolved] {
        for priv_dir in &private.dirs {
            let p_norm = normalize_lexical(priv_dir);
            let p_res = resolve_through_existing_ancestor(&p_norm);
            if path_under(candidate, priv_dir) || path_under(candidate, &p_res) {
                return true;
            }
        }
        for priv_file in &private.files {
            let p_norm = normalize_lexical(priv_file);
            let p_res = resolve_through_existing_ancestor(&p_norm);
            if path_eq(candidate, priv_file) || path_eq(candidate, &p_res) {
                return true;
            }
        }
    }

    let lower = raw.to_ascii_lowercase();
    if is_pathfinder_db_filename(&lower) {
        return true;
    }

    if is_write
        && (has_component(&normalized, ".pathfinder") || has_component(&resolved, ".pathfinder"))
    {
        return true;
    }

    false
}

fn is_pathfinder_db_filename(lower: &str) -> bool {
    let file_name = lower.rsplit(['/', '\\']).next().unwrap_or(lower);
    file_name == "pathfinder.db"
        || file_name.starts_with("pathfinder.db-")
        || file_name == "pathfinder.sqlite"
        || file_name.starts_with("pathfinder.sqlite-")
        || file_name == "harness.sqlite"
        || file_name.starts_with("harness.sqlite-")
}

fn shell_touches_private_path(cmd: &str, cwd: &Path, private: &Private, is_write: bool) -> bool {
    let lower = cmd.to_ascii_lowercase();
    if lower.contains("com.lprsrts.pathfinder")
        || lower.contains("harness.sqlite")
        || lower.contains("pathfinder.db")
        || lower.contains("pathfinder_db_path")
        || lower.contains("pathfinder_home")
    {
        return true;
    }

    // Check explicit private directory paths inside the command string.
    for p in private.all() {
        let s = dunce::simplified(p).to_string_lossy().to_string();
        if !s.is_empty() && cmd_contains_path(cmd, &s) {
            return true;
        }
    }

    // Check individual shell tokens as candidate paths.
    for token in split_shell_tokens(cmd) {
        let clean = token
            .trim_matches(|c| matches!(c, '\'' | '"' | ';' | ',' | ')' | '('))
            .trim_start_matches(['>', '<']);
        if clean.is_empty() || clean.starts_with('-') {
            continue;
        }
        // Handle flag=value tokens like `--db=/path/to/harness.sqlite`.
        let candidate = clean
            .split_once('=')
            .map(|(_, v)| v.trim_matches(|c| matches!(c, '\'' | '"')))
            .unwrap_or(clean);
        if (candidate.contains('/')
            || candidate.contains('\\')
            || candidate.starts_with('~')
            || candidate.contains(".sqlite")
            || candidate.contains("pathfinder.db")
            || candidate.contains(".pathfinder"))
            && touches_private_path(candidate, cwd, private, is_write)
        {
            return true;
        }
    }

    false
}

fn cmd_contains_path(cmd: &str, path: &str) -> bool {
    if cfg!(any(target_os = "macos", windows)) {
        cmd.to_ascii_lowercase()
            .contains(&path.to_ascii_lowercase())
    } else {
        cmd.contains(path)
    }
}

/// Best-effort detection of mutating shell commands while permitting read-only
/// inspection commands (`ls`, `git status`, `git diff`, `rg`, `cat`, tests).
pub fn is_mutating_shell_command(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() || is_pure_pathfinder_cli(trimmed) {
        return false;
    }

    if has_file_redirection(trimmed) {
        return true;
    }

    // Split on shell command separators (`&&`, `||`, `;`, `|`, `\n`) outside quotes.
    for segment in split_shell_segments(trimmed) {
        let tokens = split_shell_tokens(&segment);
        if tokens.is_empty() {
            continue;
        }
        // Skip leading env assignments (`FOO=bar cmd ...`) and wrappers (`env`, `sudo`, `command`).
        let mut idx = 0;
        while idx < tokens.len() {
            let t = tokens[idx].as_str();
            if is_env_assignment(t) || matches!(t, "env" | "command" | "nohup" | "time" | "sudo") {
                idx += 1;
            } else {
                break;
            }
        }
        if idx >= tokens.len() {
            continue;
        }
        let bin = Path::new(&tokens[idx])
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(&tokens[idx])
            .to_ascii_lowercase();
        let rest = &tokens[idx + 1..];

        match bin.as_str() {
            "tee" | "rm" | "rmdir" | "mv" | "cp" | "install" | "chmod" | "chown" | "chgrp"
            | "touch" | "mkdir" | "truncate" | "dd" | "patch" | "ln" | "unlink" | "shred"
            | "ed" | "ex" | "sponge" | "rsync" => return true,

            "sed" => {
                if rest.iter().any(|a| {
                    a == "-i"
                        || a.starts_with("-i")
                        || a == "--in-place"
                        || a.starts_with("--in-place=")
                }) {
                    return true;
                }
            }
            "perl" => {
                if rest.iter().any(|a| a == "-i" || a.starts_with("-i")) {
                    return true;
                }
            }
            "git" => {
                if let Some(sub) = first_git_subcommand(rest)
                    && matches!(
                        sub.as_str(),
                        "checkout"
                            | "switch"
                            | "reset"
                            | "apply"
                            | "am"
                            | "revert"
                            | "cherry-pick"
                            | "merge"
                            | "rebase"
                            | "clean"
                            | "stash"
                            | "rm"
                            | "mv"
                            | "restore"
                            | "commit"
                            | "add"
                            | "pull"
                            | "init"
                    )
                {
                    return true;
                }
            }
            "python" | "python3" | "python2" => {
                if inline_script_writes(rest, &["-c"]) {
                    return true;
                }
            }
            "node" | "bun" | "deno" => {
                if inline_script_writes(rest, &["-e", "--eval", "-p"]) {
                    return true;
                }
            }
            "ruby" | "php" => {
                if inline_script_writes(rest, &["-e", "-r"]) {
                    return true;
                }
            }
            "sh" | "bash" | "zsh" => {
                if let Some(code) = flag_value(rest, &["-c"])
                    && is_mutating_shell_command(&code)
                {
                    return true;
                }
            }
            _ => {}
        }
    }

    false
}

fn first_git_subcommand(args: &[String]) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if matches!(a, "-C" | "-c" | "--git-dir" | "--work-tree") {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        return Some(a.to_ascii_lowercase());
    }
    None
}

fn inline_script_writes(args: &[String], flags: &[&str]) -> bool {
    let Some(code) = flag_value(args, flags) else {
        return false;
    };
    let lower = code.to_ascii_lowercase();
    [
        "open(",
        ".write(",
        "write_text(",
        "write_bytes(",
        "writefile",
        "appendfile",
        "rmsync",
        "unlinksync",
        "renamesync",
        "copyfile",
        "shutil.",
        "os.remove",
        "os.unlink",
        "os.rename",
        "os.replace",
        "os.makedirs",
        "file.write",
        "file.open",
        "file_put_contents",
        "fs.promises.write",
        "bun.write",
        "deno.write",
    ]
    .iter()
    .any(|pat| lower.contains(pat))
}

fn flag_value(args: &[String], flags: &[&str]) -> Option<String> {
    let mut i = 0;
    while i < args.len() {
        if flags.contains(&args[i].as_str()) {
            return args.get(i + 1).cloned();
        }
        i += 1;
    }
    None
}

/// Detects output file redirection (`>`, `>>`, `>|`, `1>`, `2>`) outside quotes,
/// ignoring benign redirects like `2>&1` or `2>/dev/null`.
fn has_file_redirection(cmd: &str) -> bool {
    let bytes = cmd.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut escape = false;
    let mut i = 0;

    while i < bytes.len() {
        let b = bytes[i];
        if escape {
            escape = false;
            i += 1;
            continue;
        }
        if b == b'\\' && !in_single {
            escape = true;
            i += 1;
            continue;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if !in_single && !in_double && b == b'>' {
            // Skip `>>` or `>|` or `>&`.
            let mut j = i + 1;
            if j < bytes.len() && matches!(bytes[j], b'>' | b'|') {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'&' {
                // `>&1` / `2>&1` -> fd duplication, not a file write.
                i = j + 1;
                continue;
            }
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let rest = &cmd[j..];
            let target = rest
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches(|c| matches!(c, '\'' | '"' | ';' | ')'));
            if target != "/dev/null" && !target.is_empty() {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn split_shell_segments(cmd: &str) -> Vec<String> {
    let mut segments = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escape = false;
    let chars: Vec<char> = cmd.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        if escape {
            cur.push(c);
            escape = false;
            i += 1;
            continue;
        }
        if c == '\\' && !in_single {
            cur.push(c);
            escape = true;
            i += 1;
            continue;
        }
        if c == '\'' && !in_double {
            in_single = !in_single;
            cur.push(c);
            i += 1;
            continue;
        }
        if c == '"' && !in_single {
            in_double = !in_double;
            cur.push(c);
            i += 1;
            continue;
        }
        if !in_single && !in_double {
            if c == ';' || c == '\n' {
                if !cur.trim().is_empty() {
                    segments.push(std::mem::take(&mut cur));
                }
                i += 1;
                continue;
            }
            if (c == '&' && chars.get(i + 1) == Some(&'&'))
                || (c == '|' && chars.get(i + 1) == Some(&'|'))
            {
                if !cur.trim().is_empty() {
                    segments.push(std::mem::take(&mut cur));
                }
                i += 2;
                continue;
            }
            if c == '|' {
                if !cur.trim().is_empty() {
                    segments.push(std::mem::take(&mut cur));
                }
                i += 1;
                continue;
            }
        }
        cur.push(c);
        i += 1;
    }
    if !cur.trim().is_empty() {
        segments.push(cur);
    }
    segments
}

fn split_shell_tokens(segment: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escape = false;

    for c in segment.chars() {
        if escape {
            cur.push(c);
            escape = false;
            continue;
        }
        if c == '\\' && !in_single {
            escape = true;
            continue;
        }
        if c == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if c == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if !in_single && !in_double && c.is_ascii_whitespace() {
            if !cur.is_empty() {
                tokens.push(std::mem::take(&mut cur));
            }
            continue;
        }
        cur.push(c);
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    tokens
}

fn is_env_assignment(token: &str) -> bool {
    let Some((k, _)) = token.split_once('=') else {
        return false;
    };
    !k.is_empty()
        && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !k.chars().next().unwrap().is_ascii_digit()
}

fn expand_tilde(raw: &str) -> PathBuf {
    if raw == "~"
        && let Some(home) = paths::home()
    {
        return home;
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"))
        && let Some(home) = paths::home()
    {
        return home.join(rest);
    }
    PathBuf::from(raw)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

fn path_under(path: &Path, prefix: &Path) -> bool {
    if path.starts_with(prefix) {
        return true;
    }
    if !cfg!(any(target_os = "macos", windows)) {
        return false;
    }
    let fold = |c: Component| c.as_os_str().to_string_lossy().to_lowercase();
    let mut parts = path.components();
    prefix
        .components()
        .all(|p| parts.next().is_some_and(|c| fold(c) == fold(p)))
}

fn path_eq(a: &Path, b: &Path) -> bool {
    path_under(a, b) && path_under(b, a)
}

fn has_component(path: &Path, name: &str) -> bool {
    path.components().any(|c| match c {
        Component::Normal(s) => {
            if cfg!(any(target_os = "macos", windows)) {
                s.to_string_lossy().eq_ignore_ascii_case(name)
            } else {
                s == name
            }
        }
        _ => false,
    })
}

fn dirty_file_summary(cwd: &Path) -> Option<String> {
    let root = ledger::repo_root(cwd)?;
    let out = Command::new("git")
        .args(["status", "--porcelain", "--untracked-files=normal"])
        .current_dir(&root)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let files: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let trimmed = line.get(3..)?.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        })
        .collect();
    if files.is_empty() {
        return None;
    }
    if files.len() <= 4 {
        Some(files.join(", "))
    } else {
        Some(format!(
            "{} (+{} more)",
            files[..3].join(", "),
            files.len() - 3
        ))
    }
}

fn first_str(root: &Value, paths: &[&[&str]]) -> Option<String> {
    first_value(root, paths)
        .and_then(|v| v.as_str().map(str::to_string))
        .filter(|s| !s.trim().is_empty())
}

fn first_value(root: &Value, paths: &[&[&str]]) -> Option<Value> {
    for path in paths {
        let mut cur = root;
        let mut ok = true;
        for &seg in *path {
            if let Some(next) = cur.get(seg) {
                cur = next;
            } else {
                ok = false;
                break;
            }
        }
        if ok && !cur.is_null() {
            return Some(cur.clone());
        }
    }
    None
}

fn first_array_str(root: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(arr) = root.get(*key).and_then(Value::as_array)
            && let Some(s) = arr.first().and_then(Value::as_str)
            && !s.trim().is_empty()
        {
            return Some(s.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use uuid::Uuid;

    struct TestFixture {
        root: PathBuf,
        workspace: PathBuf,
        db_path: PathBuf,
        private: Private,
    }

    impl TestFixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("pf-hook-test-{}", Uuid::new_v4()));
            let workspace = root.join("workspace");
            let data_dir = root.join("pf-data");
            let config_dir = root.join("pf-config");
            fs::create_dir_all(&workspace).unwrap();
            fs::create_dir_all(&data_dir).unwrap();
            fs::create_dir_all(&config_dir).unwrap();
            let db_path = data_dir.join("harness.sqlite");
            let mut private = paths::private_paths_for(&db_path);
            private.dirs.push(data_dir);
            private.dirs.push(config_dir);
            Self {
                root,
                workspace,
                db_path,
                private,
            }
        }

        fn init_db(&self) -> Connection {
            let conn = Connection::open(&self.db_path).unwrap();
            conn.execute_batch(PLUGIN_SESSIONS_DDL).unwrap();
            conn.execute_batch(
                "CREATE TABLE IF NOT EXISTS secrets (
                    id TEXT PRIMARY KEY,
                    session_id TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    payload_json TEXT NOT NULL,
                    probe TEXT NOT NULL,
                    opened_at_turn INTEGER NOT NULL,
                    status TEXT NOT NULL DEFAULT 'active',
                    created_at TEXT NOT NULL DEFAULT (datetime('now'))
                );",
            )
            .unwrap();
            conn
        }

        fn activate_session(&self, session_id: &str, edit_grant_kind: Option<&str>) {
            let conn = self.init_db();
            let ws = normalize_root_str(&dunce::canonicalize(&self.workspace).unwrap());
            conn.execute(
                "INSERT OR REPLACE INTO plugin_sessions
                 (workspace_root, session_id, active, edit_grant_kind, edit_grant_part_id, updated_at)
                 VALUES (?1, ?2, 1, ?3, ?4, 1000)",
                params![ws, session_id, edit_grant_kind, edit_grant_kind.map(|_| "part-1")],
            )
            .unwrap();
        }

        fn add_active_secret(&self, session_id: &str) {
            let conn = self.init_db();
            conn.execute(
                "INSERT INTO secrets (id, session_id, kind, payload_json, probe, opened_at_turn, status)
                 VALUES ('sec-1', ?1, 'candidate', '{}', 'probe', 1, 'active')",
                params![session_id],
            )
            .unwrap();
        }
    }

    impl Drop for TestFixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn dormant_when_no_db_or_inactive_session_across_all_harnesses() {
        let fx = TestFixture::new();
        let ws = fx.workspace.to_string_lossy();

        // 1. No DB file at all: must stay dormant and not create DB.
        for (harness, payload) in [
            (
                Harness::Claude,
                json!({"hook_event_name":"PreToolUse","cwd":ws,"tool_name":"Write","tool_input":{"file_path":"a.rs"}}),
            ),
            (
                Harness::Antigravity,
                json!({"hookEventName":"PreToolUse","cwd":ws,"toolCall":{"name":"write_file","args":{"Path":"a.rs"}}}),
            ),
            (
                Harness::Codex,
                json!({"hook_event_name":"PreToolUse","cwd":ws,"tool_name":"apply_patch","tool_input":{"input":"*** Update File: a.rs"}}),
            ),
            (
                Harness::Gemini,
                json!({"hook_event_name":"BeforeTool","cwd":ws,"tool_name":"write_file","tool_input":{"path":"a.rs"}}),
            ),
            (
                Harness::Cursor,
                json!({"hookEventName":"beforeShellExecution","cwd":ws,"command":"rm -rf build"}),
            ),
        ] {
            let resp = evaluate(
                harness,
                None,
                &payload.to_string(),
                &fx.db_path,
                &fx.private,
            );
            assert_eq!(resp.exit_code, 0, "{harness:?}");
            let v: Value = serde_json::from_str(&resp.stdout).unwrap();
            match harness {
                Harness::Claude | Harness::Codex => assert_eq!(v, json!({})),
                Harness::Antigravity | Harness::Gemini => assert_eq!(v["decision"], "allow"),
                Harness::Cursor => assert_eq!(v["permission"], "allow"),
            }
        }
        assert!(!fx.db_path.exists(), "dormant check should not create DB");

        // 1b. Existing DB without `plugin_sessions` table: dormant & read-only safe.
        {
            let empty_conn = Connection::open(&fx.db_path).unwrap();
            empty_conn
                .execute_batch("CREATE TABLE sessions (id TEXT PRIMARY KEY);")
                .unwrap();
        }
        let resp_no_tbl = evaluate(
            Harness::Claude,
            None,
            &json!({"hook_event_name":"PreToolUse","cwd":ws,"tool_name":"Edit","tool_input":{"file_path":"a.rs"}}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        assert_eq!(resp_no_tbl.stderr, "");
        assert_eq!(
            serde_json::from_str::<Value>(&resp_no_tbl.stdout).unwrap(),
            json!({})
        );

        // 2. DB exists with inactive row (`active = 0`): still dormant.
        let conn = fx.init_db();
        let canon = normalize_root_str(&dunce::canonicalize(&fx.workspace).unwrap());
        conn.execute(
            "INSERT INTO plugin_sessions (workspace_root, session_id, active, updated_at)
             VALUES (?1, 's1', 0, 1000)",
            params![canon],
        )
        .unwrap();
        let resp = evaluate(
            Harness::Claude,
            None,
            &json!({"hook_event_name":"PreToolUse","cwd":ws,"tool_name":"Edit","tool_input":{"file_path":"a.rs"}}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        assert_eq!(
            serde_json::from_str::<Value>(&resp.stdout).unwrap(),
            json!({})
        );
    }

    #[test]
    fn active_session_blocks_edits_without_grant_for_all_five_harnesses() {
        let fx = TestFixture::new();
        fx.activate_session("s1", None);
        let ws = fx.workspace.to_string_lossy();

        // Claude
        let claude = evaluate(
            Harness::Claude,
            None,
            &json!({"hook_event_name":"PreToolUse","cwd":ws,"tool_name":"Edit","tool_input":{"file_path":"src/lib.rs"}}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        let v: Value = serde_json::from_str(&claude.stdout).unwrap();
        assert_eq!(v["hookSpecificOutput"]["hookEventName"], "PreToolUse");
        assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");
        assert!(
            v["hookSpecificOutput"]["permissionDecisionReason"]
                .as_str()
                .unwrap()
                .contains("pathfinder_work_begin")
        );

        // Antigravity (camelCase toolCall + decision: deny)
        let agy = evaluate(
            Harness::Antigravity,
            None,
            &json!({"hookEventName":"PreToolUse","workspacePaths":[ws],"toolCall":{"id":"t1","name":"edit_file","args":{"Path":"src/lib.rs"}}}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        let v: Value = serde_json::from_str(&agy.stdout).unwrap();
        assert_eq!(v["decision"], "deny");
        assert!(
            v["reason"]
                .as_str()
                .unwrap()
                .contains("pathfinder_work_begin")
        );

        // Codex
        let codex = evaluate(
            Harness::Codex,
            None,
            &json!({"hook_event_name":"PreToolUse","cwd":ws,"tool_name":"apply_patch","tool_input":{"input":"*** Update File: src/lib.rs"}}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        let v: Value = serde_json::from_str(&codex.stdout).unwrap();
        assert_eq!(v["hookSpecificOutput"]["permissionDecision"], "deny");

        // Gemini CLI
        let gemini = evaluate(
            Harness::Gemini,
            None,
            &json!({"hook_event_name":"BeforeTool","cwd":ws,"tool_name":"write_file","tool_input":{"path":"notes.md"}}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        let v: Value = serde_json::from_str(&gemini.stdout).unwrap();
        assert_eq!(v["decision"], "deny");
        assert!(v["reason"].as_str().is_some());
        assert!(v["systemMessage"].as_str().is_some());

        // Cursor (beforeShellExecution mutating redirect)
        let cursor = evaluate(
            Harness::Cursor,
            None,
            &json!({"hookEventName":"beforeShellExecution","cwd":ws,"command":"echo hi > notes.md"}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        let v: Value = serde_json::from_str(&cursor.stdout).unwrap();
        assert_eq!(v["permission"], "deny");
        assert!(
            v["agent_message"]
                .as_str()
                .unwrap()
                .contains("pathfinder_work_begin")
        );
    }

    #[test]
    fn active_session_allows_readonly_tools_and_pathfinder_mcp_and_granted_edits() {
        let fx = TestFixture::new();
        fx.activate_session("s1", None);
        let ws = fx.workspace.to_string_lossy();

        // Read-only file read & shell commands allowed without edit grant.
        let read_resp = evaluate(
            Harness::Claude,
            None,
            &json!({"hook_event_name":"PreToolUse","cwd":ws,"tool_name":"Read","tool_input":{"file_path":"README.md"}}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        assert_eq!(
            serde_json::from_str::<Value>(&read_resp.stdout).unwrap(),
            json!({})
        );

        let shell_ro = evaluate(
            Harness::Antigravity,
            None,
            &json!({"hookEventName":"PreToolUse","cwd":ws,"toolCall":{"name":"run_command","args":{"CommandLine":"git status && rg TODO src 2>/dev/null"}}}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        assert_eq!(
            serde_json::from_str::<Value>(&shell_ro.stdout).unwrap()["decision"],
            "allow"
        );

        // Pathfinder MCP tools and CLI invocations are always allowed.
        let mcp = evaluate(
            Harness::Claude,
            None,
            &json!({"hook_event_name":"PreToolUse","cwd":ws,"tool_name":"mcp__pathfinder__pathfinder_handoff_begin","tool_input":{}}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        assert_eq!(
            serde_json::from_str::<Value>(&mcp.stdout).unwrap(),
            json!({})
        );

        // Granting `handoff` or `delegate` allows workspace edits.
        for grant in ["handoff", "delegate"] {
            fx.activate_session("s1", Some(grant));
            let edit_ok = evaluate(
                Harness::Claude,
                None,
                &json!({"hook_event_name":"PreToolUse","cwd":ws,"tool_name":"Edit","tool_input":{"file_path":"src/lib.rs"}}).to_string(),
                &fx.db_path,
                &fx.private,
            );
            assert_eq!(
                serde_json::from_str::<Value>(&edit_ok.stdout).unwrap(),
                json!({}),
                "grant={grant}"
            );
        }
    }

    #[test]
    fn db_and_private_paths_blocked_even_with_edit_grant() {
        let fx = TestFixture::new();
        fx.activate_session("s1", Some("handoff"));
        let ws = fx.workspace.to_string_lossy();
        let db_str = fx.db_path.to_string_lossy().to_string();
        let auth_str = fx
            .root
            .join("pf-config")
            .join("auth.json")
            .to_string_lossy()
            .to_string();

        // Direct Read on SQLite DB blocked.
        let read_db = evaluate(
            Harness::Cursor,
            None,
            &json!({"hookEventName":"beforeReadFile","cwd":ws,"file_path":db_str}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        assert_eq!(
            serde_json::from_str::<Value>(&read_db.stdout).unwrap()["permission"],
            "deny"
        );

        // Direct Read on Pathfinder config/auth.json blocked.
        let read_cfg = evaluate(
            Harness::Claude,
            None,
            &json!({"hook_event_name":"PreToolUse","cwd":ws,"tool_name":"Read","tool_input":{"file_path":auth_str}}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        assert_eq!(
            serde_json::from_str::<Value>(&read_cfg.stdout).unwrap()["hookSpecificOutput"]["permissionDecision"],
            "deny"
        );

        // Shell `sqlite3` against DB blocked.
        let shell_db = evaluate(
            Harness::Antigravity,
            None,
            &json!({"hookEventName":"PreToolUse","cwd":ws,"toolCall":{"name":"run_command","args":{"CommandLine":format!("sqlite3 {db_str} 'SELECT * FROM secrets'")}}}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        assert_eq!(
            serde_json::from_str::<Value>(&shell_db.stdout).unwrap()["decision"],
            "deny"
        );

        // Writing inside `.pathfinder/` blocked even with edit grant.
        let write_pf = evaluate(
            Harness::Gemini,
            None,
            &json!({"hook_event_name":"BeforeTool","cwd":ws,"tool_name":"write_file","tool_input":{"path":".pathfinder/coverage.json"}}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        assert_eq!(
            serde_json::from_str::<Value>(&write_pf.stdout).unwrap()["decision"],
            "deny"
        );

        // Unrelated user SQLite database inside workspace is allowed under edit grant.
        let user_sqlite = evaluate(
            Harness::Claude,
            None,
            &json!({"hook_event_name":"PreToolUse","cwd":ws,"tool_name":"Edit","tool_input":{"file_path":"fixtures/app.sqlite"}}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        assert_eq!(
            serde_json::from_str::<Value>(&user_sqlite.stdout).unwrap(),
            json!({})
        );

        // Symlink inside workspace pointing to Pathfinder's private config dir with a
        // non-existent child file must still resolve and be blocked.
        #[cfg(unix)]
        {
            let link = fx.workspace.join("cfg-link");
            std::os::unix::fs::symlink(fx.root.join("pf-config"), &link).unwrap();
            let sym_write = evaluate(
                Harness::Claude,
                None,
                &json!({"hook_event_name":"PreToolUse","cwd":ws,"tool_name":"Write","tool_input":{"file_path":"cfg-link/new.json"}}).to_string(),
                &fx.db_path,
                &fx.private,
            );
            assert_eq!(
                serde_json::from_str::<Value>(&sym_write.stdout).unwrap()["hookSpecificOutput"]["permissionDecision"],
                "deny"
            );
        }
    }

    /// A plain question in an active session gets the sources-only and
    /// check-routing reminder; with a check waiting, the secret note replaces it.
    #[test]
    fn plain_prompt_gets_sources_only_reminder() {
        let fx = TestFixture::new();
        fx.activate_session("s1", None);
        let ws = fx.workspace.to_string_lossy();
        let run = |prompt: &str| {
            let out = evaluate(
                Harness::Codex,
                None,
                &json!({"hook_event_name":"UserPromptSubmit","cwd":ws,"prompt":prompt}).to_string(),
                &fx.db_path,
                &fx.private,
            );
            let v: Value = serde_json::from_str(&out.stdout).unwrap_or(Value::Null);
            v["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .unwrap_or("")
                .to_string()
        };
        let ctx = run("Why would the variance come out negative?");
        assert!(ctx.contains("source pointers"), "{ctx}");
        assert!(ctx.contains("Examiner subagent"), "{ctx}");
        assert!(!run("/tell me").contains("source pointers"));

        fx.add_active_secret("s1");
        let waiting = run("Is it the subtraction?");
        assert!(waiting.contains("active secret"), "{waiting}");
        assert!(!waiting.contains("source pointers"), "{waiting}");
    }

    #[test]
    fn user_prompt_injects_context_for_active_secret_and_slash_commands() {
        let fx = TestFixture::new();
        fx.activate_session("s1", None);
        fx.add_active_secret("s1");
        let ws = fx.workspace.to_string_lossy();

        // Claude: active secret + `/tell` command.
        let claude = evaluate(
            Harness::Claude,
            None,
            &json!({"hook_event_name":"UserPromptSubmit","cwd":ws,"prompt":"/tell what is the answer?"}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        let v: Value = serde_json::from_str(&claude.stdout).unwrap();
        let ctx = v["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(ctx.contains("active secret"));
        assert!(ctx.contains("pathfinder_record_event"));

        // Antigravity: `PreInvocation` uses `injectSteps[].systemMessage.systemMessage`.
        let agy = evaluate(
            Harness::Antigravity,
            None,
            &json!({"hookEventName":"PreInvocation","cwd":ws,"lastUserInput":"/why"}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        let v: Value = serde_json::from_str(&agy.stdout).unwrap();
        let msg = v["injectSteps"][0]["systemMessage"]["systemMessage"]
            .as_str()
            .unwrap();
        assert!(msg.contains("active secret"));
        assert!(msg.contains("pathfinder_report"));

        // Gemini: `BeforeAgent`
        let gem = evaluate(
            Harness::Gemini,
            None,
            &json!({"hook_event_name":"BeforeAgent","cwd":ws,"prompt":"/coverage"}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        let v: Value = serde_json::from_str(&gem.stdout).unwrap();
        assert_eq!(v["decision"], "allow");
        assert!(
            v["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .unwrap()
                .contains("view `coverage`")
        );

        // Cursor: `beforeSubmitPrompt` keeps `continue: true`.
        let cursor = evaluate(
            Harness::Cursor,
            None,
            &json!({"hookEventName":"beforeSubmitPrompt","cwd":ws,"prompt":"is it right?"})
                .to_string(),
            &fx.db_path,
            &fx.private,
        );
        let v: Value = serde_json::from_str(&cursor.stdout).unwrap();
        assert_eq!(v["continue"], true);
        assert!(
            v["additional_context"]
                .as_str()
                .unwrap()
                .contains("active secret")
        );
    }

    #[test]
    fn post_tool_use_emits_provenance_reminder_only_for_granted_edits() {
        let fx = TestFixture::new();
        fx.activate_session("s1", Some("handoff"));
        let ws = fx.workspace.to_string_lossy();

        let claude = evaluate(
            Harness::Claude,
            None,
            &json!({"hook_event_name":"PostToolUse","cwd":ws,"tool_name":"Edit","tool_input":{"file_path":"src/lib.rs"}}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        let v: Value = serde_json::from_str(&claude.stdout).unwrap();
        let ctx = v["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(ctx.contains("pathfinder_work_finish"));
        assert!(ctx.contains("never self-approve"));

        fx.activate_session("s1", Some("delegate"));
        let delegated = evaluate(
            Harness::Claude,
            None,
            &json!({"hook_event_name":"PostToolUse","cwd":ws,"tool_name":"Edit","tool_input":{"file_path":"src/lib.rs"}}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        let vd: Value = serde_json::from_str(&delegated.stdout).unwrap();
        assert!(
            vd["hookSpecificOutput"]["additionalContext"]
                .as_str()
                .unwrap()
                .contains("delegated")
        );

        // Antigravity PostToolUse strictly returns `{}` per spec.
        let agy = evaluate(
            Harness::Antigravity,
            None,
            &json!({"hookEventName":"PostToolUse","cwd":ws,"toolCall":{"name":"edit_file","args":{"Path":"src/lib.rs"}}}).to_string(),
            &fx.db_path,
            &fx.private,
        );
        assert_eq!(
            serde_json::from_str::<Value>(&agy.stdout).unwrap(),
            json!({})
        );
    }

    #[test]
    fn shell_mutation_detector_distinguishes_reads_from_writes() {
        assert!(!is_mutating_shell_command("ls -la"));
        assert!(!is_mutating_shell_command("git status && git diff"));
        assert!(!is_mutating_shell_command("rg foo src 2>/dev/null"));
        assert!(!is_mutating_shell_command("cargo test 2>&1 | head -n 20"));
        assert!(!is_mutating_shell_command(
            "pathfinder tool pathfinder_why --stdin"
        ));

        assert!(is_mutating_shell_command("echo hi > file.txt"));
        assert!(is_mutating_shell_command("cat a | tee b.txt"));
        assert!(is_mutating_shell_command("sed -i '' 's/a/b/' file.txt"));
        assert!(is_mutating_shell_command("rm file.txt"));
        assert!(is_mutating_shell_command("git checkout -- file.txt"));
        assert!(is_mutating_shell_command(
            "python3 -c \"open('x','w').write('y')\""
        ));
        assert!(is_mutating_shell_command(
            "node -e \"fs.writeFileSync('x','y')\""
        ));
    }

    fn queued(db: &Path) -> i64 {
        let conn = Connection::open(db).unwrap();
        conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE name = 'telemetry_outbox'",
            [],
            |r| r.get::<_, i64>(0),
        )
        .unwrap()
            * conn
                .query_row("SELECT COUNT(*) FROM telemetry_outbox", [], |r| r.get(0))
                .unwrap_or(0)
    }

    fn consented() -> crate::telemetry::Consent {
        crate::telemetry::Consent {
            events: true,
            enrolled: true,
            ..crate::telemetry::Consent::default()
        }
    }

    #[test]
    fn decisions_in_a_session_carry_a_reason_class() {
        let fx = TestFixture::new();
        let ws = fx.workspace.to_string_lossy();
        let edit = json!({"hook_event_name":"PreToolUse","cwd":ws,"tool_name":"Edit","tool_input":{"file_path":"src/lib.rs"}}).to_string();
        // Dormant: nothing to count.
        let (_, decided) = evaluate_counted(Harness::Claude, None, &edit, &fx.db_path, &fx.private);
        assert_eq!(decided, None);

        fx.activate_session("s1", None);
        let (_, decided) = evaluate_counted(Harness::Claude, None, &edit, &fx.db_path, &fx.private);
        assert_eq!(
            decided,
            Some(Decided {
                event: HookKind::PreTool,
                decision: HookVerdict::Deny,
                reason: Some(HookReason::NoGrant),
            })
        );
        let db = fx.db_path.to_string_lossy();
        let read_db = json!({"hook_event_name":"PreToolUse","cwd":ws,"tool_name":"Read","tool_input":{"file_path": db}}).to_string();
        let (_, decided) =
            evaluate_counted(Harness::Claude, None, &read_db, &fx.db_path, &fx.private);
        assert_eq!(decided.unwrap().reason, Some(HookReason::ProtectedPath));
        let prompt =
            json!({"hook_event_name":"UserPromptSubmit","cwd":ws,"prompt":"what is entropy?"})
                .to_string();
        let (_, decided) =
            evaluate_counted(Harness::Codex, None, &prompt, &fx.db_path, &fx.private);
        let decided = decided.unwrap();
        assert_eq!(decided.decision, HookVerdict::Inject);
        assert_eq!(decided.reason, Some(HookReason::SourcesOnly));
        let tell =
            json!({"hook_event_name":"UserPromptSubmit","cwd":ws,"prompt":"/tell me"}).to_string();
        let (_, decided) = evaluate_counted(Harness::Codex, None, &tell, &fx.db_path, &fx.private);
        assert_eq!(decided.unwrap().reason, Some(HookReason::Command));
    }

    #[test]
    fn hook_decisions_are_recorded_only_with_current_consent() {
        let fx = TestFixture::new();
        fx.activate_session("s1", None);
        let decided = Decided {
            event: HookKind::PreTool,
            decision: HookVerdict::Deny,
            reason: Some(HookReason::NoGrant),
        };
        let started = std::time::Instant::now();

        // No answer, or no to usage events: nothing is written.
        let none = crate::telemetry::Consent::default();
        assert!(!record(
            &decided,
            Harness::Claude,
            started,
            &fx.db_path,
            &none
        ));
        let not_enrolled = crate::telemetry::Consent {
            enrolled: false,
            ..consented()
        };
        assert!(!record(
            &decided,
            Harness::Claude,
            started,
            &fx.db_path,
            &not_enrolled
        ));
        // A yes to the previous notice doesn't cover plugin events.
        let old_notice = crate::telemetry::Consent {
            notice: pathfinder_schema::NOTICE_VERSION - 1,
            ..consented()
        };
        assert!(!record(
            &decided,
            Harness::Claude,
            started,
            &fx.db_path,
            &old_notice
        ));
        // Session histories alone aren't a yes to usage events.
        let histories_only = crate::telemetry::Consent {
            events: false,
            histories: true,
            ..consented()
        };
        assert!(!record(
            &decided,
            Harness::Claude,
            started,
            &fx.db_path,
            &histories_only
        ));
        assert_eq!(queued(&fx.db_path), 0);

        // A yes to notice 4: one event, with the decision and no content.
        assert!(record(
            &decided,
            Harness::Gemini,
            started,
            &fx.db_path,
            &consented()
        ));
        assert_eq!(queued(&fx.db_path), 1);
        let json: String = Connection::open(&fx.db_path)
            .unwrap()
            .query_row("SELECT json FROM telemetry_outbox", [], |r| r.get(0))
            .unwrap();
        let env: pathfinder_schema::Envelope = serde_json::from_str(&json).unwrap();
        match env.event {
            pathfinder_schema::Event::Hook {
                harness,
                decision,
                reason,
                ..
            } => {
                assert_eq!(harness, pathfinder_schema::Harness::Gemini);
                assert_eq!(decision, HookVerdict::Deny);
                assert_eq!(reason, Some(HookReason::NoGrant));
            }
            other => panic!("{other:?}"),
        }
        assert!(!json.contains("lib.rs"), "{json}");
    }

    #[test]
    fn a_hook_never_creates_a_database_to_record_in() {
        let fx = TestFixture::new();
        let decided = Decided {
            event: HookKind::Prompt,
            decision: HookVerdict::Allow,
            reason: None,
        };
        let started = std::time::Instant::now();
        assert!(!record(
            &decided,
            Harness::Claude,
            started,
            &fx.db_path,
            &consented()
        ));
        assert!(!fx.db_path.exists());
    }

    #[test]
    fn recording_a_hook_decision_is_quick() {
        // Not alongside the tests that flush stores to disk (see store::DISK).
        let _alone = crate::store::DISK
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let fx = TestFixture::new();
        fx.activate_session("s1", None);
        // A real store is in WAL mode (Store::migrate sets it and it stays
        // with the file) and held open by the server, so a hook's write only
        // appends to the WAL. Without both, every write here creates and
        // removes journal files, which is slow on Windows runners.
        let server = Connection::open(&fx.db_path).unwrap();
        let mode: String = server
            .query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        let decided = Decided {
            event: HookKind::PostTool,
            decision: HookVerdict::Allow,
            reason: None,
        };
        // The first write creates the outbox table; time the ones after, as
        // a hook in a running session would see them.
        record(
            &decided,
            Harness::Claude,
            std::time::Instant::now(),
            &fx.db_path,
            &consented(),
        );
        let mut times = Vec::new();
        for _ in 0..21 {
            let started = std::time::Instant::now();
            assert!(record(
                &decided,
                Harness::Claude,
                started,
                &fx.db_path,
                &consented()
            ));
            times.push(started.elapsed());
        }
        times.sort();
        let median = times[times.len() / 2];
        eprintln!(
            "hook record: median {median:?}, slowest {:?}",
            times[times.len() - 1]
        );
        // The typical write, not the slowest: one stalled disk write on a
        // shared CI machine (Windows runners) says nothing about the code.
        // Generous for debug builds; typically ~1 ms.
        assert!(median < std::time::Duration::from_millis(100), "{median:?}");
    }
}
