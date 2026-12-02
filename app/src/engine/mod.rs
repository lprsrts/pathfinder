//! Engines run one model request; `run_gated*` adds shape checks, repair,
//! escalation and field streaming on top.

pub mod cli;
pub mod router;

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use anyhow::{Result, bail};
use serde::de::DeserializeOwned;
use tokio_util::sync::CancellationToken;

use crate::config::ModelEntry;
use crate::store::Store;
use crate::stream::{FieldStreamer, ToolContent, ToolStart};
use crate::validate::{Violation, format_violations};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EngineTier {
    System1,
    System2,
}

impl EngineTier {
    pub fn label(self) -> &'static str {
        match self {
            Self::System1 => "system1",
            Self::System2 => "system2",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolAccess {
    /// No tools: used to reformat an answer without re-doing the work.
    None,
    ReadOnly,
    Full,
}

#[derive(Debug, Clone)]
pub enum StreamEvent {
    Thought(String),
    TextDelta(String),
    ToolStart(ToolStart),
    /// Content for a running tool call: a file diff or text output.
    ToolUpdate {
        id: String,
        content: ToolContent,
    },
    ToolEnd {
        id: String,
        ok: bool,
    },
}

/// Per-request context the runtime passes to engines.
#[derive(Clone, Default)]
pub struct RunContext {
    /// Cancelled when the user stops the turn.
    pub cancel: CancellationToken,
    /// The client, for permission prompts and terminals. None in tests and
    /// where no client is attached.
    pub host: Option<Arc<dyn Host>>,
    /// When the caller stops waiting (server checks only). The engine
    /// starts no fix round or backoff wait that can't finish before it and
    /// fails with [`OutOfTime`] instead. None: no limit, as everywhere else.
    pub deadline: Option<std::time::Instant>,
}

impl RunContext {
    /// Fails with [`OutOfTime`] if `needed` doesn't fit before the deadline.
    pub fn fits(&self, needed: std::time::Duration) -> Result<()> {
        match self.deadline {
            Some(d) if needed >= d.saturating_duration_since(std::time::Instant::now()) => {
                Err(anyhow::Error::new(OutOfTime))
            }
            _ => Ok(()),
        }
    }
}

impl std::fmt::Debug for RunContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunContext")
            .field("cancelled", &self.cancel.is_cancelled())
            .field("host", &self.host.is_some())
            .field("deadline", &self.deadline)
            .finish()
    }
}

tokio::task_local! {
    /// The context of the prompt turn being handled; set by the front end (the TUI).
    static TURN: RunContext;
}

/// Runs `fut` as one prompt turn with `ctx`.
pub async fn with_turn<F: Future>(ctx: RunContext, fut: F) -> F::Output {
    TURN.scope(ctx, fut).await
}

/// The current turn's context, or an empty one outside a turn.
pub fn turn_ctx() -> RunContext {
    TURN.try_with(Clone::clone).unwrap_or_default()
}

/// What the user chose when asked before a tool runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    Once,
    /// Allowed now and for the rest of the thread (same `always_key`).
    Always,
    Denied,
}

#[derive(Debug, Clone)]
pub struct CommandOutput {
    pub output: String,
    pub exit_code: Option<i32>,
    pub truncated: bool,
}

/// The front end's side of agent work: asking the user before a tool call
/// runs.
pub trait Host: Send + Sync {
    /// Asks before the tool call `call_id` (already shown) runs.
    /// `always_key` groups calls an "Always allow" answer covers.
    fn ask<'a>(&'a self, call_id: &'a str, always_key: &'a str) -> BoxFuture<'a, Permission>;
}

pub type StreamSink = Arc<dyn Fn(StreamEvent) + Send + Sync>;

#[cfg(test)]
pub fn noop_sink() -> StreamSink {
    Arc::new(|_| {})
}

/// The models a request may use. Escalation moves from System 1 to System 2.
#[derive(Debug, Clone)]
pub struct TierModels {
    pub system1: ModelEntry,
    pub system2: ModelEntry,
}

#[derive(Debug, Clone)]
pub struct EngineRequest {
    pub tier: EngineTier,
    pub tools: ToolAccess,
    pub cwd: PathBuf,
    pub system_prompt: String,
    pub prompt: String,
    pub files: Vec<PathBuf>,
    pub stream_text: bool,
    pub models: TierModels,
    pub ctx: RunContext,
}

impl EngineRequest {
    pub fn model(&self) -> &ModelEntry {
        match self.tier {
            EngineTier::System1 => &self.models.system1,
            EngineTier::System2 => &self.models.system2,
        }
    }

    /// Prompt plus attached file paths, for CLIs without `@file` arguments.
    fn prompt_with_files(&self) -> String {
        let files: Vec<String> = self
            .files
            .iter()
            .filter(|f| f.exists())
            .map(|f| format!("- {}", f.display()))
            .collect();
        if files.is_empty() {
            self.prompt.clone()
        } else {
            format!(
                "{}\n\nAttached files (read them as needed):\n{}",
                self.prompt,
                files.join("\n")
            )
        }
    }
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Checks a final answer: Ok, or the violations as text for the model.
pub type FinalCheck<'a> = &'a (dyn Fn(&str) -> std::result::Result<(), String> + Sync);

pub trait Engine: Send + Sync {
    fn run_text<'a>(
        &'a self,
        req: &'a EngineRequest,
        sink: StreamSink,
    ) -> BoxFuture<'a, Result<String>>;

    /// Like `run_text`, with the gate's check on the final answer. An engine
    /// that owns its loop asks the model to fix a failing answer in the same
    /// conversation, without redoing its reads; others just run.
    fn run_checked<'a>(
        &'a self,
        req: &'a EngineRequest,
        sink: StreamSink,
        check: FinalCheck<'a>,
    ) -> BoxFuture<'a, Result<String>> {
        let _ = check;
        self.run_text(req, sink)
    }
}

pub fn extract_json_object(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("```json")
        && let Some(inner) = rest.strip_suffix("```")
    {
        return inner.trim();
    }
    if let Some(rest) = trimmed.strip_prefix("```")
        && let Some(inner) = rest.strip_suffix("```")
    {
        return inner.trim();
    }
    if let (Some(start), Some(end)) = (trimmed.find('{'), trimmed.rfind('}'))
        && start <= end
    {
        return &trimmed[start..=end];
    }
    trimmed
}

/// Runs a structured proposal through its shape check (see validate.rs).
/// When starting on System 1, any parse error or failed check automatically
/// escalates to System 2 with exact machine-readable violation feedback.
/// Starts each model call's reasoning as a new paragraph, so the reasoning
/// of several calls in one turn doesn't run together.
fn paragraphs(sink: StreamSink) -> StreamSink {
    let started = std::sync::atomic::AtomicBool::new(false);
    Arc::new(move |ev| match ev {
        StreamEvent::Thought(t) if !started.swap(true, std::sync::atomic::Ordering::Relaxed) => {
            sink(StreamEvent::Thought(format!("\n\n{}", t.trim_start())))
        }
        other => sink(other),
    })
}

pub async fn run_gated<T, C>(
    engine: &dyn Engine,
    store: &Store,
    session_id: &str,
    kind: &str,
    base_req: &EngineRequest,
    sink: StreamSink,
    check: C,
) -> Result<T>
where
    T: DeserializeOwned,
    C: Fn(&T) -> Vec<Violation> + Sync,
{
    run_gated_streamed(engine, store, session_id, kind, base_req, sink, check, None)
        .await
        .map(|(value, _)| value)
}

/// What `run_gated_by` and an engine with a [`RunContext::deadline`] fail
/// with when the time left can't fit another try or wait.
#[derive(Debug)]
pub struct OutOfTime;

impl std::fmt::Display for OutOfTime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no time left for another try")
    }
}

impl std::error::Error for OutOfTime {}

/// Like `run_gated`, but a retry or repair starts only if what's left
/// until `deadline` covers the slowest call so far: one that would be cut
/// off halfway costs the account and can't be used. Fails with
/// [`OutOfTime`] instead.
#[allow(clippy::too_many_arguments)]
pub async fn run_gated_by<T, C>(
    engine: &dyn Engine,
    store: &Store,
    session_id: &str,
    kind: &str,
    base_req: &EngineRequest,
    sink: StreamSink,
    check: C,
    deadline: std::time::Instant,
) -> Result<T>
where
    T: DeserializeOwned,
    C: Fn(&T) -> Vec<Violation> + Sync,
{
    gated(
        engine,
        store,
        session_id,
        kind,
        base_req,
        sink,
        check,
        None,
        Some(deadline),
    )
    .await
    .map(|(value, _)| value)
}

/// Like `run_gated`, but streams the JSON string `field` (e.g. `"reply"`) to
/// the user as it is generated. Returns the value and the text shown for the
/// accepted attempt, so callers don't send it twice.
#[allow(clippy::too_many_arguments)]
pub async fn run_gated_streamed<T, C>(
    engine: &dyn Engine,
    store: &Store,
    session_id: &str,
    kind: &str,
    base_req: &EngineRequest,
    sink: StreamSink,
    check: C,
    field: Option<&str>,
) -> Result<(T, String)>
where
    T: DeserializeOwned,
    C: Fn(&T) -> Vec<Violation> + Sync,
{
    gated(
        engine, store, session_id, kind, base_req, sink, check, field, None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn gated<T, C>(
    engine: &dyn Engine,
    store: &Store,
    session_id: &str,
    kind: &str,
    base_req: &EngineRequest,
    sink: StreamSink,
    check: C,
    field: Option<&str>,
    deadline: Option<std::time::Instant>,
) -> Result<(T, String)>
where
    T: DeserializeOwned,
    C: Fn(&T) -> Vec<Violation> + Sync,
{
    // The slowest call so far, as the guess for how long the next one takes.
    let mut slowest = std::time::Duration::ZERO;
    let fits = |slowest: std::time::Duration| match deadline {
        Some(d) if slowest > d.saturating_duration_since(std::time::Instant::now()) => {
            Err(anyhow::Error::new(OutOfTime))
        }
        _ => Ok(()),
    };
    let mut req = base_req.clone();
    req.stream_text = field.is_some();
    // What the user has seen so far from earlier attempts of this call.
    let mut seen = String::new();
    // Wraps the sink so raw JSON never reaches the user, only the decoded
    // `field`. A retry that repeats `seen` stays hidden; one that differs is
    // shown in full as a new paragraph. Returns the sink and the attempt's text.
    let field_sink = |seen: &str| -> (StreamSink, Arc<Mutex<String>>) {
        let decoded = Arc::new(Mutex::new(String::new()));
        let Some(field) = field else {
            return (sink.clone(), decoded);
        };
        let streamer = Mutex::new(FieldStreamer::new(field));
        let seen = seen.to_string();
        let diverged = Mutex::new(seen.is_empty());
        let inner = sink.clone();
        let record = decoded.clone();
        let wrapped: StreamSink = Arc::new(move |ev| match ev {
            StreamEvent::TextDelta(t) => {
                let out = streamer.lock().unwrap().push(&t);
                if out.is_empty() {
                    return;
                }
                let mut all = record.lock().unwrap();
                all.push_str(&out);
                let mut diverged = diverged.lock().unwrap();
                if *diverged {
                    inner(StreamEvent::TextDelta(out));
                } else if !seen.starts_with(all.as_str()) {
                    *diverged = true;
                    inner(StreamEvent::TextDelta(format!("\n\n{all}")));
                }
            }
            other => inner(other),
        });
        (wrapped, decoded)
    };

    let attempts: Vec<EngineTier> = match base_req.tier {
        EngineTier::System1 => vec![
            EngineTier::System1,
            EngineTier::System2,
            EngineTier::System2,
        ],
        EngineTier::System2 => vec![EngineTier::System2, EngineTier::System2],
    };

    let mut last_violations: Vec<Violation> = Vec::new();

    for (idx, tier) in attempts.iter().copied().enumerate() {
        req.tier = tier;
        let is_escalation =
            idx > 0 && base_req.tier == EngineTier::System1 && tier == EngineTier::System2;

        // The thinking block holds the models' own reasoning; Pathfinder adds
        // only a short note when it has to retry.
        if idx > 0 {
            tracing::info!(
                kind,
                violations = ?last_violations.iter().map(|v| v.code).collect::<Vec<_>>(),
                "retrying"
            );
            sink(StreamEvent::Thought(if is_escalation && idx == 1 {
                "\n\nThe fast model's answer didn't fit; asking the main model.\n".to_string()
            } else {
                "\n\nThe answer didn't fit; trying again.\n".to_string()
            }));
        }

        let (attempt_sink, mut shown) = field_sink(&seen);
        let attempt_sink = paragraphs(attempt_sink);
        let final_check = |raw: &str| {
            evaluate_proposal::<T, _>(raw, &check)
                .map(|_| ())
                .map_err(|v| format_violations(&v))
        };
        fits(slowest)?;
        let started = std::time::Instant::now();
        let raw = engine.run_checked(&req, attempt_sink, &final_check).await;
        slowest = slowest.max(started.elapsed());
        let raw = raw?;
        remember(&mut seen, &shown);
        let mut outcome = evaluate_proposal::<T, _>(&raw, &check);

        // Weak models often answer well but drop the JSON envelope after a
        // tool call. Ask the same tier to re-wrap its own answer (no tools)
        // before treating it as a quality failure and escalating.
        if is_only_invalid_json(&outcome) && !raw.trim().is_empty() {
            let _ = store.record_critic_event(
                session_id,
                kind,
                tier.label(),
                false,
                false,
                outcome.as_ref().err().map(Vec::as_slice).unwrap_or(&[]),
            );
            sink(StreamEvent::Thought(
                "\n\nReformatting the answer.\n".to_string(),
            ));
            let mut repair = req.clone();
            repair.tools = ToolAccess::None;
            repair.files.clear();
            repair.prompt = format!(
                "{}\n\nYour previous answer was not valid JSON:\n<<<\n{}\n>>>\n\nKeep its content (do not redo the work and do not call tools) and return it as ONLY one valid JSON object matching the schema.",
                base_req.prompt,
                raw.trim()
            );
            let (repair_sink, repair_shown) = field_sink(&seen);
            let repair_sink = paragraphs(repair_sink);
            fits(slowest)?;
            let started = std::time::Instant::now();
            let repaired = engine.run_text(&repair, repair_sink).await;
            slowest = slowest.max(started.elapsed());
            let repaired = repaired?;
            remember(&mut seen, &repair_shown);
            shown = repair_shown;
            outcome = evaluate_proposal::<T, _>(&repaired, &check);
        }

        match outcome {
            Ok(val) => {
                let _ = store.record_critic_event(
                    session_id,
                    kind,
                    tier.label(),
                    true,
                    is_escalation,
                    &[],
                );
                let shown = shown.lock().unwrap().clone();
                return Ok((val, shown));
            }
            Err(violations) => {
                let will_escalate = tier == EngineTier::System1
                    && attempts.get(idx + 1) == Some(&EngineTier::System2);
                let _ = store.record_critic_event(
                    session_id,
                    kind,
                    tier.label(),
                    false,
                    will_escalate,
                    &violations,
                );
                last_violations = violations;
                let report = format_violations(&last_violations);
                req.prompt = format!(
                    "{}\n\nYour previous output failed the shape check:\n{report}\n\nFix every violation above and return ONLY one valid JSON object matching the schema.",
                    base_req.prompt
                );
            }
        }
    }

    bail!(
        "{kind} output failed the shape check after retries:\n{}",
        format_violations(&last_violations)
    )
}

/// Keeps the longest text the user has seen, so a repeat stays hidden.
fn remember(seen: &mut String, attempt: &Mutex<String>) {
    let attempt = attempt.lock().unwrap();
    if !attempt.is_empty() && !seen.starts_with(attempt.as_str()) {
        *seen = attempt.clone();
    }
}

/// Doubles backslashes that don't start a JSON escape, such as LaTeX `\(`
/// that models write inside strings.
fn fix_escapes(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 8);
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        let rest: String = chars.clone().collect();
        let keep = match chars.peek() {
            Some('"' | '\\' | '/') => true,
            Some('b' | 'f' | 'n' | 'r' | 't') => !crate::stream::latex_command(&rest),
            Some('u') => crate::stream::unicode_escape(&rest),
            _ => false,
        };
        if keep {
            out.push(c);
            out.push(chars.next().unwrap());
        } else {
            out.push_str("\\\\");
        }
    }
    out
}

fn is_only_invalid_json<T>(outcome: &std::result::Result<T, Vec<Violation>>) -> bool {
    matches!(outcome, Err(v) if v.len() == 1 && v[0].code == "invalid_json")
}

fn evaluate_proposal<T, C>(raw: &str, check: &C) -> std::result::Result<T, Vec<Violation>>
where
    T: DeserializeOwned,
    C: Fn(&T) -> Vec<Violation> + Sync,
{
    let candidate = extract_json_object(raw);
    // Always through `fix_escapes`: LaTeX like `\\frac` is valid JSON (a form
    // feed) but means LaTeX, and the streamed text reads it that way too.
    let parsed: T = serde_json::from_str(&fix_escapes(candidate))
        .or_else(|_| serde_json::from_str(candidate))
        .map_err(|err| {
            vec![Violation::new(
                "invalid_json",
                format!("could not parse JSON: {err}"),
            )]
        })?;
    let violations = check(&parsed);
    if violations.is_empty() {
        Ok(parsed)
    } else {
        Err(violations)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tolerates_latex_backslashes() {
        let raw = r#"{"reply": "sum \( 4(0.5) \) is \"ok\"\n"}"#;
        let v: serde_json::Value = serde_json::from_str(&super::fix_escapes(raw)).unwrap();
        assert_eq!(v["reply"], "sum \\( 4(0.5) \\) is \"ok\"\n");
    }

    use super::*;

    #[test]
    fn fix_escapes_keeps_latex_and_real_escapes() {
        let raw = r#"{"reply": "\frac{a}{b} \cdot \nabla\nZeile \u00e4 \underline{y} \\ok"}"#;
        let v: serde_json::Value = serde_json::from_str(&fix_escapes(raw)).unwrap();
        assert_eq!(
            v["reply"],
            "\\frac{a}{b} \\cdot \\nabla\nZeile ä \\underline{y} \\ok"
        );
    }

    #[test]
    fn extracts_json_from_fenced_block() {
        let raw = "Sure:\n```json\n{\"a\": 1}\n```";
        assert_eq!(extract_json_object(raw), "{\"a\": 1}");
    }
}
