//! `pathfinder doctor`: is every harness Pathfinder is set up for on this version?
//!
//! `pathfinder setup` is the single source of truth for what an install looks
//! like, so the checks reuse it: an uninstall dry run says which harnesses are
//! set up, and an install dry run says which of their files (skill, plugin,
//! hooks, MCP entry) differ from what this binary would write. On top of that
//! it looks for an older `pathfinder` earlier on `PATH`, which a harness would
//! start instead of this one, and names the database in use.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Result, bail};

use crate::setup::{self, Scope, SetupEnv, Target};

/// One problem and the command that fixes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    pub what: String,
    pub fix: String,
}

/// What a check of one machine found, ready to print.
#[derive(Debug, Default)]
pub struct Report {
    pub lines: Vec<String>,
    pub findings: Vec<Finding>,
    /// Harnesses set up, user and project scope together.
    pub set_up: u32,
    /// Of those, how many have files that differ from this version.
    pub stale: u32,
    /// Whether an older `pathfinder` comes first on PATH.
    pub old_binary: bool,
}

/// `pathfinder doctor`.
pub fn run(args: &[String]) -> Result<()> {
    if args
        .iter()
        .any(|a| matches!(a.as_str(), "help" | "--help" | "-h"))
    {
        println!(
            "Usage: pathfinder doctor\n\nChecks that every harness Pathfinder is set up for (user scope, and project scope in this folder) has this version's skill, plugin, hooks and MCP entry, that no older `pathfinder` comes first on PATH, and shows the database in use."
        );
        return Ok(());
    }
    let env = SetupEnv::detect()?;
    let report = check(&env)?;
    // Counted (queued, never sent from here) if you share usage events:
    // only how many of each finding, never which files or where.
    if crate::telemetry::init_quick(
        &crate::config::Config::load().db_path,
        std::time::Duration::from_millis(500),
    ) {
        crate::telemetry::emit(pathfinder_schema::Event::Doctor {
            set_up: report.set_up,
            stale: report.stale,
            old_binary: u32::from(report.old_binary),
        });
    }
    for line in &report.lines {
        println!("{line}");
    }
    if report.findings.is_empty() {
        println!("\nNo problems found.");
        return Ok(());
    }
    println!("\nTo fix:");
    let mut fixes: Vec<&str> = report.findings.iter().map(|f| f.fix.as_str()).collect();
    fixes.dedup();
    for fix in fixes {
        println!("  {fix}");
    }
    bail!(
        "{} problem{} found",
        report.findings.len(),
        if report.findings.len() == 1 { "" } else { "s" }
    )
}

/// Runs every check against `env` without changing anything.
pub fn check(env: &SetupEnv) -> Result<Report> {
    let mut r = Report::default();
    let version = env!("CARGO_PKG_VERSION");
    let exe = env::current_exe()
        .ok()
        .and_then(|p| dunce::canonicalize(p).ok());
    r.lines.push(format!(
        "Pathfinder {version}{}",
        exe.as_deref()
            .map(|p| format!(" ({})", p.display()))
            .unwrap_or_default()
    ));
    let db = crate::config::Config::load().db_path;
    r.lines.push(format!("Database: {}", db.display()));
    let backup = crate::paths::pre_projects_backup(&db);
    if backup.is_file() {
        r.lines.push(format!(
            "Database copy from before the update: {} (safe to delete; it keeps what the \
             database held then, threads deleted since included, until you delete it or run \
             `pathfinder data delete`)",
            backup.display()
        ));
    }

    if let (Some(exe), Some(on_path)) = (exe.as_deref(), first_on_path())
        && on_path != exe
        && let Some(v) = version_of(&on_path)
        && v != version
    {
        r.old_binary = true;
        r.findings.push(Finding {
            what: format!(
                "`pathfinder` on PATH is {v} at {}, so harnesses that run `pathfinder` start that one, not {version}",
                on_path.display()
            ),
            fix: format!("remove or update {}", on_path.display()),
        });
    }

    for (scope, scope_name, flag) in [
        (Scope::User, "user", ""),
        (Scope::Project, "this folder", " --scope project"),
    ] {
        let installed = setup::installed_targets(env, scope)?;
        if scope == Scope::User {
            let missing: Vec<&str> = Target::All
                .expand()
                .into_iter()
                .filter(|t| !installed.contains(t))
                .map(Target::label)
                .collect();
            if !missing.is_empty() {
                r.lines.push(format!("Not set up: {}", missing.join(", ")));
            }
        }
        for target in installed {
            r.set_up += 1;
            let stale = setup::stale_files(env, target, scope)?;
            if stale.is_empty() {
                r.lines
                    .push(format!("{} ({scope_name}): up to date", target.label()));
                continue;
            }
            r.lines.push(format!(
                "{} ({scope_name}): {} {} from {version}:",
                target.label(),
                if stale.len() == 1 {
                    "1 file".to_string()
                } else {
                    format!("{} files", stale.len())
                },
                if stale.len() == 1 {
                    "differs"
                } else {
                    "differ"
                }
            ));
            for a in &stale {
                r.lines.push(format!("  {}", tilde(&env.home, &a.path)));
            }
            r.stale += 1;
            r.findings.push(Finding {
                what: format!("{} ({scope_name}) is out of date", target.label()),
                fix: format!("pathfinder setup {}{flag}", cli_name(target)),
            });
        }
    }
    Ok(r)
}

fn cli_name(target: Target) -> &'static str {
    match target {
        Target::Claude => "claude",
        Target::ClaudeDesktop => "claude-desktop",
        Target::Antigravity => "antigravity",
        Target::Codex => "codex",
        Target::Gemini => "gemini",
        Target::Cursor => "cursor",
        Target::OpenCode => "opencode",
        Target::Pi => "pi",
        Target::All => "all",
    }
}

fn tilde(home: &Path, path: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

fn first_on_path() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "pathfinder.exe"
    } else {
        "pathfinder"
    };
    env::split_paths(&env::var_os("PATH")?)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
        .and_then(|p| dunce::canonicalize(p).ok())
}

/// `pathfinder --version` of another binary: "pathfinder 1.2.3" → "1.2.3".
fn version_of(bin: &Path) -> Option<String> {
    let out = Command::new(bin).arg("--version").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.split_whitespace().nth(1).map(str::to_string)
}
