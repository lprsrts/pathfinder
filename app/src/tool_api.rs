//! Unified tool engine for Pathfinder's MCP server (`pathfinder mcp`) and JSON
//! CLI subcommand (`pathfinder tool <name>`).
//!
//! Enforces Pathfinder's core invariants (§9–§14):
//! - Append-only honest understanding record (`record_event` rejects raw verdicts)
//! - Secret isolation (`check_start` never returns answer keys; `check_judge`
//!   atomically records verdicts and retires secrets)
//! - Explicit handoff gating (`handoff_begin` refuses unverified parts)
//! - Hash-chained git provenance (`handoff_begin`/`delegate_begin` -> `work_finish`
//!   -> `coverage`)
//! - Verified verbatim source & PDF quoting (`sources.rs` + `pdftext.rs`)

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use futures_util::future::BoxFuture;
use serde_json::{Value, json};

use crate::auth::Credentials;
use crate::config::Config;
use crate::decide::SystemDecider;
use crate::domain::{
    CandidateProposal, MapChange, MapProposal, Part, PartStatus, PendingCandidate, ProposedConcept,
    ProposedPart, Session, SessionMode, Undoable,
};
use crate::engine::{Engine, EngineRequest, StreamSink};
use crate::ledger::{self, Entry, FileDiff};
use crate::plugin_state::{self, PluginSession};
use crate::runtime::Runtime;
use crate::secrets::{FIXED_REPLY, Secret, precheck_hit};
use crate::sources::{self, Hit, Locator, OpenSpec, ProposedHit, Rejected};
use crate::store::Store;
use crate::understanding::{self, ConceptState, EventKind, NewEvent, PriorState};
use crate::validate::{check_candidate, check_change, check_map, format_violations};
use crate::web;

/// The plugin runtime's engine: the host's subagents run the Examiner and
/// Judge (`host_subagent` mode), so nothing in the runtime calls a model.
/// Server checks (S2) have their own engine in [`ToolContext`].
struct PluginNoEngine;

impl Engine for PluginNoEngine {
    fn run_text<'a>(
        &'a self,
        _req: &'a EngineRequest,
        _sink: StreamSink,
    ) -> BoxFuture<'a, Result<String>> {
        Box::pin(async {
            bail!("host_subagent mode: Pathfinder plugin does not invoke external LLM engines")
        })
    }
}

/// Shared execution context for MCP and CLI tool calls.
pub struct ToolContext {
    pub runtime: Arc<Runtime>,
    pub store: Arc<Store>,
    pub default_workspace: PathBuf,
    /// Runs Pathfinder's own Examiner and Judge for a host that can't keep
    /// them apart (S2), when a model is configured. Nothing else uses it,
    /// so a host with subagents never spends on the account.
    server_checks: Option<Arc<dyn Engine>>,
    /// How long one of those model calls may take.
    check_timeout: std::time::Duration,
    /// The last verdict the server's Judge recorded in each session: a host
    /// that gave up waiting and asks again gets it back instead of an error.
    /// The session's next check start drops it.
    server_verdicts: std::sync::Mutex<HashMap<String, RecordedVerdict>>,
    /// How long a recorded verdict is handed back.
    verdict_kept: std::time::Duration,
}

/// A verdict the server's Judge recorded, for a host that asks again.
struct RecordedVerdict {
    candidate_id: String,
    secret_id: String,
    at: std::time::Instant,
    verdict: Value,
}

/// How long a recorded verdict is handed back to a host that asks again:
/// long enough for a retry, short enough that a later judge call isn't
/// taken for one.
const VERDICT_KEPT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// Said with a verdict handed back to a host that asks again.
const VERDICT_ALREADY_RECORDED: &str = "This is the verdict already recorded for that check; nothing new was recorded. To check again, start a new check with pathfinder_check_start.";

/// How long the server's Examiner or Judge may take before the tool call
/// gives up. A provider alone may wait minutes (first event, retries); the
/// host is waiting on the tool call meanwhile, and MCP clients commonly
/// give up on a request after 60 s, so this stays well under that.
pub const SERVER_CHECK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(45);

impl ToolContext {
    /// Opens the system Pathfinder SQLite store and runtime using optional
    /// decision-model credentials only (zero LLM API keys required).
    pub fn system(default_workspace: PathBuf) -> Result<Self> {
        let cfg = Config::load();
        let store = Arc::new(Store::open(&cfg.db_path)?);
        plugin_state::ensure_table(&store)?;
        let creds = Arc::new(Credentials::system());
        let runtime = Arc::new(
            Runtime::new(store.clone(), Arc::new(PluginNoEngine))
                .with_decider(Arc::new(SystemDecider::new(creds.clone()))),
        );
        Ok(Self {
            runtime,
            store,
            default_workspace,
            server_checks: Some(Arc::new(crate::agent::ApiEngine::with_credentials(creds))),
            check_timeout: SERVER_CHECK_TIMEOUT,
            server_verdicts: Default::default(),
            verdict_kept: VERDICT_KEPT,
        })
    }

    pub fn with_runtime(
        runtime: Arc<Runtime>,
        store: Arc<Store>,
        default_workspace: PathBuf,
    ) -> Result<Self> {
        plugin_state::ensure_table(&store)?;
        Ok(Self {
            runtime,
            store,
            default_workspace,
            server_checks: None,
            check_timeout: SERVER_CHECK_TIMEOUT,
            server_verdicts: Default::default(),
            verdict_kept: VERDICT_KEPT,
        })
    }

    /// Runs server checks through `engine`, each call bounded by `timeout`.
    pub fn with_server_checks(
        mut self,
        engine: Arc<dyn Engine>,
        timeout: std::time::Duration,
    ) -> Self {
        self.server_checks = Some(engine);
        self.check_timeout = timeout;
        self
    }

    /// The engine and models for server checks, if a model is configured.
    fn server_checks(&self) -> Option<(Arc<dyn Engine>, crate::engine::TierModels)> {
        let engine = self.server_checks.clone()?;
        Some((engine, self.runtime.server_check_models()?))
    }

    /// Whether a host without subagents can take checks here: the server
    /// writes and grades them with its own model.
    pub fn server_checks_ready(&self) -> bool {
        self.server_checks().is_some()
    }

    pub(crate) fn resolve_workspace(&self, args: &Value) -> PathBuf {
        args.get("workspace")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.default_workspace.clone())
    }

    fn load_session(&self, cwd: &Path, args: &Value) -> Result<Session> {
        if let Some(sid) = args
            .get("session_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return self
                .store
                .load_session(sid)?
                .ok_or_else(|| anyhow!("unknown session `{sid}`"));
        }
        let ps = plugin_state::get(&self.store, cwd)?.ok_or_else(|| {
            anyhow!(
                "no Pathfinder session exists for workspace `{}`; call pathfinder_session_start first",
                cwd.display()
            )
        })?;
        self.store
            .load_session(&ps.session_id)?
            .ok_or_else(|| anyhow!("session `{}` not found in database", ps.session_id))
    }

    fn load_session_optional(&self, cwd: &Path, args: &Value) -> Option<Session> {
        self.load_session(cwd, args).ok()
    }
}

/// What a tool may do to the record and the workspace. Hosts read it from
/// the tool's annotations to decide which calls to confirm first, and
/// treat a tool without them as a write.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Effect {
    /// Only reads.
    Reads,
    /// Records events, opens checks or grants, or moves the session on,
    /// without losing what is already recorded.
    Writes,
    /// Can also replace or remove what the session holds.
    Replaces,
}

/// Whether a tool sends anything past the workspace and Pathfinder's record
/// (the web, a model provider).
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Reach {
    Local,
    Outside,
}

/// A tool's MCP annotations (`ToolAnnotations`, MCP 2025-06-18).
pub(crate) fn annotations(title: &str, effect: Effect, reach: Reach) -> Value {
    json!({
        "title": title,
        "readOnlyHint": effect == Effect::Reads,
        "destructiveHint": effect == Effect::Replaces,
        "idempotentHint": effect == Effect::Reads,
        "openWorldHint": reach == Reach::Outside,
    })
}

/// JSON Schema definitions for the 11 Pathfinder tools (shared by MCP `tools/list`
/// and `pathfinder tool --list`).
///
/// These are sent with every model request in most harnesses, so they stay lean:
/// related operations share one tool with an `action`, each description is one
/// line on what and when plus a `Returns:` line, and each parameter has one
/// canonical name. The 20 tool names from 0.5 still dispatch (see `call_tool`),
/// and handlers still accept the older parameter aliases.
pub fn tool_definitions() -> Vec<Value> {
    let ws = || json!({"type": "string"});
    let concept_defs = json!({
        "type": "array",
        "items": {
            "type": "object",
            "required": ["id"],
            "properties": {
                "id": {"type": "string"},
                "label": {"type": "string"},
                "domain": {"type": "string"},
                "needs": {"type": "array", "items": {"type": "string"}}
            }
        }
    });
    let part_defs = json!({
        "type": "array",
        "items": {
            "type": "object",
            "required": ["id", "title", "concepts"],
            "properties": {
                "id": {"type": "string", "description": "Slug, max 12 chars."},
                "title": {"type": "string"},
                "note": {"type": "string"},
                "depends_on": {"type": "array", "items": {"type": "string"}},
                "concepts": {"type": "array", "items": {"type": "string"}, "description": "1-4 concept ids from `concepts`."}
            }
        }
    });
    vec![
        json!({
            "name": "pathfinder_session",
            // `start` with a map replaces the session's map, as `pathfinder_map set` does.
            "annotations": annotations("Pathfinder session", Effect::Replaces, Reach::Local),
            "description": "start: open or resume a session (turns on the edit guard); pass `map` to set the map in the same call. status: current state. end: close it. Returns: session state and workspace files (start), the first part's focus (start with map), or /why and coverage (end).",
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {"type": "string", "enum": ["start", "status", "end"]},
                    "workspace": {"type": "string", "description": "Folder to work in (default: current)."},
                    "goal": {"type": "string"},
                    "map": {"type": "object", "description": "start: {brief, concepts, parts} as in pathfinder_map set."},
                    "session_id": {"type": "string"},
                    "new_session": {"type": "boolean"},
                    "language": {"type": "string", "description": "Two-letter code."}
                }
            }
        }),
        json!({
            "name": "pathfinder_map",
            // `set` replaces the map and its parts' logs; `change` can remove parts.
            "annotations": annotations("Task map", Effect::Replaces, Reach::Local),
            "description": "set: the task map, parts in dependency order on 1-4 core concepts each. change: apply a change the user accepted. focus: switch part. Returns: the map and the active part's focus, or validation errors.",
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {"type": "string", "enum": ["set", "change", "focus"]},
                    "workspace": ws(),
                    "brief": {"type": "string"},
                    "goal": {"type": "string"},
                    "concepts": concept_defs,
                    "parts": part_defs,
                    "remove": {"type": "array", "items": {"type": "string"}},
                    "part": {"type": "string", "description": "focus: part id or 'next'."}
                }
            }
        }),
        json!({
            "name": "pathfinder_source",
            // Records what was read and searched; `web` searches the web.
            "annotations": annotations("Find and open sources", Effect::Writes, Reach::Outside),
            "description": "find: search workspace files and PDFs. open: files, line ranges or PDF pages. verify: check quotes word for word. web: search papers and the web. Returns: verbatim text with locations.",
            "inputSchema": {
                "type": "object",
                "required": ["action"],
                "properties": {
                    "action": {"type": "string", "enum": ["find", "open", "verify", "web"]},
                    "workspace": ws(),
                    "query": {"type": "string"},
                    "targets": {"type": "array", "items": {"type": "string"}, "description": "open: e.g. 'a.md', 'b.rs:10-40', 'c.pdf p.3'."},
                    "hits": {
                        "type": "array",
                        "items": {
                            "type": "object",
                            "required": ["file", "quote"],
                            "properties": {"file": {"type": "string"}, "page": {"type": "integer"}, "quote": {"type": "string"}}
                        }
                    }
                }
            }
        }),
        json!({
            "name": "pathfinder_record_event",
            "annotations": annotations("Record a learning event", Effect::Writes, Reach::Local),
            "description": "Record what the user did or was given: `told` before any /tell answer, `claim`/`retract_claim` for \"I already know this\" and /undo. Never a pass or fail.",
            "inputSchema": {
                "type": "object",
                "required": ["kind"],
                "properties": {
                    "workspace": ws(),
                    "kind": {
                        "type": "string",
                        "enum": ["touched", "read", "searched", "claim", "told", "revisit", "retract_claim", "log_entry"]
                    },
                    "part_id": {"type": "string"},
                    "concept": {"type": "string"},
                    "text": {"type": "string"},
                    "question": {"type": "string"},
                    "event_id": {"type": "integer", "description": "retract_claim: the claim."}
                }
            }
        }),
        json!({
            "name": "pathfinder_report",
            "annotations": annotations("Understanding record and coverage", Effect::Reads, Reach::Local),
            "description": "why: the understanding record (shown, claimed, told, delegated). coverage: how much of the working tree the user can vouch for, per file.",
            "inputSchema": {
                "type": "object",
                "required": ["view"],
                "properties": {
                    "view": {"type": "string", "enum": ["why", "coverage"]},
                    "workspace": ws(),
                    "part_id": {"type": "string"}
                }
            }
        }),
        json!({
            "name": "pathfinder_check_start",
            "annotations": annotations("Open an understanding check", Effect::Writes, Reach::Local),
            "description": "Open an understanding check. Main thread: part_id and summary; returns target concepts and whether the candidate should be flawed, or (mode server_model) the server's candidate. Examiner subagent: also candidate, flawed, key_reason; returns only secret_id and the candidate.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": ws(),
                    "part_id": {"type": "string"},
                    "summary": {"type": "string", "description": "The user's own words."},
                    "exam": {"type": "boolean", "description": "Open question instead of a candidate."},
                    "candidate": {"type": "string"},
                    "flawed": {"type": "boolean"},
                    "key_reason": {"type": "string", "description": "The hidden answer key."}
                }
            }
        }),
        json!({
            "name": "pathfinder_check_secret_for_judge",
            "annotations": annotations("Read a check's answer key", Effect::Reads, Reach::Local),
            "description": "Judge subagent only, never the main thread: read the hidden key for a waiting check. Returns: candidate or question, and the key.",
            "inputSchema": {
                "type": "object",
                "required": ["secret_id"],
                "properties": {"workspace": ws(), "secret_id": {"type": "string"}}
            }
        }),
        json!({
            "name": "pathfinder_check_judge",
            "annotations": annotations("Record a check's verdict", Effect::Writes, Reach::Local),
            "description": "Record the Judge subagent's grading of the user's verdict; retires the check. Set is_judgment=false if the message was not a verdict. For a server_model check, send only user_judgment: the server's Judge grades it. Returns: pass and feedback.",
            "inputSchema": {
                "type": "object",
                "required": ["user_judgment"],
                "properties": {
                    "workspace": ws(),
                    "secret_id": {"type": "string"},
                    "user_judgment": {"type": "string"},
                    "is_judgment": {"type": "boolean"},
                    "pass": {"type": "boolean"},
                    "feedback": {"type": "string"},
                    "misconception": {"type": "string", "description": "The wrong belief behind a fail."}
                }
            }
        }),
        json!({
            "name": "pathfinder_gate_check",
            // The draft goes to the decision model.
            "annotations": annotations("Check a draft reply", Effect::Reads, Reach::Outside),
            "description": "While a check is waiting, test a draft reply for hints at the answer before sending it. Returns: allowed, or the fixed reply to send instead.",
            "inputSchema": {
                "type": "object",
                "required": ["draft"],
                "properties": {
                    "workspace": ws(),
                    "draft": {"type": "string"},
                    "strict": {"type": "boolean", "description": "Only for a /tell answer: fail closed without a decision service."}
                }
            }
        }),
        json!({
            "name": "pathfinder_work_begin",
            "annotations": annotations("Hand off or delegate a part", Effect::Writes, Reach::Local),
            "description": "Open an edit grant for a part. handoff: the user has shown they understand it (refused otherwise). delegate: handed over without understanding; never vouched.",
            "inputSchema": {
                "type": "object",
                "required": ["kind"],
                "properties": {
                    "kind": {"type": "string", "enum": ["handoff", "delegate"]},
                    "workspace": ws(),
                    "part_id": {"type": "string"},
                    "instructions": {"type": "string"}
                }
            }
        }),
        json!({
            "name": "pathfinder_work_finish",
            "annotations": annotations("Finish the edits for a part", Effect::Writes, Reach::Local),
            "description": "Call alone, after every edit has completed: records the changes in the ledger and closes the grant. Handoff: in_review, then approve or object only after the user's own /approve or /object; never approve on your own.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "workspace": ws(),
                    "part_id": {"type": "string"},
                    "outcome": {"type": "string", "enum": ["in_review", "approve", "object", "delegated"]},
                    "report": {"type": "string"},
                    "objection": {"type": "string"},
                    "instructions": {"type": "string"}
                }
            }
        }),
    ]
}

/// Whether the host can run the Examiner and Judge as subagents, apart from
/// the model that talks to the learner (§11). Without them that one model
/// would write the key, read it and grade the learner itself, and the record
/// would call it isolated. So such a host gets checks only when the server
/// has a model to run its own Examiner and Judge (S2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Host {
    WithSubagents,
    WithoutSubagents,
    /// `pathfinder tool`: it can't tell which app ran it, so it isn't
    /// refused, and its verdicts are recorded as unconfirmed.
    CommandLine,
}

/// What every check tool answers on a host without subagents when the
/// server has no model, for the model to pass on to the learner. It says
/// "can't confirm", not "has no subagents": the host is known only by the
/// name it sends.
pub const NO_CHECKS_HERE: &str = "Checks of understanding can't run here. Pathfinder can't confirm this app keeps the answer key apart from the model talking to the user, so that one model could write the key, see it and grade the user, and that isn't evidence. Pathfinder records no check from this app. Checks work in the coding harnesses Pathfinder has a plugin for, such as Claude Code and Codex, in the Pathfinder terminal app, and here once the computer running this Pathfinder server has a model account connected (`pathfinder auth login` there). Tell the user this, and don't quiz or grade them yourself.";

/// What a check opened by Pathfinder's own Examiner answers to anything but
/// its own Judge: Pathfinder never hands its key to a host.
pub const KEY_STAYS_ON_SERVER: &str = "This check was written by Pathfinder's server, which keeps its answer key: Pathfinder's own Judge grades the user's verdict. Ask the user whether the candidate is right or flawed, and why, then pass their words to pathfinder_check_judge as user_judgment, in the app where the check was opened. Don't grade it yourself.";

/// What the server Judge answers about a check a host's subagents opened.
pub const CHECK_OPENED_ELSEWHERE: &str = "This check was opened by an app that runs its own Examiner and Judge, so it's graded there. Finish it in that app, or start a new check here with pathfinder_check_start.";

/// The tools that open, read or grade a check.
const CHECK_TOOLS: &[&str] = &[
    "pathfinder_check_start",
    "pathfinder_check_secret_for_judge",
    "pathfinder_check_judge",
];

/// Dispatches one tool call by name and returns its JSON result. The 20 tool
/// names from 0.5 stay accepted so older skills and scripts keep working.
/// On a host without subagents the check tools refuse before touching the
/// store, unless the server has a model for its own Examiner and Judge: no
/// secret is made, so nothing can count for a handoff (G6).
pub async fn call_tool_on(ctx: &ToolContext, host: Host, name: &str, args: Value) -> Result<Value> {
    if host == Host::WithoutSubagents && CHECK_TOOLS.contains(&name) {
        if !ctx.server_checks_ready() {
            bail!(NO_CHECKS_HERE);
        }
        if name == "pathfinder_check_secret_for_judge" {
            bail!(KEY_STAYS_ON_SERVER);
        }
    }
    let mut out = dispatch(ctx, host, name, args).await?;
    if host == Host::WithoutSubagents && ctx.server_checks_ready() {
        // Session results name how checks are kept apart: here, on the server.
        fn server_mode(v: Option<&mut Value>) {
            if let Some(mode) = v.and_then(|v| v.get_mut("mode"))
                && mode == "host_subagent"
            {
                *mode = json!(understanding::Isolation::ServerModel.as_str());
            }
        }
        server_mode(out.get_mut("capabilities"));
        server_mode(Some(&mut out));
    }
    Ok(out)
}

async fn dispatch(ctx: &ToolContext, host: Host, name: &str, args: Value) -> Result<Value> {
    match name {
        "pathfinder_session" => session_tool(ctx, args).await,
        "pathfinder_map" => map_tool(ctx, args).await,
        "pathfinder_source" => source_tool(ctx, args).await,
        "pathfinder_report" => match action(&args, "view")?.as_str() {
            "why" => why(ctx, args),
            // Read-only, as its annotations say.
            "coverage" if args.get("export").is_some_and(|e| e != false) => {
                bail!("the report tool doesn't export; run `pathfinder coverage --export`")
            }
            "coverage" => coverage_value(&ctx.store, &ctx.resolve_workspace(&args), false),
            other => bail!("unknown view `{other}`; use why or coverage"),
        },
        "pathfinder_work_begin" => match action(&args, "kind")?.as_str() {
            "handoff" => handoff_begin(ctx, args),
            "delegate" => delegate_begin(ctx, args),
            other => bail!("unknown kind `{other}`; use handoff or delegate"),
        },
        "pathfinder_record_event" => record_event(ctx, args),
        "pathfinder_check_start" if host == Host::WithoutSubagents => {
            server_check_start(ctx, args).await
        }
        "pathfinder_check_start" => check_start(ctx, args).await,
        "pathfinder_check_secret_for_judge" => check_secret_for_judge(ctx, args),
        "pathfinder_check_judge" => check_judge(ctx, host, args).await,
        "pathfinder_gate_check" => gate_check(ctx, host, args).await,
        "pathfinder_work_finish" => work_finish(ctx, args).await,
        // Tool names from 0.5.
        "pathfinder_session_start" => session_start(ctx, args),
        "pathfinder_session_end" => session_end(ctx, args),
        "pathfinder_session_status" => session_status(ctx, args),
        "pathfinder_map_set" => map_set(ctx, args).await,
        "pathfinder_map_change" => map_change(ctx, args).await,
        "pathfinder_part_focus" => part_focus(ctx, args),
        "pathfinder_source_find" => source_find(ctx, args),
        "pathfinder_source_open" => source_open(ctx, args),
        "pathfinder_source_verify_quotes" => source_verify_quotes(ctx, args),
        "pathfinder_web_search" => web_search(ctx, args).await,
        "pathfinder_why" => why(ctx, args),
        "pathfinder_handoff_begin" => handoff_begin(ctx, args),
        "pathfinder_delegate_begin" => delegate_begin(ctx, args),
        "pathfinder_coverage" => coverage(ctx, args),
        other => bail!("unknown Pathfinder tool `{other}`"),
    }
}

/// The required selector (`action`, `view` or `kind`) of a merged tool.
fn action(args: &Value, key: &str) -> Result<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("`{key}` is required"))
}

/// `args` with `extra`'s fields merged in, keeping `workspace`.
fn with_fields(args: &Value, extra: &Value) -> Value {
    let mut out = json!({});
    if let Some(ws) = args.get("workspace") {
        out["workspace"] = ws.clone();
    }
    if let Some(obj) = extra.as_object() {
        for (k, v) in obj {
            out[k] = v.clone();
        }
    }
    out
}

/// The active part's focus, attached to session and map results so the agent
/// does not need a separate focus call.
fn focus_of_active(ctx: &ToolContext, args: &Value) -> Option<Value> {
    let cwd = ctx.resolve_workspace(args);
    let active = ctx.load_session(&cwd, args).ok()?.active?;
    part_focus(ctx, with_fields(args, &json!({"part": active}))).ok()
}

async fn session_tool(ctx: &ToolContext, args: Value) -> Result<Value> {
    match action(&args, "action")?.as_str() {
        "start" => {
            let mut started = session_start(ctx, args.clone())?;
            if let Some(map) = args.get("map").filter(|m| m.get("parts").is_some()) {
                let mut map_args = with_fields(&args, map);
                if let Some(goal) = args.get("goal") {
                    map_args["goal"] = goal.clone();
                }
                match map_set(ctx, map_args).await {
                    Ok(set) => {
                        started["map"] = set;
                        if let Some(focus) = focus_of_active(ctx, &args) {
                            started["focus"] = focus;
                        }
                    }
                    // The session is open either way; report the map problem.
                    Err(e) => started["map_error"] = json!(format!("{e:#}")),
                }
            }
            Ok(match crate::update::known() {
                Some(version) => with_update_first(started, version),
                None => started,
            })
        }
        "status" => session_status(ctx, args),
        "end" => session_end(ctx, args),
        other => bail!("unknown action `{other}`; use start, status or end"),
    }
}

async fn map_tool(ctx: &ToolContext, args: Value) -> Result<Value> {
    match action(&args, "action")?.as_str() {
        "set" | "change" => {
            let set = action(&args, "action")? == "set";
            let mut out = if set {
                map_set(ctx, args.clone()).await?
            } else {
                map_change(ctx, args.clone()).await?
            };
            if let Some(focus) = focus_of_active(ctx, &args) {
                out["focus"] = focus;
            }
            Ok(out)
        }
        "focus" => part_focus(ctx, args),
        other => bail!("unknown action `{other}`; use set, change or focus"),
    }
}

async fn source_tool(ctx: &ToolContext, args: Value) -> Result<Value> {
    match action(&args, "action")?.as_str() {
        "find" => source_find(ctx, args),
        "verify" => source_verify_quotes(ctx, args),
        "web" => web_search(ctx, args).await,
        "open" => {
            let mut targets: Vec<String> = match args.get("targets") {
                Some(Value::Array(a)) => a
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect(),
                _ => Vec::new(),
            };
            if let Some(t) = args.get("target").and_then(Value::as_str) {
                targets.push(t.to_string());
            }
            if targets.is_empty() {
                // Older callers may still pass `file`/`page`/`line`/`end`.
                return source_open(ctx, args);
            }
            let opened: Vec<Value> = targets
                .iter()
                .take(8)
                .map(|t| {
                    source_open(ctx, with_fields(&args, &json!({"target": t})))
                        .unwrap_or_else(|e| json!({"target": t, "error": format!("{e:#}")}))
                })
                .collect();
            Ok(json!({"opened": opened}))
        }
        other => bail!("unknown action `{other}`; use find, open, verify or web"),
    }
}

fn capabilities_json(ctx: &ToolContext, session: &Session, cwd: &Path, with_limits: bool) -> Value {
    let decision_service = ctx.runtime.has_decision_service(session);
    let decision_model = if decision_service {
        "configured"
    } else {
        "deterministic_only"
    };
    let is_git = ledger::repo_root(cwd).is_some();
    let mut caps = json!({
        "mode": "host_subagent",
        "decision_model": decision_model,
        "decision_service_available": decision_service,
        "gate_mode": if decision_service { "decision_service" } else { "precheck_only" },
        "is_git_repo": is_git,
        "checked_review_default": "off",
    });
    // Host-harness limits (theory §14), stated once at session start and only
    // where they change what the agent should do.
    if with_limits {
        let mut limits = vec![
            "Replies stream straight to the user: run pathfinder_gate_check on drafts while a check is waiting.",
            "Examiner and Judge must run apart from you: as fresh subagents on this harness's model, or on Pathfinder's server when check_start says mode server_model. Never write or grade a check yourself.",
        ];
        if !decision_service {
            limits.push("No decision model: the gate only catches echoed answer keys.");
        }
        caps["limits"] = json!(limits);
    }
    caps
}

/// Up to 40 workspace files (gitignore-aware, 3 levels deep), so the agent can
/// open the relevant ones without a search round trip first.
fn workspace_files(root: &Path) -> Value {
    const MAX: usize = 40;
    let mut files: Vec<String> = ignore::WalkBuilder::new(root)
        .max_depth(Some(3))
        .build()
        .flatten()
        .filter(|e| e.path().is_file())
        .filter_map(|e| {
            let rel = e
                .path()
                .strip_prefix(root)
                .ok()?
                .to_string_lossy()
                .replace('\\', "/");
            (!rel.starts_with(".pathfinder/")).then_some(rel)
        })
        .take(2_000)
        .collect();
    files.sort();
    let total = files.len();
    files.truncate(MAX);
    if total > MAX {
        json!({"paths": files, "more": total - MAX})
    } else {
        json!({"paths": files})
    }
}

fn edit_grant_json(ps: Option<&PluginSession>) -> Value {
    match ps.and_then(|p| p.edit_grant_kind.as_deref()) {
        Some(kind) => {
            let p = ps.unwrap();
            json!({
                "kind": kind,
                "part_id": p.edit_grant_part_id,
                "base_tree": p.edit_grant_base_tree,
                "granted_at": p.edit_grant_granted_at,
            })
        }
        None => Value::Null,
    }
}

fn parts_summary_json(session: &Session) -> Vec<Value> {
    session
        .map
        .parts
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "title": p.title,
                "note": p.note,
                "status": p.status,
                "status_label": p.status.label(),
                "depends_on": p.depends_on,
                "concepts": p.concepts,
                "log_count": p.log.len(),
                "has_summary": p.summary.is_some(),
                "unreviewed_count": p.unreviewed.len(),
            })
        })
        .collect()
}

fn concept_views_json(ctx: &ToolContext, session: &Session, concept_ids: &[String]) -> Vec<Value> {
    let views = ctx
        .runtime
        .api_concept_views(session, concept_ids)
        .unwrap_or_default();
    let all_concepts: HashMap<String, understanding::Concept> = ctx
        .store
        .all_concepts()
        .unwrap_or_default()
        .into_iter()
        .map(|c| (c.id.clone(), c))
        .collect();
    concept_ids
        .iter()
        .map(|id| {
            let meta = all_concepts.get(id);
            let view = views.get(id);
            let prior = view.and_then(|v| v.prior.as_ref()).map(|p| match p {
                PriorState::SolidElsewhere { .. } => "solid_elsewhere",
                PriorState::ShownElsewhere { .. } => "shown_elsewhere",
            });
            json!({
                "id": id,
                "label": meta.map(|c| c.label.as_str()).unwrap_or(id.as_str()),
                "domain": meta.map(|c| c.domain.as_str()).unwrap_or(""),
                "state": view.map(|v| v.state.label()).unwrap_or("unknown"),
                "has_evidence": view.is_some_and(|v| v.state.has_evidence()),
                "passes": view.map(|v| v.passes).unwrap_or(0),
                "fails": view.map(|v| v.fails).unwrap_or(0),
                "open_misconceptions": view.map(|v| v.open_misconceptions.clone()).unwrap_or_default(),
                "prior": prior,
            })
        })
        .collect()
}

fn hit_json(hit: &Hit) -> Value {
    match &hit.at {
        Locator::Local { file, page, line } => json!({
            "kind": "local",
            "locator": hit.at.to_string(),
            "file": file,
            "page": page,
            "line": line,
            "quote": hit.quote,
        }),
        Locator::Web { url, section } => json!({
            "kind": "web",
            "locator": hit.at.to_string(),
            "url": url,
            "section": section,
            "quote": hit.quote,
        }),
    }
}

fn split_search_terms(arg: &str) -> Vec<String> {
    let mut terms = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in arg.chars() {
        match (quote, ch) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), c) => cur.push(c),
            (None, '"' | '\'') if cur.is_empty() => quote = Some(ch),
            (None, c) if c.is_whitespace() => {
                if !cur.is_empty() {
                    terms.push(std::mem::take(&mut cur));
                }
            }
            (None, c) => cur.push(c),
        }
    }
    if !cur.is_empty() {
        terms.push(cur);
    }
    terms
}

// ---------------------------------------------------------------------------
// 1. Session lifecycle tools
// ---------------------------------------------------------------------------

/// Adds a newer release for the agent to pass on: a harness user never sees
/// the TUI's notice, so without this their install stays on its version.
/// It goes first, because agents skipped it at the end of a long result.
fn with_update_first(started: Value, version: String) -> Value {
    let current = env!("CARGO_PKG_VERSION");
    let mut out = serde_json::Map::new();
    out.insert(
        "update".into(),
        json!({
            "version": version,
            "current": current,
            "tell_user": format!(
                "Pathfinder {version} is out (you have {current}). Run `pathfinder update` in a terminal, then restart this app to use it."
            ),
            "how": "Put tell_user word for word as the first line of the message that ends this turn. Once per session; don't run the update yourself.",
        }),
    );
    if let Value::Object(rest) = started {
        out.extend(rest);
    }
    Value::Object(out)
}

fn session_start(ctx: &ToolContext, args: Value) -> Result<Value> {
    let raw_cwd = ctx.resolve_workspace(&args);
    let root_str = crate::project::key_for(&raw_cwd);
    let root = PathBuf::from(&root_str);

    let explicit_id = args
        .get("session_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let new_session = args
        .get("new_session")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let (mut session, resumed) = if let Some(sid) = explicit_id {
        let s = ctx
            .store
            .load_session(sid)?
            .ok_or_else(|| anyhow!("unknown session `{sid}`"))?;
        (s, true)
    } else if !new_session
        && let Some(existing_ps) = plugin_state::get(&ctx.store, &root)?
        && let Some(s) = ctx.store.load_session(&existing_ps.session_id)?
    {
        (s, true)
    } else {
        let sid = uuid::Uuid::new_v4().to_string();
        let s = ctx.runtime.create_session(sid, root.clone())?;
        (s, false)
    };

    if let Some(goal) = args
        .get("goal")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|g| !g.is_empty())
    {
        session.goal = Some(goal.to_string());
    }
    if let Some(lang) = args
        .get("language")
        .and_then(Value::as_str)
        .and_then(crate::i18n::code)
    {
        session.language = Some(lang);
    }
    ctx.store.save_session(&session)?;

    let ps = plugin_state::activate(&ctx.store, &root, &session.id)?;
    let active_secrets = plugin_state::active_secret_ids(&ctx.store, &session.id)?;
    let caps = capabilities_json(ctx, &session, &root, true);

    Ok(json!({
        "session_id": session.id,
        "workspace_root": ps.workspace_root,
        "active": ps.active,
        "resumed": resumed,
        "goal": session.goal,
        "mode": "host_subagent",
        "decision_model": caps["decision_model"],
        "session_mode": session.mode,
        "active_part": session.active,
        "parts_count": session.map.parts.len(),
        "has_active_secret": !active_secrets.is_empty(),
        "active_secret_ids": active_secrets,
        "edit_grant": edit_grant_json(Some(&ps)),
        "capabilities": caps,
        "files": workspace_files(&root),
    }))
}

fn session_end(ctx: &ToolContext, args: Value) -> Result<Value> {
    let raw_cwd = ctx.resolve_workspace(&args);
    let root_str = crate::project::key_for(&raw_cwd);
    let root = PathBuf::from(&root_str);

    let session = ctx.load_session_optional(&root, &args);
    let deactivated = plugin_state::deactivate(&ctx.store, &root)?;

    let why_text = session
        .as_ref()
        .map(|s| ctx.runtime.api_why(s, false))
        .unwrap_or_else(|| "No active Pathfinder session record for this workspace.".into());
    let cov = coverage_value(&ctx.store, &root, false)?;

    Ok(json!({
        "workspace_root": root_str,
        "session_id": session.as_ref().map(|s| s.id.as_str()),
        "active": false,
        "deactivated": deactivated,
        "why": why_text,
        "coverage": cov,
    }))
}

fn session_status(ctx: &ToolContext, args: Value) -> Result<Value> {
    let raw_cwd = ctx.resolve_workspace(&args);
    let root_str = crate::project::key_for(&raw_cwd);
    let root = PathBuf::from(&root_str);

    let ps = plugin_state::get(&ctx.store, &root)?;
    let session = ctx.load_session_optional(&root, &args);
    let Some(session) = session else {
        return Ok(json!({
            "workspace_root": root_str,
            "active": ps.as_ref().is_some_and(|p| p.active),
            "session_id": ps.as_ref().map(|p| p.session_id.as_str()),
            "has_session": false,
            "edit_grant": edit_grant_json(ps.as_ref()),
            "has_active_secret": false,
            "active_secret_ids": [],
        }));
    };

    let active_secrets = plugin_state::active_secret_ids(&ctx.store, &session.id)?;
    let caps = capabilities_json(ctx, &session, &root, false);
    let active_part = session.active_part().map(|p| {
        json!({
            "id": p.id,
            "title": p.title,
            "status": p.status,
            "status_label": p.status.label(),
            "concepts": concept_views_json(ctx, &session, &p.concepts),
        })
    });

    Ok(json!({
        "workspace_root": root_str,
        "active": ps.as_ref().is_some_and(|p| p.active),
        "session_id": session.id,
        "has_session": true,
        "goal": session.goal,
        "mode": "host_subagent",
        "decision_model": caps["decision_model"],
        "session_mode": session.mode,
        "active_part": active_part,
        "parts": parts_summary_json(&session),
        "pending_candidate_id": session.pending_candidate.as_ref().map(|c| c.id.as_str()),
        "pending_secret_id": session.pending_candidate.as_ref().and_then(|c| c.secret.as_deref()),
        "has_active_secret": !active_secrets.is_empty(),
        "active_secret_ids": active_secrets,
        "edit_grant": edit_grant_json(ps.as_ref()),
        "capabilities": caps,
    }))
}

/// Most log entries per part the session view gets, newest kept, most
/// characters of each, and most characters of all of them together: enough
/// to read back, small enough that hosts never drop the result for its size.
const VIEW_LOG_ENTRIES: usize = 60;
const VIEW_LOG_CHARS: usize = 1200;
const VIEW_LOG_TOTAL_CHARS: usize = 150_000;
/// Most checks the view's history gets, newest kept.
const VIEW_CHECKS: usize = 120;

/// What the session view in an MCP Apps host shows: the map with what each
/// part builds on, each part's log and summary, the concepts with their
/// states, what they need first and the misconceptions a verdict showed,
/// and every judged check over time. It's for the learner's eyes, so it
/// never includes a check's key or candidate.
///
/// While a check waits it leaves out every misconception and every note,
/// not only those near the check: a check can be built to embody one (A5
/// T1), so what went missing would say what the check is about.
pub(crate) fn session_view(ctx: &ToolContext, args: &Value) -> Value {
    let root = PathBuf::from(crate::project::key_for(&ctx.resolve_workspace(args)));
    let Some(session) = ctx.load_session_optional(&root, args) else {
        return json!({"has_session": false});
    };
    let mut concept_ids: Vec<String> = Vec::new();
    for p in &session.map.parts {
        for c in &p.concepts {
            if !concept_ids.contains(c) {
                concept_ids.push(c.clone());
            }
        }
    }
    let waiting = session.pending_candidate.as_ref();
    let held = waiting.is_some();
    let mut logs = if held {
        vec![Vec::new(); session.map.parts.len()]
    } else {
        view_logs(&session)
    };
    let parts: Vec<Value> = session
        .map
        .parts
        .iter()
        .zip(logs.iter_mut())
        .map(|(p, log)| {
            json!({
                "id": p.id,
                "title": p.title,
                "note": p.note,
                "status": p.status,
                "depends_on": p.depends_on,
                "concepts": p.concepts,
                "log": std::mem::take(log),
                "log_count": if held { 0 } else { p.log.len() },
                "has_log": !p.log.is_empty(),
                "summary": p.summary,
                "objections": p.objections.len(),
                "review_missed": p.review_missed,
                "review_caught": p.review_caught,
            })
        })
        .collect();

    let prerequisites = ctx.store.prerequisites().unwrap_or_default();
    let mut concepts = concept_views_json(ctx, &session, &concept_ids);
    for c in &mut concepts {
        let id = c["id"].as_str().unwrap_or("").to_string();
        let needs: Vec<&String> = prerequisites
            .get(&id)
            .into_iter()
            .flatten()
            .filter(|n| concept_ids.contains(n))
            .collect();
        c["needs"] = json!(needs);
        // Only what a verdict already told you. One found in your log is
        // what the next check is built to embody (A5 T1): naming it first
        // would turn that check into a test of memory.
        let statements: Vec<String> = c["open_misconceptions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|_| !held)
            .filter_map(Value::as_str)
            .filter_map(|m| ctx.store.misconception(m).ok().flatten())
            .filter(|m| m.source == "judge")
            .map(|m| m.statement)
            .collect();
        c["open_misconceptions"] = json!(statements);
    }

    let events = ctx
        .store
        .events(&crate::project::key_for(&session.cwd), &concept_ids)
        .unwrap_or_default();
    let here = ctx.store.verdict_event_ids(&session.id).unwrap_or_default();
    let verdict_parts = ctx.store.verdict_parts(&session.id).unwrap_or_default();
    let mut checks = check_history(&events, &here, &verdict_parts, &session.map.parts);
    checks.drain(..checks.len().saturating_sub(VIEW_CHECKS));

    // Ending a session only turns the folder's guard off; the session
    // itself stays, so the view can still show it as a record. A session
    // the folder never had a guard for (the terminal app's) hasn't ended.
    let ended = matches!(
        plugin_state::get(&ctx.store, &session.cwd),
        Ok(Some(p)) if !p.active || p.session_id != session.id
    );

    json!({
        "has_session": true,
        "ended": ended,
        "goal": session.goal,
        "active_part": session.active,
        "parts": parts,
        "concepts": concepts,
        "checks": checks,
        "check_waiting": held,
        "check_waiting_part": waiting.map(|c| c.part_id.as_str()),
    })
}

/// Each part's log for the view, in map order: the newest entries, clipped,
/// the active part's first while the total lasts.
fn view_logs(session: &Session) -> Vec<Vec<String>> {
    let parts = &session.map.parts;
    let mut order: Vec<usize> = (0..parts.len()).collect();
    order.sort_by_key(|&i| session.active.as_deref() != Some(parts[i].id.as_str()));
    let mut left = VIEW_LOG_TOTAL_CHARS;
    let mut out = vec![Vec::new(); parts.len()];
    for i in order {
        let mut kept = Vec::new();
        for entry in parts[i].log.iter().rev().take(VIEW_LOG_ENTRIES) {
            let entry = clip(entry, VIEW_LOG_CHARS);
            let n = entry.chars().count();
            if n > left {
                left = 0;
                break;
            }
            left -= n;
            kept.push(entry);
        }
        kept.reverse();
        out[i] = kept;
    }
    out
}

/// Judged checks and reviews, oldest first: one entry per candidate, with
/// every concept it checked. A passed check on a flawed worked answer says
/// so (`flawed: true`): that pass is what makes a concept solid, and the
/// verdict is in, so it gives nothing away. Failed checks don't carry it.
///
/// The history is the folder's, so `this_session` says which were judged
/// in this session (`here` holds their event ids), and `part` which part
/// of it each was about: as recorded, or for verdicts from before that was
/// kept, the one part holding all its concepts, if only one does.
fn check_history(
    events: &[understanding::Event],
    here: &std::collections::HashSet<i64>,
    verdict_parts: &HashMap<String, String>,
    parts: &[Part],
) -> Vec<Value> {
    // A verdict's events are written together, so a check's concepts are
    // neighbours. Older checks carry an empty id and are never merged.
    let mut checks: Vec<(Option<&str>, Value)> = Vec::new();
    for e in events {
        let (kind, passed) = match e.kind {
            EventKind::Pass => ("check", true),
            EventKind::Fail => ("check", false),
            EventKind::ReviewOk => ("review", true),
            EventKind::ReviewMissed => ("review", false),
            _ => continue,
        };
        let reference = e.reference.as_deref().filter(|r| !r.is_empty());
        let this_session = here.contains(&e.id);
        if let Some((r, c)) = checks.last_mut()
            && reference.is_some()
            && *r == reference
            && c["kind"] == kind
            && c["this_session"] == this_session
        {
            let concepts = c["concepts"].as_array_mut().expect("built below");
            if !concepts.iter().any(|x| x == e.concept.as_str()) {
                concepts.push(json!(e.concept));
            }
            continue;
        }
        let mut c = json!({
            "at": e.at,
            "kind": kind,
            "passed": passed,
            "concepts": [e.concept],
            "this_session": this_session,
        });
        if e.kind == EventKind::Pass && e.detail["flawed"].as_bool() == Some(true) {
            c["flawed"] = json!(true);
        }
        checks.push((reference, c));
    }
    checks
        .into_iter()
        .map(|(reference, mut c)| {
            let part = if c["this_session"] == true {
                reference
                    .and_then(|r| verdict_parts.get(r))
                    .map(String::as_str)
                    .or_else(|| {
                        let concepts = c["concepts"].as_array().expect("built above");
                        let holding: Vec<&Part> = parts
                            .iter()
                            .filter(|p| {
                                concepts
                                    .iter()
                                    .all(|x| p.concepts.iter().any(|pc| x == pc.as_str()))
                            })
                            .collect();
                        match holding[..] {
                            [only] => Some(only.id.as_str()),
                            _ => None,
                        }
                    })
            } else {
                None
            };
            c["part"] = json!(part);
            c
        })
        .collect()
}

fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push('…');
    out
}

// ---------------------------------------------------------------------------
// 2. Map & part navigation tools
// ---------------------------------------------------------------------------

async fn map_set(ctx: &ToolContext, args: Value) -> Result<Value> {
    let cwd = ctx.resolve_workspace(&args);
    let mut session = ctx.load_session(&cwd, &args)?;

    let brief = args
        .get("brief")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let parts: Vec<ProposedPart> = serde_json::from_value(
        args.get("parts")
            .cloned()
            .ok_or_else(|| anyhow!("`parts` array is required"))?,
    )
    .context("parsing `parts`")?;
    let concepts: Vec<ProposedConcept> = match args.get("concepts") {
        Some(v) if !v.is_null() => {
            serde_json::from_value(v.clone()).context("parsing `concepts`")?
        }
        _ => Vec::new(),
    };

    let proposal = MapProposal {
        brief: brief.clone(),
        parts,
        concepts,
    };
    let violations = check_map(&proposal);
    if !violations.is_empty() {
        bail!("invalid map:\n{}", format_violations(&violations));
    }

    if let Some(goal) = args
        .get("goal")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|g| !g.is_empty())
    {
        session.goal = Some(goal.to_string());
    }
    session.map = proposal.to_map();
    session.active = None;
    session.pending_change = None;
    session.pending_candidate = None;
    session.gaps_raised.clear();

    ctx.runtime
        .api_register_map_concepts(&mut session, &proposal.concepts, "map")
        .await?;

    let mut carried_over = Vec::new();
    for i in 0..session.map.parts.len() {
        let part_id = session.map.parts[i].id.clone();
        if session.map.parts[i].status == PartStatus::Open
            && ctx.runtime.api_understanding_status(&session, &part_id)
                == Some(understanding::UnderstandingStatus::Understood)
        {
            session.map.parts[i].status = PartStatus::Understood;
            carried_over.push(session.map.parts[i].title.clone());
        }
    }
    session.advance();
    if session.active.is_none() && !session.map.parts.is_empty() {
        session.active = Some(session.map.parts[0].id.clone());
        session.mode = SessionMode::Working;
    }

    let part_card = ctx.runtime.api_enter_part(&mut session);
    ctx.store.save_session(&session)?;

    let lang = session.language.as_deref();
    let mermaid = session.map.mermaid(session.active.as_deref(), |s| {
        crate::i18n::part_status(lang, s).to_string()
    });

    Ok(json!({
        "session_id": session.id,
        "goal": session.goal,
        "brief": brief,
        "active_part": session.active,
        "carried_over": carried_over,
        "parts": parts_summary_json(&session),
        "map_mermaid": mermaid,
        "part_card": part_card,
    }))
}

async fn map_change(ctx: &ToolContext, args: Value) -> Result<Value> {
    let cwd = ctx.resolve_workspace(&args);
    let mut session = ctx.load_session(&cwd, &args)?;
    if session.map.parts.is_empty() {
        bail!("no map exists yet; call pathfinder_map_set first");
    }

    let change = MapChange {
        brief: args
            .get("brief")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        goal: args
            .get("goal")
            .and_then(Value::as_str)
            .map(|s| s.to_string()),
        parts: match args.get("parts") {
            Some(v) if !v.is_null() => {
                serde_json::from_value(v.clone()).context("parsing `parts`")?
            }
            _ => Vec::new(),
        },
        remove: match args.get("remove") {
            Some(v) if !v.is_null() => {
                serde_json::from_value(v.clone()).context("parsing `remove`")?
            }
            _ => Vec::new(),
        },
        concepts: match args.get("concepts") {
            Some(v) if !v.is_null() => {
                serde_json::from_value(v.clone()).context("parsing `concepts`")?
            }
            _ => Vec::new(),
        },
    };

    let violations = check_change(&change, &session.map);
    if !violations.is_empty() {
        bail!("invalid map change:\n{}", format_violations(&violations));
    }

    session.map = session
        .map
        .with_change(&change)
        .map_err(|e| anyhow!("invalid map change: {e}"))?;
    ctx.runtime
        .api_register_map_concepts(&mut session, &change.concepts, "map")
        .await?;

    if let Some(goal) = change.goal.filter(|g| !g.trim().is_empty()) {
        session.goal = Some(goal);
    }
    if session
        .active
        .as_deref()
        .is_none_or(|id| session.map.get(id).is_none())
    {
        session.active = None;
        session.advance();
    } else if session.mode == SessionMode::Done && !session.map.all_resolved() {
        session.advance();
    }
    session.pending_change = None;
    ctx.store.save_session(&session)?;

    let lang = session.language.as_deref();
    let mermaid = session.map.mermaid(session.active.as_deref(), |s| {
        crate::i18n::part_status(lang, s).to_string()
    });

    Ok(json!({
        "session_id": session.id,
        "goal": session.goal,
        "brief": change.brief,
        "active_part": session.active,
        "parts": parts_summary_json(&session),
        "map_mermaid": mermaid,
    }))
}

fn part_focus(ctx: &ToolContext, args: Value) -> Result<Value> {
    let cwd = ctx.resolve_workspace(&args);
    let mut session = ctx.load_session(&cwd, &args)?;
    let query = args
        .get("part")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("`part` is required"))?;

    let target_id = if query.eq_ignore_ascii_case("next") {
        session
            .map
            .next_open(session.active.as_deref())
            .ok_or_else(|| anyhow!("no other unresolved part on the map"))?
    } else {
        session.map.resolve(query).map_err(|e| anyhow!(e))?
    };

    session.active = Some(target_id.clone());
    session.mode = SessionMode::Working;
    session.pending_candidate = None;
    ctx.runtime.api_retire_stale_secrets(&session);

    let part = session
        .map
        .get(&target_id)
        .cloned()
        .ok_or_else(|| anyhow!("unknown part `{target_id}`"))?;
    let horizon = ctx.runtime.api_horizon(&session, &part);
    let next_step = ctx.runtime.api_next_step(&mut session, true);
    let concepts = concept_views_json(ctx, &session, &part.concepts);
    ctx.store.save_session(&session)?;

    Ok(json!({
        "session_id": session.id,
        "part": {
            "id": part.id,
            "title": part.title,
            "note": part.note,
            "status": part.status,
            "status_label": part.status.label(),
            "depends_on": part.depends_on,
            "concepts": part.concepts,
        },
        "concept_views": concepts,
        "horizon": horizon,
        "next_step": next_step,
    }))
}

// ---------------------------------------------------------------------------
// 3. Verified local & web source tools
// ---------------------------------------------------------------------------

fn source_find(ctx: &ToolContext, args: Value) -> Result<Value> {
    let cwd = ctx.resolve_workspace(&args);
    let mut terms: Vec<String> = match args.get("terms") {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    };
    let query_str = args
        .get("query")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if terms.is_empty() && !query_str.is_empty() {
        terms = split_search_terms(query_str);
    }
    if terms.is_empty() {
        bail!("provide `query` or non-empty `terms`");
    }
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .map(|n| (n as usize).clamp(1, 50))
        .unwrap_or(12);

    let (hits, total) = sources::find_counted(&cwd, &terms, limit);
    let joined = if query_str.is_empty() {
        terms.join(" ")
    } else {
        query_str.to_string()
    };

    let mut lang = None;
    if let Some(session) = ctx.load_session_optional(&cwd, &args) {
        lang = session.language.clone();
        ctx.runtime
            .api_record_source(&session, &joined, EventKind::Searched, &joined);
    }
    let rendered = sources::render(lang.as_deref(), &hits, &terms, false, &[]);

    Ok(json!({
        "query": joined,
        "terms": terms,
        "total": total,
        "hits": hits.iter().map(hit_json).collect::<Vec<_>>(),
        "rendered": rendered,
    }))
}

fn source_open(ctx: &ToolContext, args: Value) -> Result<Value> {
    let cwd = ctx.resolve_workspace(&args);
    let spec = if let Some(target) = args
        .get("target")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        sources::parse_open_spec(target)
    } else if let Some(file) = args
        .get("file")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let page = args.get("page").and_then(Value::as_u64).map(|n| n as usize);
        let line = args.get("line").and_then(Value::as_u64).map(|n| n as usize);
        let end = args.get("end").and_then(Value::as_u64).map(|n| n as usize);
        OpenSpec {
            file: file.to_string(),
            at: page.or(line),
            end,
            line: if page.is_some() { line } else { None },
        }
    } else {
        bail!("provide `target` or `file`");
    };

    let opened = sources::open_spec(&cwd, &spec).map_err(|e| anyhow!(e))?;
    let page_trust = if opened.target.kind == sources::SourceKind::Pdf {
        let page_idx = opened.target.page.unwrap_or(1).saturating_sub(1);
        let trust = sources::unclean_pages(&opened.target.path, &opened.target.rel)
            .get(page_idx)
            .copied()
            .unwrap_or_default();
        Some(match trust {
            crate::pdftext::PageTrust::Clean => "clean",
            crate::pdftext::PageTrust::Shaky => "shaky",
            crate::pdftext::PageTrust::Lettered => "lettered",
            crate::pdftext::PageTrust::Unquotable => "unquotable",
        })
    } else {
        None
    };

    if let Some(session) = ctx.load_session_optional(&cwd, &args) {
        ctx.runtime.api_record_source(
            &session,
            &opened.target.rel,
            EventKind::Read,
            &opened.target.rel,
        );
    }

    Ok(json!({
        "file": opened.target.rel,
        "kind": format!("{:?}", opened.target.kind).to_lowercase(),
        "page": opened.target.page,
        "lines": opened.target.lines.map(|(a, b)| json!([a, b])),
        "page_trust": page_trust,
        "markdown": opened.markdown,
    }))
}

fn source_verify_quotes(ctx: &ToolContext, args: Value) -> Result<Value> {
    let cwd = ctx.resolve_workspace(&args);
    let proposed: Vec<ProposedHit> = serde_json::from_value(
        args.get("hits")
            .cloned()
            .ok_or_else(|| anyhow!("`hits` array is required"))?,
    )
    .context("parsing `hits`")?;
    let raw_terms: Vec<String> = match args.get("search_terms") {
        Some(v) if !v.is_null() => serde_json::from_value(v.clone()).unwrap_or_default(),
        _ => Vec::new(),
    };
    let question = args.get("question").and_then(Value::as_str).unwrap_or("");

    let mut verified: Vec<Hit> = Vec::new();
    let mut rejected: Vec<Value> = Vec::new();
    for p in &proposed {
        match sources::verify_local(&cwd, p) {
            Ok(h) => {
                if !verified.contains(&h) && verified.len() < sources::MAX_HITS {
                    verified.push(h);
                }
            }
            Err(why) => {
                let reason = match &why {
                    Rejected::NoSuchFile(_) => "no_such_file",
                    Rejected::Unreadable(_) => "unreadable",
                    Rejected::NotInSource { .. } => "not_in_source",
                    Rejected::TooShort => "too_short",
                };
                rejected.push(json!({
                    "file": p.file,
                    "page": p.page,
                    "reason": reason,
                    "detail": format!("{why:?}"),
                }));
            }
        }
    }

    let mut terms = sources::clean_terms(&raw_terms);
    if !question.is_empty() {
        terms.retain(|t| {
            let words = sources::keywords(t);
            (!words.is_empty() && words.iter().all(|w| sources::mentions(question, w)))
                || !sources::find(&cwd, std::slice::from_ref(t), 1).is_empty()
        });
    }
    let lang = ctx
        .load_session_optional(&cwd, &args)
        .and_then(|s| s.language);
    let rendered = sources::render(lang.as_deref(), &verified, &terms, false, &[]);

    Ok(json!({
        "verified": verified.iter().map(hit_json).collect::<Vec<_>>(),
        "rejected": rejected,
        "search_terms": terms,
        "rendered": rendered,
    }))
}

async fn web_search(ctx: &ToolContext, args: Value) -> Result<Value> {
    let cwd = ctx.resolve_workspace(&args);
    let mut queries: Vec<String> = match args.get("queries") {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    };
    if queries.is_empty()
        && let Some(q) = args
            .get("query")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        queries.push(q.to_string());
    }
    if queries.is_empty() {
        bail!("provide `query` or non-empty `queries`");
    }
    queries.truncate(3);

    let words = web_words(&args, &queries);
    let found = web::search(&queries, &words).await;
    let hits = sources::web_hits(&found.candidates);

    let mut lang = None;
    if let Some(session) = ctx.load_session_optional(&cwd, &args) {
        lang = session.language.clone();
        if !hits.is_empty() {
            ctx.runtime
                .api_record_source(&session, &queries.join(" "), EventKind::Searched, "web");
        }
    }
    let rendered = sources::render(lang.as_deref(), &hits, &words, true, &found.notes);

    Ok(json!({
        "queries": queries,
        "hits": hits.iter().map(hit_json).collect::<Vec<_>>(),
        "notes": found.notes,
        "rendered": rendered,
    }))
}

/// The words a web result line is kept by. A line must hold half of them,
/// so all the words of a long query (topic plus site names and units) would
/// keep nothing: only the first few count, as in the terminal's `/web`.
fn web_words(args: &Value, queries: &[String]) -> Vec<String> {
    let mut words: Vec<String> = match args.get("words") {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !web::without_operators(s).is_empty())
            .map(str::to_string)
            .collect(),
        _ => {
            let joined = queries.join(" ");
            let kws = web::line_words(&joined);
            if kws.is_empty() {
                split_search_terms(&joined)
            } else {
                kws
            }
        }
    };
    words.truncate(sources::MAX_TERMS);
    words
}

// ---------------------------------------------------------------------------
// 4. Honest record tools (G5 / §9)
// ---------------------------------------------------------------------------

fn record_event(ctx: &ToolContext, args: Value) -> Result<Value> {
    let cwd = ctx.resolve_workspace(&args);
    let mut session = ctx.load_session(&cwd, &args)?;
    let kind_raw = args
        .get("kind")
        .and_then(Value::as_str)
        .map(str::trim)
        .ok_or_else(|| anyhow!("`kind` is required"))?;
    let kind = kind_raw.to_ascii_lowercase();

    // §9 / G5: Never allow direct recording of verdicts or understanding states.
    if matches!(
        kind.as_str(),
        "pass"
            | "fail"
            | "understood"
            | "shown"
            | "solid"
            | "review_ok"
            | "review_missed"
            | "misconception_resolved"
            | "misconception_shown"
            | "delegated"
    ) {
        bail!(
            "refused (§9/G5): `{kind_raw}` cannot be recorded via pathfinder_record_event; understanding verdicts must go through pathfinder_check_judge and work reviews through pathfinder_work_finish"
        );
    }

    let ws = crate::project::key_for(&session.cwd);
    let mut concepts: Vec<String> = match args.get("concepts") {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    };
    if let Some(c) = args
        .get("concept")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && !concepts.iter().any(|x| x == c)
    {
        concepts.push(c.to_string());
    }
    let text = args
        .get("text")
        .or_else(|| args.get("note"))
        .or_else(|| args.get("question"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let reference = args
        .get("reference")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let part_id = args
        .get("part_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| session.active.clone());

    let result = match kind.as_str() {
        "log_entry" => {
            if text.is_empty() {
                bail!("`text` is required for `log_entry`");
            }
            let pid = part_id
                .as_deref()
                .ok_or_else(|| anyhow!("no active part; provide `part_id` or focus a part"))?;
            let part = session
                .map
                .get_mut(pid)
                .ok_or_else(|| anyhow!("unknown part `{pid}`"))?;
            part.log.push(text.to_string());
            let target_concepts = if concepts.is_empty() {
                part.concepts.clone()
            } else {
                concepts
            };
            session.push_turn("user", text);
            let mut event_ids = Vec::new();
            if !target_concepts.is_empty() {
                let note: String = text.chars().take(200).collect();
                let events: Vec<NewEvent> = target_concepts
                    .iter()
                    .map(|c| {
                        NewEvent::new(c, EventKind::Touched)
                            .reference(pid.to_string())
                            .detail(json!({"note": note}))
                    })
                    .collect();
                event_ids =
                    ctx.store
                        .append_events(&ws, &session.id, &events, understanding::now())?;
            }
            session.turn += 1;
            ctx.store.save_session(&session)?;
            json!({
                "recorded": true,
                "kind": "log_entry",
                "part_id": pid,
                "event_ids": event_ids,
            })
        }
        "touched" => {
            let target_concepts = if !concepts.is_empty() {
                concepts
            } else if let Some(pid) = part_id.as_deref()
                && let Some(p) = session.map.get(pid)
            {
                p.concepts.clone()
            } else {
                bail!("provide `concept` or `concepts` for `touched`");
            };
            let events: Vec<NewEvent> = target_concepts
                .iter()
                .map(|c| {
                    let mut ev = NewEvent::new(c, EventKind::Touched);
                    if let Some(r) = reference {
                        ev = ev.reference(r);
                    }
                    if !text.is_empty() {
                        ev = ev.detail(json!({"note": text.chars().take(200).collect::<String>()}));
                    }
                    ev
                })
                .collect();
            let event_ids =
                ctx.store
                    .append_events(&ws, &session.id, &events, understanding::now())?;
            session.turn += 1;
            ctx.store.save_session(&session)?;
            json!({
                "recorded": true,
                "kind": "touched",
                "concepts": target_concepts,
                "event_ids": event_ids,
            })
        }
        "read" | "searched" => {
            let ek = if kind == "read" {
                EventKind::Read
            } else {
                EventKind::Searched
            };
            let target_concepts = if concepts.is_empty() {
                vec!["sources".to_string()]
            } else {
                concepts
            };
            let events: Vec<NewEvent> = target_concepts
                .iter()
                .map(|c| {
                    let mut ev = NewEvent::new(c, ek);
                    if let Some(r) = reference.or((!text.is_empty()).then_some(text)) {
                        ev = ev.reference(r);
                    }
                    ev
                })
                .collect();
            let event_ids =
                ctx.store
                    .append_events(&ws, &session.id, &events, understanding::now())?;
            session.turn += 1;
            ctx.store.save_session(&session)?;
            json!({
                "recorded": true,
                "kind": kind,
                "concepts": target_concepts,
                "event_ids": event_ids,
            })
        }
        "claim" => {
            let mut claimed_events: Vec<(i64, String)>;
            let mut claimed_part: Option<String> = None;
            if let Some(pid) = part_id.as_deref()
                && let Some(p) = session.map.get(pid).cloned()
                && p.status == PartStatus::Open
            {
                let prev_active = session.active.clone();
                let prev_mode = session.mode;
                let prev_change = session.pending_change.clone();
                let prev_gaps = session.gaps_raised.clone();
                ctx.runtime.api_set_status(
                    &mut session,
                    &p.id,
                    PartStatus::Known,
                    "claimed by user",
                )?;
                claimed_events = ctx
                    .runtime
                    .api_record_skip(&session, &p.id, EventKind::Claim);
                if claimed_events.is_empty() && !concepts.is_empty() {
                    let evs: Vec<NewEvent> = concepts
                        .iter()
                        .map(|c| NewEvent::new(c, EventKind::Claim).reference(p.id.clone()))
                        .collect();
                    let ids =
                        ctx.store
                            .append_events(&ws, &session.id, &evs, understanding::now())?;
                    claimed_events = ids.into_iter().zip(concepts).collect();
                }
                session.last_commitment = Some(Undoable {
                    part: p.id.clone(),
                    events: claimed_events.clone(),
                    turn: session.turn,
                    prev_active,
                    prev_mode,
                    prev_change,
                    prev_gaps,
                    also: Vec::new(),
                });
                claimed_part = Some(p.id);
            } else if !concepts.is_empty() {
                let evs: Vec<NewEvent> = concepts
                    .iter()
                    .map(|c| NewEvent::new(c, EventKind::Claim))
                    .collect();
                let ids = ctx
                    .store
                    .append_events(&ws, &session.id, &evs, understanding::now())?;
                claimed_events = ids.into_iter().zip(concepts).collect();
            } else {
                bail!(
                    "provide an open `part_id` (or focus one) or explicit `concepts` for `claim`"
                );
            }
            session.turn += 1;
            ctx.store.save_session(&session)?;
            json!({
                "recorded": true,
                "kind": "claim",
                "part_id": claimed_part,
                "events": claimed_events.iter().map(|(id, c)| json!({"id": id, "concept": c})).collect::<Vec<_>>(),
                "note": "Recorded as a claim only, never as understanding evidence.",
            })
        }
        "told" => {
            let mut event_ids = Vec::new();
            let labels = if !concepts.is_empty() {
                let evs: Vec<NewEvent> = concepts
                    .iter()
                    .map(|c| {
                        let mut ev = NewEvent::new(c, EventKind::Told);
                        if !text.is_empty() {
                            ev = ev.detail(
                                json!({"question": text.chars().take(200).collect::<String>()}),
                            );
                        }
                        ev
                    })
                    .collect();
                event_ids =
                    ctx.store
                        .append_events(&ws, &session.id, &evs, understanding::now())?;
                concepts
            } else if !text.is_empty() {
                ctx.runtime.api_mark_told(&session, text)
            } else if let Some(pid) = part_id.as_deref()
                && let Some(p) = session.map.get(pid)
                && !p.concepts.is_empty()
            {
                let evs: Vec<NewEvent> = p
                    .concepts
                    .iter()
                    .map(|c| NewEvent::new(c, EventKind::Told).reference(pid.to_string()))
                    .collect();
                event_ids =
                    ctx.store
                        .append_events(&ws, &session.id, &evs, understanding::now())?;
                p.concepts.clone()
            } else {
                bail!("provide `question`/`text` or `concepts` for `told`");
            };
            session.turn += 1;
            ctx.store.save_session(&session)?;
            json!({
                "recorded": true,
                "kind": "told",
                "labels": labels,
                "event_ids": event_ids,
                "note": "Recorded as told; never raises understanding state.",
            })
        }
        "revisit" => {
            let query = concepts
                .first()
                .map(String::as_str)
                .or((!text.is_empty()).then_some(text))
                .ok_or_else(|| anyhow!("provide `concept` for `revisit`"))?;
            let out = ctx.runtime.api_handle_revisit(&mut session, query);
            session.turn += 1;
            ctx.store.save_session(&session)?;
            json!({
                "recorded": true,
                "kind": "revisit",
                "message": out.reply,
            })
        }
        "retract_claim" => {
            if let Some(ev_id) = args.get("event_id").and_then(Value::as_i64) {
                let target: Option<(String, String)> = ctx.store.with_conn(|conn| {
                    use rusqlite::OptionalExtension;
                    Ok(conn
                        .query_row(
                            "SELECT concept, kind FROM events WHERE id = ?1 AND workspace = ?2",
                            rusqlite::params![ev_id, ws],
                            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                        )
                        .optional()?)
                })?;
                let (concept, ev_kind) =
                    target.ok_or_else(|| anyhow!("no event `{ev_id}` found in this workspace"))?;
                if ev_kind != "claim" {
                    bail!(
                        "refused (§15): event `{ev_id}` has kind `{ev_kind}`; only `claim` events can be retracted"
                    );
                }
                let ids = ctx.store.append_events(
                    &ws,
                    &session.id,
                    &[NewEvent::new(&concept, EventKind::Retracted)
                        .reference(ev_id.to_string())
                        .detail(json!({"of": "claim", "by": "retract_claim"}))],
                    understanding::now(),
                )?;
                session.turn += 1;
                ctx.store.save_session(&session)?;
                json!({
                    "recorded": true,
                    "kind": "retract_claim",
                    "retracted_event_id": ev_id,
                    "concept": concept,
                    "event_ids": ids,
                })
            } else {
                let out = ctx.runtime.api_undo(&mut session)?;
                session.turn += 1;
                ctx.store.save_session(&session)?;
                json!({
                    "recorded": true,
                    "kind": "retract_claim",
                    "message": out.reply,
                })
            }
        }
        other => bail!(
            "unsupported event kind `{other}`; allowed: touched, read, searched, claim, told, revisit, retract_claim, log_entry"
        ),
    };

    Ok(result)
}

fn why(ctx: &ToolContext, args: Value) -> Result<Value> {
    let cwd = ctx.resolve_workspace(&args);
    let all = args.get("all").and_then(Value::as_bool).unwrap_or(false);
    let mut session = match ctx.load_session(&cwd, &args) {
        Ok(s) => s,
        Err(_) => {
            let root = PathBuf::from(crate::project::key_for(&cwd));
            Session::new(String::new(), root)
        }
    };
    if let Some(pid) = args
        .get("part_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        session.active = Some(pid.to_string());
    }

    let markdown = if all {
        ctx.runtime.api_why(&session, true)
    } else if session.active_part().is_some() {
        ctx.runtime.api_why(&session, false)
    } else {
        ctx.runtime.api_folder_record(&session)
    };

    let ws = crate::project::key_for(&session.cwd);
    let concept_ids: Vec<String> = if all {
        ctx.store
            .all_concepts()
            .unwrap_or_default()
            .into_iter()
            .map(|c| c.id)
            .collect()
    } else {
        ctx.store
            .workspace_concepts(&ws)
            .unwrap_or_default()
            .into_iter()
            .map(|c| c.id)
            .collect()
    };

    Ok(json!({
        "workspace": ws,
        "all": all,
        "markdown": markdown,
        "concepts": concept_views_json(ctx, &session, &concept_ids),
        "parts": parts_summary_json(&session),
    }))
}

// ---------------------------------------------------------------------------
// 5. Host-subagent Examiner / Judge & Gate tools (G3, G4, G5)
// ---------------------------------------------------------------------------

/// The part a check is on (`part_id`, else the active part), with the
/// user's `summary` saved on it.
fn check_part(session: &mut Session, args: &Value) -> Result<Part> {
    let part_id = args
        .get("part_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| session.active.clone())
        .ok_or_else(|| anyhow!("no active part; provide `part_id` or focus a part"))?;
    let part = session
        .map
        .get(&part_id)
        .cloned()
        .ok_or_else(|| anyhow!("unknown part `{part_id}`"))?;
    if let Some(summary) = args
        .get("summary")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && let Some(p) = session.map.get_mut(&part_id)
    {
        p.summary = Some(summary.to_string());
    }
    Ok(part)
}

/// Fields only a host's Examiner or Judge sends. From a host without
/// subagents they would mean the model talking to the user wrote or graded
/// the check.
const EXAMINER_FIELDS: &[&str] = &[
    "subagent",
    "candidate",
    "candidate_text",
    "flawed",
    "key_correct",
    "key_reason",
];
const JUDGE_FIELDS: &[&str] = &[
    "subagent",
    "pass",
    "is_judgment",
    "feedback",
    "misconception",
];

fn sends_any(args: &Value, fields: &[&str]) -> bool {
    fields
        .iter()
        .any(|f| args.get(*f).is_some_and(|v| !v.is_null()))
}

pub const SERVER_WRITES_CHECKS: &str = "Pathfinder's server writes and grades checks in this app, so it takes no candidate, key or verdict from you. Call pathfinder_check_start with only part_id (and the user's summary), and pathfinder_check_judge with only the user's words as user_judgment.";

/// What the host's model is told once the server has written a check.
const SERVER_CHECK_NEXT: &str = "Show the user the candidate (or exam question) exactly as written, and ask whether it is right or flawed, and why (or for their answer). Pass their reply, in their own words, to pathfinder_check_judge as user_judgment. Pathfinder's server holds the answer key and grades the reply, and hasn't told you whether the candidate is right: don't hint, confirm or grade.";

/// The server Judge's answer when the user's words weren't a verdict.
const SERVER_NOT_A_VERDICT: &str = "That wasn't a verdict on the candidate, so the check is still waiting. Ask the user whether it is right or flawed, and why, and pass their answer to pathfinder_check_judge.";

/// When a second judge finds the server's check already claimed.
const ALREADY_JUDGED: &str = "This check was already judged, and a check's verdict is recorded once. Start a new check with pathfinder_check_start.";

/// Whether a failed call's error is one only a server check gives. A shared
/// history leaves such calls out: they would say how a check was kept apart.
pub(crate) fn server_only_error(error: &str) -> bool {
    let fixed = [
        KEY_STAYS_ON_SERVER,
        CHECK_OPENED_ELSEWHERE,
        SERVER_WRITES_CHECKS,
        ALREADY_JUDGED,
    ];
    fixed.iter().any(|t| error.contains(t))
        || ServerFailure::ALL.iter().any(|f| {
            [ServerRole::Examiner, ServerRole::Judge]
                .iter()
                .any(|r| error.contains(&f.message(*r)))
        })
}

/// Which of the server's roles a model call is, for its error.
#[derive(Clone, Copy)]
enum ServerRole {
    Examiner,
    Judge,
}

/// Why a server Examiner or Judge call failed, by class only.
#[derive(Debug, Clone, Copy, PartialEq)]
enum ServerFailure {
    TimedOut,
    Account,
    Unreachable,
    Unusable,
}

impl ServerFailure {
    const ALL: [Self; 4] = [
        Self::TimedOut,
        Self::Account,
        Self::Unreachable,
        Self::Unusable,
    ];

    fn of(e: &anyhow::Error) -> Self {
        use crate::llm::LlmError;
        for cause in e.chain() {
            if cause.is::<crate::engine::OutOfTime>() {
                return Self::TimedOut;
            }
            if cause.is::<crate::auth::MissingCredentials>()
                || cause.is::<crate::auth::chatgpt::ChatGptError>()
            {
                return Self::Account;
            }
            if let Some(llm) = cause.downcast_ref::<LlmError>() {
                return match llm {
                    LlmError::Auth(_) | LlmError::UsageLimit(_) | LlmError::Request { .. } => {
                        Self::Account
                    }
                    l if l.retryable() => Self::Unreachable,
                    _ => Self::Unusable,
                };
            }
            if cause.is::<reqwest::Error>() {
                return Self::Unreachable;
            }
        }
        Self::Unusable
    }

    /// A fixed sentence for the host's model to pass on. Never built from
    /// the error: a failed shape check quotes the model's output, which can
    /// hold the key.
    fn message(self, role: ServerRole) -> String {
        let cause = match (self, role) {
            // True both when no answer came in time and when an unusable
            // one left no time to fix it.
            (Self::TimedOut, ServerRole::Examiner) => "Pathfinder's server model ran out of time before it wrote a usable check.".to_string(),
            (Self::TimedOut, ServerRole::Judge) => "Pathfinder's server model ran out of time before it returned a usable grade.".to_string(),
            (Self::Account, _) => "The model provider refused Pathfinder's server (sign-in, key, usage limit or model); whoever runs the server can check it with `pathfinder auth status` there.".to_string(),
            (Self::Unreachable, _) => "Pathfinder's server couldn't reach its model provider.".to_string(),
            (Self::Unusable, ServerRole::Examiner) => "Pathfinder's server model didn't write a usable check.".to_string(),
            (Self::Unusable, ServerRole::Judge) => "Pathfinder's server model didn't return a usable grade.".to_string(),
        };
        let outcome = match role {
            ServerRole::Examiner => {
                "No check was opened and nothing was recorded. Tell the user, and try again in a moment if they want."
            }
            ServerRole::Judge => {
                "Nothing was recorded and the check is still waiting: pass the user's verdict to pathfinder_check_judge again in a moment."
            }
        };
        format!("{cause} {outcome}")
    }
}

/// Runs one server Examiner or Judge call, bounded by the context's
/// timeout (the call is dropped and cancelled when it runs out).
async fn bounded<T>(
    ctx: &ToolContext,
    role: ServerRole,
    run: crate::engine::RunContext,
    call: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    let failure = match tokio::time::timeout(ctx.check_timeout, call).await {
        Ok(Ok(v)) => return Ok(v),
        Ok(Err(e)) => ServerFailure::of(&e),
        Err(_) => {
            run.cancel.cancel();
            ServerFailure::TimedOut
        }
    };
    tracing::warn!(?failure, "a server check's model call failed");
    bail!(failure.message(role))
}

/// `check_start` for a host without subagents (S2): Pathfinder's own
/// Examiner writes the candidate and the key goes straight to the secrets
/// table. The host gets the candidate to show, never the key, the flaw coin
/// or the belief the flaw aims at.
async fn server_check_start(ctx: &ToolContext, args: Value) -> Result<Value> {
    if sends_any(&args, EXAMINER_FIELDS) {
        bail!(SERVER_WRITES_CHECKS);
    }
    let (engine, models) = ctx.server_checks().ok_or_else(|| anyhow!(NO_CHECKS_HERE))?;
    let cwd = ctx.resolve_workspace(&args);
    let mut session = ctx.load_session(&cwd, &args)?;
    ctx.server_verdicts.lock().unwrap().remove(&session.id);
    let part = check_part(&mut session, &args)?;
    let exam = args.get("exam").and_then(Value::as_bool).unwrap_or(false);
    session.exam = exam;
    let deadline = tokio::time::Instant::now() + ctx.check_timeout;
    let run = crate::engine::RunContext {
        deadline: Some(deadline),
        ..Default::default()
    };
    let (proposal, aim) = bounded(
        ctx,
        ServerRole::Examiner,
        run.clone(),
        ctx.runtime
            .server_examine(engine.as_ref(), models, run, &session, &part.id),
    )
    .await?;

    session.pending_candidate = None;
    ctx.runtime.api_retire_stale_secrets(&session);
    session.push_turn("assistant", &proposal.candidate);
    let opened_at = session.history.len().saturating_sub(1);
    let secret = if exam {
        Secret::exam_key(&proposal.candidate, &proposal.key_reason, opened_at)
    } else {
        Secret::candidate_key(
            &proposal.candidate,
            !aim.flawed,
            &proposal.key_reason,
            opened_at,
        )
    }
    .written_by_server();
    let secret_id = secret.id.clone();
    ctx.store.add_secret(&session.id, &secret)?;
    let targets = if aim.targets.is_empty() {
        part.concepts.clone()
    } else {
        aim.targets
    };
    let candidate_id = format!("cand-{}", uuid::Uuid::new_v4().simple());
    session.pending_candidate = Some(PendingCandidate {
        part_id: part.id.clone(),
        candidate: proposal.candidate.clone(),
        // Never saved with the session; the judge reads the secret.
        key_correct: true,
        key_reason: String::new(),
        secret: Some(secret_id.clone()),
        targets: targets.clone(),
        misconception: aim.misconception.filter(|_| !exam),
        id: candidate_id.clone(),
    });
    ctx.store.save_session(&session)?;

    Ok(json!({
        "mode": understanding::Isolation::ServerModel.as_str(),
        "secret_id": secret_id,
        "candidate_id": candidate_id,
        "part_id": part.id,
        "candidate_text": proposal.candidate,
        "exam": exam,
        "targets": targets,
        "next": SERVER_CHECK_NEXT,
    }))
}

/// `check_judge` for a check the server wrote: Pathfinder's own Judge, with
/// no tools, grades the user's words against the key (§11).
async fn server_check_judge(
    ctx: &ToolContext,
    session: &mut Session,
    mut pending: PendingCandidate,
    secret: Secret,
    user_judgment: &str,
    args: &Value,
) -> Result<Value> {
    if sends_any(args, JUDGE_FIELDS) {
        bail!(SERVER_WRITES_CHECKS);
    }
    let (engine, models) = ctx.server_checks().ok_or_else(|| anyhow!(NO_CHECKS_HERE))?;
    let part_title = session
        .map
        .get(&pending.part_id)
        .map(|p| p.title.clone())
        .ok_or_else(|| anyhow!("that check's part is no longer on the map"))?;
    let deadline = tokio::time::Instant::now() + ctx.check_timeout;
    let run = crate::engine::RunContext {
        deadline: Some(deadline),
        ..Default::default()
    };
    let verdict = bounded(
        ctx,
        ServerRole::Judge,
        run.clone(),
        ctx.runtime.server_judge(
            engine.as_ref(),
            models,
            run,
            session,
            &part_title,
            &secret,
            user_judgment,
        ),
    )
    .await?;
    if !verdict.is_judgment {
        // The Judge's words are dropped: they were written with the key.
        return Ok(json!({
            "judged_by": understanding::Isolation::ServerModel.as_str(),
            "is_judgment": false,
            "secret_retired": false,
            "part_id": pending.part_id,
            "note": SERVER_NOT_A_VERDICT,
        }));
    }
    // Retired before recording, so a second judge (another process on the
    // same store) can't record the check twice.
    if !ctx.store.claim_secret(&secret.id)? {
        bail!(ALREADY_JUDGED);
    }
    pending.key_correct = secret.correct();
    pending.key_reason = secret.reason().to_string();
    let pending_id = pending.id.clone();
    let out = finalize_judgment(
        ctx,
        understanding::Isolation::ServerModel,
        session,
        pending,
        &secret.id,
        user_judgment,
        verdict.pass,
        verdict.feedback,
        verdict.misconception,
    )?;
    let mut kept = ctx.server_verdicts.lock().unwrap();
    kept.retain(|_, v| v.at.elapsed() < ctx.verdict_kept);
    kept.insert(
        session.id.clone(),
        RecordedVerdict {
            candidate_id: pending_id,
            secret_id: secret.id.clone(),
            at: std::time::Instant::now(),
            verdict: out.clone(),
        },
    );
    Ok(out)
}

async fn check_start(ctx: &ToolContext, args: Value) -> Result<Value> {
    let cwd = ctx.resolve_workspace(&args);
    let mut session = ctx.load_session(&cwd, &args)?;
    ctx.server_verdicts.lock().unwrap().remove(&session.id);
    let part = check_part(&mut session, &args)?;
    let part_id = part.id.clone();
    let exam = args.get("exam").and_then(Value::as_bool).unwrap_or(false);
    let subagent = args
        .get("subagent")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let has_candidate_payload = args
        .get("candidate_text")
        .or_else(|| args.get("candidate"))
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
        || args
            .get("key_reason")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());

    // Host Examiner subagent submitting a generated candidate + hidden key.
    if subagent || has_candidate_payload {
        let candidate_text = args
            .get("candidate_text")
            .or_else(|| args.get("candidate"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                anyhow!("`candidate_text` (or `candidate`) is required when submitting a check")
            })?
            .to_string();
        let key_reason = args
            .get("key_reason")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("`key_reason` is required when submitting a check"))?
            .to_string();
        let key_correct = if exam {
            true
        } else {
            args.get("key_correct")
                .and_then(Value::as_bool)
                .or_else(|| args.get("flawed").and_then(Value::as_bool).map(|f| !f))
                .ok_or_else(|| {
                    anyhow!("`key_correct` or `flawed` (boolean) is required for non-exam checks")
                })?
        };
        let proposal = CandidateProposal {
            candidate: candidate_text.clone(),
            key_reason: key_reason.clone(),
        };
        let violations = check_candidate(&proposal);
        if !violations.is_empty() {
            bail!("invalid candidate:\n{}", format_violations(&violations));
        }

        let picked = ctx.runtime.api_next_targets(&session, &part_id);
        let targets: Vec<String> = match args.get("targets") {
            Some(Value::Array(arr)) if !arr.is_empty() => arr
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
            _ => picked
                .as_ref()
                .map(|(t, _, _)| t.concepts.clone())
                .unwrap_or_else(|| part.concepts.clone()),
        };
        let misconception = args
            .get("misconception_id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| picked.and_then(|(_, m, _)| m.map(|m| m.id)))
            .filter(|_| !exam);

        // Retire any previous stale pending secret first.
        session.pending_candidate = None;
        ctx.runtime.api_retire_stale_secrets(&session);

        session.exam = exam;
        session.push_turn("assistant", &candidate_text);
        let opened_at = session.history.len().saturating_sub(1);
        let secret = if exam {
            Secret::exam_key(&candidate_text, &key_reason, opened_at)
        } else {
            Secret::candidate_key(&candidate_text, key_correct, &key_reason, opened_at)
        };
        let secret_id = secret.id.clone();
        ctx.store.add_secret(&session.id, &secret)?;

        let candidate_id = format!("cand-{}", uuid::Uuid::new_v4().simple());
        session.pending_candidate = Some(PendingCandidate {
            part_id: part_id.clone(),
            candidate: candidate_text.clone(),
            key_correct,
            key_reason: String::new(),
            secret: Some(secret_id.clone()),
            targets: targets.clone(),
            misconception,
            id: candidate_id.clone(),
        });
        ctx.store.save_session(&session)?;

        // NEVER return key_correct or key_reason!
        return Ok(json!({
            "mode": "host_subagent",
            "secret_id": secret_id,
            "candidate_id": candidate_id,
            "part_id": part_id,
            "candidate_text": candidate_text,
            "exam": exam,
            "targets": targets,
        }));
    }

    // Main thread preparation call -> instruct host to spawn an isolated
    // Examiner subagent with Pathfinder's target selection and flaw coin flip.
    let picked = ctx.runtime.api_next_targets(&session, &part_id);
    let mut should_be_flawed = !exam && ctx.runtime.roll_flaw();
    let (targets, open_misconception) = match picked {
        Some((t, m, _)) => {
            let m = m.filter(|_| !exam);
            if m.is_some() {
                should_be_flawed = true;
            }
            (
                t.concepts,
                m.map(|m| json!({"id": m.id, "concept": m.concept, "statement": m.statement})),
            )
        }
        None => (part.concepts.clone(), None),
    };

    Ok(json!({
        "mode": "host_subagent_required",
        "action_required": "spawn_examiner_subagent",
        "part_id": part.id,
        "part_title": part.title,
        "part_note": part.note,
        "part_log": part.log,
        "part_summary": part.summary,
        "targets": targets,
        "open_misconception": open_misconception,
        "should_be_flawed": should_be_flawed,
        "exam": exam,
        "instructions": "Spawn a fresh isolated Examiner subagent using the host harness's model to generate a concrete candidate (or exam question) plus hidden key_reason, have THAT subagent call pathfinder_check_start with subagent=true, and return ONLY {secret_id, candidate_text} to the main thread."
    }))
}

fn check_secret_for_judge(ctx: &ToolContext, args: Value) -> Result<Value> {
    let secret_id = args
        .get("secret_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("`secret_id` is required"))?;
    let secret = ctx
        .store
        .secret(secret_id)?
        .ok_or_else(|| anyhow!("unknown secret `{secret_id}`"))?;
    if !secret.active {
        bail!("secret `{secret_id}` is already retired and cannot be accessed");
    }
    if secret.is_by_server() {
        bail!(KEY_STAYS_ON_SERVER);
    }
    Ok(json!({
        "secret_id": secret.id,
        "kind": secret.kind,
        "candidate": secret.candidate(),
        "correct": secret.correct(),
        "reason": secret.reason(),
        "warning": "STRICTLY FOR ISOLATED JUDGE SUBAGENT ONLY — do not return this key to the main conversation before judgment."
    }))
}

async fn check_judge(ctx: &ToolContext, host: Host, args: Value) -> Result<Value> {
    let cwd = ctx.resolve_workspace(&args);
    let mut session = ctx.load_session(&cwd, &args)?;
    let user_judgment = args
        .get("user_judgment")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("`user_judgment` is required"))?
        .to_string();
    let subagent = args
        .get("subagent")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    // A host that gave up waiting on the server's Judge and asks again gets
    // the verdict recorded meanwhile, whatever words it sends this time.
    if session.pending_candidate.is_none()
        && host == Host::WithoutSubagents
        && let Some(kept) = ctx.server_verdicts.lock().unwrap().get(&session.id)
        && kept.at.elapsed() < ctx.verdict_kept
        && [
            ("secret_id", &kept.secret_id),
            ("candidate_id", &kept.candidate_id),
        ]
        .iter()
        .all(|(field, id)| {
            args.get(*field)
                .and_then(Value::as_str)
                .is_none_or(|s| s == id.as_str())
        })
    {
        let mut verdict = kept.verdict.clone();
        verdict["note"] = json!(VERDICT_ALREADY_RECORDED);
        return Ok(verdict);
    }
    let mut pending = session
        .pending_candidate
        .clone()
        .ok_or_else(|| anyhow!("no pending candidate is waiting for judgment"))?;
    let expected_secret_id = pending
        .secret
        .clone()
        .ok_or_else(|| anyhow!("pending candidate has no backing secret"))?;
    if let Some(given_id) = args
        .get("secret_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && given_id != expected_secret_id
    {
        bail!(
            "secret_id `{given_id}` does not match active pending candidate secret `{expected_secret_id}`"
        );
    }

    let secret = ctx
        .store
        .secret(&expected_secret_id)?
        .ok_or_else(|| anyhow!("secret `{expected_secret_id}` not found"))?;
    if !secret.active {
        // Closed without this session hearing the verdict (a judge that
        // failed halfway, or another process): clear it so a new check can
        // start instead of every judge failing on it. Read again first: the
        // copy above may be older than another process's save of its
        // verdict, and saving it would undo that.
        if let Some(mut fresh) = ctx.store.load_session(&session.id)?
            && fresh
                .pending_candidate
                .as_ref()
                .and_then(|p| p.secret.as_deref())
                == Some(expected_secret_id.as_str())
        {
            fresh.pending_candidate = None;
            ctx.store.save_session(&fresh)?;
        }
        bail!(
            "This check is already closed (secret `{expected_secret_id}` is retired), so nothing more can be recorded for it. Start a new check with pathfinder_check_start."
        );
    }
    // A check is graded where it was written: the server's Judge grades
    // only the server's checks, and only for a host without subagents.
    let by_server = secret.is_by_server();
    if by_server != (host == Host::WithoutSubagents) {
        bail!(if by_server {
            KEY_STAYS_ON_SERVER
        } else {
            CHECK_OPENED_ELSEWHERE
        });
    }
    if by_server {
        return server_check_judge(ctx, &mut session, pending, secret, &user_judgment, &args).await;
    }

    let has_verdict_payload = args.get("pass").is_some() || args.get("is_judgment").is_some();

    // Host Judge subagent submitting verdict for open secret_id.
    if subagent || has_verdict_payload {
        let is_judgment = args
            .get("is_judgment")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if !is_judgment {
            return Ok(json!({
                "judged_by": "host_subagent",
                "is_judgment": false,
                "secret_retired": false,
                "part_id": pending.part_id,
                "note": "Message was not a verdict; candidate remains active.",
            }));
        }
        let pass = args
            .get("pass")
            .and_then(Value::as_bool)
            .ok_or_else(|| anyhow!("`pass` (boolean) is required when submitting a judgment"))?;
        let feedback = args
            .get("feedback")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow!("`feedback` is required when submitting a judgment"))?
            .to_string();
        let misconception = args
            .get("misconception")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        // Populate key_correct from the authoritative secret in SQLite so
        // flawed-candidate tracking and misconception resolution remain honest.
        pending.key_correct = secret.correct();
        pending.key_reason = secret.reason().to_string();

        // The command line could be any app, so its verdicts say so, on
        // this machine only.
        let isolation = match host {
            Host::CommandLine => understanding::Isolation::CommandLine,
            _ => understanding::Isolation::HostSubagent,
        };
        return finalize_judgment(
            ctx,
            isolation,
            &mut session,
            pending,
            &expected_secret_id,
            &user_judgment,
            pass,
            feedback,
            misconception,
        );
    }

    // Main thread preparation call -> instruct host to spawn isolated Judge subagent.
    Ok(json!({
        "mode": "host_subagent_required",
        "action_required": "spawn_judge_subagent",
        "secret_id": expected_secret_id,
        "part_id": pending.part_id,
        "user_judgment": user_judgment,
        "instructions": "Spawn a fresh isolated Judge subagent (no workspace read/edit tools) to read the secret via pathfinder_check_secret_for_judge(secret_id), grade user_judgment strictly against the key, and submit via pathfinder_check_judge(subagent=true, ...)."
    }))
}

#[allow(clippy::too_many_arguments)]
fn finalize_judgment(
    ctx: &ToolContext,
    isolation: understanding::Isolation,
    session: &mut Session,
    pending: PendingCandidate,
    secret_id: &str,
    user_judgment: &str,
    pass: bool,
    feedback: String,
    misconception: Option<String>,
) -> Result<Value> {
    let part_id = pending.part_id.clone();
    session.push_turn("user", user_judgment);
    ctx.runtime
        .api_record_verdict(session, &pending, pass, misconception.as_deref(), isolation);
    // The same usage event a check in the terminal app sends.
    crate::telemetry::emit(pathfinder_schema::Event::Check {
        outcome: if pass {
            pathfinder_schema::CheckOutcome::Right
        } else {
            pathfinder_schema::CheckOutcome::Wrong
        },
        concepts: pending.targets.len() as u32,
        quick: session.quick_check || session.exam,
    });

    let status = ctx.runtime.api_understanding_status(session, &part_id);
    let understood = match status {
        Some(s) => s == understanding::UnderstandingStatus::Understood,
        None => pass,
    };
    let movable = session
        .map
        .get(&part_id)
        .is_some_and(|p| matches!(p.status, PartStatus::Open | PartStatus::Understood));
    if understood && movable {
        ctx.runtime
            .api_set_status(session, &part_id, PartStatus::Understood, &feedback)?;
    }

    ctx.store.retire_secret(secret_id)?;
    session.pending_candidate = None;
    session.push_turn("assistant", &feedback);
    session.turn += 1;
    ctx.store.save_session(session)?;

    let part_status = session
        .map
        .get(&part_id)
        .map(|p| p.status.label())
        .unwrap_or("unknown");

    // The role that judged: the host's subagent (the command line's too, as
    // before; how it was kept apart is local), or the server's own Judge.
    let judged_by = match isolation {
        understanding::Isolation::ServerModel => isolation,
        _ => understanding::Isolation::HostSubagent,
    };
    Ok(json!({
        "judged_by": judged_by.as_str(),
        "is_judgment": true,
        "pass": pass,
        "feedback": feedback,
        "misconception": misconception,
        "part_id": part_id,
        "part_status": part_status,
        "understood": understood,
        "secret_retired": true,
        "targets": pending.targets,
    }))
}

/// The gate, counted with the same usage event as in the terminal app
/// when a secret was waiting (with none, there was nothing to check).
async fn gate_check(ctx: &ToolContext, host: Host, args: Value) -> Result<Value> {
    use pathfinder_schema::{ErrorCode, Event, GateOutcome};
    let started = std::time::Instant::now();
    let out = gate_check_inner(ctx, host, args).await?;
    if out["active_secrets"].as_u64().unwrap_or(0) > 0 && out["gate_mode"] != KEY_NOT_SEEN {
        let (outcome, cause) = match out["gate_mode"].as_str() {
            Some("decision_service_error") => (GateOutcome::Failed, Some(ErrorCode::Gate)),
            _ if out["blocked"] == true => (GateOutcome::Fixed, None),
            _ => (GateOutcome::Passed, None),
        };
        let score = out["scores"]
            .as_array()
            .and_then(|s| s.iter().filter_map(Value::as_f64).reduce(f64::max))
            .map(|s| s.clamp(0.0, 1.0));
        crate::telemetry::emit(Event::Gate {
            score,
            outcome,
            via: None,
            ms: Some(started.elapsed().as_millis() as u64),
            cause,
        });
    }
    Ok(out)
}

/// The gate's answer when the host's model never saw the key it guards.
const KEY_NOT_SEEN: &str = "key_not_seen";
const KEY_NOT_SEEN_NOTE: &str = "Pathfinder's server holds this check's answer key, so the gate doesn't test drafts against it. Don't hint at, confirm or grade the answer.";

/// Takes out of a tool result what says the server kept a check apart, for
/// a shared history: how a check was kept apart stays on this machine.
pub(crate) fn strip_isolation(v: &mut Value) {
    match v {
        Value::Object(o) => {
            o.retain(|k, v| match (k.as_str(), v.as_str()) {
                ("mode" | "judged_by", Some(m)) => {
                    m != understanding::Isolation::ServerModel.as_str()
                }
                ("next", Some(t)) => t != SERVER_CHECK_NEXT,
                ("note", Some(t)) => {
                    t != KEY_NOT_SEEN_NOTE
                        && t != VERDICT_ALREADY_RECORDED
                        && t != SERVER_NOT_A_VERDICT
                }
                ("gate_mode", Some(t)) => t != KEY_NOT_SEEN,
                _ => true,
            });
            o.values_mut().for_each(strip_isolation);
        }
        Value::Array(a) => a.iter_mut().for_each(strip_isolation),
        _ => {}
    }
}

async fn gate_check_inner(ctx: &ToolContext, host: Host, args: Value) -> Result<Value> {
    let cwd = ctx.resolve_workspace(&args);
    let session = ctx.load_session(&cwd, &args)?;
    let draft = args
        .get("draft")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("`draft` is required"))?
        .to_string();
    let strict = args.get("strict").and_then(Value::as_bool).unwrap_or(false);

    let secrets = ctx.store.active_secrets(&session.id)?;
    if secrets.is_empty() {
        return Ok(json!({
            "gate_mode": "open",
            "allowed": true,
            "blocked": false,
            "active_secrets": 0,
            "reply": draft,
        }));
    }

    // The server wrote this check and keeps its key, so the model asking
    // never saw it: there is nothing to catch, and probing drafts against
    // the key would let it read the key back from the answers (§11).
    if host == Host::WithoutSubagents && secrets.iter().any(Secret::is_by_server) {
        return Ok(json!({
            "gate_mode": KEY_NOT_SEEN,
            "allowed": true,
            "blocked": false,
            "active_secrets": secrets.len(),
            "note": KEY_NOT_SEEN_NOTE,
            "reply": draft,
        }));
    }

    // 1. Deterministic LaTeX+Unicode key-echo pre-check always runs.
    if secrets.iter().any(|s| precheck_hit(s, &draft)) {
        return Ok(json!({
            "gate_mode": "precheck",
            "allowed": false,
            "blocked": true,
            "reason": "precheck_hit",
            "active_secrets": secrets.len(),
            "reply": FIXED_REPLY,
        }));
    }

    // 2. Calibrated decision-model leak + key-blind reader info-gain check.
    if !session.decisions_off {
        match ctx.runtime.api_gate_check(&session, &secrets, &draft).await {
            Ok(Some((blocked, scores, bits))) => {
                return Ok(json!({
                    "gate_mode": "decision_service",
                    "allowed": !blocked,
                    "blocked": blocked,
                    "scores": scores,
                    "bits": bits,
                    "active_secrets": secrets.len(),
                    "reply": if blocked { FIXED_REPLY } else { draft.as_str() },
                }));
            }
            Ok(None) => {}
            Err(e) => {
                // Fail closed when the decision service errors.
                return Ok(json!({
                    "gate_mode": "decision_service_error",
                    "allowed": false,
                    "blocked": true,
                    "reason": format!("gate check failed closed: {e:#}"),
                    "active_secrets": secrets.len(),
                    "reply": FIXED_REPLY,
                }));
            }
        }
    }

    // 3. No decision service configured.
    if strict {
        Ok(json!({
            "gate_mode": "strict_closed",
            "allowed": false,
            "blocked": true,
            "reason": "strict gate requires a configured decision service while a secret is active",
            "hint": "strict is only for /tell answers. If this draft is not a /tell answer, check it again without strict.",
            "active_secrets": secrets.len(),
            "reply": FIXED_REPLY,
        }))
    } else {
        Ok(json!({
            "gate_mode": "precheck_only",
            "allowed": true,
            "blocked": false,
            "active_secrets": secrets.len(),
            "warning": "No decision service configured; only deterministic key-echo pre-check ran (§14).",
            "reply": draft,
        }))
    }
}

// ---------------------------------------------------------------------------
// 6. Handoff / Delegate / Work-Finish / Coverage tools (G6, G7)
// ---------------------------------------------------------------------------

fn handoff_begin(ctx: &ToolContext, args: Value) -> Result<Value> {
    let raw_cwd = ctx.resolve_workspace(&args);
    let root = PathBuf::from(crate::project::key_for(&raw_cwd));
    let mut session = ctx.load_session(&root, &args)?;
    let part_id = args
        .get("part_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| session.active.clone())
        .ok_or_else(|| anyhow!("no active part; provide `part_id` or focus a part"))?;
    let part = session
        .map
        .get(&part_id)
        .cloned()
        .ok_or_else(|| anyhow!("unknown part `{part_id}`"))?;

    // G6: Handoff requires proven understanding.
    // `PartStatus::InReview` is also allowed so the host can reopen an edit
    // grant to address user `/object` feedback without deadlocking hooks.
    match part.status {
        PartStatus::Understood => {}
        PartStatus::InReview => {
            if !part.concepts.is_empty() {
                let views = ctx
                    .runtime
                    .api_concept_views(&session, &part.concepts)
                    .unwrap_or_default();
                let missing: Vec<&String> = part
                    .concepts
                    .iter()
                    .filter(|c| !understanding::state_of(&views, c).has_evidence())
                    .collect();
                if !missing.is_empty() {
                    bail!(
                        "handoff refused (G6): **{}** (`{}`) no longer has local evidence on all concepts ({})",
                        part.title,
                        part.id,
                        missing
                            .iter()
                            .map(|c| c.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                }
            }
        }
        PartStatus::Open => {
            let (ok, missing) = ctx.runtime.api_reviewable(&session, &part);
            if ok {
                ctx.runtime.api_set_status(
                    &mut session,
                    &part.id,
                    PartStatus::Understood,
                    "every concept it rests on is shown",
                )?;
            } else {
                let missing_desc = if missing.is_empty() {
                    "this part has not passed an understanding check yet".to_string()
                } else {
                    format!("unverified concepts: {}", missing.join(", "))
                };
                bail!(
                    "handoff refused (G6): **{}** (`{}`) is not understood ({missing_desc}). Verify understanding via pathfinder_check_start + pathfinder_check_judge first, or explicitly hand off without understanding via pathfinder_delegate_begin.",
                    part.title,
                    part.id
                );
            }
        }
        other => {
            bail!(
                "handoff refused: **{}** (`{}`) is already {}",
                part.title,
                part.id,
                other.label()
            );
        }
    }

    if session
        .pending_candidate
        .as_ref()
        .is_some_and(|p| p.part_id == part.id)
    {
        session.pending_candidate = None;
    }
    ctx.runtime.api_retire_stale_secrets(&session);

    let git_root = ledger::repo_root(&root);
    let base_tree = git_root.as_deref().and_then(|r| ledger::snapshot(r).ok());
    let ps =
        plugin_state::grant_edit(&ctx.store, &root, "handoff", &part.id, base_tree.as_deref())?;
    session.active = Some(part.id.clone());
    ctx.store.save_session(&session)?;

    Ok(json!({
        "granted": true,
        "kind": "handoff",
        "part_id": part.id,
        "part_title": part.title,
        "base_tree": base_tree,
        "is_git_repo": git_root.is_some(),
        "edit_grant": edit_grant_json(Some(&ps)),
        "checked_review": "off",
        "section_14_note": "Checked review (§13) defaults off when the host agent performs edits.",
    }))
}

fn delegate_begin(ctx: &ToolContext, args: Value) -> Result<Value> {
    let raw_cwd = ctx.resolve_workspace(&args);
    let root = PathBuf::from(crate::project::key_for(&raw_cwd));
    let mut session = ctx.load_session(&root, &args)?;
    let part_id = args
        .get("part_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| session.active.clone())
        .ok_or_else(|| anyhow!("no active part; provide `part_id` or focus a part"))?;
    let part = session
        .map
        .get(&part_id)
        .cloned()
        .ok_or_else(|| anyhow!("unknown part `{part_id}`"))?;

    match part.status {
        PartStatus::Open => {}
        PartStatus::Understood => {
            bail!(
                "**{}** (`{}`) is already understood; use pathfinder_handoff_begin so your review counts.",
                part.title,
                part.id
            );
        }
        other => {
            bail!(
                "**{}** (`{}`) is already {}.",
                part.title,
                part.id,
                other.label()
            );
        }
    }

    if session
        .pending_candidate
        .as_ref()
        .is_some_and(|p| p.part_id == part.id)
    {
        session.pending_candidate = None;
    }
    ctx.runtime.api_retire_stale_secrets(&session);

    let git_root = ledger::repo_root(&root);
    let base_tree = git_root.as_deref().and_then(|r| ledger::snapshot(r).ok());
    let ps = plugin_state::grant_edit(
        &ctx.store,
        &root,
        "delegate",
        &part.id,
        base_tree.as_deref(),
    )?;
    session.active = Some(part.id.clone());
    ctx.store.save_session(&session)?;

    Ok(json!({
        "granted": true,
        "kind": "delegate",
        "part_id": part.id,
        "part_title": part.title,
        "base_tree": base_tree,
        "is_git_repo": git_root.is_some(),
        "edit_grant": edit_grant_json(Some(&ps)),
        "note": "Delegated without understanding; resulting edits will be recorded as delegated and never vouched.",
    }))
}

/// Snapshot the working tree once it has stopped changing.
///
/// Harnesses such as Pi run the tool calls of one model message in parallel, so
/// `work_finish` can start while the edit sent beside it is still being written.
/// A snapshot taken at once would miss that edit and record no ledger entry.
/// Re-snapshot until two in a row agree (or about two seconds pass).
async fn settled_snapshot(git_root: &Path) -> Result<String> {
    const SETTLE: std::time::Duration = std::time::Duration::from_millis(250);
    let mut tree = ledger::snapshot(git_root)?;
    for _ in 0..8 {
        tokio::time::sleep(SETTLE).await;
        let again = ledger::snapshot(git_root)?;
        if again == tree {
            break;
        }
        tree = again;
    }
    Ok(tree)
}

async fn work_finish(ctx: &ToolContext, args: Value) -> Result<Value> {
    let raw_cwd = ctx.resolve_workspace(&args);
    let root = PathBuf::from(crate::project::key_for(&raw_cwd));
    let mut session = ctx.load_session(&root, &args)?;
    let ps = plugin_state::get(&ctx.store, &root)?;

    let grant_kind = ps.as_ref().and_then(|p| p.edit_grant_kind.clone());
    let grant_part = ps.as_ref().and_then(|p| p.edit_grant_part_id.clone());
    let base_tree = ps.as_ref().and_then(|p| p.edit_grant_base_tree.clone());

    let part_id = args
        .get("part_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or(grant_part)
        .or_else(|| session.active.clone())
        .ok_or_else(|| anyhow!("no active or granted part; provide `part_id`"))?;
    let part = session
        .map
        .get(&part_id)
        .cloned()
        .ok_or_else(|| anyhow!("unknown part `{part_id}`"))?;

    let outcome = args
        .get("outcome")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_else(|| match grant_kind.as_deref() {
            Some("delegate") => "delegated".to_string(),
            Some("handoff") => "in_review".to_string(),
            _ if part.status == PartStatus::InReview => "approve".to_string(),
            _ => "in_review".to_string(),
        });
    if !matches!(
        outcome.as_str(),
        "in_review" | "approve" | "object" | "delegated"
    ) {
        bail!("invalid outcome `{outcome}`; expected in_review, approve, object, or delegated");
    }
    if grant_kind.as_deref() == Some("delegate") && outcome != "delegated" {
        bail!(
            "cannot finish a delegated edit grant with outcome `{outcome}`; delegated work must finish as `delegated` and cannot be approved as understood"
        );
    }

    let report = args
        .get("report")
        .or_else(|| args.get("summary"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let instructions = args
        .get("instructions")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let objection = args
        .get("objection")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let handed_off_blind = grant_kind.as_deref() == Some("delegate") || outcome == "delegated";

    // Snapshot & diff workspace changes if we have a git base_tree.
    let mut new_change_ids: Vec<String> = Vec::new();
    if let (Some(git_root), Some(before_tree)) = (ledger::repo_root(&root), base_tree.as_deref()) {
        let after_tree = settled_snapshot(&git_root).await?;
        new_change_ids = record_work_changes(
            ctx,
            &session,
            &part,
            &git_root,
            before_tree,
            &after_tree,
            handed_off_blind,
            instructions,
        )
        .await?;
    }

    let mut all_unreviewed = part.unreviewed.clone();
    all_unreviewed.extend(new_change_ids.iter().cloned());

    match outcome.as_str() {
        "delegated" => {
            if let Some(p) = session.map.get_mut(&part.id) {
                if !report.is_empty() {
                    p.result = Some(report.to_string());
                }
                p.unreviewed.clear();
            }
            ctx.runtime
                .api_set_status(&mut session, &part.id, PartStatus::Delegated, report)?;
            ctx.runtime
                .api_record_skip(&session, &part.id, EventKind::Delegated);
            session.advance();
        }
        "approve" => {
            ctx.runtime
                .api_record_review(&session, &part.id, &all_unreviewed, "approved", None);
            if let Some(p) = session.map.get_mut(&part.id) {
                if !report.is_empty() {
                    p.result = Some(report.to_string());
                }
                p.unreviewed.clear();
            }
            ctx.runtime.api_set_status(
                &mut session,
                &part.id,
                PartStatus::Done,
                "result approved",
            )?;
            session.advance();
        }
        "object" => {
            let reason = objection.unwrap_or("objected during review");
            ctx.runtime.api_record_review(
                &session,
                &part.id,
                &all_unreviewed,
                "objected",
                Some(reason),
            );
            if let Some(p) = session.map.get_mut(&part.id) {
                if !report.is_empty() {
                    p.result = Some(report.to_string());
                }
                p.objections.push(reason.to_string());
                p.unreviewed.clear();
                p.status = PartStatus::InReview;
            }
        }
        "in_review" => {
            if let Some(p) = session.map.get_mut(&part.id) {
                if !report.is_empty() {
                    p.result = Some(report.to_string());
                }
                p.unreviewed = all_unreviewed.clone();
                p.status = PartStatus::InReview;
            }
        }
        _ => unreachable!(),
    }

    plugin_state::clear_edit(&ctx.store, &root)?;
    session.turn += 1;
    ctx.store.save_session(&session)?;

    let part_status = session
        .map
        .get(&part.id)
        .map(|p| p.status.label())
        .unwrap_or("unknown");
    let cov = coverage_value(&ctx.store, &root, false)?;

    Ok(json!({
        "part_id": part.id,
        "outcome": outcome,
        "part_status": part_status,
        "ledger_entries_recorded": new_change_ids.len(),
        "change_ids": new_change_ids,
        "grant_cleared": true,
        "coverage": cov,
    }))
}

#[allow(clippy::too_many_arguments)]
async fn record_work_changes(
    ctx: &ToolContext,
    session: &Session,
    part: &Part,
    git_root: &Path,
    before_tree: &str,
    after_tree: &str,
    handed_off_blind: bool,
    instructions: &str,
) -> Result<Vec<String>> {
    let files = ledger::diff(git_root, before_tree, after_tree)?;
    let workspace = git_root.to_string_lossy().into_owned();
    let views = ctx
        .runtime
        .api_concept_views(session, &part.concepts)
        .unwrap_or_default();
    let labels: HashMap<String, String> = ctx
        .store
        .concepts(&crate::project::key_for(&session.cwd))
        .unwrap_or_default()
        .into_iter()
        .map(|c| (c.id, c.label))
        .collect();
    let now = understanding::now();
    let mut ids = Vec::new();
    let mut tagged_count = 0usize;
    const MAX_TAGGED_HUNKS: usize = 40;

    for FileDiff { path, hunks } in files {
        if path.starts_with(".pathfinder/") {
            continue;
        }
        let new_text = ledger::file_at(git_root, after_tree, &path).unwrap_or_default();
        let old_text = ledger::file_at(git_root, before_tree, &path);
        for hunk in hunks {
            let hashes = ledger::hunk_hashes(&path, &new_text, old_text.as_deref(), &hunk);
            let (concepts, confidence) = if handed_off_blind || tagged_count >= MAX_TAGGED_HUNKS {
                (vec![], 0.0)
            } else {
                tagged_count += 1;
                match ctx
                    .runtime
                    .api_tag_hunk(session, part, &labels, &path, &hunk)
                    .await
                {
                    Some(res) => res,
                    // Deterministic fallback when no decision service is configured:
                    // associate with the part's declared core concepts while keeping
                    // local-evidence-only label enforcement intact.
                    None => (part.concepts.clone(), 0.0),
                }
            };
            let states: Vec<(String, ConceptState)> = concepts
                .iter()
                .map(|c| (c.clone(), understanding::state_of(&views, c)))
                .collect();
            let label = if handed_off_blind || states.is_empty() {
                "delegated"
            } else if states.iter().all(|(_, s)| s.has_evidence()) {
                "reviewable"
            } else if states
                .iter()
                .all(|(_, s)| s.has_evidence() || *s == ConceptState::Claimed)
            {
                "claimed"
            } else {
                "delegated"
            };
            let event_ids: Vec<i64> = concepts
                .iter()
                .filter_map(|c| views.get(c))
                .flat_map(|v| v.event_ids.iter().copied())
                .collect();
            let entry = Entry {
                id: format!("chg-{}", uuid::Uuid::new_v4().simple()),
                session_id: session.id.clone(),
                part_id: part.id.clone(),
                kind: "change".into(),
                refers_to: None,
                path: path.clone(),
                hunk: hunk.ranges(),
                line_hashes: hashes,
                concepts,
                tag_confidence: confidence,
                label: label.into(),
                rationale: json!({
                    "summary": part.summary,
                    "instructions": instructions,
                    "objections": part.objections,
                }),
                evidence: json!({
                    "events": event_ids,
                    "states": states
                        .iter()
                        .map(|(c, s)| (c.clone(), s.label()))
                        .collect::<HashMap<_, _>>(),
                    "now": now,
                }),
                review: String::new(),
                at: now,
                prev_hash: String::new(),
                hash: String::new(),
            };
            let chained = ctx.store.append_ledger(&workspace, entry)?;
            ids.push(chained.id);
        }
    }
    Ok(ids)
}

fn coverage_value(store: &Store, cwd: &Path, export: bool) -> Result<Value> {
    let Some(root) = ledger::repo_root(cwd) else {
        return Ok(json!({
            "is_git_repo": false,
            "rendered": "Coverage needs a git repository: this workspace isn't one.",
        }));
    };
    let entries = store.ledger(&root.to_string_lossy())?;
    let report = ledger::coverage(&root, &entries);
    let rendered = ledger::render(&report);
    let mut exported_path = None;
    if export {
        let out = root.join(".pathfinder").join("coverage.json");
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&out, serde_json::to_string_pretty(&report)?)?;
        exported_path = Some(out.display().to_string());
    }
    Ok(json!({
        "is_git_repo": true,
        "chain_ok": report.chain_ok,
        "chain_head": report.chain_head,
        "total": report.total,
        "files": report.files,
        "deletions_recorded": report.deletions_recorded,
        "git_ai_notes": report.git_ai_notes,
        "exported": exported_path,
        "rendered": rendered,
    }))
}

fn coverage(ctx: &ToolContext, args: Value) -> Result<Value> {
    let cwd = ctx.resolve_workspace(&args);
    let export = args.get("export").and_then(Value::as_bool).unwrap_or(false);
    coverage_value(&ctx.store, &cwd, export)
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use futures_util::future::BoxFuture;

    use super::*;
    use crate::engine::{Engine, EngineRequest, StreamSink};

    /// A call from a host with subagents, as these tests' checks need.
    async fn call_tool(ctx: &ToolContext, name: &str, args: Value) -> Result<Value> {
        call_tool_on(ctx, Host::WithSubagents, name, args).await
    }

    /// Tool definitions ride along with every model request, so the schema
    /// advertises one canonical name per parameter (handlers still take aliases).
    #[test]
    fn tool_definitions_stay_lean() {
        let defs = tool_definitions();
        assert_eq!(defs.len(), 11);
        let aliases = [
            "candidate_text",
            "key_correct",
            "note",
            "file",
            "line",
            "end",
            "terms",
            "queries",
            "words",
        ];
        for def in &defs {
            let name = def["name"].as_str().unwrap();
            let props = def["inputSchema"]["properties"].as_object().unwrap();
            if name != "pathfinder_session" {
                assert!(
                    !props.contains_key("session_id"),
                    "{name} advertises session_id"
                );
            }
            for alias in aliases {
                assert!(
                    !props.contains_key(alias),
                    "{name} advertises alias `{alias}`"
                );
            }
            assert!(
                def["description"].as_str().unwrap().len() <= 300,
                "{name} description too long"
            );
        }
        let map = defs.iter().find(|d| d["name"] == "pathfinder_map").unwrap();
        let required = &map["inputSchema"]["properties"]["parts"]["items"]["required"];
        assert!(required.as_array().unwrap().contains(&json!("concepts")));
    }

    #[test]
    fn a_long_web_query_still_keeps_lines_on_its_topic() {
        let queries =
            vec!["speed of light vacuum metres per second exact value definition BIPM NIST".into()];
        let line = "The speed of light in a vacuum is about 300,000 km each second.";
        let words = web_words(&json!({"action": "web"}), &queries);
        assert_eq!(words, ["speed", "light", "vacuum", "metres", "per"]);
        assert_eq!(sources::quote_candidates(line, &words, 1).len(), 1);
        let every = sources::keywords(&queries[0]);
        assert!(sources::quote_candidates(line, &every, 1).is_empty());

        let given: Vec<String> = (0..8).map(|i| format!("w{i}")).collect();
        let words = web_words(&json!({"words": given}), &queries);
        assert_eq!(words.len(), sources::MAX_TERMS);
    }

    #[test]
    fn site_operators_dont_count_as_words_a_line_must_hold() {
        let queries = vec![
            "site:example.org wave speed frequency -filetype:pdf".into(),
            "SITE:other.net wavelength".into(),
        ];
        let words = web_words(&json!({"action": "web"}), &queries);
        assert_eq!(words, ["wave", "speed", "frequency", "wavelength"]);
        let line = "The wave speed equals frequency times wavelength.";
        assert_eq!(sources::quote_candidates(line, &words, 1).len(), 1);

        let rendered = sources::render(None, &[], &words, true, &[]);
        assert!(!rendered.contains("/find site"), "{rendered}");
        assert!(!rendered.contains("/find example"), "{rendered}");

        let given = json!({"words": ["site:example.org", "wave", "-forum"]});
        assert_eq!(web_words(&given, &queries), ["wave"]);
    }

    struct NoEngine;

    impl Engine for NoEngine {
        fn run_text<'a>(
            &'a self,
            _req: &'a EngineRequest,
            _sink: StreamSink,
        ) -> BoxFuture<'a, Result<String>> {
            Box::pin(async { bail!("no engine in unit test") })
        }
    }

    fn empty_config() -> Config {
        Config {
            models: vec![],
            discover: false,
            ..Config::default()
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.email=test@example.com", "-c", "user.name=Test"])
            .args(args)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?} failed");
    }

    fn test_ctx(dir: &Path) -> ToolContext {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let runtime =
            Arc::new(Runtime::new(store.clone(), Arc::new(NoEngine)).with_config(empty_config));
        ToolContext::with_runtime(runtime, store, dir.to_path_buf()).unwrap()
    }

    #[test]
    fn a_newer_release_leads_the_start_result() {
        let started =
            with_update_first(json!({"session_id": "s", "active": true}), "999.0.0".into());
        let keys: Vec<&String> = started.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["update", "session_id", "active"]);
        let note = &started["update"];
        assert_eq!(note["version"], "999.0.0");
        assert_eq!(note["current"], env!("CARGO_PKG_VERSION"));
        let tell = note["tell_user"].as_str().unwrap();
        assert!(tell.contains("999.0.0"), "{tell}");
        assert!(tell.contains(env!("CARGO_PKG_VERSION")), "{tell}");
        assert!(tell.contains("`pathfinder update`"), "{tell}");
    }

    /// One `pathfinder_session` start can carry the map and returns the first
    /// part's focus, replacing session_start + map_set + part_focus.
    #[tokio::test]
    async fn session_start_with_map_returns_focus_in_one_call() {
        let dir = std::env::temp_dir().join(format!("pf-merge-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("notes.md"), "line one\nline two\n").unwrap();
        let ctx = test_ctx(&dir);
        let started = call_tool(
            &ctx,
            "pathfinder_session",
            json!({
                "action": "start",
                "goal": "Understand the notes",
                "map": {
                    "brief": "One part.",
                    "concepts": [{"id": "lines", "label": "Lines", "domain": "text"}],
                    "parts": [{"id": "read", "title": "Read the notes", "concepts": ["lines"]}]
                }
            }),
        )
        .await
        .unwrap();
        assert_eq!(started["active"], true);
        assert!(started.get("map_error").is_none(), "{started}");
        assert_eq!(started["map"]["active_part"], "read");
        assert_eq!(started["focus"]["part"]["id"], "read");
        assert_eq!(started["files"]["paths"], json!(["notes.md"]));

        let opened = call_tool(
            &ctx,
            "pathfinder_source",
            json!({"action": "open", "targets": ["notes.md:1-1", "notes.md:2-2"]}),
        )
        .await
        .unwrap();
        assert_eq!(opened["opened"].as_array().unwrap().len(), 2);

        // 0.5 names keep working.
        let status = call_tool(&ctx, "pathfinder_session_status", json!({}))
            .await
            .unwrap();
        assert_eq!(status["active"], true);
        let missing = call_tool(&ctx, "pathfinder_map", json!({}))
            .await
            .unwrap_err();
        assert!(missing.to_string().contains("`action` is required"));
    }

    /// An edit that lands while work_finish is running (parallel tool calls in
    /// one model message) must still reach the ledger.
    #[tokio::test]
    async fn work_finish_records_an_edit_that_lands_during_the_call() {
        let dir = std::env::temp_dir().join(format!("pf-race-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        std::fs::write(dir.join("doc.txt"), "Original line.\n").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "init"]);
        let ctx = test_ctx(&dir);
        call_tool(
            &ctx,
            "pathfinder_session",
            json!({
                "action": "start",
                "goal": "Fix the doc",
                "map": {
                    "brief": "One part.",
                    "concepts": [{"id": "doc", "label": "Doc", "domain": "writing"}],
                    "parts": [{"id": "fix", "title": "Fix the doc", "concepts": ["doc"]}]
                }
            }),
        )
        .await
        .unwrap();
        call_tool(
            &ctx,
            "pathfinder_work_begin",
            json!({"kind": "delegate", "part_id": "fix"}),
        )
        .await
        .unwrap();

        let path = dir.join("doc.txt");
        let writer = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(120));
            std::fs::write(path, "Fixed line.\n").unwrap();
        });
        let fin = call_tool(
            &ctx,
            "pathfinder_work_finish",
            json!({"part_id": "fix", "outcome": "delegated"}),
        )
        .await
        .unwrap();
        writer.join().unwrap();
        assert!(
            fin["ledger_entries_recorded"].as_u64().unwrap() >= 1,
            "{fin}"
        );
    }

    #[test]
    fn defines_the_eleven_tools() {
        let defs = tool_definitions();
        let names: Vec<&str> = defs.iter().map(|d| d["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            [
                "pathfinder_session",
                "pathfinder_map",
                "pathfinder_source",
                "pathfinder_record_event",
                "pathfinder_report",
                "pathfinder_check_start",
                "pathfinder_check_secret_for_judge",
                "pathfinder_check_judge",
                "pathfinder_gate_check",
                "pathfinder_work_begin",
                "pathfinder_work_finish",
            ]
        );
    }

    /// Hosts decide from a tool's annotations what to confirm before a
    /// call; one without them is treated as a write.
    #[test]
    fn every_tool_says_what_it_does() {
        for def in tool_definitions() {
            let name = def["name"].as_str().unwrap();
            let a = &def["annotations"];
            assert!(
                a["title"].as_str().is_some_and(|t| !t.is_empty()),
                "{name} has no title"
            );
            for hint in [
                "readOnlyHint",
                "destructiveHint",
                "idempotentHint",
                "openWorldHint",
            ] {
                assert!(a[hint].is_boolean(), "{name} lacks {hint}");
            }
        }
    }

    /// Changing what one of these tools writes means changing its hints.
    #[test]
    fn the_hints_match_what_each_tool_does() {
        let defs = tool_definitions();
        let with = |hint: &str| -> Vec<&str> {
            defs.iter()
                .filter(|d| d["annotations"][hint] == true)
                .map(|d| d["name"].as_str().unwrap())
                .collect()
        };
        assert_eq!(
            with("readOnlyHint"),
            [
                "pathfinder_report",
                "pathfinder_check_secret_for_judge",
                "pathfinder_gate_check",
            ]
        );
        // `start` with a map and `set` replace the map and its parts' logs;
        // `change` can remove parts.
        assert_eq!(
            with("destructiveHint"),
            ["pathfinder_session", "pathfinder_map"]
        );
        assert_eq!(
            with("openWorldHint"),
            ["pathfinder_source", "pathfinder_gate_check"]
        );
    }

    /// The listed report tool is read-only, so it doesn't take the old
    /// coverage tool's `export`, which writes `.pathfinder/coverage.json`.
    #[tokio::test]
    async fn the_report_tool_writes_nothing() {
        let dir = std::env::temp_dir().join(format!("pf-rep-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        std::fs::write(dir.join("a.txt"), "a\n").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "init"]);
        let ctx = test_ctx(&dir);
        let exported = dir.join(".pathfinder").join("coverage.json");

        let refused = call_tool(
            &ctx,
            "pathfinder_report",
            json!({"view": "coverage", "export": true}),
        )
        .await
        .unwrap_err();
        assert!(refused.to_string().contains("coverage --export"));
        assert!(!exported.exists());

        let out = call_tool(&ctx, "pathfinder_report", json!({"view": "coverage"}))
            .await
            .unwrap();
        assert_eq!(out["is_git_repo"], true, "{out}");
        assert!(out["exported"].is_null());
        assert!(!exported.exists());

        // The 0.5 name, which no host lists, still exports.
        call_tool(&ctx, "pathfinder_coverage", json!({"export": true}))
            .await
            .unwrap();
        assert!(exported.exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn g5_record_event_rejects_raw_pass_and_verdicts() {
        let dir = std::env::temp_dir().join(format!("pf-g5-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = test_ctx(&dir);

        call_tool(&ctx, "pathfinder_session_start", json!({}))
            .await
            .unwrap();
        for forbidden in ["pass", "fail", "understood", "review_ok", "solid"] {
            let err = call_tool(
                &ctx,
                "pathfinder_record_event",
                json!({"kind": forbidden, "concept": "c1"}),
            )
            .await
            .unwrap_err();
            assert!(
                err.to_string().contains("refused"),
                "expected refusal for {forbidden}, got {err}"
            );
        }

        // Allowed non-verdict events succeed.
        let told = call_tool(
            &ctx,
            "pathfinder_record_event",
            json!({"kind": "told", "question": "What is entropy?"}),
        )
        .await
        .unwrap();
        assert_eq!(told["recorded"], true);

        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn g6_handoff_denied_until_understood_then_tracks_hash_chained_coverage() {
        let dir = std::env::temp_dir().join(format!("pf-g6-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        std::fs::write(
            dir.join("notes.md"),
            "Line one: Gauss's law links flux to charge.\n",
        )
        .unwrap();
        std::fs::write(dir.join("app.py"), "def main():\n    return 0\n").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "init"]);

        let ctx = test_ctx(&dir);
        let started = call_tool(
            &ctx,
            "pathfinder_session_start",
            json!({"goal": "Implement charge flux calculation"}),
        )
        .await
        .unwrap();
        assert_eq!(started["active"], true);
        assert_eq!(started["capabilities"]["mode"], "host_subagent");

        // Set map with 1 part resting on 1 concept.
        call_tool(
            &ctx,
            "pathfinder_map_set",
            json!({
                "brief": "One part for flux.",
                "concepts": [{"id": "gauss-law", "label": "Gauss's law", "domain": "physics", "needs": []}],
                "parts": [{"id": "flux", "title": "Flux calculation", "note": "notes.md:1", "depends_on": [], "concepts": ["gauss-law"]}]
            }),
        )
        .await
        .unwrap();

        // G6: Handoff MUST be denied before understanding is verified!
        let denied = call_tool(&ctx, "pathfinder_handoff_begin", json!({"part_id": "flux"}))
            .await
            .unwrap_err();
        assert!(
            denied.to_string().contains("handoff refused"),
            "got: {denied}"
        );

        // Secret isolation: check_start (subagent=true) must NOT return key_reason or key_correct.
        let check = call_tool(
            &ctx,
            "pathfinder_check_start",
            json!({
                "part_id": "flux",
                "subagent": true,
                "candidate_text": "Flux equals enclosed charge times epsilon zero.",
                "key_correct": false,
                "key_reason": "It divides by epsilon zero rather than multiplying by epsilon zero."
            }),
        )
        .await
        .unwrap();
        assert!(check.get("key_reason").is_none());
        assert!(check.get("key_correct").is_none());
        let secret_id = check["secret_id"].as_str().unwrap().to_string();

        // Gate precheck catches echo of hidden key_reason.
        let gated = call_tool(
            &ctx,
            "pathfinder_gate_check",
            json!({"draft": "Hint: it divides by epsilon zero rather than multiplying by epsilon zero."}),
        )
        .await
        .unwrap();
        assert_eq!(gated["blocked"], true);
        assert_eq!(gated["reply"], FIXED_REPLY);

        // Without a decision service, a neutral draft passes the non-strict gate,
        // while strict (reserved for /tell) fails closed and says how to recover.
        let neutral = "Which line of notes.md would you check first?";
        let open = call_tool(&ctx, "pathfinder_gate_check", json!({"draft": neutral}))
            .await
            .unwrap();
        assert_eq!(open["gate_mode"], "precheck_only");
        assert_eq!(open["blocked"], false);
        let strict = call_tool(
            &ctx,
            "pathfinder_gate_check",
            json!({"draft": neutral, "strict": true}),
        )
        .await
        .unwrap();
        assert_eq!(strict["gate_mode"], "strict_closed");
        assert_eq!(strict["blocked"], true);
        assert!(strict["hint"].as_str().unwrap().contains("/tell"));

        // Fresh Judge subagent can read secret while active.
        let secret_view = call_tool(
            &ctx,
            "pathfinder_check_secret_for_judge",
            json!({"secret_id": secret_id}),
        )
        .await
        .unwrap();
        assert_eq!(secret_view["correct"], false);

        // Judge records passing verdict and atomically retires secret.
        let judged = call_tool(
            &ctx,
            "pathfinder_check_judge",
            json!({
                "secret_id": secret_id,
                "user_judgment": "Flawed: Gauss's law divides by epsilon zero, not multiplies.",
                "subagent": true,
                "pass": true,
                "feedback": "Right — flux is Q_enc / ε₀."
            }),
        )
        .await
        .unwrap();
        assert_eq!(judged["understood"], true);
        assert_eq!(judged["secret_retired"], true);

        // Retired secret can no longer be read.
        assert!(
            call_tool(
                &ctx,
                "pathfinder_check_secret_for_judge",
                json!({"secret_id": secret_id}),
            )
            .await
            .is_err()
        );

        // Now handoff succeeds and snapshots base_tree!
        let handoff = call_tool(&ctx, "pathfinder_handoff_begin", json!({"part_id": "flux"}))
            .await
            .unwrap();
        assert_eq!(handoff["granted"], true);
        assert_eq!(handoff["kind"], "handoff");
        assert!(handoff["base_tree"].as_str().is_some());

        // Host agent edits workspace file.
        std::fs::write(
            dir.join("app.py"),
            "def main():\n    return 0\n\ndef flux(q, eps0):\n    return q / eps0\n",
        )
        .unwrap();

        // Finalize work with user approval -> hash-chained ledger + vouched coverage + grant cleared.
        let done = call_tool(
            &ctx,
            "pathfinder_work_finish",
            json!({"part_id": "flux", "outcome": "approve", "report": "Added flux(q, eps0)."}),
        )
        .await
        .unwrap();
        assert_eq!(done["grant_cleared"], true);
        assert_eq!(done["ledger_entries_recorded"], 1);
        assert_eq!(done["coverage"]["chain_ok"], true);
        assert_eq!(done["coverage"]["total"]["vouched"], 2);

        // Verify edit grant is cleared in plugin_sessions.
        let status = call_tool(&ctx, "pathfinder_session_status", json!({}))
            .await
            .unwrap();
        assert!(status["edit_grant"].is_null());

        // Verify /why and quote verification work.
        let verified = call_tool(
            &ctx,
            "pathfinder_source_verify_quotes",
            json!({
                "hits": [
                    {"file": "notes.md", "quote": "Gauss's law links flux to charge"},
                    {"file": "notes.md", "quote": "completely fabricated line that is not there"}
                ]
            }),
        )
        .await
        .unwrap();
        assert_eq!(verified["verified"].as_array().unwrap().len(), 1);
        assert_eq!(verified["rejected"].as_array().unwrap().len(), 1);

        let ended = call_tool(&ctx, "pathfinder_session_end", json!({}))
            .await
            .unwrap();
        assert_eq!(ended["active"], false);

        std::fs::remove_dir_all(&dir).ok();
    }

    struct MockConfiguredDecider;

    impl crate::decide::Decide for MockConfiguredDecider {
        fn decide<'a>(
            &'a self,
            _input: &'a str,
            _questions: &'a [crate::decide::Question],
            _prefer: Option<&'a str>,
        ) -> BoxFuture<'a, Result<Option<crate::decide::Decision>>> {
            Box::pin(async { Ok(None) })
        }

        fn available(&self) -> Vec<crate::decide::Provider> {
            vec![crate::decide::Provider::Typesafe]
        }
    }

    #[tokio::test]
    async fn host_subagent_zero_key_and_optional_decision_model_reporting() {
        let dir = std::env::temp_dir().join(format!("pf-sub-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();

        // 1. Zero-key default: mode is host_subagent, decision_model is deterministic_only.
        let ctx = test_ctx(&dir);
        let started = call_tool(
            &ctx,
            "pathfinder_session_start",
            json!({"goal": "Learn Bayes"}),
        )
        .await
        .unwrap();
        assert_eq!(started["mode"], "host_subagent");
        assert_eq!(started["decision_model"], "deterministic_only");
        assert_eq!(started["capabilities"]["mode"], "host_subagent");
        assert_eq!(
            started["capabilities"]["decision_model"],
            "deterministic_only"
        );

        let status = call_tool(&ctx, "pathfinder_session_status", json!({}))
            .await
            .unwrap();
        assert_eq!(status["mode"], "host_subagent");
        assert_eq!(status["decision_model"], "deterministic_only");
        assert_eq!(status["capabilities"]["mode"], "host_subagent");
        assert_eq!(
            status["capabilities"]["decision_model"],
            "deterministic_only"
        );

        call_tool(
            &ctx,
            "pathfinder_map_set",
            json!({
                "brief": "Bayes update.",
                "concepts": [{"id": "bayes-norm", "label": "Posterior normalization", "domain": "probability", "needs": []}],
                "parts": [{"id": "bayes", "title": "Posterior update", "note": "", "depends_on": [], "concepts": ["bayes-norm"]}]
            }),
        )
        .await
        .unwrap();

        // Calling check_start without candidate payload instructs host to spawn Examiner subagent.
        let prep = call_tool(&ctx, "pathfinder_check_start", json!({"part_id": "bayes"}))
            .await
            .unwrap();
        assert_eq!(prep["mode"], "host_subagent_required");
        assert_eq!(prep["action_required"], "spawn_examiner_subagent");

        // Subagent submits candidate+key without leaking key_reason.
        let check = call_tool(
            &ctx,
            "pathfinder_check_start",
            json!({
                "part_id": "bayes",
                "subagent": true,
                "candidate": "We sum probabilities without normalizing the denominator.",
                "flawed": true,
                "key_reason": "Bayes rule requires dividing by the marginal likelihood P(B)."
            }),
        )
        .await
        .unwrap();
        assert_eq!(check["mode"], "host_subagent");
        assert!(check.get("key_reason").is_none());
        assert!(check.get("key_correct").is_none());

        // Calling check_judge without verdict payload instructs host to spawn Judge subagent.
        let judge_prep = call_tool(
            &ctx,
            "pathfinder_check_judge",
            json!({"user_judgment": "Flawed: forgot to divide by P(B)."}),
        )
        .await
        .unwrap();
        assert_eq!(judge_prep["mode"], "host_subagent_required");
        assert_eq!(judge_prep["action_required"], "spawn_judge_subagent");

        // 2. With optional decision model configured: still host_subagent, decision_model is configured.
        let store2 = Arc::new(Store::open_in_memory().unwrap());
        let rt2 = Arc::new(
            Runtime::new(store2.clone(), Arc::new(PluginNoEngine))
                .with_config(empty_config)
                .with_decider(Arc::new(MockConfiguredDecider)),
        );
        let ctx2 = ToolContext::with_runtime(rt2, store2, dir.clone()).unwrap();
        let started2 = call_tool(
            &ctx2,
            "pathfinder_session_start",
            json!({"goal": "Learn Bayes"}),
        )
        .await
        .unwrap();
        assert_eq!(started2["mode"], "host_subagent");
        assert_eq!(started2["decision_model"], "configured");
        assert_eq!(started2["capabilities"]["decision_model"], "configured");

        let status2 = call_tool(&ctx2, "pathfinder_session_status", json!({}))
            .await
            .unwrap();
        assert_eq!(status2["mode"], "host_subagent");
        assert_eq!(status2["decision_model"], "configured");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn delegate_flow_records_delegated_coverage_never_vouched() {
        let dir = std::env::temp_dir().join(format!("pf-del-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        std::fs::write(dir.join("doc.txt"), "Original line.\n").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "init"]);

        let ctx = test_ctx(&dir);
        call_tool(
            &ctx,
            "pathfinder_session_start",
            json!({"goal": "Draft memo"}),
        )
        .await
        .unwrap();
        call_tool(
            &ctx,
            "pathfinder_map_set",
            json!({
                "brief": "One part.",
                "concepts": [{"id": "tone", "label": "Formal tone", "domain": "writing", "needs": []}],
                "parts": [{"id": "memo", "title": "Draft memo", "note": "doc.txt:1", "depends_on": [], "concepts": ["tone"]}]
            }),
        )
        .await
        .unwrap();

        let del = call_tool(
            &ctx,
            "pathfinder_delegate_begin",
            json!({"part_id": "memo"}),
        )
        .await
        .unwrap();
        assert_eq!(del["granted"], true);
        assert_eq!(del["kind"], "delegate");

        std::fs::write(
            dir.join("doc.txt"),
            "Original line.\nDelegated paragraph.\n",
        )
        .unwrap();

        let fin = call_tool(
            &ctx,
            "pathfinder_work_finish",
            json!({"part_id": "memo", "report": "Added delegated paragraph."}),
        )
        .await
        .unwrap();
        assert_eq!(fin["outcome"], "delegated");
        assert_eq!(fin["grant_cleared"], true);
        assert_eq!(fin["coverage"]["chain_ok"], true);
        assert_eq!(fin["coverage"]["total"]["delegated"], 1);
        assert!(fin["coverage"]["total"].get("vouched").is_none());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn claim_retract_map_change_focus_source_and_why() {
        let dir = std::env::temp_dir().join(format!("pf-flow-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("guide.md"),
            "Section 1: Eigenvalues\nAn eigenvector keeps its direction under A.\n",
        )
        .unwrap();

        let ctx = test_ctx(&dir);
        call_tool(
            &ctx,
            "pathfinder_session_start",
            json!({"goal": "Study linear algebra"}),
        )
        .await
        .unwrap();
        call_tool(
            &ctx,
            "pathfinder_map_set",
            json!({
                "brief": "Core eigen concepts.",
                "concepts": [{"id": "eigen", "label": "Eigenvectors", "domain": "linear-algebra", "needs": []}],
                "parts": [{"id": "eig", "title": "Eigenvectors", "note": "guide.md:1", "depends_on": [], "concepts": ["eigen"]}]
            }),
        )
        .await
        .unwrap();

        // Add second part via map_change and focus it.
        let changed = call_tool(
            &ctx,
            "pathfinder_map_change",
            json!({
                "brief": "Add diagonalization part.",
                "concepts": [{"id": "diag", "label": "Diagonalization", "domain": "linear-algebra", "needs": ["eigen"]}],
                "parts": [{"id": "diag", "title": "Diagonalization", "note": "guide.md:2", "depends_on": ["eig"], "concepts": ["diag"]}]
            }),
        )
        .await
        .unwrap();
        assert_eq!(changed["parts"].as_array().unwrap().len(), 2);

        let focused = call_tool(&ctx, "pathfinder_part_focus", json!({"part": "diag"}))
            .await
            .unwrap();
        assert_eq!(focused["part"]["id"], "diag");

        // Search and open local sources.
        let found = call_tool(
            &ctx,
            "pathfinder_source_find",
            json!({"query": "eigenvector"}),
        )
        .await
        .unwrap();
        assert_eq!(found["total"], 1);
        let opened = call_tool(
            &ctx,
            "pathfinder_source_open",
            json!({"target": "guide.md:1-2"}),
        )
        .await
        .unwrap();
        assert_eq!(opened["file"], "guide.md");
        assert!(opened["markdown"].as_str().unwrap().contains("Eigenvalues"));

        // Claim and retract claim; verify retracting a non-claim event is refused.
        let claimed = call_tool(
            &ctx,
            "pathfinder_record_event",
            json!({"kind": "claim", "part_id": "eig"}),
        )
        .await
        .unwrap();
        let claim_ev_id = claimed["events"][0]["id"].as_i64().unwrap();
        let retracted = call_tool(
            &ctx,
            "pathfinder_record_event",
            json!({"kind": "retract_claim", "event_id": claim_ev_id}),
        )
        .await
        .unwrap();
        assert_eq!(retracted["recorded"], true);

        let told = call_tool(
            &ctx,
            "pathfinder_record_event",
            json!({"kind": "told", "concept": "eigen"}),
        )
        .await
        .unwrap();
        let told_ev_id = told["event_ids"][0].as_i64().unwrap();
        assert!(
            call_tool(
                &ctx,
                "pathfinder_record_event",
                json!({"kind": "retract_claim", "event_id": told_ev_id}),
            )
            .await
            .is_err()
        );

        let why_out = call_tool(&ctx, "pathfinder_why", json!({})).await.unwrap();
        assert!(why_out["markdown"].as_str().is_some());

        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn subagent_flawed_alias_object_rehandoff_delegate_guard_and_stale_secret_retirement() {
        let dir = std::env::temp_dir().join(format!("pf-fixes-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]);
        std::fs::write(dir.join("calc.py"), "def f(x):\n    return x\n").unwrap();
        git(&dir, &["add", "-A"]);
        git(&dir, &["commit", "-qm", "init"]);

        // 1. Subagent `{candidate, flawed: true, key_reason}` + handoff -> object -> re-handoff -> approve.
        let ctx = test_ctx(&dir);
        call_tool(
            &ctx,
            "pathfinder_session_start",
            json!({"goal": "Fix calc"}),
        )
        .await
        .unwrap();
        call_tool(
            &ctx,
            "pathfinder_map_set",
            json!({
                "brief": "Two parts.",
                "concepts": [
                    {"id": "scale", "label": "Scaling", "domain": "math", "needs": []},
                    {"id": "extra", "label": "Extra", "domain": "math", "needs": []}
                ],
                "parts": [
                    {"id": "p1", "title": "Scale", "note": "calc.py:1", "depends_on": [], "concepts": ["scale"]},
                    {"id": "p2", "title": "Extra", "note": "calc.py:1", "depends_on": [], "concepts": ["extra"]}
                ]
            }),
        )
        .await
        .unwrap();

        // Check using `candidate` + `flawed: true` (as protocol.md instructs).
        let chk = call_tool(
            &ctx,
            "pathfinder_check_start",
            json!({
                "part_id": "p1",
                "subagent": true,
                "candidate": "Multiply x by 0 instead of 2.",
                "flawed": true,
                "key_reason": "Zeroing drops the input instead of doubling it."
            }),
        )
        .await
        .unwrap();
        let sid = chk["secret_id"].as_str().unwrap().to_string();
        let sec = call_tool(
            &ctx,
            "pathfinder_check_secret_for_judge",
            json!({"secret_id": sid}),
        )
        .await
        .unwrap();
        assert_eq!(sec["correct"], false);

        call_tool(
            &ctx,
            "pathfinder_check_judge",
            json!({
                "secret_id": sid,
                "user_judgment": "Flawed: multiplying by 0 discards x instead of doubling.",
                "subagent": true,
                "pass": true,
                "feedback": "Correct."
            }),
        )
        .await
        .unwrap();

        // Handoff -> edit -> object -> re-open handoff (InReview) -> edit -> approve!
        call_tool(&ctx, "pathfinder_handoff_begin", json!({"part_id": "p1"}))
            .await
            .unwrap();
        std::fs::write(dir.join("calc.py"), "def f(x):\n    return x * 3\n").unwrap();
        let obj = call_tool(
            &ctx,
            "pathfinder_work_finish",
            json!({"part_id": "p1", "outcome": "object", "objection": "Should multiply by 2, not 3."}),
        )
        .await
        .unwrap();
        assert_eq!(obj["part_status"], "in review");
        assert_eq!(obj["grant_cleared"], true);

        let rehandoff = call_tool(&ctx, "pathfinder_handoff_begin", json!({"part_id": "p1"}))
            .await
            .unwrap();
        assert_eq!(rehandoff["granted"], true);
        assert_eq!(rehandoff["kind"], "handoff");

        std::fs::write(dir.join("calc.py"), "def f(x):\n    return x * 2\n").unwrap();
        let approved = call_tool(
            &ctx,
            "pathfinder_work_finish",
            json!({"part_id": "p1", "outcome": "approve", "report": "Fixed to x * 2."}),
        )
        .await
        .unwrap();
        assert_eq!(approved["part_status"], "understood, done");
        assert_eq!(approved["coverage"]["chain_ok"], true);
        assert_eq!(approved["coverage"]["total"]["vouched"], 1);

        // 2. Delegate grant MUST reject `outcome="approve"`.
        call_tool(&ctx, "pathfinder_delegate_begin", json!({"part_id": "p2"}))
            .await
            .unwrap();
        let bad_finish = call_tool(
            &ctx,
            "pathfinder_work_finish",
            json!({"part_id": "p2", "outcome": "approve"}),
        )
        .await
        .unwrap_err();
        assert!(
            bad_finish.to_string().contains("delegated"),
            "unexpected error: {bad_finish}"
        );

        // 3. Repeat host_subagent check_start retires the earlier abandoned secret.
        let store2 = Arc::new(Store::open_in_memory().unwrap());
        let rt2 = Arc::new(
            Runtime::new(store2.clone(), Arc::new(PluginNoEngine)).with_config(empty_config),
        );
        let ctx2 = ToolContext::with_runtime(rt2, store2.clone(), dir.clone()).unwrap();
        let st2 = call_tool(&ctx2, "pathfinder_session_start", json!({"goal": "Test"}))
            .await
            .unwrap();
        let sess2 = st2["session_id"].as_str().unwrap().to_string();
        call_tool(
            &ctx2,
            "pathfinder_map_set",
            json!({
                "brief": "One part.",
                "concepts": [{"id": "c1", "label": "C1", "domain": "d", "needs": []}],
                "parts": [{"id": "p1", "title": "P1", "note": "", "depends_on": [], "concepts": ["c1"]}]
            }),
        )
        .await
        .unwrap();

        let first = call_tool(
            &ctx2,
            "pathfinder_check_start",
            json!({
                "part_id": "p1",
                "subagent": true,
                "candidate": "First cand.",
                "flawed": true,
                "key_reason": "First reason."
            }),
        )
        .await
        .unwrap();
        let first_sid = first["secret_id"].as_str().unwrap().to_string();
        let second = call_tool(
            &ctx2,
            "pathfinder_check_start",
            json!({
                "part_id": "p1",
                "subagent": true,
                "candidate": "Second cand.",
                "flawed": false,
                "key_reason": "Second reason."
            }),
        )
        .await
        .unwrap();
        let second_sid = second["secret_id"].as_str().unwrap().to_string();
        assert_ne!(first_sid, second_sid);
        let active_ids = plugin_state::active_secret_ids(&store2, &sess2).unwrap();
        assert_eq!(active_ids, vec![second_sid]);

        std::fs::remove_dir_all(&dir).ok();
    }

    /// While a check waits, nothing in the view says what it's about: the
    /// concepts it checks look like the others, and the misconception it
    /// was built on is gone along with every other one, wherever it sits.
    /// One found in your log never shows; one a verdict told you does.
    #[tokio::test]
    async fn the_session_view_gives_nothing_away_while_a_check_waits() {
        let dir = std::env::temp_dir().join(format!("pf-held-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = test_ctx(&dir);
        call_tool(
            &ctx,
            "pathfinder_session",
            json!({
                "action": "start",
                "goal": "Learn optics",
                "map": {
                    "brief": "Two parts.",
                    "concepts": [
                        {"id": "snell", "label": "Snell's law", "domain": "optics"},
                        {"id": "speed", "label": "Speed of light", "domain": "optics"},
                        {"id": "focus", "label": "Focal length", "domain": "optics"}
                    ],
                    "parts": [
                        {"id": "refr", "title": "Refraction", "concepts": ["snell", "speed"]},
                        {"id": "lens", "title": "Lenses", "concepts": ["focus"]}
                    ]
                }
            }),
        )
        .await
        .unwrap();
        call_tool(
            &ctx,
            "pathfinder_record_event",
            json!({"kind": "log_entry", "part_id": "lens", "text": "NOTE-ON-LENS"}),
        )
        .await
        .unwrap();
        let session = ctx.load_session_optional(&dir, &json!({})).unwrap();
        let ws = crate::project::key_for(&session.cwd);
        for (id, concept, source) in [("m-judge", "speed", "judge"), ("m-log", "focus", "log")] {
            ctx.store
                .add_misconception(
                    &ws,
                    &understanding::Misconception {
                        id: id.into(),
                        concept: concept.into(),
                        statement: format!("STATEMENT-{source}"),
                        source: source.into(),
                    },
                )
                .unwrap();
            ctx.store
                .append_events(
                    &ws,
                    &session.id,
                    &[NewEvent::new(concept, EventKind::MisconceptionShown).reference(id)],
                    1,
                )
                .unwrap();
        }
        let concept = |view: &Value, id: &str| -> Value {
            view["concepts"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["id"] == id)
                .unwrap()
                .clone()
        };

        let view = session_view(&ctx, &json!({}));
        assert_eq!(
            concept(&view, "speed")["open_misconceptions"],
            json!(["STATEMENT-judge"])
        );
        assert_eq!(concept(&view, "focus")["open_misconceptions"], json!([]));
        assert!(!view.to_string().contains("STATEMENT-log"));
        assert_eq!(view["parts"][1]["log"], json!(["NOTE-ON-LENS"]));

        // A check on Snell's law alone, built on the misconception on
        // another part's concept.
        call_tool(
            &ctx,
            "pathfinder_check_start",
            json!({
                "part_id": "refr",
                "subagent": true,
                "candidate": "CANDIDATE",
                "flawed": true,
                "key_reason": "KEY",
                "targets": ["snell"],
                "misconception_id": "m-log"
            }),
        )
        .await
        .unwrap();
        let view = session_view(&ctx, &json!({}));
        let text = view.to_string();
        for hidden in ["STATEMENT", "NOTE-ON-LENS", "CANDIDATE", "KEY", "withheld"] {
            assert!(!text.contains(hidden), "{hidden} in {text}");
        }
        let shapes: Vec<Value> = ["snell", "speed", "focus"]
            .iter()
            .map(|id| {
                let mut c = concept(&view, id);
                for k in ["id", "label"] {
                    c.as_object_mut().unwrap().remove(k);
                }
                c
            })
            .collect();
        assert_eq!(shapes[0], shapes[1]);
        assert_eq!(shapes[0], shapes[2]);
        for p in view["parts"].as_array().unwrap() {
            assert_eq!(p["log"], json!([]));
            assert_eq!(p["log_count"], 0);
        }
        // Whether a part has notes at all gives nothing away.
        assert_eq!(view["parts"][0]["has_log"], false);
        assert_eq!(view["parts"][1]["has_log"], true);

        call_tool(
            &ctx,
            "pathfinder_check_judge",
            json!({"subagent": true, "user_judgment": "Wrong.", "pass": false, "feedback": "No."}),
        )
        .await
        .unwrap();
        let view = session_view(&ctx, &json!({}));
        assert_eq!(view["check_waiting"], false);
        assert_eq!(view["checks"][0]["part"], "refr");
        assert_eq!(view["checks"][0]["this_session"], true);
        assert_eq!(view["parts"][1]["log"], json!(["NOTE-ON-LENS"]));
        assert!(!view.to_string().contains("STATEMENT-log"));

        std::fs::remove_dir_all(&dir).ok();
    }

    fn verdict(id: i64, concept: &str, kind: EventKind, reference: &str) -> understanding::Event {
        understanding::Event {
            id,
            workspace: "/w".into(),
            concept: concept.into(),
            kind,
            reference: Some(reference.into()),
            detail: json!({"flawed": false}),
            at: 100 + id,
        }
    }

    /// The view marks the passes on a flawed worked answer, since those are
    /// what make a concept solid; fails and reviews carry no such mark.
    #[test]
    fn the_check_history_marks_passes_on_a_flawed_answer() {
        let ev = |id: i64, concept: &str, kind: EventKind, reference: &str, flawed: bool| {
            understanding::Event {
                detail: json!({"flawed": flawed}),
                ..verdict(id, concept, kind, reference)
            }
        };
        let history = check_history(
            &[
                ev(1, "a", EventKind::Pass, "k1", false),
                ev(2, "a", EventKind::Pass, "k2", true),
                ev(3, "b", EventKind::Pass, "k2", true),
                ev(4, "a", EventKind::Fail, "k3", true),
                ev(5, "a", EventKind::ReviewOk, "r1", true),
            ],
            &Default::default(),
            &HashMap::new(),
            &[],
        );
        assert_eq!(history.len(), 4);
        assert!(history[0].get("flawed").is_none());
        assert_eq!(history[1]["flawed"], true);
        assert_eq!(history[1]["concepts"], json!(["a", "b"]));
        assert!(history[2].get("flawed").is_none());
        assert!(history[3].get("flawed").is_none());
    }

    /// Checks saved before they had an id all carry an empty one; each is
    /// still its own check, and only a check's own events are merged.
    #[test]
    fn the_check_history_keeps_checks_without_an_id_apart() {
        let history = check_history(
            &[
                verdict(1, "a", EventKind::Pass, ""),
                verdict(2, "a", EventKind::Fail, ""),
                verdict(3, "a", EventKind::Pass, ""),
                verdict(4, "a", EventKind::Pass, "k1"),
                verdict(5, "b", EventKind::Pass, "k1"),
                verdict(6, "a", EventKind::Fail, "k2"),
                verdict(7, "c", EventKind::Pass, "k1"),
            ],
            &Default::default(),
            &HashMap::new(),
            &[],
        );
        let passed: Vec<bool> = history
            .iter()
            .map(|c| c["passed"].as_bool().unwrap())
            .collect();
        assert_eq!(passed, [true, false, true, true, false, true]);
        assert_eq!(history[3]["concepts"], json!(["a", "b"]));
        assert_eq!(history[5]["concepts"], json!(["c"]));
    }

    /// The history is the folder's: a check from another session isn't
    /// this session's, and a check on a concept two parts share belongs to
    /// the part it was started on, not to both.
    #[test]
    fn the_check_history_says_which_part_each_check_was_about() {
        let mut p1 = Part::new("p1".into(), "One".into(), String::new(), vec![]);
        p1.concepts = vec!["a".into()];
        let mut p2 = Part::new("p2".into(), "Two".into(), String::new(), vec![]);
        p2.concepts = vec!["a".into(), "b".into()];
        let recorded = HashMap::from([("k1".to_string(), "p1".to_string())]);
        let history = check_history(
            &[
                verdict(1, "a", EventKind::Pass, "k0"),
                verdict(2, "a", EventKind::Fail, "k1"),
                verdict(3, "b", EventKind::Pass, "k2"),
                verdict(4, "a", EventKind::Pass, ""),
            ],
            &[2, 3, 4].into(),
            &recorded,
            &[p1, p2],
        );
        assert_eq!(history[0]["this_session"], false);
        assert_eq!(history[0]["part"], Value::Null);
        assert_eq!(history[1]["this_session"], true);
        assert_eq!(history[1]["part"], "p1");
        // Older checks have no part recorded: the one part holding all
        // their concepts, and none when two do.
        assert_eq!(history[2]["part"], "p2");
        assert_eq!(history[3]["part"], Value::Null);
    }

    /// A long session's notes stay within one total, the newest of the
    /// active part's kept first.
    #[test]
    fn the_view_keeps_the_notes_within_one_total() {
        let mut session = Session::new("s".into(), PathBuf::from("/w"));
        let entry = "x".repeat(VIEW_LOG_CHARS);
        for i in 0..40 {
            let mut p = Part::new(format!("p{i}"), format!("Part {i}"), String::new(), vec![]);
            p.log = (0..VIEW_LOG_ENTRIES)
                .map(|n| format!("{n} {entry}"))
                .collect();
            session.map.parts.push(p);
        }
        session.active = Some("p39".into());
        let logs = view_logs(&session);
        let total: usize = logs.iter().flatten().map(|l| l.chars().count()).sum();
        assert!(total <= VIEW_LOG_TOTAL_CHARS, "{total}");
        assert_eq!(logs[39].len(), VIEW_LOG_ENTRIES);
        assert!(logs[39].last().unwrap().starts_with("59 "));
        assert!(logs[0].len() > logs[3].len());
        assert!(logs[38].is_empty());
    }

    // Server checks (S2): a host without subagents, a server with a model.

    enum Reply {
        Text(String),
        Fail(anyhow::Error),
        Hang,
        /// Answers after a while.
        Slow(std::time::Duration, String),
    }

    /// Answers each model call with the next scripted reply and keeps the
    /// requests. A call with nothing scripted fails the test.
    #[derive(Default)]
    struct Scripted {
        replies: std::sync::Mutex<std::collections::VecDeque<Reply>>,
        seen: std::sync::Mutex<Vec<EngineRequest>>,
        /// Runs during each call, before it answers.
        during: std::sync::Mutex<Option<Box<dyn Fn() + Send>>>,
    }

    impl Scripted {
        fn push(&self, reply: Reply) {
            self.replies.lock().unwrap().push_back(reply);
        }
        fn text(&self, v: Value) {
            self.push(Reply::Text(v.to_string()));
        }
        fn calls(&self) -> usize {
            self.seen.lock().unwrap().len()
        }
    }

    impl Engine for Scripted {
        fn run_text<'a>(
            &'a self,
            req: &'a EngineRequest,
            _sink: StreamSink,
        ) -> BoxFuture<'a, Result<String>> {
            self.seen.lock().unwrap().push(req.clone());
            if let Some(during) = self.during.lock().unwrap().as_ref() {
                during();
            }
            let reply = self.replies.lock().unwrap().pop_front();
            Box::pin(async move {
                match reply {
                    Some(Reply::Text(t)) => Ok(t),
                    Some(Reply::Fail(e)) => Err(e),
                    Some(Reply::Hang) => std::future::pending().await,
                    Some(Reply::Slow(wait, t)) => {
                        tokio::time::sleep(wait).await;
                        Ok(t)
                    }
                    None => panic!("unexpected model call: {}", req.system_prompt),
                }
            })
        }
    }

    fn api_config() -> Config {
        Config {
            models: vec![crate::config::ModelEntry {
                id: "anthropic:test".into(),
                label: "test".into(),
                route: crate::config::Route::Anthropic,
                model: "test-model".into(),
                effort: None,
                endpoint: None,
            }],
            discover: false,
            ..Config::default()
        }
    }

    fn cli_config() -> Config {
        let mut cfg = api_config();
        cfg.models[0].id = "claude:test".into();
        cfg.models[0].route = crate::config::Route::Claude;
        cfg
    }

    const KEY_MARK: &str = "KEYMARK";
    const JUDGE_MARK: &str = "JUDGEMARK";

    /// A context whose server checks run through `engine` with `config`.
    fn server_ctx(
        dir: &Path,
        config: fn() -> Config,
        engine: Arc<Scripted>,
        timeout: std::time::Duration,
    ) -> ToolContext {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let runtime = Arc::new(Runtime::new(store.clone(), Arc::new(NoEngine)).with_config(config));
        ToolContext::with_runtime(runtime, store, dir.to_path_buf())
            .unwrap()
            .with_server_checks(engine, timeout)
    }

    /// `server_ctx` whose next candidates are flawed when `flawed`.
    fn server_ctx_flawed(dir: &Path, engine: Arc<Scripted>, flawed: bool) -> ToolContext {
        let coin: fn() -> bool = if flawed { || true } else { || false };
        let ctx = server_ctx(dir, api_config, engine, SERVER_CHECK_TIMEOUT);
        let runtime = Runtime::new(ctx.store.clone(), Arc::new(NoEngine))
            .with_config(api_config)
            .with_flaw_coin(coin);
        ToolContext {
            runtime: Arc::new(runtime),
            ..ctx
        }
    }

    async fn on(ctx: &ToolContext, host: Host, name: &str, args: Value) -> Result<Value> {
        call_tool_on(ctx, host, name, args).await
    }

    /// A session on one part, ready for a check.
    async fn mapped(ctx: &ToolContext) {
        let host = Host::WithoutSubagents;
        on(
            ctx,
            host,
            "pathfinder_session",
            json!({"action": "start", "goal": "Learn tides"}),
        )
        .await
        .unwrap();
        on(
            ctx,
            host,
            "pathfinder_map",
            json!({
                "action": "set",
                "brief": "One part.",
                "concepts": [{"id": "pull", "label": "The Moon's pull", "domain": "tides"}],
                "parts": [{"id": "tides", "title": "Why tides happen", "concepts": ["pull"]}]
            }),
        )
        .await
        .unwrap();
    }

    fn candidate_reply() -> Value {
        json!({
            "candidate": "Tides come from wind pushing the sea.",
            "key_reason": format!("{KEY_MARK}: the Moon's pull, not wind, raises the tides.")
        })
    }

    fn count(ctx: &ToolContext, sql: &str) -> i64 {
        ctx.store
            .with_conn(|c| Ok(c.query_row(sql, [], |r| r.get(0))?))
            .unwrap()
    }

    fn verdicts(ctx: &ToolContext) -> i64 {
        count(
            ctx,
            "SELECT COUNT(*) FROM events WHERE kind IN ('pass', 'fail')",
        )
    }

    fn active_secrets(ctx: &ToolContext) -> i64 {
        count(ctx, "SELECT COUNT(*) FROM secrets WHERE status = 'active'")
    }

    /// Opens a server check; returns its secret id.
    async fn open_server_check(ctx: &ToolContext, engine: &Scripted) -> String {
        engine.text(candidate_reply());
        let started = on(
            ctx,
            Host::WithoutSubagents,
            "pathfinder_check_start",
            json!({"part_id": "tides", "summary": "The Moon pulls the sea."}),
        )
        .await
        .unwrap();
        started["secret_id"].as_str().unwrap().to_string()
    }

    /// Nothing the host's model reads may carry the key or the flaw coin.
    fn assert_keyless(v: &Value) {
        let text = v.to_string();
        for leak in [
            KEY_MARK,
            JUDGE_MARK,
            "should_be_flawed",
            "open_misconception",
            "key_reason",
            "key_correct",
            "\"flawed\"",
            "\"correct\"",
            "FLAWED",
            "CORRECT",
        ] {
            assert!(!text.contains(leak), "{leak} in {text}");
        }
    }

    #[tokio::test]
    async fn server_check_round_trip_keeps_the_key_on_the_server() {
        for flawed in [true, false] {
            server_check_round_trip(flawed).await;
        }
    }

    async fn server_check_round_trip(flawed: bool) {
        let dir = std::env::temp_dir().join(format!("pf-srv-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let engine = Arc::new(Scripted::default());
        let ctx = server_ctx_flawed(&dir, engine.clone(), flawed);
        mapped(&ctx).await;
        let host = Host::WithoutSubagents;
        // A chat app's session results say where its checks are kept apart.
        let status = on(
            &ctx,
            host,
            "pathfinder_session",
            json!({"action": "status"}),
        )
        .await
        .unwrap();
        assert_eq!(status["mode"], "server_model", "{status}");
        assert_eq!(status["capabilities"]["mode"], "server_model", "{status}");

        engine.text(candidate_reply());
        let started = on(
            &ctx,
            host,
            "pathfinder_check_start",
            json!({"part_id": "tides", "summary": "The Moon pulls the sea."}),
        )
        .await
        .unwrap();
        assert_eq!(started["mode"], "server_model");
        assert_eq!(
            started["candidate_text"],
            "Tides come from wind pushing the sea."
        );
        assert_keyless(&started);
        // The Examiner had no tools; its brief and the stored key agree.
        let examiner = engine.seen.lock().unwrap()[0].clone();
        assert_eq!(examiner.tools, crate::engine::ToolAccess::None);
        let secret_id = started["secret_id"].as_str().unwrap();
        let secret = ctx.store.secret(secret_id).unwrap().unwrap();
        assert!(secret.is_by_server());
        assert!(secret.reason().contains(KEY_MARK));
        let asked_flawed = examiner.prompt.contains("Make this candidate FLAWED");
        assert_eq!(asked_flawed, flawed, "{}", examiner.prompt);
        assert_eq!(secret.correct(), !flawed);
        let status = on(
            &ctx,
            host,
            "pathfinder_session",
            json!({"action": "status"}),
        )
        .await
        .unwrap();
        assert!(!status.to_string().contains(KEY_MARK), "{status}");
        // The session (shared in histories) holds no key either.
        let session = ctx
            .store
            .load_session(&ctx.load_session(&dir, &json!({})).unwrap().id);
        let saved = serde_json::to_string(&session.unwrap().unwrap()).unwrap();
        assert!(!saved.contains(KEY_MARK), "{saved}");

        // Not a verdict: the Judge's words are dropped, the check waits.
        engine.text(json!({"is_judgment": false, "pass": false, "feedback": format!("{JUDGE_MARK} it is flawed")}));
        let asked = on(
            &ctx,
            host,
            "pathfinder_check_judge",
            json!({"user_judgment": "What does the Moon do?"}),
        )
        .await
        .unwrap();
        assert_eq!(asked["is_judgment"], false);
        assert_keyless(&asked);
        assert_eq!(active_secrets(&ctx), 1);
        assert_eq!(verdicts(&ctx), 0);

        engine.text(
            json!({"is_judgment": true, "pass": true, "feedback": "Right: the Moon's pull."}),
        );
        let judged = on(
            &ctx,
            host,
            "pathfinder_check_judge",
            json!({"user_judgment": "Wrong: it's the Moon's pull."}),
        )
        .await
        .unwrap();
        assert_eq!(judged["judged_by"], "server_model", "{judged}");
        assert_eq!(judged["pass"], true);
        assert_eq!(judged["secret_retired"], true);
        let judge = engine.seen.lock().unwrap()[2].clone();
        assert_eq!(judge.tools, crate::engine::ToolAccess::None);
        assert!(judge.prompt.contains(KEY_MARK));
        assert!(judge.prompt.contains("Wrong: it's the Moon's pull."));
        assert_eq!(active_secrets(&ctx), 0);
        // Recorded as evidence the server kept apart.
        let isolation: String = ctx
            .store
            .with_conn(|c| {
                Ok(c.query_row(
                    "SELECT json_extract(detail_json, '$.isolation') FROM events WHERE kind = 'pass'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(isolation, "server_model");
        assert_eq!(engine.calls(), 3);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn server_checks_need_a_route_that_is_not_a_cli() {
        for config in [empty_config as fn() -> Config, cli_config] {
            let dir =
                std::env::temp_dir().join(format!("pf-srvnone-{}", uuid::Uuid::new_v4().simple()));
            std::fs::create_dir_all(&dir).unwrap();
            let engine = Arc::new(Scripted::default());
            let ctx = server_ctx(&dir, config, engine.clone(), SERVER_CHECK_TIMEOUT);
            mapped(&ctx).await;
            assert!(!ctx.server_checks_ready());
            for (name, args) in [
                ("pathfinder_check_start", json!({"part_id": "tides"})),
                (
                    "pathfinder_check_secret_for_judge",
                    json!({"secret_id": "sec-1"}),
                ),
                ("pathfinder_check_judge", json!({"user_judgment": "Wrong."})),
            ] {
                let err = on(&ctx, Host::WithoutSubagents, name, args)
                    .await
                    .unwrap_err();
                assert_eq!(err.to_string(), NO_CHECKS_HERE, "{name}");
            }
            let view = crate::mcp_view::call(&ctx, Host::WithoutSubagents, &json!({}));
            assert_eq!(view["structuredContent"]["checks_here"], false);
            assert_eq!(engine.calls(), 0);
            assert_eq!(count(&ctx, "SELECT COUNT(*) FROM secrets"), 0);
            std::fs::remove_dir_all(&dir).ok();
        }
    }

    #[tokio::test]
    async fn the_view_offers_checks_where_the_server_writes_them() {
        let dir =
            std::env::temp_dir().join(format!("pf-srvview-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let ctx = server_ctx(
            &dir,
            api_config,
            Arc::new(Scripted::default()),
            SERVER_CHECK_TIMEOUT,
        );
        mapped(&ctx).await;
        let view = crate::mcp_view::call(&ctx, Host::WithoutSubagents, &json!({}));
        assert_eq!(view["structuredContent"]["checks_here"], true);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A shared history carries nothing only a server check says: no call
    /// it refused or failed, and not the note on a reply that wasn't a
    /// verdict. Each call is logged as it is with histories on.
    #[tokio::test(start_paused = true)]
    async fn shared_histories_carry_no_server_check_words() {
        use crate::llm::LlmError;
        let dir =
            std::env::temp_dir().join(format!("pf-srvshare-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let engine = Arc::new(Scripted::default());
        let ctx = server_ctx(&dir, api_config, engine.clone(), SERVER_CHECK_TIMEOUT);
        mapped(&ctx).await;
        let sid = ctx.load_session(&dir, &json!({})).unwrap().id;
        async fn logged_on(
            ctx: &ToolContext,
            sid: &str,
            host: Host,
            name: &str,
            args: Value,
        ) -> Result<Value> {
            let result = on(ctx, host, name, args.clone()).await;
            crate::telemetry::history::log_tool_call(&ctx.store, sid, name, &args, &result)
                .unwrap();
            result
        }
        macro_rules! logged {
            ($host:expr, $name:expr, $args:expr) => {
                logged_on(&ctx, &sid, $host, $name, $args)
            };
        }
        let chat = Host::WithoutSubagents;
        let start = json!({"part_id": "tides"});
        let judge = json!({"user_judgment": "Wrong: the Moon."});

        // The server writes the check, so it takes no candidate.
        let with_candidate = json!({"part_id": "tides", "candidate": "Tides come from wind."});
        logged!(chat, "pathfinder_check_start", with_candidate)
            .await
            .unwrap_err();
        // The Examiner fails each way it can.
        for reply in [
            Reply::Fail(anyhow!(LlmError::Auth("bad key".into()))),
            Reply::Fail(anyhow!(LlmError::Network("connection reset".into()))),
            Reply::Text("not a check".into()),
            Reply::Hang,
        ] {
            engine.push(reply);
            for _ in 0..8 {
                engine.push(Reply::Text("still not a check".into()));
            }
            logged!(chat, "pathfinder_check_start", start.clone())
                .await
                .unwrap_err();
            engine.replies.lock().unwrap().clear();
        }
        // A check opens; the key stays on the server.
        engine.text(candidate_reply());
        let opened = logged!(chat, "pathfinder_check_start", start.clone())
            .await
            .unwrap();
        let secret = json!({"secret_id": opened["secret_id"]});
        logged!(chat, "pathfinder_check_secret_for_judge", secret.clone())
            .await
            .unwrap_err();
        logged!(
            Host::WithSubagents,
            "pathfinder_check_secret_for_judge",
            secret
        )
        .await
        .unwrap_err();
        logged!(Host::WithSubagents, "pathfinder_check_judge", judge.clone())
            .await
            .unwrap_err();
        // The Judge fails, then hears something that isn't a verdict.
        engine.push(Reply::Hang);
        logged!(chat, "pathfinder_check_judge", judge.clone())
            .await
            .unwrap_err();
        engine.text(json!({"is_judgment": false, "pass": false, "feedback": "Not yet."}));
        let waiting = logged!(chat, "pathfinder_check_judge", judge.clone())
            .await
            .unwrap();
        assert_eq!(waiting["note"], SERVER_NOT_A_VERDICT);
        // Another process judges it while this Judge runs.
        let (store, id) = (
            ctx.store.clone(),
            opened["secret_id"].as_str().unwrap().to_string(),
        );
        *engine.during.lock().unwrap() = Some(Box::new(move || {
            assert!(store.claim_secret(&id).unwrap());
        }));
        engine.text(json!({"is_judgment": true, "pass": true, "feedback": "Right."}));
        logged!(chat, "pathfinder_check_judge", judge.clone())
            .await
            .unwrap_err();
        *engine.during.lock().unwrap() = None;
        // A check a host's subagents opened isn't graded here.
        let theirs = json!({
            "part_id": "tides", "subagent": true, "flawed": true,
            "candidate": "Tides come from wind.", "key_reason": "The Moon's pull."
        });
        logged!(Host::WithSubagents, "pathfinder_check_start", theirs)
            .await
            .unwrap();
        logged!(chat, "pathfinder_check_judge", judge)
            .await
            .unwrap_err();
        let failed = count(&ctx, "SELECT COUNT(*) FROM plugin_tool_calls WHERE ok = 0");
        assert_eq!(failed, 11);

        let h = crate::telemetry::history::plugin_session(
            &ctx.store,
            &sid,
            pathfinder_schema::Harness::Other,
        )
        .unwrap()
        .unwrap();
        let calls = h.content["tool_calls"].as_array().unwrap();
        assert!(calls.iter().all(|c| c["ok"] == true), "{calls:?}");
        assert_eq!(calls.len(), 3, "{calls:?}");
        let shared = h.content.to_string();
        let mut words = vec![
            KEY_STAYS_ON_SERVER.to_string(),
            SERVER_WRITES_CHECKS.to_string(),
            CHECK_OPENED_ELSEWHERE.to_string(),
            ALREADY_JUDGED.to_string(),
            SERVER_NOT_A_VERDICT.to_string(),
            "Pathfinder's server".to_string(),
            "server_model".to_string(),
        ];
        for f in ServerFailure::ALL {
            words.push(f.message(ServerRole::Examiner));
            words.push(f.message(ServerRole::Judge));
        }
        for w in &words {
            assert!(!shared.contains(w.as_str()), "{w}: {shared}");
        }
        // Every failure sentence is one a shared history leaves out.
        for f in ServerFailure::ALL {
            for r in [ServerRole::Examiner, ServerRole::Judge] {
                assert!(server_only_error(&format!("{:#}", anyhow!(f.message(r)))));
            }
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test(start_paused = true)]
    async fn server_check_failures_are_plain_and_keep_nothing() {
        use crate::llm::LlmError;
        let short = SERVER_CHECK_TIMEOUT;
        /// What fails, the model's answer, and how the error starts.
        type Case = (&'static str, fn() -> Reply, &'static str);
        let cases: Vec<Case> = vec![
            (
                "auth",
                || Reply::Fail(anyhow!(LlmError::Auth(format!("{KEY_MARK} bad key")))),
                "The model provider refused Pathfinder's server",
            ),
            (
                "signed out",
                || Reply::Fail(crate::auth::chatgpt::ChatGptError::NotSignedIn.into()),
                "The model provider refused Pathfinder's server",
            ),
            (
                "network",
                || Reply::Fail(anyhow!(LlmError::Network("connection reset".into()))),
                "Pathfinder's server couldn't reach its model provider.",
            ),
            (
                "timeout",
                || Reply::Hang,
                "Pathfinder's server model ran out of time before it ",
            ),
        ];
        for (what, reply, says) in cases {
            let dir =
                std::env::temp_dir().join(format!("pf-srvfail-{}", uuid::Uuid::new_v4().simple()));
            std::fs::create_dir_all(&dir).unwrap();
            let engine = Arc::new(Scripted::default());
            let ctx = server_ctx(&dir, api_config, engine.clone(), short);
            mapped(&ctx).await;

            // The Examiner fails: no check is opened.
            engine.push(reply());
            let err = on(
                &ctx,
                Host::WithoutSubagents,
                "pathfinder_check_start",
                json!({"part_id": "tides"}),
            )
            .await
            .unwrap_err();
            let text = format!("{err:#}");
            assert!(text.starts_with(says), "{what}: {text}");
            assert!(text.contains("No check was opened"), "{what}: {text}");
            assert!(!text.contains(KEY_MARK), "{what}: {text}");
            assert_eq!(count(&ctx, "SELECT COUNT(*) FROM secrets"), 0, "{what}");
            let session = ctx.load_session(&dir, &json!({})).unwrap();
            assert!(session.pending_candidate.is_none(), "{what}");

            // The Judge fails: the check keeps waiting, nothing recorded.
            open_server_check(&ctx, &engine).await;
            engine.push(reply());
            let err = on(
                &ctx,
                Host::WithoutSubagents,
                "pathfinder_check_judge",
                json!({"user_judgment": "Wrong: the Moon."}),
            )
            .await
            .unwrap_err();
            let text = format!("{err:#}");
            assert!(text.starts_with(says), "{what}: {text}");
            assert!(
                text.contains("the check is still waiting"),
                "{what}: {text}"
            );
            assert!(!text.contains(KEY_MARK), "{what}: {text}");
            assert_eq!(active_secrets(&ctx), 1, "{what}");
            assert_eq!(verdicts(&ctx), 0, "{what}");
            let session = ctx.load_session(&dir, &json!({})).unwrap();
            assert!(session.pending_candidate.is_some(), "{what}");
            std::fs::remove_dir_all(&dir).ok();
        }
    }

    /// A failed shape check's error quotes the model's output; the host's
    /// model gets a fixed sentence instead.
    #[tokio::test]
    async fn server_check_errors_never_carry_model_output() {
        let dir = std::env::temp_dir().join(format!("pf-srvbad-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let engine = Arc::new(Scripted::default());
        let ctx = server_ctx(&dir, api_config, engine.clone(), SERVER_CHECK_TIMEOUT);
        mapped(&ctx).await;
        let bad = json!({"candidate": "Tides come from wind.", "key_reason": ""});
        // Every attempt and every repair gives the same unusable answer.
        for _ in 0..4 {
            engine.text(bad.clone());
        }
        let err = on(
            &ctx,
            Host::WithoutSubagents,
            "pathfinder_check_start",
            json!({"part_id": "tides"}),
        )
        .await
        .unwrap_err();
        let text = format!("{err:#}");
        assert!(
            text.starts_with("Pathfinder's server model didn't write a usable check."),
            "{text}"
        );
        assert!(!text.contains("key_reason"), "{text}");
        assert_eq!(count(&ctx, "SELECT COUNT(*) FROM secrets"), 0);

        // Output that isn't JSON at all, and holds what looks like a key.
        engine.replies.lock().unwrap().clear();
        for _ in 0..4 {
            engine.push(Reply::Text(format!("The flaw is {KEY_MARK}, no JSON here")));
        }
        let err = on(
            &ctx,
            Host::WithoutSubagents,
            "pathfinder_check_start",
            json!({"part_id": "tides"}),
        )
        .await
        .unwrap_err();
        let text = format!("{err:#}");
        assert!(!text.contains(KEY_MARK), "{text}");
        assert!(text.starts_with("Pathfinder's server model didn't write a usable check."));
        assert_eq!(count(&ctx, "SELECT COUNT(*) FROM secrets"), 0);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_server_check_is_judged_once() {
        let dir =
            std::env::temp_dir().join(format!("pf-srvonce-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let engine = Arc::new(Scripted::default());
        let ctx = server_ctx(&dir, api_config, engine.clone(), SERVER_CHECK_TIMEOUT);
        mapped(&ctx).await;
        let host = Host::WithoutSubagents;
        let judge = json!({"user_judgment": "Wrong: the Moon."});

        open_server_check(&ctx, &engine).await;
        engine.text(json!({"is_judgment": true, "pass": true, "feedback": "Right."}));
        on(&ctx, host, "pathfinder_check_judge", judge.clone())
            .await
            .unwrap();
        // Asking again replays the recorded verdict; nothing new is recorded.
        on(&ctx, host, "pathfinder_check_judge", judge.clone())
            .await
            .unwrap();
        assert_eq!(verdicts(&ctx), 1);

        // Another process judges the same check while this Judge runs.
        let secret_id = open_server_check(&ctx, &engine).await;
        let (store, id) = (ctx.store.clone(), secret_id.clone());
        *engine.during.lock().unwrap() = Some(Box::new(move || {
            assert!(store.claim_secret(&id).unwrap());
        }));
        engine.text(json!({"is_judgment": true, "pass": true, "feedback": "Right."}));
        let raced = on(&ctx, host, "pathfinder_check_judge", judge)
            .await
            .unwrap_err();
        assert!(raced.to_string().contains("already judged"), "{raced}");
        assert_eq!(verdicts(&ctx), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The host gave up waiting while the Judge ran, and asks again: it gets
    /// the verdict that was recorded for that check, whatever its words,
    /// until the session's next check starts or ten minutes pass.
    #[tokio::test]
    async fn a_retried_server_judge_gets_the_recorded_verdict() {
        let dir =
            std::env::temp_dir().join(format!("pf-srvretry-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let engine = Arc::new(Scripted::default());
        let mut ctx = server_ctx(&dir, api_config, engine.clone(), SERVER_CHECK_TIMEOUT);
        mapped(&ctx).await;
        let host = Host::WithoutSubagents;
        let judge = |words: &str| json!({"user_judgment": words});
        let secret_id = open_server_check(&ctx, &engine).await;
        engine.text(json!({"is_judgment": true, "pass": true, "feedback": "Right."}));
        let first = on(
            &ctx,
            host,
            "pathfinder_check_judge",
            judge("Wrong: the Moon."),
        )
        .await
        .unwrap();
        assert!(first.get("note").is_none(), "{first}");
        // Asked again in other words, as chat models do: the same verdict,
        // saying it was already recorded.
        for args in [
            judge("Wrong: the Moon."),
            judge("It's flawed, the Moon pulls the sea."),
            json!({"user_judgment": "Flawed.", "secret_id": secret_id}),
        ] {
            let mut again = on(&ctx, host, "pathfinder_check_judge", args.clone())
                .await
                .unwrap();
            assert_eq!(again["note"], VERDICT_ALREADY_RECORDED, "{args}");
            again.as_object_mut().unwrap().remove("note");
            assert_eq!(again, first, "{args}");
        }
        assert_eq!(engine.calls(), 2, "the Judge ran once");
        assert_eq!(verdicts(&ctx), 1);
        // Naming another check isn't a retry of this one.
        let other = on(
            &ctx,
            host,
            "pathfinder_check_judge",
            json!({"user_judgment": "Flawed.", "secret_id": "sec-other"}),
        )
        .await
        .unwrap_err();
        assert!(
            other.to_string().contains("no pending candidate"),
            "{other}"
        );

        // The next check start drops it, even one that fails.
        engine.push(Reply::Fail(anyhow!(crate::llm::LlmError::Network(
            "reset".into()
        ))));
        on(
            &ctx,
            host,
            "pathfinder_check_start",
            json!({"part_id": "tides"}),
        )
        .await
        .unwrap_err();
        let gone = on(
            &ctx,
            host,
            "pathfinder_check_judge",
            judge("Wrong: the Moon."),
        )
        .await
        .unwrap_err();
        assert!(gone.to_string().contains("no pending candidate"), "{gone}");

        // And it's kept only so long.
        open_server_check(&ctx, &engine).await;
        engine.text(json!({"is_judgment": true, "pass": false, "feedback": "Not quite."}));
        on(&ctx, host, "pathfinder_check_judge", judge("Right."))
            .await
            .unwrap();
        ctx.verdict_kept = std::time::Duration::ZERO;
        let late = on(&ctx, host, "pathfinder_check_judge", judge("Right."))
            .await
            .unwrap_err();
        assert!(late.to_string().contains("no pending candidate"), "{late}");
        assert_eq!(verdicts(&ctx), 2);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A judge that failed after the check was claimed doesn't leave every
    /// later judge failing: the check is cleared and a new one can start.
    #[tokio::test]
    async fn a_check_closed_halfway_is_cleared() {
        let dir =
            std::env::temp_dir().join(format!("pf-srvhalf-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let engine = Arc::new(Scripted::default());
        let ctx = server_ctx(&dir, api_config, engine.clone(), SERVER_CHECK_TIMEOUT);
        mapped(&ctx).await;
        let host = Host::WithoutSubagents;
        let secret_id = open_server_check(&ctx, &engine).await;
        // Claimed, then the process died before the verdict was saved.
        assert!(ctx.store.claim_secret(&secret_id).unwrap());
        let err = on(
            &ctx,
            host,
            "pathfinder_check_judge",
            json!({"user_judgment": "Wrong: the Moon."}),
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("Start a new check"), "{err}");
        let session = ctx.load_session(&dir, &json!({})).unwrap();
        assert!(session.pending_candidate.is_none());
        let status = on(
            &ctx,
            host,
            "pathfinder_session",
            json!({"action": "status"}),
        )
        .await
        .unwrap();
        assert_eq!(status["pending_candidate_id"], Value::Null, "{status}");
        open_server_check(&ctx, &engine).await;
        assert_eq!(active_secrets(&ctx), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// While the server holds a key, the gate can't be used to read it back:
    /// every draft gets the same answer, with no scores, bits or reason.
    #[tokio::test]
    async fn the_gate_tells_a_chat_app_nothing_about_a_server_key() {
        let dir =
            std::env::temp_dir().join(format!("pf-srvgate-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let engine = Arc::new(Scripted::default());
        let ctx = server_ctx(&dir, api_config, engine.clone(), SERVER_CHECK_TIMEOUT);
        mapped(&ctx).await;
        let secret_id = open_server_check(&ctx, &engine).await;
        let key = ctx.store.secret(&secret_id).unwrap().unwrap();
        let mut answers = Vec::new();
        for draft in [
            key.reason().to_string(),
            "The candidate is flawed.".to_string(),
            "The candidate is right.".to_string(),
        ] {
            let mut out = on(
                &ctx,
                Host::WithoutSubagents,
                "pathfinder_gate_check",
                json!({"draft": draft}),
            )
            .await
            .unwrap();
            assert_eq!(out["reply"], json!(draft));
            out.as_object_mut().unwrap().remove("reply");
            for field in ["scores", "bits", "reason"] {
                assert!(out.get(field).is_none(), "{field} in {out}");
            }
            assert_eq!(out["blocked"], false, "{out}");
            answers.push(out);
        }
        assert!(answers.windows(2).all(|w| w[0] == w[1]), "{answers:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Opens a misconception on the map's one concept, as a verdict would.
    fn open_misconception(ctx: &ToolContext, dir: &Path) {
        let session = ctx.load_session(dir, &json!({})).unwrap();
        let ws = crate::project::key_for(&session.cwd);
        ctx.store
            .add_misconception(
                &ws,
                &understanding::Misconception {
                    id: "m-wind".into(),
                    concept: "pull".into(),
                    statement: "MISBELIEF: the wind makes the tides.".into(),
                    source: "judge".into(),
                },
            )
            .unwrap();
        ctx.store
            .append_events(
                &ws,
                &session.id,
                &[NewEvent::new("pull", EventKind::MisconceptionShown).reference("m-wind")],
                1,
            )
            .unwrap();
    }

    /// The chat model has seen the user's misconceptions, so on a server
    /// check one doesn't make the candidate flawed: the coin decides, and
    /// the flaw aims at the misconception only when it says flawed.
    #[tokio::test]
    async fn a_misconception_waits_for_the_coin_on_server_checks() {
        for flawed in [false, true] {
            let dir =
                std::env::temp_dir().join(format!("pf-srvcoin-{}", uuid::Uuid::new_v4().simple()));
            std::fs::create_dir_all(&dir).unwrap();
            let engine = Arc::new(Scripted::default());
            let ctx = server_ctx_flawed(&dir, engine.clone(), flawed);
            mapped(&ctx).await;
            open_misconception(&ctx, &dir);
            let secret_id = open_server_check(&ctx, &engine).await;
            let examiner = engine.seen.lock().unwrap()[0].prompt.clone();
            let secret = ctx.store.secret(&secret_id).unwrap().unwrap();
            let pending = ctx
                .load_session(&dir, &json!({}))
                .unwrap()
                .pending_candidate
                .unwrap();
            // The same concept either way.
            assert_eq!(pending.targets, vec!["pull".to_string()]);
            assert!(examiner.contains("The Moon's pull (`pull`)"), "{examiner}");
            if flawed {
                assert!(!secret.correct());
                assert!(
                    examiner.contains("Make this candidate FLAWED"),
                    "{examiner}"
                );
                assert!(examiner.contains("MISBELIEF"), "{examiner}");
                assert_eq!(pending.misconception.as_deref(), Some("m-wind"));
            } else {
                assert!(secret.correct());
                assert!(!examiner.contains("FLAWED"), "{examiner}");
                assert!(
                    examiner.contains("Make this candidate CORRECT"),
                    "{examiner}"
                );
                assert!(!examiner.contains("MISBELIEF"), "{examiner}");
                assert_eq!(pending.misconception, None);
            }
            std::fs::remove_dir_all(&dir).ok();
        }
    }

    /// What a chat app can read while a server check waits doesn't depend on
    /// whether the candidate is right: with an open misconception on the
    /// target and the coin pinned each way, check start, session status and
    /// end, the reports, the view, the gate, secret_for_judge, a (refused) handoff and
    /// map focus come back the same apart from ids.
    #[tokio::test]
    async fn a_chat_app_reads_the_same_whichever_way_the_coin_falls() {
        let dir =
            std::env::temp_dir().join(format!("pf-srvsame-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let correct = chat_app_reads(&dir, false).await;
        let flawed = chat_app_reads(&dir, true).await;
        assert_eq!(correct.len(), flawed.len());
        for ((what, a), (_, b)) in correct.iter().zip(&flawed) {
            assert_eq!(
                a, b,
                "{what} differs between a correct and a flawed candidate"
            );
        }
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Opens a server check with the coin pinned, then reads everything a
    /// chat app can, with the session's, secret's and candidate's ids
    /// replaced.
    async fn chat_app_reads(dir: &Path, flawed: bool) -> Vec<(String, Value)> {
        let engine = Arc::new(Scripted::default());
        let ctx = server_ctx_flawed(dir, engine.clone(), flawed);
        mapped(&ctx).await;
        open_misconception(&ctx, dir);
        let host = Host::WithoutSubagents;
        engine.text(candidate_reply());
        let started = on(
            &ctx,
            host,
            "pathfinder_check_start",
            json!({"part_id": "tides", "summary": "The Moon pulls the sea."}),
        )
        .await
        .unwrap();
        let secret_id = started["secret_id"].as_str().unwrap().to_string();
        assert_eq!(
            ctx.store.secret(&secret_id).unwrap().unwrap().correct(),
            !flawed
        );
        let ids = [
            (ctx.load_session(dir, &json!({})).unwrap().id, "SESSION"),
            (secret_id, "SECRET"),
            (
                started["candidate_id"].as_str().unwrap().to_string(),
                "CANDIDATE",
            ),
        ];
        let mut reads = vec![("check_start".to_string(), started)];
        for (name, args) in [
            ("pathfinder_session", json!({"action": "status"})),
            ("pathfinder_report", json!({"view": "why"})),
            ("pathfinder_report", json!({"view": "why", "all": true})),
            ("pathfinder_report", json!({"view": "coverage"})),
            (
                "pathfinder_gate_check",
                json!({"draft": "The candidate is flawed."}),
            ),
            (
                "pathfinder_gate_check",
                json!({"draft": "MISBELIEF: the wind makes the tides."}),
            ),
            (
                "pathfinder_check_secret_for_judge",
                json!({"secret_id": ids[1].0}),
            ),
            (
                "pathfinder_work_begin",
                json!({"kind": "handoff", "part_id": "tides"}),
            ),
            ("pathfinder_session", json!({"action": "end"})),
            // Last: focusing a part retires the waiting check.
            (
                "pathfinder_map",
                json!({"action": "focus", "part_id": "tides"}),
            ),
        ] {
            let out = match on(&ctx, host, name, args.clone()).await {
                Ok(v) => v,
                Err(e) => json!({"error": e.to_string()}),
            };
            reads.push((format!("{name} {args}"), out));
            if name == "pathfinder_report" && args["view"] == "coverage" {
                let view = crate::mcp_view::call(&ctx, host, &json!({}));
                reads.push(("view".to_string(), view));
            }
        }
        let mut text = serde_json::to_string(&reads).unwrap();
        for (id, name) in &ids {
            text = text.replace(id.as_str(), name);
        }
        serde_json::from_str(&text).unwrap()
    }

    /// Shape-check retries fit the server's time budget: a retry starts only
    /// if what's left covers the slowest call so far, so the account isn't
    /// charged for a call that would be cut off; the host gets the usual
    /// timed-out sentence at once.
    #[tokio::test(start_paused = true)]
    async fn server_retries_start_only_with_time_left() {
        let dir =
            std::env::temp_dir().join(format!("pf-srvbudget-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let secs = std::time::Duration::from_secs;
        let bad = json!({"candidate": "Tides come from wind.", "key_reason": ""}).to_string();

        // A 30 s answer of the wrong shape with 15 s left: no time for another.
        let engine = Arc::new(Scripted::default());
        let ctx = server_ctx(&dir, api_config, engine.clone(), SERVER_CHECK_TIMEOUT);
        mapped(&ctx).await;
        engine.push(Reply::Slow(secs(30), bad.clone()));
        engine.push(Reply::Slow(secs(30), candidate_reply().to_string()));
        let started = tokio::time::Instant::now();
        let err = on(
            &ctx,
            Host::WithoutSubagents,
            "pathfinder_check_start",
            json!({"part_id": "tides"}),
        )
        .await
        .unwrap_err();
        assert_eq!(started.elapsed(), secs(30));
        assert_eq!(engine.calls(), 1, "no retry started");
        let text = err.to_string();
        assert!(
            text.starts_with(
                "Pathfinder's server model ran out of time before it wrote a usable check."
            ),
            "{text}"
        );
        assert!(text.contains("No check was opened"), "{text}");
        assert_eq!(count(&ctx, "SELECT COUNT(*) FROM secrets"), 0);

        // A 1 s answer of the wrong shape: there's time to try again.
        engine.replies.lock().unwrap().clear();
        engine.push(Reply::Slow(secs(1), bad));
        engine.text(candidate_reply());
        on(
            &ctx,
            Host::WithoutSubagents,
            "pathfinder_check_start",
            json!({"part_id": "tides"}),
        )
        .await
        .unwrap();
        assert_eq!(engine.calls(), 3);
        assert_eq!(active_secrets(&ctx), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A provider that asks Pathfinder to wait, every time.
    struct BusyProvider {
        wait: std::time::Duration,
        calls: std::sync::atomic::AtomicUsize,
    }

    impl crate::llm::Llm for BusyProvider {
        fn complete<'a>(
            &'a self,
            _req: &'a crate::llm::LlmRequest,
            _events: crate::llm::EventSink<'a>,
            _cancel: &'a tokio_util::sync::CancellationToken,
        ) -> BoxFuture<'a, Result<Vec<crate::llm::Part>, crate::llm::LlmError>> {
            self.calls
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let wait = self.wait;
            Box::pin(async move {
                Err(crate::llm::LlmError::RateLimited {
                    retry_after: Some(wait),
                    message: "busy".into(),
                })
            })
        }
    }

    /// The real engine gives up a wait its retry can't finish in, and the
    /// chat app hears it as the timed-out sentence, at once.
    #[tokio::test(start_paused = true)]
    async fn a_wait_past_the_deadline_reaches_the_app_as_out_of_time() {
        let dir =
            std::env::temp_dir().join(format!("pf-srvwait-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let provider = Arc::new(BusyProvider {
            wait: std::time::Duration::from_secs(42),
            calls: Default::default(),
        });
        let llm = provider.clone();
        let engine =
            crate::agent::ApiEngine::new(Arc::new(move |_: &crate::config::ModelEntry| {
                Ok(llm.clone() as Arc<dyn crate::llm::Llm>)
            }));
        let store = Arc::new(Store::open_in_memory().unwrap());
        let runtime =
            Arc::new(Runtime::new(store.clone(), Arc::new(NoEngine)).with_config(api_config));
        let ctx = ToolContext::with_runtime(runtime, store, dir.clone())
            .unwrap()
            .with_server_checks(Arc::new(engine), SERVER_CHECK_TIMEOUT);
        mapped(&ctx).await;
        let started = tokio::time::Instant::now();
        let err = on(
            &ctx,
            Host::WithoutSubagents,
            "pathfinder_check_start",
            json!({"part_id": "tides"}),
        )
        .await
        .unwrap_err();
        assert_eq!(
            err.to_string(),
            ServerFailure::TimedOut.message(ServerRole::Examiner)
        );
        // Not cut off by the time limit: the engine stopped before waiting.
        assert_eq!(started.elapsed(), std::time::Duration::ZERO);
        assert_eq!(provider.calls.load(std::sync::atomic::Ordering::Relaxed), 1);
        assert_eq!(count(&ctx, "SELECT COUNT(*) FROM secrets"), 0);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_check_is_judged_where_it_was_opened() {
        let dir =
            std::env::temp_dir().join(format!("pf-srvwhere-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let engine = Arc::new(Scripted::default());
        let ctx = server_ctx(&dir, api_config, engine.clone(), SERVER_CHECK_TIMEOUT);
        mapped(&ctx).await;

        // A server check: no other host reads its key or grades it.
        let secret_id = open_server_check(&ctx, &engine).await;
        for host in [Host::WithSubagents, Host::CommandLine] {
            let err = on(
                &ctx,
                host,
                "pathfinder_check_secret_for_judge",
                json!({"secret_id": secret_id}),
            )
            .await
            .unwrap_err();
            assert_eq!(err.to_string(), KEY_STAYS_ON_SERVER, "{host:?}");
            for args in [
                json!({"user_judgment": "Wrong."}),
                json!({"subagent": true, "user_judgment": "Wrong.", "pass": true, "feedback": "Right."}),
            ] {
                let err = on(&ctx, host, "pathfinder_check_judge", args)
                    .await
                    .unwrap_err();
                assert_eq!(err.to_string(), KEY_STAYS_ON_SERVER, "{host:?}");
            }
        }
        assert_eq!(verdicts(&ctx), 0);
        assert_eq!(active_secrets(&ctx), 1);

        // A check a host's subagents opened: the server's Judge leaves it.
        on(
            &ctx,
            Host::WithSubagents,
            "pathfinder_check_start",
            json!({
                "part_id": "tides",
                "subagent": true,
                "candidate": "Tides come from wind pushing the sea.",
                "flawed": true,
                "key_reason": "The Moon's pull, not wind."
            }),
        )
        .await
        .unwrap();
        let err = on(
            &ctx,
            Host::WithoutSubagents,
            "pathfinder_check_judge",
            json!({"user_judgment": "Wrong: the Moon."}),
        )
        .await
        .unwrap_err();
        assert_eq!(err.to_string(), CHECK_OPENED_ELSEWHERE);
        assert_eq!(verdicts(&ctx), 0);
        assert_eq!(engine.calls(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn a_chat_app_cannot_write_or_grade_a_server_check() {
        let dir =
            std::env::temp_dir().join(format!("pf-srvself-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let engine = Arc::new(Scripted::default());
        let ctx = server_ctx(&dir, api_config, engine.clone(), SERVER_CHECK_TIMEOUT);
        mapped(&ctx).await;
        let host = Host::WithoutSubagents;
        for args in [
            json!({"part_id": "tides", "subagent": true, "candidate": "Wind.", "flawed": true, "key_reason": "Moon."}),
            json!({"part_id": "tides", "candidate": "Wind.", "key_reason": "Moon."}),
            json!({"part_id": "tides", "flawed": false}),
        ] {
            let err = on(&ctx, host, "pathfinder_check_start", args)
                .await
                .unwrap_err();
            assert_eq!(err.to_string(), SERVER_WRITES_CHECKS);
        }
        assert_eq!(count(&ctx, "SELECT COUNT(*) FROM secrets"), 0);

        let secret_id = open_server_check(&ctx, &engine).await;
        let err = on(
            &ctx,
            host,
            "pathfinder_check_secret_for_judge",
            json!({"secret_id": secret_id}),
        )
        .await
        .unwrap_err();
        assert_eq!(err.to_string(), KEY_STAYS_ON_SERVER);
        for args in [
            json!({"user_judgment": "Wrong.", "pass": true, "feedback": "Right."}),
            json!({"user_judgment": "Wrong.", "subagent": true}),
            json!({"user_judgment": "Wrong.", "is_judgment": false}),
        ] {
            let err = on(&ctx, host, "pathfinder_check_judge", args)
                .await
                .unwrap_err();
            assert_eq!(err.to_string(), SERVER_WRITES_CHECKS);
        }
        assert_eq!(verdicts(&ctx), 0);
        assert_eq!(active_secrets(&ctx), 1);
        assert_eq!(engine.calls(), 1);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A user of a harness with subagents who connected a model account for
    /// the terminal app doesn't start paying for checks the harness runs.
    #[tokio::test]
    async fn subagent_hosts_never_spend_on_server_checks() {
        let dir = std::env::temp_dir().join(format!("pf-srvsub-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&dir).unwrap();
        let engine = Arc::new(Scripted::default());
        let ctx = server_ctx(&dir, api_config, engine.clone(), SERVER_CHECK_TIMEOUT);
        mapped(&ctx).await;
        assert!(ctx.server_checks_ready());
        for host in [Host::WithSubagents, Host::CommandLine] {
            let prep = on(
                &ctx,
                host,
                "pathfinder_check_start",
                json!({"part_id": "tides"}),
            )
            .await
            .unwrap();
            assert_eq!(prep["mode"], "host_subagent_required", "{host:?}");
            on(
                &ctx,
                host,
                "pathfinder_check_start",
                json!({"part_id": "tides", "subagent": true, "candidate": "Wind.", "flawed": true, "key_reason": "Moon."}),
            )
            .await
            .unwrap();
            let judged = on(
                &ctx,
                host,
                "pathfinder_check_judge",
                json!({"subagent": true, "user_judgment": "Wrong.", "pass": true, "feedback": "Right."}),
            )
            .await
            .unwrap();
            assert_eq!(judged["judged_by"], "host_subagent", "{host:?}");
        }
        assert_eq!(engine.calls(), 0);
        std::fs::remove_dir_all(&dir).ok();
    }
}
