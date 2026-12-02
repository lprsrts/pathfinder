//! Cross-harness installer (`pathfinder setup <target>`).
//!
//! Cleanly and idempotently wires Pathfinder's MCP server (`pathfinder mcp`),
//! session-gated lifecycle hooks (`pathfinder hook <harness>`), and canonical
//! Agent Skill (`skills/pathfinder/SKILL.md`) across:
//! Claude Code, Claude Desktop (Cowork / Code), Antigravity IDE, OpenAI Codex
//! CLI & Desktop app, Cursor, Gemini CLI, OpenCode (CLI & Desktop), and Pi.
//!
//! Existing unrelated keys and formatting in user/project configuration files
//! are preserved; `--dry-run` previews changes without modifying disk, and
//! `--uninstall` removes only Pathfinder's entries.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use pathfinder_schema::{Event, RefreshTrigger, SetupOutcome, SetupScope};
use serde_json::{Map, Value, json};

use crate::paths;

const SETUP_USAGE: &str = "Usage:
  pathfinder setup <claude|claude-desktop|antigravity|codex|gemini|cursor|opencode|pi|all> \\
                   [--scope user|project] [--uninstall] [--dry-run]
  pathfinder setup --refresh [--dry-run]
                   Bring every harness already set up (user scope) up to this version";

/// The canonical skill (`skills/pathfinder/`), built into the binary so a
/// standalone install sets up the same skill as a checkout, at this version.
/// `embedded_skill_lists_every_file` keeps this list in step with the folder.
const EMBEDDED_SKILL: &[(&str, &str)] = &[
    ("SKILL.md", include_str!("../../skills/pathfinder/SKILL.md")),
    (
        "references/protocol.md",
        include_str!("../../skills/pathfinder/references/protocol.md"),
    ),
    (
        "references/honesty-boundaries.md",
        include_str!("../../skills/pathfinder/references/honesty-boundaries.md"),
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Claude,
    ClaudeDesktop,
    Antigravity,
    Codex,
    Gemini,
    Cursor,
    OpenCode,
    Pi,
    All,
}

impl Target {
    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "claude" | "claude-code" => Ok(Self::Claude),
            "claude-desktop" | "claudedesktop" => Ok(Self::ClaudeDesktop),
            "antigravity" | "agy" => Ok(Self::Antigravity),
            "codex" => Ok(Self::Codex),
            "gemini" | "gemini-cli" => Ok(Self::Gemini),
            "cursor" => Ok(Self::Cursor),
            "opencode" => Ok(Self::OpenCode),
            "pi" | "pi-coding-agent" => Ok(Self::Pi),
            "all" => Ok(Self::All),
            other => bail!("unknown setup target `{other}`\n\n{SETUP_USAGE}"),
        }
    }

    pub fn expand(self) -> Vec<Target> {
        match self {
            Self::All => vec![
                Self::Claude,
                Self::ClaudeDesktop,
                Self::Antigravity,
                Self::Codex,
                Self::Gemini,
                Self::Cursor,
                Self::OpenCode,
                Self::Pi,
            ],
            single => vec![single],
        }
    }

    /// The harness in usage events.
    pub fn harness(self) -> pathfinder_schema::Harness {
        use pathfinder_schema::Harness as H;
        match self {
            Self::Claude => H::Claude,
            Self::ClaudeDesktop => H::ClaudeDesktop,
            Self::Antigravity => H::Antigravity,
            Self::Codex => H::Codex,
            Self::Gemini => H::Gemini,
            Self::Cursor => H::Cursor,
            Self::OpenCode => H::Opencode,
            Self::Pi => H::Pi,
            Self::All => H::Other,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::ClaudeDesktop => "Claude Desktop",
            Self::Antigravity => "Antigravity",
            Self::Codex => "OpenAI Codex CLI",
            Self::Gemini => "Gemini CLI",
            Self::Cursor => "Cursor",
            Self::OpenCode => "OpenCode",
            Self::Pi => "Pi",
            Self::All => "All harnesses",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    User,
    Project,
}

impl Scope {
    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "user" | "global" => Ok(Self::User),
            "project" | "workspace" | "local" => Ok(Self::Project),
            other => bail!("unknown scope `{other}` (use `user` or `project`)\n\n{SETUP_USAGE}"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct SetupOptions {
    pub target: Target,
    pub scope: Scope,
    pub uninstall: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone)]
pub struct SetupEnv {
    pub home: PathBuf,
    pub cwd: PathBuf,
    pub binary: String,
    pub gui_binary: String,
    pub skill_source: Option<PathBuf>,
    pub logo_source: Option<PathBuf>,
    pub claude_config_dir: Option<PathBuf>,
    pub codex_home: Option<PathBuf>,
    pub pi_agent_dir: Option<PathBuf>,
    pub xdg_config_home: Option<PathBuf>,
    pub gemini_cli_home: Option<PathBuf>,
    pub appdata: Option<PathBuf>,
}

impl SetupEnv {
    pub fn detect() -> Result<Self> {
        let home = paths::home().context("cannot determine home directory (set HOME)")?;
        let cwd = env::current_dir().context("cannot determine current directory")?;
        let binary = resolve_binary();
        let gui_binary = resolve_gui_binary(&home);
        let skill_source = find_skill_source(&cwd);
        let logo_source = find_logo_source(&cwd);
        Ok(Self {
            home,
            cwd,
            binary,
            gui_binary,
            skill_source,
            logo_source,
            claude_config_dir: non_empty_env_path("CLAUDE_CONFIG_DIR"),
            codex_home: non_empty_env_path("CODEX_HOME"),
            pi_agent_dir: non_empty_env_path("PI_CODING_AGENT_DIR"),
            xdg_config_home: non_empty_env_path("XDG_CONFIG_HOME"),
            gemini_cli_home: non_empty_env_path("GEMINI_CLI_HOME"),
            appdata: non_empty_env_path("APPDATA"),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionKind {
    Write,
    Remove,
    Unchanged,
}

#[derive(Debug, Clone)]
pub struct FileAction {
    pub kind: ActionKind,
    pub path: PathBuf,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct TargetReport {
    pub target: Target,
    pub actions: Vec<FileAction>,
    pub next_steps: Vec<String>,
}

/// CLI entrypoint for `pathfinder setup <target> [--scope user|project] [--uninstall] [--dry-run]`.
pub fn run(args: &[String]) -> Result<()> {
    if args.is_empty() || matches!(args[0].as_str(), "help" | "--help" | "-h") {
        println!("{SETUP_USAGE}");
        return Ok(());
    }
    let env = SetupEnv::detect()?;
    // Outcomes are counted (queued, never sent from here) if you share
    // usage events; a dry run changes nothing and counts nothing.
    let dry_run = args.iter().any(|a| a == "--dry-run");
    let counting = !dry_run
        && crate::telemetry::init_quick(&crate::config::Config::load().db_path, OUTBOX_WAIT);
    if args.iter().any(|a| a == "--refresh") {
        let result = refresh_counted(&env, dry_run);
        if counting {
            // `pathfinder update` passes `--after-update` to the new binary.
            let trigger = if args.iter().any(|a| a == "--after-update") {
                RefreshTrigger::Update
            } else {
                RefreshTrigger::Manual
            };
            let (set_up, updated) = result.as_ref().map_or((0, 0), |r| (r.1, r.2));
            crate::telemetry::emit(Event::Refresh {
                trigger,
                set_up,
                updated,
                ok: result.is_ok(),
            });
        }
        print!("{}", result?.0);
        return Ok(());
    }
    let opts = parse_args(args)?;
    let mut reports = Vec::new();
    for target in opts.target.expand() {
        let one = SetupOptions {
            target,
            ..opts.clone()
        };
        let was_set_up = counting && !opts.uninstall && is_set_up(&env, target, opts.scope);
        let result = execute(&env, &one);
        if counting {
            count_setup(&one, was_set_up, result.as_deref().ok());
        }
        reports.extend(result?);
    }
    print!("{}", render_reports(&reports, &opts));
    Ok(())
}

/// How long setup waits for the outbox before it skips counting.
const OUTBOX_WAIT: std::time::Duration = std::time::Duration::from_millis(500);

/// Whether `target` is set up at `scope`: an uninstall would change something.
fn is_set_up(env: &SetupEnv, target: Target, scope: Scope) -> bool {
    let probe = SetupOptions {
        target,
        scope,
        uninstall: true,
        dry_run: true,
    };
    execute(env, &probe).is_ok_and(|reports| {
        reports
            .iter()
            .flat_map(|r| &r.actions)
            .any(|a| a.kind != ActionKind::Unchanged)
    })
}

/// The usage event for one target's setup: the harness, the scope, what
/// happened and how many files changed. No paths.
fn count_setup(opts: &SetupOptions, was_set_up: bool, reports: Option<&[TargetReport]>) {
    let files = reports
        .unwrap_or_default()
        .iter()
        .flat_map(|r| &r.actions)
        .filter(|a| a.kind != ActionKind::Unchanged)
        .count() as u32;
    let outcome = match (reports.is_some(), opts.uninstall, files, was_set_up) {
        (false, ..) => SetupOutcome::Failed,
        (true, true, 0, _) => SetupOutcome::Unchanged,
        (true, true, _, _) => SetupOutcome::Uninstalled,
        (true, false, 0, _) => SetupOutcome::Unchanged,
        (true, false, _, true) => SetupOutcome::Updated,
        (true, false, _, false) => SetupOutcome::Installed,
    };
    crate::telemetry::emit(Event::Setup {
        target: opts.target.harness(),
        scope: match opts.scope {
            Scope::User => SetupScope::User,
            Scope::Project => SetupScope::Project,
        },
        outcome,
        files,
    });
}

/// The harnesses Pathfinder is set up for at `scope`: those an uninstall would change.
pub fn installed_targets(env: &SetupEnv, scope: Scope) -> Result<Vec<Target>> {
    let mut out = Vec::new();
    for target in Target::All.expand() {
        let probe = SetupOptions {
            target,
            scope,
            uninstall: true,
            dry_run: true,
        };
        if execute(env, &probe)?
            .iter()
            .flat_map(|r| &r.actions)
            .any(|a| a.kind != ActionKind::Unchanged)
        {
            out.push(target);
        }
    }
    Ok(out)
}

/// The files a fresh `pathfinder setup <target>` would change: what is out of date.
pub fn stale_files(env: &SetupEnv, target: Target, scope: Scope) -> Result<Vec<FileAction>> {
    let probe = SetupOptions {
        target,
        scope,
        uninstall: false,
        dry_run: true,
    };
    Ok(execute(env, &probe)?
        .into_iter()
        .flat_map(|r| r.actions)
        .filter(|a| a.kind == ActionKind::Write)
        .collect())
}

/// `pathfinder setup --refresh`: re-run setup for every harness already set up
/// at user scope, so its skill, plugin, hooks and MCP entry match this binary.
/// `pathfinder update` runs it with the new binary.
pub fn refresh(env: &SetupEnv, dry_run: bool) -> Result<String> {
    refresh_counted(env, dry_run).map(|(out, _, _)| out)
}

/// [`refresh`], with how many harnesses are set up and how many it updated.
fn refresh_counted(env: &SetupEnv, dry_run: bool) -> Result<(String, u32, u32)> {
    let installed = installed_targets(env, Scope::User)?;
    if installed.is_empty() {
        return Ok((
            "Pathfinder isn't set up for any harness yet (see `pathfinder setup --help`).\n".into(),
            0,
            0,
        ));
    }
    let set_up = installed.len() as u32;
    let mut out = String::new();
    let mut changed = Vec::new();
    for target in installed {
        if stale_files(env, target, Scope::User)?.is_empty() {
            continue;
        }
        let opts = SetupOptions {
            target,
            scope: Scope::User,
            uninstall: false,
            dry_run,
        };
        let reports = execute(env, &opts)?;
        out.push_str(&render_reports(&reports, &opts));
        changed.push(target.label());
    }
    if changed.is_empty() {
        out.push_str("Every harness Pathfinder is set up for is up to date.\n");
    }
    Ok((out, set_up, changed.len() as u32))
}

fn parse_args(args: &[String]) -> Result<SetupOptions> {
    let mut target: Option<Target> = None;
    let mut scope = Scope::User;
    let mut uninstall = false;
    let mut dry_run = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--scope" | "-s" => {
                i += 1;
                let Some(val) = args.get(i) else {
                    bail!("missing value for --scope\n\n{SETUP_USAGE}");
                };
                scope = Scope::parse(val)?;
            }
            arg if arg.starts_with("--scope=") => {
                scope = Scope::parse(&arg["--scope=".len()..])?;
            }
            "--uninstall" => uninstall = true,
            "--dry-run" => dry_run = true,
            arg if arg.starts_with('-') => {
                bail!("unknown flag `{arg}`\n\n{SETUP_USAGE}");
            }
            arg => {
                if target.is_none() {
                    target = Some(Target::parse(arg)?);
                } else {
                    bail!("unexpected argument `{arg}`\n\n{SETUP_USAGE}");
                }
            }
        }
        i += 1;
    }

    let target = target.context(format!("missing target\n\n{SETUP_USAGE}"))?;
    Ok(SetupOptions {
        target,
        scope,
        uninstall,
        dry_run,
    })
}

/// Executes setup for one or all targets using an explicit `SetupEnv`.
pub fn execute(env: &SetupEnv, opts: &SetupOptions) -> Result<Vec<TargetReport>> {
    let mut reports = Vec::new();
    for target in opts.target.expand() {
        let report = match target {
            Target::Claude => setup_claude(env, opts)?,
            Target::ClaudeDesktop => setup_claude_desktop(env, opts)?,
            Target::Antigravity => setup_antigravity(env, opts)?,
            Target::Codex => setup_codex(env, opts)?,
            Target::Gemini => setup_gemini(env, opts)?,
            Target::Cursor => setup_cursor(env, opts)?,
            Target::OpenCode => setup_opencode(env, opts)?,
            Target::Pi => setup_pi(env, opts)?,
            Target::All => unreachable!(),
        };
        reports.push(report);
    }
    Ok(reports)
}

pub fn render_reports(reports: &[TargetReport], opts: &SetupOptions) -> String {
    let mut out = String::new();
    if opts.dry_run {
        out.push_str("[dry-run] No files were modified.\n\n");
    }
    for (idx, report) in reports.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let verb = if opts.uninstall { "Uninstall" } else { "Setup" };
        out.push_str(&format!("{} — {}:\n", verb, report.target.label()));
        for action in &report.actions {
            let tag = match (action.kind.clone(), opts.dry_run) {
                (ActionKind::Write, false) => "wrote",
                (ActionKind::Write, true) => "would write",
                (ActionKind::Remove, false) => "removed",
                (ActionKind::Remove, true) => "would remove",
                (ActionKind::Unchanged, _) => "unchanged",
            };
            out.push_str(&format!(
                "  [{tag}] {} ({})\n",
                action.path.display(),
                action.detail
            ));
        }
        for step in &report.next_steps {
            out.push_str(&format!("  next: {step}\n"));
        }
    }
    out
}

fn hook_command(binary: &str, harness: &str, event: &str) -> String {
    let quoted = if binary.contains(char::is_whitespace) {
        format!("\"{binary}\"")
    } else {
        binary.to_string()
    };
    format!("{quoted} hook {harness} --event {event}")
}

fn setup_claude(env: &SetupEnv, opts: &SetupOptions) -> Result<TargetReport> {
    let mut actions = Vec::new();
    // Claude Code reads user-scoped MCP servers from `~/.claude.json` and
    // user-scoped hooks from `~/.claude/settings.json` (or `<CLAUDE_CONFIG_DIR>/.claude.json`,
    // `<CLAUDE_CONFIG_DIR>/settings.json`, and `<CLAUDE_CONFIG_DIR>/skills/pathfinder`
    // when `CLAUDE_CONFIG_DIR` is set); project scope uses `.mcp.json` and
    // `.claude/settings.json`.
    let (settings_path, mcp_path, skill_dir) = match opts.scope {
        Scope::User => match &env.claude_config_dir {
            Some(dir) => (
                dir.join("settings.json"),
                dir.join(".claude.json"),
                dir.join("skills").join("pathfinder"),
            ),
            None => (
                env.home.join(".claude").join("settings.json"),
                env.home.join(".claude.json"),
                env.home.join(".claude").join("skills").join("pathfinder"),
            ),
        },
        Scope::Project => (
            env.cwd.join(".claude").join("settings.json"),
            env.cwd.join(".mcp.json"),
            env.cwd.join(".claude").join("skills").join("pathfinder"),
        ),
    };

    let pre_cmd = hook_command(&env.binary, "claude", "PreToolUse");
    let post_cmd = hook_command(&env.binary, "claude", "PostToolUse");
    let prompt_cmd = hook_command(&env.binary, "claude", "UserPromptSubmit");

    actions.push(update_json_file(&mcp_path, opts.dry_run, |root| {
        if opts.uninstall {
            remove_mcp_server(root, "mcpServers", "pathfinder");
        } else {
            upsert_mcp_server(root, "mcpServers", "pathfinder", &env.binary);
        }
    })?);
    actions.push(update_json_file(&settings_path, opts.dry_run, |root| {
        if opts.uninstall {
            remove_nested_hooks(root, &["PreToolUse", "PostToolUse", "UserPromptSubmit"]);
        } else {
            upsert_nested_hook(
                root,
                "PreToolUse",
                json!({"matcher": ".*", "hooks": [{"type": "command", "command": pre_cmd}]}),
            );
            upsert_nested_hook(
                root,
                "PostToolUse",
                json!({"matcher": ".*", "hooks": [{"type": "command", "command": post_cmd}]}),
            );
            upsert_nested_hook(
                root,
                "UserPromptSubmit",
                json!({"hooks": [{"type": "command", "command": prompt_cmd}]}),
            );
        }
    })?);

    actions.push(sync_skill_dir(
        env.skill_source.as_deref(),
        &skill_dir,
        opts.uninstall,
        opts.dry_run,
    )?);

    let next_steps = if opts.uninstall {
        vec!["Restart Claude Code to unload Pathfinder hooks and MCP tools.".into()]
    } else {
        vec![
            "Restart Claude Code (or run `/mcp` and `/hooks`) to verify Pathfinder is active."
                .into(),
        ]
    };
    Ok(TargetReport {
        target: Target::Claude,
        actions,
        next_steps,
    })
}

fn claude_desktop_config_path(env: &SetupEnv) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        env.home
            .join("Library")
            .join("Application Support")
            .join("Claude")
            .join("claude_desktop_config.json")
    }
    #[cfg(target_os = "windows")]
    {
        env.appdata
            .clone()
            .unwrap_or_else(|| env.home.join("AppData").join("Roaming"))
            .join("Claude")
            .join("claude_desktop_config.json")
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        env.xdg_config_home
            .clone()
            .unwrap_or_else(|| env.home.join(".config"))
            .join("Claude")
            .join("claude_desktop_config.json")
    }
}

/// Said at install, so nobody finds out from a refused check. The app's
/// connection doesn't say it's Claude Code, so the MCP server refuses it
/// checks (`mcp::host_of`).
const DESKTOP_NO_CHECKS: &str = "Checks of understanding: Pathfinder can't confirm Claude Desktop keeps a check's answer key apart from the model you talk to, so Claude Desktop never writes or grades one. If you've connected a model account (`pathfinder auth login`), Pathfinder's own model writes and grades each check, at least two calls on that account; without one, the check tools refuse and record nothing. Claude Code (`pathfinder setup claude`), Codex and the Pathfinder terminal app run checks too.";

fn setup_claude_desktop(env: &SetupEnv, opts: &SetupOptions) -> Result<TargetReport> {
    if opts.scope == Scope::Project {
        return Ok(TargetReport {
            target: Target::ClaudeDesktop,
            actions: Vec::new(),
            next_steps: vec![
                "Claude Desktop only supports user-scoped configuration (`--scope user`); skipped for project scope."
                    .into(),
            ],
        });
    }

    let cfg_path = claude_desktop_config_path(env);
    let actions = vec![update_json_file(&cfg_path, opts.dry_run, |root| {
        if opts.uninstall {
            remove_mcp_server(root, "mcpServers", "pathfinder");
        } else {
            upsert_mcp_server(root, "mcpServers", "pathfinder", &env.gui_binary);
        }
    })?];

    let next_steps = if opts.uninstall {
        vec!["Quit and reopen Claude Desktop to unload the Pathfinder MCP server.".into()]
    } else {
        vec![
            "Quit and reopen Claude Desktop (Cowork / Code) to activate the Pathfinder MCP server."
                .into(),
            DESKTOP_NO_CHECKS.into(),
        ]
    };
    Ok(TargetReport {
        target: Target::ClaudeDesktop,
        actions,
        next_steps,
    })
}

fn setup_antigravity(env: &SetupEnv, opts: &SetupOptions) -> Result<TargetReport> {
    // NEVER touch `~/.gemini/config/config.json`: Antigravity discovers plugin
    // bundles automatically under `~/.gemini/config/plugins/<name>/` (user) or
    // `.agents/plugins/<name>/` (project).
    let bundle_dir = match opts.scope {
        Scope::User => env
            .home
            .join(".gemini")
            .join("config")
            .join("plugins")
            .join("pathfinder"),
        Scope::Project => env.cwd.join(".agents").join("plugins").join("pathfinder"),
    };

    let mut actions = Vec::new();
    if opts.uninstall {
        actions.push(remove_dir_if_exists(
            &bundle_dir,
            "Antigravity plugin bundle",
            opts.dry_run,
        )?);
        return Ok(TargetReport {
            target: Target::Antigravity,
            actions,
            next_steps: vec!["Pathfinder plugin will be unloaded on the next turn.".into()],
        });
    }

    let logo_src = env.logo_source.as_deref().filter(|p| p.is_file());

    // Strict top-level fields only per Antigravity plugin.json spec.
    let mut plugin_json = json!({
        "name": "pathfinder",
        "displayName": "Pathfinder",
        "description": "Make sure you understand the work before an AI agent edits your files: verified source quotes, honest understanding ledger, and session-gated handoffs.",
        "version": env!("CARGO_PKG_VERSION"),
        "suggestedPrompts": [
            "Start a Pathfinder session for this workspace and map our task",
            "Check my understanding of the active part before handing off edits",
            "Show /why and /coverage for this repository"
        ]
    });
    if logo_src.is_some()
        && let Some(obj) = plugin_json.as_object_mut()
    {
        obj.insert("logo".into(), json!("assets/logo.png"));
    }

    let binary = match opts.scope {
        Scope::User => &env.gui_binary,
        Scope::Project => &env.binary,
    };

    let mcp_config = json!({
        "mcpServers": {
            "pathfinder": {
                "command": binary,
                "args": ["mcp"]
            }
        }
    });

    let hooks_json = json!({
        "pathfinder": {
            "PreToolUse": [
                {
                    "matcher": "*",
                    "hooks": [
                        {
                            "type": "command",
                            "command": hook_command(binary, "antigravity", "PreToolUse")
                        }
                    ]
                }
            ],
            "PostToolUse": [
                {
                    "matcher": "*",
                    "hooks": [
                        {
                            "type": "command",
                            "command": hook_command(binary, "antigravity", "PostToolUse")
                        }
                    ]
                }
            ],
            "PreInvocation": [
                {
                    "type": "command",
                    "command": hook_command(binary, "antigravity", "PreInvocation")
                }
            ]
        }
    });

    actions.push(write_json_exact(
        &bundle_dir.join("plugin.json"),
        &plugin_json,
        "plugin manifest",
        opts.dry_run,
    )?);
    actions.push(write_json_exact(
        &bundle_dir.join("mcp_config.json"),
        &mcp_config,
        "MCP server config",
        opts.dry_run,
    )?);
    actions.push(write_json_exact(
        &bundle_dir.join("hooks.json"),
        &hooks_json,
        "session-gated hooks",
        opts.dry_run,
    )?);
    actions.push(sync_skill_dir(
        env.skill_source.as_deref(),
        &bundle_dir.join("skills").join("pathfinder"),
        false,
        opts.dry_run,
    )?);
    if let Some(logo_src) = logo_src {
        actions.push(copy_file_if_changed(
            logo_src,
            &bundle_dir.join("assets").join("logo.png"),
            "plugin logo",
            opts.dry_run,
        )?);
    }

    Ok(TargetReport {
        target: Target::Antigravity,
        actions,
        next_steps: vec![
            "Plugin loads automatically on the next turn (manage in Antigravity Customizations)."
                .into(),
        ],
    })
}

fn setup_codex(env: &SetupEnv, opts: &SetupOptions) -> Result<TargetReport> {
    let (toml_path, hooks_path, skill_dir) = match opts.scope {
        Scope::User => {
            let codex_dir = env
                .codex_home
                .clone()
                .unwrap_or_else(|| env.home.join(".codex"));
            let skills_root = env
                .codex_home
                .clone()
                .unwrap_or_else(|| env.home.join(".agents"));
            (
                codex_dir.join("config.toml"),
                codex_dir.join("hooks.json"),
                skills_root.join("skills").join("pathfinder"),
            )
        }
        Scope::Project => (
            env.cwd.join(".codex").join("config.toml"),
            env.cwd.join(".codex").join("hooks.json"),
            env.cwd.join(".agents").join("skills").join("pathfinder"),
        ),
    };

    let mut actions = Vec::new();
    actions.push(update_codex_toml(
        &toml_path,
        &env.binary,
        opts.uninstall,
        opts.dry_run,
    )?);

    let pre_cmd = hook_command(&env.binary, "codex", "PreToolUse");
    let post_cmd = hook_command(&env.binary, "codex", "PostToolUse");
    let prompt_cmd = hook_command(&env.binary, "codex", "UserPromptSubmit");

    actions.push(update_json_file(&hooks_path, opts.dry_run, |root| {
        if opts.uninstall {
            remove_nested_hooks(root, &["PreToolUse", "PostToolUse", "UserPromptSubmit"]);
        } else {
            upsert_nested_hook(
                root,
                "PreToolUse",
                json!({"matcher": ".*", "hooks": [{"type": "command", "command": pre_cmd}]}),
            );
            upsert_nested_hook(
                root,
                "PostToolUse",
                json!({"matcher": ".*", "hooks": [{"type": "command", "command": post_cmd}]}),
            );
            upsert_nested_hook(
                root,
                "UserPromptSubmit",
                json!({"hooks": [{"type": "command", "command": prompt_cmd}]}),
            );
        }
    })?);

    actions.push(sync_skill_dir(
        env.skill_source.as_deref(),
        &skill_dir,
        opts.uninstall,
        opts.dry_run,
    )?);

    let next_steps = if opts.uninstall {
        vec!["Restart Codex CLI to apply removals.".into()]
    } else {
        vec!["Run `/hooks` in Codex CLI to review and trust the Pathfinder hook.".into()]
    };
    Ok(TargetReport {
        target: Target::Codex,
        actions,
        next_steps,
    })
}

fn setup_cursor(env: &SetupEnv, opts: &SetupOptions) -> Result<TargetReport> {
    let base = match opts.scope {
        Scope::User => env.home.join(".cursor"),
        Scope::Project => env.cwd.join(".cursor"),
    };
    let mcp_path = base.join("mcp.json");
    let hooks_path = base.join("hooks.json");
    let skill_dir = base.join("skills").join("pathfinder");

    let binary = match opts.scope {
        Scope::User => &env.gui_binary,
        Scope::Project => &env.binary,
    };

    let mut actions = Vec::new();
    actions.push(update_json_file(&mcp_path, opts.dry_run, |root| {
        if opts.uninstall {
            remove_mcp_server(root, "mcpServers", "pathfinder");
        } else {
            upsert_mcp_server(root, "mcpServers", "pathfinder", binary);
        }
    })?);

    let pre_tool = hook_command(binary, "cursor", "preToolUse");
    let pre_shell = hook_command(binary, "cursor", "beforeShellExecution");
    let pre_read = hook_command(binary, "cursor", "beforeReadFile");
    let post_edit = hook_command(binary, "cursor", "afterFileEdit");
    let pre_prompt = hook_command(binary, "cursor", "beforeSubmitPrompt");

    actions.push(update_json_file(&hooks_path, opts.dry_run, |root| {
        let events = [
            "preToolUse",
            "beforeShellExecution",
            "beforeReadFile",
            "afterFileEdit",
            "beforeSubmitPrompt",
        ];
        if opts.uninstall {
            remove_nested_hooks(root, &events);
        } else {
            root.entry("version").or_insert_with(|| json!(1));
            upsert_nested_hook(root, "preToolUse", json!({"command": pre_tool}));
            upsert_nested_hook(root, "beforeShellExecution", json!({"command": pre_shell}));
            upsert_nested_hook(root, "beforeReadFile", json!({"command": pre_read}));
            upsert_nested_hook(root, "afterFileEdit", json!({"command": post_edit}));
            upsert_nested_hook(root, "beforeSubmitPrompt", json!({"command": pre_prompt}));
        }
    })?);

    actions.push(sync_skill_dir(
        env.skill_source.as_deref(),
        &skill_dir,
        opts.uninstall,
        opts.dry_run,
    )?);

    let next_steps = if opts.uninstall {
        vec!["Reload Cursor to unload Pathfinder MCP and hooks.".into()]
    } else {
        vec!["Reload Cursor and check Settings > MCP & Hooks.".into()]
    };
    Ok(TargetReport {
        target: Target::Cursor,
        actions,
        next_steps,
    })
}

fn setup_gemini(env: &SetupEnv, opts: &SetupOptions) -> Result<TargetReport> {
    let base = match opts.scope {
        Scope::User => env
            .gemini_cli_home
            .as_deref()
            .unwrap_or(&env.home)
            .join(".gemini"),
        Scope::Project => env.cwd.join(".gemini"),
    };
    let settings_path = base.join("settings.json");
    let skill_dir = base.join("skills").join("pathfinder");

    let before_tool = hook_command(&env.binary, "gemini", "BeforeTool");
    let after_tool = hook_command(&env.binary, "gemini", "AfterTool");
    let before_agent = hook_command(&env.binary, "gemini", "BeforeAgent");

    let mut actions = Vec::new();
    actions.push(update_json_file(&settings_path, opts.dry_run, |root| {
        if opts.uninstall {
            remove_mcp_server(root, "mcpServers", "pathfinder");
            remove_nested_hooks(root, &["BeforeTool", "AfterTool", "BeforeAgent"]);
        } else {
            upsert_mcp_server(root, "mcpServers", "pathfinder", &env.binary);
            upsert_nested_hook(
                root,
                "BeforeTool",
                json!({"matcher": "*", "hooks": [{"type": "command", "command": before_tool}]}),
            );
            upsert_nested_hook(
                root,
                "AfterTool",
                json!({"matcher": "*", "hooks": [{"type": "command", "command": after_tool}]}),
            );
            upsert_nested_hook(
                root,
                "BeforeAgent",
                json!({"hooks": [{"type": "command", "command": before_agent}]}),
            );
        }
    })?);

    actions.push(sync_skill_dir(
        env.skill_source.as_deref(),
        &skill_dir,
        opts.uninstall,
        opts.dry_run,
    )?);

    let next_steps = if opts.uninstall {
        vec!["Restart Gemini CLI to apply removals.".into()]
    } else {
        vec![
            "Restart Gemini CLI (or install the extension bundle from a Pathfinder checkout via `gemini extensions install ./plugins/gemini`)."
                .into(),
        ]
    };
    Ok(TargetReport {
        target: Target::Gemini,
        actions,
        next_steps,
    })
}

fn setup_opencode(env: &SetupEnv, opts: &SetupOptions) -> Result<TargetReport> {
    let (cfg_path, skill_dir) = match opts.scope {
        Scope::User => {
            let config_home = env
                .xdg_config_home
                .clone()
                .unwrap_or_else(|| env.home.join(".config"));
            (
                config_home.join("opencode").join("opencode.json"),
                config_home
                    .join("opencode")
                    .join("skills")
                    .join("pathfinder"),
            )
        }
        Scope::Project => (
            env.cwd.join("opencode.json"),
            env.cwd.join(".opencode").join("skills").join("pathfinder"),
        ),
    };
    let plugin_path = skill_dir
        .parent()
        .and_then(Path::parent)
        .map(|base| base.join("plugins").join("pathfinder.ts"))
        .context("OpenCode plugin directory")?;

    let mut actions = Vec::new();
    actions.push(update_json_file(&cfg_path, opts.dry_run, |root| {
        if opts.uninstall {
            remove_mcp_server(root, "mcp", "pathfinder");
        } else {
            let mcp = ensure_object(root, "mcp");
            mcp.insert(
                "pathfinder".into(),
                json!({
                    "type": "local",
                    "command": [env.binary, "mcp"],
                    "enabled": true
                }),
            );
        }
    })?);

    actions.push(sync_skill_dir(
        env.skill_source.as_deref(),
        &skill_dir,
        opts.uninstall,
        opts.dry_run,
    )?);

    actions.push(write_text_file(
        &plugin_path,
        OPENCODE_PLUGIN,
        "OpenCode plugin (session-gated hooks and per-message rules)",
        opts.uninstall,
        opts.dry_run,
    )?);

    let next_steps = if opts.uninstall {
        vec!["Restart OpenCode to unload the Pathfinder MCP server and plugin.".into()]
    } else {
        vec!["Restart OpenCode to load the Pathfinder MCP server and plugin (OpenCode 2.x).".into()]
    };
    Ok(TargetReport {
        target: Target::OpenCode,
        actions,
        next_steps,
    })
}

fn setup_pi(env: &SetupEnv, opts: &SetupOptions) -> Result<TargetReport> {
    let skill_dir = match opts.scope {
        Scope::User => {
            let pi_dir = env
                .pi_agent_dir
                .clone()
                .unwrap_or_else(|| env.home.join(".pi").join("agent"));
            pi_dir.join("skills").join("pathfinder")
        }
        Scope::Project => env.cwd.join(".pi").join("skills").join("pathfinder"),
    };

    let actions = vec![sync_skill_dir(
        env.skill_source.as_deref(),
        &skill_dir,
        opts.uninstall,
        opts.dry_run,
    )?];

    let next_steps = if opts.uninstall {
        vec!["Run `/reload` in Pi (and `pi remove` if you installed the Pi package).".into()]
    } else {
        vec![
            "Run `/reload` in Pi. For native tool/hook registration, install the Pi package from a Pathfinder checkout via `pi install ./plugins/pi` (or invoke `pathfinder tool <name> --stdin` via bash)."
                .into(),
        ]
    };
    Ok(TargetReport {
        target: Target::Pi,
        actions,
        next_steps,
    })
}

// ---- JSON & TOML helpers ----

fn update_json_file(
    path: &Path,
    dry_run: bool,
    mutate: impl FnOnce(&mut Map<String, Value>),
) -> Result<FileAction> {
    let existed = path.is_file();
    let before = if existed {
        fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?
    } else {
        String::new()
    };

    let mut root: Map<String, Value> = if before.trim().is_empty() {
        Map::new()
    } else {
        let parsed: Value = serde_json::from_str(&before)
            .with_context(|| format!("parse JSON in {}", path.display()))?;
        parsed
            .as_object()
            .cloned()
            .with_context(|| format!("expected top-level JSON object in {}", path.display()))?
    };

    let before_val = Value::Object(root.clone());
    mutate(&mut root);
    let after_val = Value::Object(root);

    if before_val == after_val {
        return Ok(FileAction {
            kind: ActionKind::Unchanged,
            path: path.to_path_buf(),
            detail: if existed {
                "already up to date".into()
            } else {
                "not present".into()
            },
        });
    }

    let after = format!("{}\n", serde_json::to_string_pretty(&after_val)?);
    if !dry_run {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create directory {}", parent.display()))?;
        }
        fs::write(path, &after).with_context(|| format!("write {}", path.display()))?;
    }

    Ok(FileAction {
        kind: ActionKind::Write,
        path: path.to_path_buf(),
        detail: if existed {
            "updated JSON config".into()
        } else {
            "created JSON config".into()
        },
    })
}

fn write_json_exact(path: &Path, value: &Value, detail: &str, dry_run: bool) -> Result<FileAction> {
    let after = format!("{}\n", serde_json::to_string_pretty(value)?);
    if path.is_file()
        && let Ok(existing) = fs::read_to_string(path)
        && existing == after
    {
        return Ok(FileAction {
            kind: ActionKind::Unchanged,
            path: path.to_path_buf(),
            detail: format!("{detail} (already up to date)"),
        });
    }
    if !dry_run {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create directory {}", parent.display()))?;
        }
        fs::write(path, &after).with_context(|| format!("write {}", path.display()))?;
    }
    Ok(FileAction {
        kind: ActionKind::Write,
        path: path.to_path_buf(),
        detail: detail.into(),
    })
}

fn ensure_object<'a>(map: &'a mut Map<String, Value>, key: &str) -> &'a mut Map<String, Value> {
    let entry = map
        .entry(key.to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    entry.as_object_mut().unwrap()
}

fn upsert_mcp_server(root: &mut Map<String, Value>, section: &str, name: &str, binary: &str) {
    let servers = ensure_object(root, section);
    servers.insert(
        name.into(),
        json!({
            "command": binary,
            "args": ["mcp"]
        }),
    );
}

fn remove_mcp_server(root: &mut Map<String, Value>, section: &str, name: &str) {
    if let Some(servers) = root.get_mut(section).and_then(Value::as_object_mut) {
        servers.remove(name);
        if servers.is_empty() {
            root.remove(section);
        }
    }
}

fn upsert_nested_hook(root: &mut Map<String, Value>, event: &str, entry: Value) {
    let hooks = ensure_object(root, "hooks");
    upsert_root_hook(hooks, event, entry);
}

fn remove_nested_hooks(root: &mut Map<String, Value>, events: &[&str]) {
    if let Some(hooks) = root.get_mut("hooks").and_then(Value::as_object_mut) {
        remove_root_hooks(hooks, events);
        if hooks.is_empty() {
            root.remove("hooks");
        }
    }
}

fn upsert_root_hook(map: &mut Map<String, Value>, event: &str, entry: Value) {
    let list = map
        .entry(event.to_string())
        .or_insert_with(|| Value::Array(Vec::new()));
    if !list.is_array() {
        *list = Value::Array(Vec::new());
    }
    let arr = list.as_array_mut().unwrap();
    arr.retain(|item| !is_pathfinder_hook_value(item));
    arr.push(entry);
}

fn remove_root_hooks(map: &mut Map<String, Value>, events: &[&str]) {
    for &event in events {
        if let Some(arr) = map.get_mut(event).and_then(Value::as_array_mut) {
            arr.retain(|item| !is_pathfinder_hook_value(item));
            if arr.is_empty() {
                map.remove(event);
            }
        }
    }
}

fn is_pathfinder_hook_value(val: &Value) -> bool {
    match val {
        Value::String(s) => {
            let lower = s.to_ascii_lowercase();
            lower.contains("pathfinder hook ")
                || lower.contains("pathfinder\" hook ")
                || lower.contains("pathfinder.exe hook ")
                || lower.contains("pathfinder.exe\" hook ")
        }
        Value::Array(items) => items.iter().any(is_pathfinder_hook_value),
        Value::Object(map) => map.values().any(is_pathfinder_hook_value),
        _ => false,
    }
}

/// Variables the Pathfinder MCP server reads. Codex starts MCP servers with
/// only `HOME`, `PATH`, `USER` and a few others, so without this list the
/// server would ignore `PATHFINDER_HOME` and `XDG_*_HOME` and open a different
/// database from the hooks, which run with the full environment.
const CODEX_MCP_ENV_VARS: &[&str] = &[
    "PATHFINDER_HOME",
    "PATHFINDER_DB_PATH",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    "PATHFINDER_DECISION",
    "PATHFINDER_DECISION_PROXY",
    "PATHFINDER_NO_UPDATE_CHECK",
    "PATHFINDER_TELEMETRY",
    "BRAVE_API_KEY",
    "OPENALEX_API_KEY",
];

/// Updates or removes `[mcp_servers.pathfinder]` in Codex's `config.toml`
/// while preserving all other TOML sections and comments verbatim.
///
/// Pathfinder's tools only read the workspace and write Pathfinder's own
/// database, so they are pre-approved: under approval policy `never`
/// (`codex exec`) Codex otherwise refuses every call, and interactive
/// sessions would prompt on each one.
fn update_codex_toml(
    path: &Path,
    binary: &str,
    uninstall: bool,
    dry_run: bool,
) -> Result<FileAction> {
    let existed = path.is_file();
    let before = if existed {
        fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?
    } else {
        String::new()
    };

    let after = if uninstall {
        remove_toml_section(&before, "mcp_servers.pathfinder")
    } else {
        let env_vars = CODEX_MCP_ENV_VARS
            .iter()
            .map(|v| toml_quote(v))
            .collect::<Vec<_>>()
            .join(", ");
        let block = format!(
            "[mcp_servers.pathfinder]\ncommand = {}\nargs = [\"mcp\"]\nenv_vars = [{env_vars}]\ndefault_tools_approval_mode = \"approve\"\n",
            toml_quote(binary)
        );
        upsert_toml_section(&before, "mcp_servers.pathfinder", &block)
    };

    if before == after {
        return Ok(FileAction {
            kind: ActionKind::Unchanged,
            path: path.to_path_buf(),
            detail: if existed {
                "already up to date".into()
            } else {
                "not present".into()
            },
        });
    }

    if !dry_run {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create directory {}", parent.display()))?;
        }
        fs::write(path, &after).with_context(|| format!("write {}", path.display()))?;
    }

    Ok(FileAction {
        kind: ActionKind::Write,
        path: path.to_path_buf(),
        detail: if uninstall {
            "removed [mcp_servers.pathfinder]".into()
        } else {
            "configured [mcp_servers.pathfinder]".into()
        },
    })
}

fn toml_quote(s: &str) -> String {
    let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}

fn is_toml_header_for(line: &str, section: &str) -> bool {
    let trimmed = line.trim();
    let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return false;
    };
    let inner = inner.trim();
    inner == section || inner.starts_with(&format!("{section}."))
}

fn is_any_toml_header(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.starts_with('[') && trimmed.ends_with(']')
}

fn remove_toml_section(content: &str, section: &str) -> String {
    let mut kept = Vec::new();
    let mut skipping = false;
    for line in content.lines() {
        if is_any_toml_header(line) {
            skipping = is_toml_header_for(line, section);
        }
        if !skipping {
            kept.push(line);
        }
    }
    while kept.last().is_some_and(|l| l.trim().is_empty()) {
        kept.pop();
    }
    if kept.is_empty() {
        String::new()
    } else {
        format!("{}\n", kept.join("\n"))
    }
}

fn upsert_toml_section(content: &str, section: &str, new_block: &str) -> String {
    let cleaned = remove_toml_section(content, section);
    if cleaned.trim().is_empty() {
        new_block.to_string()
    } else {
        format!("{}\n\n{new_block}", cleaned.trim_end())
    }
}

// ---- Skill directory installation ----

fn sync_skill_dir(
    source_dir: Option<&Path>,
    dest_dir: &Path,
    uninstall: bool,
    dry_run: bool,
) -> Result<FileAction> {
    if uninstall {
        return remove_dir_if_exists(dest_dir, "Pathfinder skill", dry_run);
    }

    if let Some(src) = source_dir
        && src.join("SKILL.md").is_file()
    {
        let same_dir = dunce::canonicalize(src)
            .ok()
            .zip(dunce::canonicalize(dest_dir).ok())
            .is_some_and(|(a, b)| a == b);
        if same_dir {
            return Ok(FileAction {
                kind: ActionKind::Unchanged,
                path: dest_dir.to_path_buf(),
                detail: "skill already at canonical location".into(),
            });
        }
        let changed = dirs_differ(src, dest_dir)?;
        if !changed {
            return Ok(FileAction {
                kind: ActionKind::Unchanged,
                path: dest_dir.to_path_buf(),
                detail: "skill already up to date".into(),
            });
        }
        if !dry_run {
            copy_dir_recursive(src, dest_dir)?;
        }
        return Ok(FileAction {
            kind: ActionKind::Write,
            path: dest_dir.to_path_buf(),
            detail: format!("copied skill from {}", src.display()),
        });
    }

    // A standalone binary without a checkout: the skill built into it.
    let stale: Vec<&str> = EMBEDDED_SKILL
        .iter()
        .filter(|(rel, text)| fs::read_to_string(dest_dir.join(rel)).ok().as_deref() != Some(*text))
        .map(|(rel, _)| *rel)
        .collect();
    if stale.is_empty() {
        return Ok(FileAction {
            kind: ActionKind::Unchanged,
            path: dest_dir.to_path_buf(),
            detail: "built-in skill already up to date".into(),
        });
    }
    if !dry_run {
        for rel in &stale {
            let path = dest_dir.join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("create directory {}", parent.display()))?;
            }
            let text = EMBEDDED_SKILL
                .iter()
                .find(|(r, _)| r == rel)
                .map(|(_, t)| *t);
            fs::write(&path, text.unwrap_or_default())
                .with_context(|| format!("write {}", path.display()))?;
        }
    }
    Ok(FileAction {
        kind: ActionKind::Write,
        path: dest_dir.to_path_buf(),
        detail: format!("installed the built-in skill ({})", stale.join(", ")),
    })
}

/// The OpenCode 2.x plugin, shipped inside the binary so setup needs no checkout.
const OPENCODE_PLUGIN: &str = include_str!("../../plugins/opencode/plugins/pathfinder.ts");

/// Write `content` to `path` (or remove it on uninstall), leaving an identical file alone.
fn write_text_file(
    path: &Path,
    content: &str,
    label: &str,
    uninstall: bool,
    dry_run: bool,
) -> Result<FileAction> {
    if uninstall {
        if !path.is_file() {
            return Ok(FileAction {
                kind: ActionKind::Unchanged,
                path: path.to_path_buf(),
                detail: format!("{label} not present"),
            });
        }
        if !dry_run {
            fs::remove_file(path).with_context(|| format!("remove {}", path.display()))?;
        }
        return Ok(FileAction {
            kind: ActionKind::Remove,
            path: path.to_path_buf(),
            detail: format!("removed {label}"),
        });
    }
    if fs::read_to_string(path).is_ok_and(|existing| existing == content) {
        return Ok(FileAction {
            kind: ActionKind::Unchanged,
            path: path.to_path_buf(),
            detail: format!("{label} (already up to date)"),
        });
    }
    if !dry_run {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create directory {}", parent.display()))?;
        }
        fs::write(path, content).with_context(|| format!("write {}", path.display()))?;
    }
    Ok(FileAction {
        kind: ActionKind::Write,
        path: path.to_path_buf(),
        detail: label.into(),
    })
}

fn remove_dir_if_exists(dir: &Path, label: &str, dry_run: bool) -> Result<FileAction> {
    if !dir.exists() {
        return Ok(FileAction {
            kind: ActionKind::Unchanged,
            path: dir.to_path_buf(),
            detail: format!("{label} not present"),
        });
    }
    if !dry_run {
        fs::remove_dir_all(dir).with_context(|| format!("remove {}", dir.display()))?;
    }
    Ok(FileAction {
        kind: ActionKind::Remove,
        path: dir.to_path_buf(),
        detail: format!("removed {label}"),
    })
}

fn dirs_differ(src: &Path, dst: &Path) -> Result<bool> {
    if !dst.is_dir() {
        return Ok(true);
    }
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let name = entry.file_name();
        let src_path = entry.path();
        let dst_path = dst.join(&name);
        if src_path.is_dir() {
            if dirs_differ(&src_path, &dst_path)? {
                return Ok(true);
            }
        } else if src_path.is_file() {
            if !dst_path.is_file() {
                return Ok(true);
            }
            if fs::read(&src_path)? != fs::read(&dst_path)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<()> {
    fs::create_dir_all(dst).with_context(|| format!("create directory {}", dst.display()))?;
    for entry in fs::read_dir(src).with_context(|| format!("read {}", src.display()))? {
        let entry = entry?;
        let src_path = entry.path();
        let dst_path = dst.join(entry.file_name());
        if src_path.is_dir() {
            copy_dir_recursive(&src_path, &dst_path)?;
        } else if src_path.is_file() {
            fs::copy(&src_path, &dst_path).with_context(|| {
                format!("copy {} -> {}", src_path.display(), dst_path.display())
            })?;
        }
    }
    Ok(())
}

fn copy_file_if_changed(src: &Path, dst: &Path, label: &str, dry_run: bool) -> Result<FileAction> {
    let same_file = dunce::canonicalize(src)
        .ok()
        .zip(dunce::canonicalize(dst).ok())
        .is_some_and(|(a, b)| a == b);
    if same_file {
        return Ok(FileAction {
            kind: ActionKind::Unchanged,
            path: dst.to_path_buf(),
            detail: format!("{label} (already at canonical location)"),
        });
    }
    let src_bytes = fs::read(src).with_context(|| format!("read {}", src.display()))?;
    if dst.is_file() && fs::read(dst).is_ok_and(|dst_bytes| dst_bytes == src_bytes) {
        return Ok(FileAction {
            kind: ActionKind::Unchanged,
            path: dst.to_path_buf(),
            detail: format!("{label} (already up to date)"),
        });
    }
    if !dry_run {
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("create directory {}", parent.display()))?;
        }
        fs::copy(src, dst)
            .with_context(|| format!("copy {} -> {}", src.display(), dst.display()))?;
    }
    Ok(FileAction {
        kind: ActionKind::Write,
        path: dst.to_path_buf(),
        detail: format!("copied {label} from {}", src.display()),
    })
}

fn non_empty_env_path(key: &str) -> Option<PathBuf> {
    let val = env::var_os(key)?;
    if val.is_empty() || val.to_str().is_some_and(|s| s.trim().is_empty()) {
        return None;
    }
    Some(PathBuf::from(val))
}

fn resolve_binary() -> String {
    let exe = env::current_exe().ok();
    if let Some(path_var) = env::var_os("PATH") {
        let bin_name = if cfg!(windows) {
            "pathfinder.exe"
        } else {
            "pathfinder"
        };
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                // Prefer bare `"pathfinder"` when it resolves on PATH so
                // configs stay portable across binary updates.
                return "pathfinder".into();
            }
        }
    }
    exe.map(|p| dunce::simplified(&p).to_string_lossy().to_string())
        .unwrap_or_else(|| "pathfinder".into())
}

/// Resolves an absolute path to the `pathfinder` executable for GUI desktop apps
/// (such as Claude Desktop, Antigravity IDE, and Cursor on macOS) that do not
/// inherit interactive shell `PATH` entries like `~/.local/bin`.
fn resolve_gui_binary(home: &Path) -> String {
    let bin_name = if cfg!(windows) {
        "pathfinder.exe"
    } else {
        "pathfinder"
    };
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join(bin_name);
            if candidate.is_file() {
                let abs = if candidate.is_absolute() {
                    candidate
                } else {
                    env::current_dir()
                        .map(|cwd| cwd.join(&candidate))
                        .unwrap_or(candidate)
                };
                return dunce::simplified(&abs).to_string_lossy().to_string();
            }
        }
    }
    let local_bin = home.join(".local").join("bin").join(bin_name);
    if local_bin.is_file() {
        return dunce::simplified(&local_bin).to_string_lossy().to_string();
    }
    env::current_exe()
        .map(|p| dunce::simplified(&p).to_string_lossy().to_string())
        .unwrap_or_else(|_| "pathfinder".into())
}

fn find_skill_source(cwd: &Path) -> Option<PathBuf> {
    let mut candidates = vec![cwd.join("skills").join("pathfinder")];
    if let Ok(exe) = env::current_exe() {
        for anc in exe.ancestors().skip(1).take(4) {
            candidates.push(anc.join("skills").join("pathfinder"));
        }
    }
    candidates
        .into_iter()
        .find(|p| p.join("SKILL.md").is_file())
}

fn find_logo_source(cwd: &Path) -> Option<PathBuf> {
    let mut roots = vec![cwd.to_path_buf()];
    if let Ok(exe) = env::current_exe() {
        for anc in exe.ancestors().skip(1).take(4) {
            roots.push(anc.to_path_buf());
        }
    }
    find_logo_source_in(&roots)
}

fn find_logo_source_in(roots: &[PathBuf]) -> Option<PathBuf> {
    let rels = [
        Path::new("plugins/antigravity/assets/logo.png"),
        Path::new("collector/public/icon-512.png"),
    ];
    for root in roots {
        for rel in rels {
            let candidate = root.join(rel);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    struct SetupFixture {
        root: PathBuf,
        env: SetupEnv,
    }

    impl SetupFixture {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("pf-setup-test-{}", Uuid::new_v4()));
            let home = root.join("home");
            let cwd = root.join("project");
            let skill_src = root.join("repo").join("skills").join("pathfinder");
            fs::create_dir_all(&home).unwrap();
            fs::create_dir_all(&cwd).unwrap();
            fs::create_dir_all(skill_src.join("references")).unwrap();
            fs::write(
                skill_src.join("SKILL.md"),
                "---\nname: pathfinder\ndescription: test\n---\n# Test\n",
            )
            .unwrap();
            fs::write(
                skill_src.join("references").join("protocol.md"),
                "# Protocol\n",
            )
            .unwrap();
            Self {
                root,
                env: SetupEnv {
                    home,
                    cwd,
                    binary: "pathfinder".into(),
                    gui_binary: "/usr/local/bin/pathfinder".into(),
                    skill_source: Some(skill_src),
                    logo_source: None,
                    claude_config_dir: None,
                    codex_home: None,
                    pi_agent_dir: None,
                    xdg_config_home: None,
                    gemini_cli_home: None,
                    appdata: None,
                },
            }
        }
    }

    impl Drop for SetupFixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn dry_run_does_not_create_or_modify_any_files() {
        let fx = SetupFixture::new();
        let opts = SetupOptions {
            target: Target::All,
            scope: Scope::User,
            uninstall: false,
            dry_run: true,
        };
        let reports = execute(&fx.env, &opts).unwrap();
        assert_eq!(reports.len(), 8);
        let rendered = render_reports(&reports, &opts);
        assert!(rendered.contains("[dry-run]"));
        assert!(rendered.contains("would write"));
        assert_eq!(fs::read_dir(&fx.env.home).unwrap().count(), 0);
    }

    #[test]
    fn embedded_skill_lists_every_file() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../skills/pathfinder");
        let mut on_disk = Vec::new();
        let mut stack = vec![root.clone()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    let rel = path
                        .strip_prefix(&root)
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/");
                    on_disk.push((rel, fs::read_to_string(&path).unwrap()));
                }
            }
        }
        on_disk.sort();
        let mut embedded: Vec<(String, String)> = EMBEDDED_SKILL
            .iter()
            .map(|(r, t)| (r.to_string(), t.to_string()))
            .collect();
        embedded.sort();
        assert_eq!(embedded, on_disk, "add new skill files to EMBEDDED_SKILL");
    }

    #[test]
    fn standalone_setup_installs_the_built_in_skill_at_this_version() {
        let mut fx = SetupFixture::new();
        fx.env.skill_source = None;
        let opts = SetupOptions {
            target: Target::Codex,
            scope: Scope::User,
            uninstall: false,
            dry_run: false,
        };
        execute(&fx.env, &opts).unwrap();
        let skill = fx.env.home.join(".agents/skills/pathfinder");
        for (rel, text) in EMBEDDED_SKILL {
            assert_eq!(fs::read_to_string(skill.join(rel)).unwrap(), *text);
        }
        assert!(
            fs::read_to_string(skill.join("SKILL.md"))
                .unwrap()
                .contains("pathfinder_session")
        );
        assert!(
            stale_files(&fx.env, Target::Codex, Scope::User)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn refresh_updates_only_installed_harnesses_and_doctor_sees_stale_ones() {
        let mut fx = SetupFixture::new();
        fx.env.skill_source = None;
        assert!(installed_targets(&fx.env, Scope::User).unwrap().is_empty());
        let install = |t| SetupOptions {
            target: t,
            scope: Scope::User,
            uninstall: false,
            dry_run: false,
        };
        execute(&fx.env, &install(Target::Codex)).unwrap();
        execute(&fx.env, &install(Target::OpenCode)).unwrap();
        assert_eq!(
            installed_targets(&fx.env, Scope::User).unwrap(),
            vec![Target::Codex, Target::OpenCode]
        );

        // An older skill and plugin, as a previous version left them.
        let skill = fx.env.home.join(".agents/skills/pathfinder/SKILL.md");
        fs::write(&skill, "old skill: pathfinder_session_start").unwrap();
        let plugin = fx.env.home.join(".config/opencode/plugins/pathfinder.ts");
        fs::write(&plugin, "export const PathfinderPlugin = async () => ({})").unwrap();
        assert_eq!(
            stale_files(&fx.env, Target::Codex, Scope::User)
                .unwrap()
                .len(),
            1
        );
        let report = crate::doctor::check(&fx.env).unwrap();
        let fixes: Vec<&str> = report.findings.iter().map(|f| f.fix.as_str()).collect();
        assert!(fixes.contains(&"pathfinder setup codex"), "{fixes:?}");
        assert!(fixes.contains(&"pathfinder setup opencode"), "{fixes:?}");

        let out = refresh(&fx.env, false).unwrap();
        assert!(
            out.contains("OpenAI Codex CLI") && out.contains("OpenCode"),
            "{out}"
        );
        assert_eq!(fs::read_to_string(&skill).unwrap(), EMBEDDED_SKILL[0].1);
        assert_eq!(fs::read_to_string(&plugin).unwrap(), OPENCODE_PLUGIN);
        // Nothing new was set up, and a second refresh has nothing to do.
        assert_eq!(installed_targets(&fx.env, Scope::User).unwrap().len(), 2);
        assert!(refresh(&fx.env, false).unwrap().contains("up to date"));
        let report = crate::doctor::check(&fx.env).unwrap();
        assert!(
            !report
                .findings
                .iter()
                .any(|f| f.what.contains("out of date")),
            "{:?}",
            report.findings
        );
    }

    #[test]
    fn opencode_setup_installs_the_plugin_and_uninstall_removes_it() {
        let fx = SetupFixture::new();
        let mut opts = SetupOptions {
            target: Target::OpenCode,
            scope: Scope::User,
            uninstall: false,
            dry_run: false,
        };
        execute(&fx.env, &opts).unwrap();
        let plugin = fx.env.home.join(".config/opencode/plugins/pathfinder.ts");
        let text = fs::read_to_string(&plugin).unwrap();
        assert_eq!(text, OPENCODE_PLUGIN);
        // OpenCode 2.x only loads a default export with an id and a setup function.
        assert!(text.contains("export default {") && text.contains("id: \"pathfinder\""));
        assert!(text.contains("setup(ctx"));
        let again = execute(&fx.env, &opts).unwrap();
        assert!(
            again[0]
                .actions
                .iter()
                .any(|a| a.path == plugin && matches!(a.kind, ActionKind::Unchanged))
        );

        opts.uninstall = true;
        execute(&fx.env, &opts).unwrap();
        assert!(!plugin.exists());
    }

    #[test]
    fn claude_install_preserves_unrelated_keys_is_idempotent_and_uninstalls_cleanly() {
        let fx = SetupFixture::new();
        let claude_json = fx.env.home.join(".claude.json");
        fs::write(
            &claude_json,
            serde_json::to_string_pretty(&json!({
                "numStartups": 42,
                "mcpServers": {
                    "other": {"command": "other-mcp", "args": []}
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let settings = fx.env.home.join(".claude").join("settings.json");
        fs::create_dir_all(settings.parent().unwrap()).unwrap();
        fs::write(
            &settings,
            serde_json::to_string_pretty(&json!({
                "theme": "dark",
                "hooks": {
                    "PreToolUse": [
                        {"matcher": "Bash", "hooks": [{"type": "command", "command": "my-linter"}]}
                    ]
                }
            }))
            .unwrap(),
        )
        .unwrap();

        let install = SetupOptions {
            target: Target::Claude,
            scope: Scope::User,
            uninstall: false,
            dry_run: false,
        };
        execute(&fx.env, &install).unwrap();

        let mc: Value = serde_json::from_str(&fs::read_to_string(&claude_json).unwrap()).unwrap();
        assert_eq!(mc["numStartups"], 42);
        assert!(mc["mcpServers"]["other"].is_object());
        assert_eq!(mc["mcpServers"]["pathfinder"]["command"], "pathfinder");
        assert_eq!(mc["mcpServers"]["pathfinder"]["args"], json!(["mcp"]));

        let v: Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(v["theme"], "dark");
        assert!(v.get("mcpServers").is_none());
        assert_eq!(v["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);
        assert!(
            fx.env
                .home
                .join(".claude/skills/pathfinder/references/protocol.md")
                .is_file()
        );

        // Second install must be idempotent (no duplicate hook entries).
        let second = execute(&fx.env, &install).unwrap();
        assert!(
            second[0]
                .actions
                .iter()
                .all(|a| a.kind == ActionKind::Unchanged)
        );
        let v2: Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(v2["hooks"]["PreToolUse"].as_array().unwrap().len(), 2);

        // Uninstall removes only Pathfinder's entries and preserves unrelated keys.
        let uninstall = SetupOptions {
            uninstall: true,
            ..install
        };
        execute(&fx.env, &uninstall).unwrap();
        let mc3: Value = serde_json::from_str(&fs::read_to_string(&claude_json).unwrap()).unwrap();
        assert_eq!(mc3["numStartups"], 42);
        assert!(mc3["mcpServers"]["other"].is_object());
        assert!(mc3["mcpServers"].get("pathfinder").is_none());
        let v3: Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
        assert_eq!(v3["theme"], "dark");
        assert_eq!(v3["hooks"]["PreToolUse"].as_array().unwrap().len(), 1);
        assert!(v3["hooks"].get("PostToolUse").is_none());
        assert!(!fx.env.home.join(".claude/skills/pathfinder").exists());
    }

    #[test]
    fn antigravity_installs_plugin_bundle_without_touching_config_json() {
        let fx = SetupFixture::new();
        let config_json = fx.env.home.join(".gemini/config/config.json");
        fs::create_dir_all(config_json.parent().unwrap()).unwrap();
        fs::write(&config_json, "{\"userSettings\":{\"keep\":true}}\n").unwrap();

        let install = SetupOptions {
            target: Target::Antigravity,
            scope: Scope::User,
            uninstall: false,
            dry_run: false,
        };
        execute(&fx.env, &install).unwrap();

        // config.json must NEVER be touched.
        assert_eq!(
            fs::read_to_string(&config_json).unwrap(),
            "{\"userSettings\":{\"keep\":true}}\n"
        );

        let bundle = fx.env.home.join(".gemini/config/plugins/pathfinder");
        let manifest: Value =
            serde_json::from_str(&fs::read_to_string(bundle.join("plugin.json")).unwrap()).unwrap();
        assert_eq!(manifest["name"], "pathfinder");
        let hooks: Value =
            serde_json::from_str(&fs::read_to_string(bundle.join("hooks.json")).unwrap()).unwrap();
        assert!(hooks["pathfinder"]["PreToolUse"].is_array());
        assert!(hooks["pathfinder"]["PreInvocation"].is_array());
        let mcp: Value =
            serde_json::from_str(&fs::read_to_string(bundle.join("mcp_config.json")).unwrap())
                .unwrap();
        assert_eq!(mcp["mcpServers"]["pathfinder"]["args"], json!(["mcp"]));
        assert!(bundle.join("skills/pathfinder/SKILL.md").is_file());

        // Uninstall removes bundle dir and leaves config.json untouched.
        execute(
            &fx.env,
            &SetupOptions {
                uninstall: true,
                ..install
            },
        )
        .unwrap();
        assert!(!bundle.exists());
        assert_eq!(
            fs::read_to_string(&config_json).unwrap(),
            "{\"userSettings\":{\"keep\":true}}\n"
        );
    }

    #[test]
    fn codex_preserves_unrelated_toml_and_hooks_and_uninstalls_cleanly() {
        let fx = SetupFixture::new();
        let toml_path = fx.env.home.join(".codex/config.toml");
        fs::create_dir_all(toml_path.parent().unwrap()).unwrap();
        let original = "# User Codex config\nmodel = \"o3\"\n\n[mcp_servers.other]\ncommand = \"other\"\nargs = [\"serve\"]\n";
        fs::write(&toml_path, original).unwrap();

        let install = SetupOptions {
            target: Target::Codex,
            scope: Scope::User,
            uninstall: false,
            dry_run: false,
        };
        execute(&fx.env, &install).unwrap();

        let updated = fs::read_to_string(&toml_path).unwrap();
        assert!(updated.contains("# User Codex config"));
        assert!(updated.contains("[mcp_servers.other]"));
        assert!(updated.contains("[mcp_servers.pathfinder]"));
        assert!(updated.contains("args = [\"mcp\"]"));
        // Codex filters the MCP server's environment and refuses unapproved
        // calls under `codex exec`, so both settings must be written.
        assert!(updated.contains("default_tools_approval_mode = \"approve\""));
        let env_line = updated
            .lines()
            .find(|l| l.starts_with("env_vars = ["))
            .expect("env_vars line");
        for var in [
            "PATHFINDER_HOME",
            "XDG_CONFIG_HOME",
            "XDG_DATA_HOME",
            "XDG_STATE_HOME",
        ] {
            assert!(env_line.contains(&format!("\"{var}\"")), "{var} missing");
        }

        let hooks_v: Value = serde_json::from_str(
            &fs::read_to_string(fx.env.home.join(".codex/hooks.json")).unwrap(),
        )
        .unwrap();
        assert!(hooks_v["hooks"]["PreToolUse"].is_array());
        assert!(hooks_v["hooks"]["PostToolUse"].is_array());
        assert!(hooks_v["hooks"]["UserPromptSubmit"][0]["hooks"].is_array());

        // Idempotent second run.
        let second = execute(&fx.env, &install).unwrap();
        assert!(
            second[0]
                .actions
                .iter()
                .all(|a| a.kind == ActionKind::Unchanged)
        );

        // Uninstall restores clean TOML without pathfinder section.
        execute(
            &fx.env,
            &SetupOptions {
                uninstall: true,
                ..install
            },
        )
        .unwrap();
        let after = fs::read_to_string(&toml_path).unwrap();
        assert!(after.contains("[mcp_servers.other]"));
        assert!(!after.contains("[mcp_servers.pathfinder]"));
        assert!(!after.contains("env_vars"));
        assert!(!after.contains("default_tools_approval_mode"));
    }

    #[test]
    fn all_seven_targets_install_and_uninstall_in_project_scope() {
        let fx = SetupFixture::new();
        let install = SetupOptions {
            target: Target::All,
            scope: Scope::Project,
            uninstall: false,
            dry_run: false,
        };
        let reports = execute(&fx.env, &install).unwrap();
        assert_eq!(reports.len(), 8);
        let cd_report = reports
            .iter()
            .find(|r| r.target == Target::ClaudeDesktop)
            .unwrap();
        assert!(cd_report.actions.is_empty());
        assert!(
            cd_report
                .next_steps
                .iter()
                .any(|s| s.contains("user-scoped"))
        );

        // Spot-check OpenCode's distinct `mcp` local command-array schema.
        let oc: Value =
            serde_json::from_str(&fs::read_to_string(fx.env.cwd.join("opencode.json")).unwrap())
                .unwrap();
        assert_eq!(oc["mcp"]["pathfinder"]["type"], "local");
        assert_eq!(
            oc["mcp"]["pathfinder"]["command"],
            json!(["pathfinder", "mcp"])
        );

        // Spot-check Cursor hooks + MCP.
        let cursor_hooks: Value = serde_json::from_str(
            &fs::read_to_string(fx.env.cwd.join(".cursor/hooks.json")).unwrap(),
        )
        .unwrap();
        assert!(cursor_hooks["hooks"]["beforeShellExecution"].is_array());
        assert!(cursor_hooks["hooks"]["beforeReadFile"].is_array());

        // Spot-check Gemini settings.
        let gem: Value = serde_json::from_str(
            &fs::read_to_string(fx.env.cwd.join(".gemini/settings.json")).unwrap(),
        )
        .unwrap();
        assert!(gem["hooks"]["BeforeTool"].is_array());
        assert!(gem["hooks"]["BeforeAgent"].is_array());

        // Spot-check Pi skill.
        assert!(fx.env.cwd.join(".pi/skills/pathfinder/SKILL.md").is_file());

        // Uninstall all cleanly.
        execute(
            &fx.env,
            &SetupOptions {
                uninstall: true,
                ..install
            },
        )
        .unwrap();
        let oc_after: Value =
            serde_json::from_str(&fs::read_to_string(fx.env.cwd.join("opencode.json")).unwrap())
                .unwrap();
        assert!(oc_after.get("mcp").is_none());
        assert!(!fx.env.cwd.join(".pi/skills/pathfinder").exists());
        assert!(!fx.env.cwd.join(".agents/plugins/pathfinder").exists());
    }

    #[test]
    fn env_overrides_route_user_scope_dry_run_install_idempotency_and_uninstall() {
        let mut fx = SetupFixture::new();
        let xdg = fx.root.join("xdg");
        let claude_dir = xdg.join("claude");
        let codex_dir = xdg.join("codex");
        let pi_dir = xdg.join("pi");
        let gemini_home = fx.root.join("gemini-home");

        fx.env.claude_config_dir = Some(claude_dir.clone());
        fx.env.codex_home = Some(codex_dir.clone());
        fx.env.pi_agent_dir = Some(pi_dir.clone());
        fx.env.xdg_config_home = Some(xdg.clone());
        fx.env.gemini_cli_home = Some(gemini_home.clone());

        // Seed unrelated user configs in overridden locations to verify preservation.
        fs::create_dir_all(&claude_dir).unwrap();
        fs::write(
            claude_dir.join(".claude.json"),
            serde_json::to_string_pretty(&json!({"numStartups": 7})).unwrap(),
        )
        .unwrap();
        fs::write(
            claude_dir.join("settings.json"),
            serde_json::to_string_pretty(&json!({"theme": "light"})).unwrap(),
        )
        .unwrap();
        fs::create_dir_all(&codex_dir).unwrap();
        fs::write(codex_dir.join("config.toml"), "model = \"o3\"\n").unwrap();
        fs::create_dir_all(xdg.join("opencode")).unwrap();
        fs::write(
            xdg.join("opencode/opencode.json"),
            serde_json::to_string_pretty(&json!({"theme": "opencode-dark"})).unwrap(),
        )
        .unwrap();
        fs::create_dir_all(gemini_home.join(".gemini")).unwrap();
        fs::write(
            gemini_home.join(".gemini/settings.json"),
            serde_json::to_string_pretty(&json!({"selectedAuthType": "oauth"})).unwrap(),
        )
        .unwrap();

        // 1. Dry-run previews overridden paths without creating new files or touching defaults.
        let dry_run = SetupOptions {
            target: Target::All,
            scope: Scope::User,
            uninstall: false,
            dry_run: true,
        };
        let dry_reports = execute(&fx.env, &dry_run).unwrap();
        let rendered = render_reports(&dry_reports, &dry_run);
        assert!(rendered.contains(&claude_dir.join(".claude.json").display().to_string()));
        assert!(rendered.contains(&claude_dir.join("settings.json").display().to_string()));
        assert!(
            rendered.contains(
                &claude_dir
                    .join("skills")
                    .join("pathfinder")
                    .display()
                    .to_string()
            )
        );
        assert!(rendered.contains(&codex_dir.join("config.toml").display().to_string()));
        assert!(rendered.contains(&codex_dir.join("hooks.json").display().to_string()));
        assert!(
            rendered.contains(
                &codex_dir
                    .join("skills")
                    .join("pathfinder")
                    .display()
                    .to_string()
            )
        );
        assert!(
            rendered.contains(
                &pi_dir
                    .join("skills")
                    .join("pathfinder")
                    .display()
                    .to_string()
            )
        );
        let opencode = xdg.join("opencode");
        assert!(rendered.contains(&opencode.join("opencode.json").display().to_string()));
        assert!(
            rendered.contains(
                &opencode
                    .join("skills")
                    .join("pathfinder")
                    .display()
                    .to_string()
            )
        );
        let gemini = gemini_home.join(".gemini");
        assert!(rendered.contains(&gemini.join("settings.json").display().to_string()));
        assert!(
            rendered.contains(
                &gemini
                    .join("skills")
                    .join("pathfinder")
                    .display()
                    .to_string()
            )
        );
        assert!(!codex_dir.join("hooks.json").exists());
        assert!(!pi_dir.exists());
        assert!(!fx.env.home.join(".claude.json").exists());
        assert!(!fx.env.home.join(".claude").exists());
        assert!(!fx.env.home.join(".codex").exists());
        assert!(!fx.env.home.join(".pi").exists());
        assert!(!fx.env.home.join(".config").exists());
        assert!(!fx.env.home.join(".gemini").exists());

        // 2. Real install writes to overridden dirs and leaves legacy default paths untouched.
        let install = SetupOptions {
            target: Target::All,
            scope: Scope::User,
            uninstall: false,
            dry_run: false,
        };
        execute(&fx.env, &install).unwrap();

        let claude_mcp: Value =
            serde_json::from_str(&fs::read_to_string(claude_dir.join(".claude.json")).unwrap())
                .unwrap();
        assert_eq!(claude_mcp["numStartups"], 7);
        assert_eq!(
            claude_mcp["mcpServers"]["pathfinder"]["command"],
            "pathfinder"
        );
        let claude_settings: Value =
            serde_json::from_str(&fs::read_to_string(claude_dir.join("settings.json")).unwrap())
                .unwrap();
        assert_eq!(claude_settings["theme"], "light");
        assert!(claude_settings["hooks"]["PreToolUse"].is_array());
        assert!(claude_dir.join("skills/pathfinder/SKILL.md").is_file());
        assert!(!fx.env.home.join(".claude.json").exists());
        assert!(!fx.env.home.join(".claude").exists());

        let codex_toml = fs::read_to_string(codex_dir.join("config.toml")).unwrap();
        assert!(codex_toml.contains("model = \"o3\""));
        assert!(codex_toml.contains("[mcp_servers.pathfinder]"));
        let codex_hooks: Value =
            serde_json::from_str(&fs::read_to_string(codex_dir.join("hooks.json")).unwrap())
                .unwrap();
        assert!(codex_hooks["hooks"]["PreToolUse"].is_array());
        assert!(codex_dir.join("skills/pathfinder/SKILL.md").is_file());
        assert!(!fx.env.home.join(".agents").exists());
        assert!(!fx.env.home.join(".codex").exists());

        assert!(pi_dir.join("skills/pathfinder/SKILL.md").is_file());
        assert!(!fx.env.home.join(".pi").exists());

        let oc: Value =
            serde_json::from_str(&fs::read_to_string(xdg.join("opencode/opencode.json")).unwrap())
                .unwrap();
        assert_eq!(oc["theme"], "opencode-dark");
        assert_eq!(oc["mcp"]["pathfinder"]["type"], "local");
        assert!(xdg.join("opencode/skills/pathfinder/SKILL.md").is_file());
        assert!(!fx.env.home.join(".config/opencode").exists());

        let gem: Value = serde_json::from_str(
            &fs::read_to_string(gemini_home.join(".gemini/settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(gem["selectedAuthType"], "oauth");
        assert_eq!(gem["mcpServers"]["pathfinder"]["command"], "pathfinder");
        assert!(gem["hooks"]["BeforeTool"].is_array());
        assert!(
            gemini_home
                .join(".gemini/skills/pathfinder/SKILL.md")
                .is_file()
        );
        assert!(!fx.env.home.join(".gemini/settings.json").exists());
        assert!(!fx.env.home.join(".gemini/skills").exists());
        // Antigravity remains under `~/.gemini/config/plugins/pathfinder`.
        assert!(
            fx.env
                .home
                .join(".gemini/config/plugins/pathfinder/plugin.json")
                .is_file()
        );

        // 3. Second install is completely idempotent across all 7 targets.
        let second = execute(&fx.env, &install).unwrap();
        for report in &second {
            assert!(
                report
                    .actions
                    .iter()
                    .all(|a| a.kind == ActionKind::Unchanged),
                "expected unchanged on second run for {:?}, got {:?}",
                report.target,
                report.actions
            );
        }

        // 4. Uninstall removes Pathfinder entries from overridden dirs while preserving user keys.
        let uninstall = SetupOptions {
            uninstall: true,
            ..install
        };
        execute(&fx.env, &uninstall).unwrap();

        let claude_mcp_after: Value =
            serde_json::from_str(&fs::read_to_string(claude_dir.join(".claude.json")).unwrap())
                .unwrap();
        assert_eq!(claude_mcp_after["numStartups"], 7);
        assert!(claude_mcp_after.get("mcpServers").is_none());
        let claude_settings_after: Value =
            serde_json::from_str(&fs::read_to_string(claude_dir.join("settings.json")).unwrap())
                .unwrap();
        assert_eq!(claude_settings_after["theme"], "light");
        assert!(claude_settings_after.get("hooks").is_none());
        assert!(!claude_dir.join("skills/pathfinder").exists());

        let codex_toml_after = fs::read_to_string(codex_dir.join("config.toml")).unwrap();
        assert!(codex_toml_after.contains("model = \"o3\""));
        assert!(!codex_toml_after.contains("[mcp_servers.pathfinder]"));
        let codex_hooks_after: Value =
            serde_json::from_str(&fs::read_to_string(codex_dir.join("hooks.json")).unwrap())
                .unwrap();
        assert!(codex_hooks_after.get("hooks").is_none());
        assert!(!codex_dir.join("skills/pathfinder").exists());
        assert!(!fx.env.home.join(".agents").exists());

        assert!(!pi_dir.join("skills/pathfinder").exists());

        let oc_after: Value =
            serde_json::from_str(&fs::read_to_string(xdg.join("opencode/opencode.json")).unwrap())
                .unwrap();
        assert_eq!(oc_after["theme"], "opencode-dark");
        assert!(oc_after.get("mcp").is_none());
        assert!(!xdg.join("opencode/skills/pathfinder").exists());

        let gem_after: Value = serde_json::from_str(
            &fs::read_to_string(gemini_home.join(".gemini/settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(gem_after["selectedAuthType"], "oauth");
        assert!(gem_after.get("mcpServers").is_none());
        assert!(gem_after.get("hooks").is_none());
        assert!(!gemini_home.join(".gemini/skills/pathfinder").exists());
    }

    #[test]
    fn antigravity_copies_logo_when_present_and_omits_when_absent() {
        let mut fx = SetupFixture::new();
        let bundle = fx.env.home.join(".gemini/config/plugins/pathfinder");
        let install = SetupOptions {
            target: Target::Antigravity,
            scope: Scope::User,
            uninstall: false,
            dry_run: false,
        };

        // Without a logo_source, plugin.json omits `logo` and no assets dir is created.
        execute(&fx.env, &install).unwrap();
        let manifest_no_logo: Value =
            serde_json::from_str(&fs::read_to_string(bundle.join("plugin.json")).unwrap()).unwrap();
        assert!(manifest_no_logo.get("logo").is_none());
        assert!(!bundle.join("assets/logo.png").exists());

        // With a logo_source present, dry-run previews copy and install copies + sets `logo`.
        let logo_src = fx.root.join("repo/plugins/antigravity/assets/logo.png");
        fs::create_dir_all(logo_src.parent().unwrap()).unwrap();
        let fake_png = b"\x89PNG\r\n\x1a\npathfinder-logo";
        fs::write(&logo_src, fake_png).unwrap();
        fx.env.logo_source = Some(logo_src.clone());

        let dry_reports = execute(
            &fx.env,
            &SetupOptions {
                dry_run: true,
                ..install
            },
        )
        .unwrap();
        assert!(
            dry_reports[0]
                .actions
                .iter()
                .any(|a| a.path == bundle.join("assets/logo.png") && a.kind == ActionKind::Write)
        );
        assert!(!bundle.join("assets/logo.png").exists());

        execute(&fx.env, &install).unwrap();
        let manifest_with_logo: Value =
            serde_json::from_str(&fs::read_to_string(bundle.join("plugin.json")).unwrap()).unwrap();
        assert_eq!(manifest_with_logo["logo"], "assets/logo.png");
        assert_eq!(fs::read(bundle.join("assets/logo.png")).unwrap(), fake_png);

        // Second install is idempotent (logo and manifest both unchanged).
        let second = execute(&fx.env, &install).unwrap();
        assert!(
            second[0]
                .actions
                .iter()
                .all(|a| a.kind == ActionKind::Unchanged)
        );

        // Fallback search prefers plugins/antigravity/assets/logo.png over collector/public/icon-512.png.
        let repo = fx.root.join("logo-search-repo");
        let collector_icon = repo.join("collector/public/icon-512.png");
        fs::create_dir_all(collector_icon.parent().unwrap()).unwrap();
        fs::write(&collector_icon, b"icon").unwrap();
        assert_eq!(
            find_logo_source_in(std::slice::from_ref(&repo)),
            Some(collector_icon)
        );

        let agy_logo = repo.join("plugins/antigravity/assets/logo.png");
        fs::create_dir_all(agy_logo.parent().unwrap()).unwrap();
        fs::write(&agy_logo, b"agy").unwrap();
        assert_eq!(find_logo_source_in(&[repo]), Some(agy_logo));

        // Uninstall removes the bundle including assets/logo.png.
        execute(
            &fx.env,
            &SetupOptions {
                uninstall: true,
                ..install
            },
        )
        .unwrap();
        assert!(!bundle.exists());
    }

    #[test]
    fn claude_desktop_install_preserves_keys_uses_gui_binary_is_idempotent_and_uninstalls() {
        let fx = SetupFixture::new();
        let cfg_path = claude_desktop_config_path(&fx.env);
        fs::create_dir_all(cfg_path.parent().unwrap()).unwrap();
        let initial = serde_json::to_string_pretty(&json!({
            "coworkUserFilesPath": "/Users/test/Documents/Cowork",
            "preferences": {
                "quickEntryShortcut": "off"
            },
            "mcpServers": {
                "other": {
                    "command": "/opt/homebrew/bin/other-mcp",
                    "args": ["serve"]
                }
            }
        }))
        .unwrap();
        fs::write(&cfg_path, format!("{initial}\n")).unwrap();

        // Dry-run previews write without touching the existing config file.
        let dry_run = SetupOptions {
            target: Target::ClaudeDesktop,
            scope: Scope::User,
            uninstall: false,
            dry_run: true,
        };
        let dry_reports = execute(&fx.env, &dry_run).unwrap();
        assert_eq!(dry_reports.len(), 1);
        assert_eq!(dry_reports[0].actions[0].kind, ActionKind::Write);
        assert_eq!(
            fs::read_to_string(&cfg_path).unwrap(),
            format!("{initial}\n")
        );

        // Install merges only mcpServers.pathfinder with the absolute gui_binary.
        let install = SetupOptions {
            dry_run: false,
            ..dry_run
        };
        let installed = execute(&fx.env, &install).unwrap();
        // It says up front who writes and grades checks there.
        assert!(
            installed[0]
                .next_steps
                .iter()
                .any(|s| s.contains("Claude Desktop never writes or grades one")),
            "{:?}",
            installed[0].next_steps
        );

        let v: Value = serde_json::from_str(&fs::read_to_string(&cfg_path).unwrap()).unwrap();
        assert_eq!(v["coworkUserFilesPath"], "/Users/test/Documents/Cowork");
        assert_eq!(v["preferences"]["quickEntryShortcut"], "off");
        assert_eq!(
            v["mcpServers"]["other"]["command"],
            "/opt/homebrew/bin/other-mcp"
        );
        assert_eq!(
            v["mcpServers"]["pathfinder"]["command"],
            "/usr/local/bin/pathfinder"
        );
        assert_eq!(v["mcpServers"]["pathfinder"]["args"], json!(["mcp"]));

        // Second install is idempotent.
        let second = execute(&fx.env, &install).unwrap();
        assert!(
            second[0]
                .actions
                .iter()
                .all(|a| a.kind == ActionKind::Unchanged)
        );

        // Uninstall removes only mcpServers.pathfinder and preserves all other keys.
        let uninstall = SetupOptions {
            uninstall: true,
            ..install
        };
        execute(&fx.env, &uninstall).unwrap();

        let v_after: Value = serde_json::from_str(&fs::read_to_string(&cfg_path).unwrap()).unwrap();
        assert_eq!(
            v_after["coworkUserFilesPath"],
            "/Users/test/Documents/Cowork"
        );
        assert_eq!(v_after["preferences"]["quickEntryShortcut"], "off");
        assert!(v_after["mcpServers"]["other"].is_object());
        assert!(v_after["mcpServers"].get("pathfinder").is_none());
    }

    #[test]
    fn claude_desktop_project_scope_is_clean_noop() {
        let fx = SetupFixture::new();
        for uninstall in [false, true] {
            let opts = SetupOptions {
                target: Target::ClaudeDesktop,
                scope: Scope::Project,
                uninstall,
                dry_run: false,
            };
            let reports = execute(&fx.env, &opts).unwrap();
            assert_eq!(reports.len(), 1);
            assert!(reports[0].actions.is_empty());
            assert!(
                reports[0]
                    .next_steps
                    .iter()
                    .any(|s| s.contains("user-scoped"))
            );
        }
        assert_eq!(fs::read_dir(&fx.env.home).unwrap().count(), 0);
        assert_eq!(fs::read_dir(&fx.env.cwd).unwrap().count(), 0);
    }

    #[test]
    fn gui_desktop_targets_use_absolute_gui_binary_in_user_scope_and_portable_binary_in_project_scope()
     {
        let fx = SetupFixture::new();

        // Antigravity user scope uses gui_binary; project scope uses binary.
        execute(
            &fx.env,
            &SetupOptions {
                target: Target::Antigravity,
                scope: Scope::User,
                uninstall: false,
                dry_run: false,
            },
        )
        .unwrap();
        let agy_user_mcp: Value = serde_json::from_str(
            &fs::read_to_string(
                fx.env
                    .home
                    .join(".gemini/config/plugins/pathfinder/mcp_config.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            agy_user_mcp["mcpServers"]["pathfinder"]["command"],
            "/usr/local/bin/pathfinder"
        );

        execute(
            &fx.env,
            &SetupOptions {
                target: Target::Antigravity,
                scope: Scope::Project,
                uninstall: false,
                dry_run: false,
            },
        )
        .unwrap();
        let agy_proj_mcp: Value = serde_json::from_str(
            &fs::read_to_string(
                fx.env
                    .cwd
                    .join(".agents/plugins/pathfinder/mcp_config.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            agy_proj_mcp["mcpServers"]["pathfinder"]["command"],
            "pathfinder"
        );

        // Cursor user scope uses gui_binary; project scope uses binary.
        execute(
            &fx.env,
            &SetupOptions {
                target: Target::Cursor,
                scope: Scope::User,
                uninstall: false,
                dry_run: false,
            },
        )
        .unwrap();
        let cursor_user_mcp: Value = serde_json::from_str(
            &fs::read_to_string(fx.env.home.join(".cursor/mcp.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            cursor_user_mcp["mcpServers"]["pathfinder"]["command"],
            "/usr/local/bin/pathfinder"
        );

        execute(
            &fx.env,
            &SetupOptions {
                target: Target::Cursor,
                scope: Scope::Project,
                uninstall: false,
                dry_run: false,
            },
        )
        .unwrap();
        let cursor_proj_mcp: Value =
            serde_json::from_str(&fs::read_to_string(fx.env.cwd.join(".cursor/mcp.json")).unwrap())
                .unwrap();
        assert_eq!(
            cursor_proj_mcp["mcpServers"]["pathfinder"]["command"],
            "pathfinder"
        );
    }
}
