//! The usage events Pathfinder may send, shared by the app (which writes
//! them) and the collector (which accepts them). Everything here is a
//! number, a flag or a closed set of names: no field can hold message
//! text, file names or paths. The few strings (app version, model id,
//! locale) are checked by [`Envelope::validate`], and both sides reject
//! fields they don't know.
//!
//! The one exception is [`SharedHistory`], sent only with its own,
//! separate yes: it carries a session's content and is never a usage event.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// The schema version. Bump it when a field changes meaning; the collector
/// keeps accepting older versions it knows.
pub const VERSION: u32 = 1;

/// The privacy notice version the consent was given for. Changing what is
/// collected means a new notice, and asking again.
pub const NOTICE_VERSION: u32 = 4;

/// One event with what every event carries.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub v: u32,
    /// Random per event, so a retried upload isn't counted twice.
    pub id: String,
    /// Random per app run (a TUI run).
    pub session: String,
    /// Unix seconds, rounded down to the minute.
    pub at: i64,
    /// App version, e.g. `0.1.0`.
    pub app: String,
    pub os: Os,
    pub arch: Arch,
    /// Language tag of the conversation, e.g. `de` or `en`. Empty if unknown.
    #[serde(default)]
    pub locale: String,
    pub event: Event,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Os {
    Macos,
    Linux,
    Windows,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Arch {
    Aarch64,
    X86_64,
    Other,
}

impl Os {
    pub fn current() -> Self {
        match std::env::consts::OS {
            "macos" => Self::Macos,
            "linux" => Self::Linux,
            "windows" => Self::Windows,
            _ => Self::Other,
        }
    }
}

impl Arch {
    pub fn current() -> Self {
        match std::env::consts::ARCH {
            "aarch64" => Self::Aarch64,
            "x86_64" => Self::X86_64,
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Event {
    /// A thread opened.
    SessionStart { surface: Surface },
    /// A thread closed (or the app quit).
    SessionEnd { secs: u64, turns: u32 },
    /// One message answered.
    Turn {
        /// The route, e.g. `chatgpt`, `anthropic`, `endpoint`.
        route: String,
        /// The model id, e.g. `gpt-6-luna`.
        model: String,
        ms: u64,
        /// What the turn was (a log entry, a candidate, a verdict, …).
        step: Step,
        /// Agent steps (model calls) in the turn.
        steps: u32,
        /// Tool calls by kind.
        #[serde(default)]
        tools: BTreeMap<Tool, u32>,
        retries: u32,
        failed: bool,
    },
    /// The gate looked at a reply while a candidate was being judged.
    Gate {
        /// The highest leak score of the first draft (none: the pre-check
        /// or no decision service).
        score: Option<f64>,
        outcome: GateOutcome,
        /// Which service checked it (absent from apps before 0.3).
        #[serde(default)]
        via: Option<GateVia>,
        /// How long the check took.
        #[serde(default)]
        ms: Option<u64>,
        /// Why the check failed, when `outcome` is `failed`.
        #[serde(default)]
        cause: Option<ErrorCode>,
    },
    /// A candidate was judged.
    Check {
        outcome: CheckOutcome,
        /// Concepts the candidate checks (a count, never their names).
        concepts: u32,
        /// A quick check or exam question, not a part's own check.
        quick: bool,
    },
    /// A permission prompt was answered.
    Permission {
        scope: PermissionScope,
        answer: PermissionAnswer,
    },
    /// Something failed. Only a code: messages can hold paths.
    Error { code: ErrorCode },
    /// A feature was used.
    Ui { feature: Feature },
    /// The app crashed. No message or backtrace: those can hold paths.
    Crash { surface: Surface },
    /// `pathfinder update` finished (the envelope carries the version it
    /// updated from).
    Update { outcome: UpdateOutcome },
    /// A first time: how far new users get.
    Milestone { step: Milestone },
    /// A harness called one of Pathfinder's tools (notice 4).
    ToolCall {
        harness: Harness,
        via: ToolVia,
        tool: PluginTool,
        action: PluginAction,
        /// None: it worked.
        #[serde(default)]
        error: Option<ToolError>,
        ms: u64,
    },
    /// A hook decided about a harness step while a Pathfinder session was
    /// active (notice 4). Hooks outside a session record nothing.
    Hook {
        harness: Harness,
        event: HookKind,
        decision: HookVerdict,
        /// Why, as a class; none for a plain allow.
        #[serde(default)]
        reason: Option<HookReason>,
        ms: u64,
    },
    /// A harness's connection to `pathfinder mcp` closed (notice 4; it
    /// opened with `SessionStart` and a `plugin` surface).
    PluginSessionEnd {
        harness: Harness,
        secs: u64,
        tool_calls: u32,
    },
    /// `pathfinder setup <harness>` finished (notice 4).
    Setup {
        target: Harness,
        scope: SetupScope,
        outcome: SetupOutcome,
        /// Files written or removed.
        files: u32,
    },
    /// `pathfinder doctor` finished (notice 4): how many of each finding.
    Doctor {
        /// Harnesses set up, user and project scope together.
        set_up: u32,
        /// Harnesses whose files differ from this version.
        stale: u32,
        /// An older `pathfinder` earlier on PATH (0 or 1).
        old_binary: u32,
    },
    /// `pathfinder setup --refresh` finished, by hand or after an update
    /// (notice 4).
    Refresh {
        trigger: RefreshTrigger,
        /// Harnesses set up at user scope.
        set_up: u32,
        /// Of those, how many were brought up to date.
        updated: u32,
        ok: bool,
    },
}

/// The harness a plugin event came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Harness {
    Claude,
    ClaudeDesktop,
    Codex,
    Cursor,
    Gemini,
    Antigravity,
    Opencode,
    Pi,
    Other,
}

/// How a harness reached the tool: the MCP server or `pathfinder tool`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolVia {
    Mcp,
    Cli,
}

/// Pathfinder's own tools (the 11 of 0.6), by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginTool {
    Session,
    Map,
    Source,
    RecordEvent,
    Report,
    CheckStart,
    CheckSecretForJudge,
    CheckJudge,
    GateCheck,
    WorkBegin,
    WorkFinish,
    /// A tool name from 0.5, still accepted.
    Legacy,
    /// A name Pathfinder doesn't have.
    Other,
}

/// The action, view or kind a tool call chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginAction {
    /// The tool has no action.
    None,
    Start,
    Status,
    End,
    Set,
    Change,
    Focus,
    Find,
    Open,
    Verify,
    Web,
    Why,
    Coverage,
    Handoff,
    Delegate,
    Other,
}

/// Why a tool call failed, as a class. Only a code: messages can hold paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolError {
    /// A missing or malformed argument.
    BadInput,
    /// No Pathfinder session for the workspace.
    NoSession,
    /// A part, secret or file that doesn't exist.
    NotFound,
    Network,
    Timeout,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookKind {
    PreTool,
    PostTool,
    Prompt,
    Stop,
    SessionStart,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookVerdict {
    Allow,
    Deny,
    /// Allowed, with a note added for the model.
    Inject,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookReason {
    /// An edit without a handoff or delegate grant.
    NoGrant,
    /// Pathfinder's database, config or private files.
    ProtectedPath,
    /// A candidate is waiting to be judged.
    ActiveSecret,
    /// The reminder after an edit under a grant.
    EditGrant,
    /// A slash command's rule (`/tell`, `/why`, …).
    Command,
    /// The sources-only rule on a plain message.
    SourcesOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupScope {
    User,
    Project,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupOutcome {
    /// Set up where it wasn't before.
    Installed,
    /// Was set up; some files changed.
    Updated,
    /// Was set up and already current.
    Unchanged,
    Uninstalled,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefreshTrigger {
    /// `pathfinder update` ran it with the new binary.
    Update,
    /// `pathfinder setup --refresh` by hand.
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateVia {
    /// The user's own decision key.
    Own,
    /// The shared gate service.
    Shared,
    /// A model on the user's own endpoint.
    Local,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateOutcome {
    Installed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Milestone {
    FirstTurn,
    FirstMap,
    FirstCandidate,
    FirstCheck,
    FirstShare,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Surface {
    Tui,
    /// No longer sent (the Zed server was removed); kept so older clients'
    /// events still parse.
    Zed,
    /// Pathfinder's MCP server, used from another harness (notice 4).
    Plugin(Harness),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Onboarding,
    Map,
    Log,
    Candidate,
    Verdict,
    Summary,
    Chat,
    Delegate,
    Handoff,
    Other,
}

/// What a tool call did, by kind (the same kinds every route reports).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tool {
    Read,
    Edit,
    Search,
    Execute,
    Fetch,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GateOutcome {
    /// The draft went out as written.
    Passed,
    /// The draft was held and a rewrite went out.
    Rewritten,
    /// Neither passed: the fixed reply went out.
    Fixed,
    /// The check failed, so the fixed reply went out.
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckOutcome {
    /// The user's verdict was right.
    Right,
    /// The user's verdict was wrong.
    Wrong,
    /// A quick check left unanswered and dropped.
    Skipped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionScope {
    Sandboxed,
    Network,
    OutsideSandbox,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionAnswer {
    Once,
    Always,
    /// Allowed without asking, from an earlier "always".
    Remembered,
    No,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Auth,
    UsageLimit,
    RateLimited,
    Network,
    Timeout,
    BadOutput,
    Tool,
    /// The gate's decision service failed or was capped.
    Gate,
    /// The app couldn't reach Pathfinder's server.
    Collector,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Feature {
    ToolGrouping,
    Navigate,
    Copy,
    Threads,
    Settings,
    Help,
    SidePanel,
    Share,
    Exam,
    QuickCheck,
    Bug,
}

/// A batch as uploaded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Batch {
    pub events: Vec<Envelope>,
}

/// Enrolment: an invite code for an install token.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Enroll {
    pub invite: String,
    /// Random, made on the device; the collector never learns more.
    pub install: String,
    pub notice: u32,
    /// Which data the user agreed to.
    pub events: bool,
    pub threads: bool,
    /// Session histories, with their content (notice 4). Left out when
    /// no, so a collector from before notice 4 still reads the rest.
    #[serde(default, skip_serializing_if = "is_false")]
    pub histories: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Enrolled {
    pub token: String,
}

/// Signing in with the browser: the app asks for a link code, the person
/// opens `/join?code=…`, signs in with their email and approves it, and
/// the app collects its token with the secret.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkStart {
    pub install: String,
    pub notice: u32,
    pub events: bool,
    pub threads: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub histories: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LinkStarted {
    /// Shown in the terminal and on the web page, to match them up.
    pub code: String,
    /// Only the app knows it; it collects the token with it.
    pub secret: String,
    pub expires_in: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkPoll {
    pub secret: String,
}

/// A consent change after enrolment.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Consent {
    pub notice: u32,
    pub events: bool,
    pub threads: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub histories: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// A bug report the user chose to send, after seeing exactly this.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BugReport {
    /// Random per report.
    pub id: String,
    pub app: String,
    pub os: Os,
    pub arch: Arch,
    /// What happened, in their words.
    pub note: String,
    /// Settings, recent log lines and the last crash, paths shortened.
    pub details: String,
}

impl BugReport {
    pub const MAX_NOTE: usize = 4_000;
    pub const MAX_DETAILS: usize = 128 << 10;
}

/// A thread the user chose to share, after seeing exactly this.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedThread {
    pub id: String,
    pub app: String,
    /// Why they shared it, in their words (optional).
    #[serde(default)]
    pub note: String,
    /// The thread as the user saw it, paths made relative.
    pub transcript: serde_json::Value,
}

/// A session's history, sent automatically only when the user chose
/// "share my session histories" (its own yes, off unless chosen). Unlike
/// usage events it holds content: messages, the map, the understanding
/// record, ledger entries and Pathfinder tool calls with their arguments
/// and results, with paths shortened and secret-looking strings redacted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedHistory {
    /// The session's id; a newer copy of the same session replaces the older.
    pub id: String,
    pub app: String,
    pub kind: HistoryKind,
    /// The harness, for a plugin session.
    #[serde(default)]
    pub harness: Option<Harness>,
    pub content: serde_json::Value,
}

impl SharedHistory {
    /// The most one history may hold, as JSON.
    pub const MAX_BYTES: usize = 1 << 20;

    pub fn validate(&self) -> Result<(), Invalid> {
        let id_ok = (1..=64).contains(&self.id.len())
            && self
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        if !id_ok {
            return Err(Invalid("bad id".into()));
        }
        if self.app.is_empty() || !is_token(&self.app, 32) {
            return Err(Invalid("bad app version".into()));
        }
        if serde_json::to_string(&self.content).map_or(usize::MAX, |s| s.len()) > Self::MAX_BYTES {
            return Err(Invalid("too large".into()));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryKind {
    /// A thread in the terminal app.
    TuiThread,
    /// A Pathfinder session run from another harness.
    PluginSession,
}

/// The newest release, signed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Release {
    pub version: String,
    /// Per target (`aarch64-apple-darwin`, `universal-apple-darwin`, …).
    pub files: BTreeMap<String, ReleaseFile>,
    #[serde(default)]
    pub notes: String,
    /// The notes of the releases before this one, newest first, so an update
    /// that skips some can show them. Older manifests have none.
    #[serde(default)]
    pub earlier: Vec<ReleaseNotes>,
    /// The source commit this release was built from.
    #[serde(default)]
    pub commit: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReleaseNotes {
    pub version: String,
    pub notes: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReleaseFile {
    /// Relative to the manifest, e.g. `0.3.0/pathfinder-0.3.0-universal-apple-darwin.tar.gz`.
    pub path: String,
    pub sha256: String,
    pub size: u64,
}

/// Why an event is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invalid(pub String);

impl std::fmt::Display for Invalid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Invalid {}

/// A short token of letters, digits and `.:_-/+`: a version, a model id,
/// a route or a language tag. Never free text.
pub fn is_token(s: &str, max: usize) -> bool {
    s.len() <= max
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | ':' | '_' | '-' | '/' | '+'))
}

fn is_id(s: &str) -> bool {
    (8..=64).contains(&s.len()) && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

impl Envelope {
    pub fn validate(&self) -> Result<(), Invalid> {
        let bad = |what: &str| Err(Invalid(format!("bad {what}")));
        if self.v == 0 || self.v > VERSION {
            return bad("version");
        }
        if !is_id(&self.id) {
            return bad("id");
        }
        if !is_id(&self.session) {
            return bad("session");
        }
        if self.at % 60 != 0 || self.at < 1_700_000_000 {
            return bad("time");
        }
        if self.app.is_empty() || !is_token(&self.app, 32) {
            return bad("app version");
        }
        if !is_token(&self.locale, 16) {
            return bad("locale");
        }
        match &self.event {
            Event::Turn { route, model, .. } => {
                if !is_token(route, 32) {
                    return bad("route");
                }
                if !is_token(model, 96) {
                    return bad("model");
                }
            }
            Event::Gate { score: Some(s), .. } if !(0.0..=1.0).contains(s) => {
                return bad("score");
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn() -> Envelope {
        Envelope {
            v: VERSION,
            id: "0b5d0f7e-6c2a-4b8e-9f00-1a2b3c4d5e6f".into(),
            session: "7c1e2d3f-0000-4000-8000-123456789abc".into(),
            at: 1_790_000_040,
            app: "0.1.0".into(),
            os: Os::Macos,
            arch: Arch::Aarch64,
            locale: "de".into(),
            event: Event::Turn {
                route: "chatgpt".into(),
                model: "gpt-6-luna".into(),
                ms: 1200,
                step: Step::Log,
                steps: 2,
                tools: [(Tool::Read, 3)].into(),
                retries: 0,
                failed: false,
            },
        }
    }

    #[test]
    fn round_trips_and_validates() {
        let e = turn();
        let json = serde_json::to_string(&e).unwrap();
        let back: Envelope = serde_json::from_str(&json).unwrap();
        assert_eq!(back, e);
        back.validate().unwrap();
    }

    #[test]
    fn unknown_fields_are_refused() {
        let mut v = serde_json::to_value(turn()).unwrap();
        v["event"]["message"] = "what I typed".into();
        assert!(serde_json::from_value::<Envelope>(v).is_err());
        let mut v = serde_json::to_value(turn()).unwrap();
        v["path"] = "/Users/me".into();
        assert!(serde_json::from_value::<Envelope>(v).is_err());
    }

    #[test]
    fn free_text_in_strings_is_refused() {
        let mut e = turn();
        e.app = "0.1.0 my notes about entropy".into();
        assert!(e.validate().is_err());
        let mut e = turn();
        if let Event::Turn { model, .. } = &mut e.event {
            *model = "a model, with commas".into();
        }
        assert!(e.validate().is_err());
        let mut e = turn();
        e.at += 7;
        assert!(e.validate().is_err(), "time is to the minute");
    }

    #[test]
    fn unknown_tools_and_kinds_are_refused() {
        let mut v = serde_json::to_value(turn()).unwrap();
        v["event"]["tools"]["secret_tool"] = 1.into();
        assert!(serde_json::from_value::<Envelope>(v).is_err());
        let mut v = serde_json::to_value(turn()).unwrap();
        v["event"]["kind"] = "keystrokes".into();
        assert!(serde_json::from_value::<Envelope>(v).is_err());
    }

    fn with(event: Event) -> Envelope {
        Envelope { event, ..turn() }
    }

    #[test]
    fn plugin_events_round_trip() {
        let events = [
            Event::SessionStart {
                surface: Surface::Plugin(Harness::ClaudeDesktop),
            },
            Event::ToolCall {
                harness: Harness::Codex,
                via: ToolVia::Mcp,
                tool: PluginTool::Session,
                action: PluginAction::Start,
                error: None,
                ms: 12,
            },
            Event::ToolCall {
                harness: Harness::Pi,
                via: ToolVia::Cli,
                tool: PluginTool::Legacy,
                action: PluginAction::Open,
                error: Some(ToolError::NoSession),
                ms: 3,
            },
            Event::Hook {
                harness: Harness::Gemini,
                event: HookKind::PreTool,
                decision: HookVerdict::Deny,
                reason: Some(HookReason::ProtectedPath),
                ms: 2,
            },
            Event::PluginSessionEnd {
                harness: Harness::Opencode,
                secs: 600,
                tool_calls: 14,
            },
            Event::Setup {
                target: Harness::Antigravity,
                scope: SetupScope::Project,
                outcome: SetupOutcome::Updated,
                files: 3,
            },
            Event::Doctor {
                set_up: 2,
                stale: 1,
                old_binary: 0,
            },
            Event::Refresh {
                trigger: RefreshTrigger::Update,
                set_up: 3,
                updated: 1,
                ok: true,
            },
        ];
        for event in events {
            let e = with(event);
            let json = serde_json::to_string(&e).unwrap();
            let back: Envelope = serde_json::from_str(&json).unwrap();
            assert_eq!(back, e, "{json}");
            back.validate().unwrap();
        }
    }

    #[test]
    fn old_events_still_parse() {
        // As an app before notice 4 sent them.
        let raw = r#"{"v":1,"id":"0b5d0f7e-6c2a-4b8e-9f00-1a2b3c4d5e6f","session":"7c1e2d3f-0000-4000-8000-123456789abc","at":1790000040,"app":"0.6.3","os":"macos","arch":"aarch64","locale":"","event":{"kind":"session_start","surface":"tui"}}"#;
        let e: Envelope = serde_json::from_str(raw).unwrap();
        assert_eq!(
            e.event,
            Event::SessionStart {
                surface: Surface::Tui
            }
        );
        let zed = raw.replace("\"tui\"", "\"zed\"");
        assert!(serde_json::from_str::<Envelope>(&zed).is_ok());
        let plugin = serde_json::to_value(Surface::Plugin(Harness::Cursor)).unwrap();
        assert_eq!(plugin, serde_json::json!({"plugin": "cursor"}));
    }

    #[test]
    fn plugin_events_refuse_content() {
        let mut v = serde_json::to_value(with(Event::ToolCall {
            harness: Harness::Claude,
            via: ToolVia::Mcp,
            tool: PluginTool::Source,
            action: PluginAction::Find,
            error: None,
            ms: 1,
        }))
        .unwrap();
        v["event"]["query"] = "entropy".into();
        assert!(serde_json::from_value::<Envelope>(v).is_err());
        let mut v = serde_json::to_value(with(Event::Hook {
            harness: Harness::Claude,
            event: HookKind::Prompt,
            decision: HookVerdict::Inject,
            reason: None,
            ms: 1,
        }))
        .unwrap();
        v["event"]["harness"] = "my-own-harness".into();
        assert!(serde_json::from_value::<Envelope>(v).is_err());
    }

    #[test]
    fn consent_without_histories_reads_as_no_and_is_left_out() {
        let c: Consent =
            serde_json::from_str(r#"{"notice":3,"events":true,"threads":false}"#).unwrap();
        assert!(!c.histories);
        assert!(!serde_json::to_string(&c).unwrap().contains("histories"));
        let on = Consent {
            histories: true,
            ..c
        };
        assert!(
            serde_json::to_string(&on)
                .unwrap()
                .contains("\"histories\":true")
        );
    }

    #[test]
    fn histories_round_trip_and_are_capped() {
        let h = SharedHistory {
            id: "7c1e2d3f-0000-4000-8000-123456789abc".into(),
            app: "0.7.0".into(),
            kind: HistoryKind::PluginSession,
            harness: Some(Harness::Codex),
            content: serde_json::json!({"tool_calls": []}),
        };
        let back: SharedHistory =
            serde_json::from_str(&serde_json::to_string(&h).unwrap()).unwrap();
        assert_eq!(back, h);
        h.validate().unwrap();
        let big = SharedHistory {
            content: serde_json::json!("x".repeat(SharedHistory::MAX_BYTES)),
            ..h.clone()
        };
        assert!(big.validate().is_err());
        let bad = SharedHistory {
            id: "../../etc".into(),
            ..h
        };
        assert!(bad.validate().is_err());
    }
}
