//! A thread you chose to share: its messages, with your folder and home
//! paths shortened, shown to you in full before anything is sent.

use std::path::Path;

use pathfinder_schema::SharedThread;
use serde_json::json;

/// Replaces the working folder with `.` and the home folder with `~`,
/// each as given and as the system resolves it (`/var` is `/private/var`
/// on macOS; a symlinked home).
pub fn scrub_paths(text: &str, cwd: &Path) -> String {
    let mut out = text.to_string();
    for cwd in spellings(cwd) {
        if cwd.len() > 1 {
            out = out.replace(&format!("{cwd}/"), "./").replace(&cwd, ".");
        }
    }
    if let Some(home) = crate::paths::home() {
        for home in spellings(&home) {
            if home.len() > 1 {
                out = out.replace(&home, "~");
            }
        }
    }
    out
}

/// Replaces strings that look like keys, tokens or private keys with
/// `[redacted]`: provider keys (`sk-…`, `ghp_…`, `xoxb-…`, `AKIA…`,
/// `AIza…`), bearer tokens, JWTs, PEM private keys, and the value after
/// `api_key=`, `token:` or `password=`. For session histories, which carry
/// content; a best effort, not a guarantee.
pub fn redact_secrets(text: &str) -> String {
    use std::sync::LazyLock;
    static PATTERNS: LazyLock<Vec<(regex::Regex, &'static str)>> = LazyLock::new(|| {
        [
            (
                r"-----BEGIN [A-Z ]*PRIVATE KEY-----[\s\S]*?-----END [A-Z ]*PRIVATE KEY-----",
                "[redacted]",
            ),
            (r"\bsk-[A-Za-z0-9_\-]{16,}", "[redacted]"),
            (r"\bgh[pousr]_[A-Za-z0-9]{20,}", "[redacted]"),
            (r"\bgithub_pat_[A-Za-z0-9_]{20,}", "[redacted]"),
            (r"\bxox[abprs]-[A-Za-z0-9\-]{10,}", "[redacted]"),
            (r"\bAKIA[0-9A-Z]{16}\b", "[redacted]"),
            (r"\bAIza[0-9A-Za-z_\-]{35}", "[redacted]"),
            (
                r"\beyJ[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}",
                "[redacted]",
            ),
            (r"(?i)\b(bearer\s+)[A-Za-z0-9._~+/=\-]{16,}", "${1}[redacted]"),
            (
                r#"(?i)((?:api[_-]?key|access[_-]?token|auth[_-]?token|client[_-]?secret|secret[_-]?key|token|password|passwd)\s*["']?\s*[:=]\s*["']?)[^\s"',;]{6,}"#,
                "${1}[redacted]",
            ),
        ]
        .into_iter()
        .filter_map(|(re, with)| regex::Regex::new(re).ok().map(|re| (re, with)))
        .collect()
    });
    let mut out = text.to_string();
    for (re, with) in PATTERNS.iter() {
        if re.is_match(&out) {
            out = re.replace_all(&out, *with).into_owned();
        }
    }
    out
}

/// A path as given and as resolved, longest first (so a resolved path
/// that contains the given one is replaced whole).
fn spellings(p: &Path) -> Vec<String> {
    let mut all = vec![p.display().to_string()];
    if let Ok(real) = dunce::canonicalize(p) {
        all.push(real.display().to_string());
    }
    // A resolved macOS path (`/private/var/…`) is also written without
    // `/private` by tools that were given the short spelling.
    let short: Vec<String> = all
        .iter()
        .filter_map(|s| s.strip_prefix("/private/").map(|rest| format!("/{rest}")))
        .collect();
    all.extend(short);
    all.sort_by_key(|s| std::cmp::Reverse(s.len()));
    all.dedup();
    all
}

/// The thread to send: (role, text) pairs, paths scrubbed.
pub fn thread(id: &str, turns: &[(String, String)], cwd: &Path, note: &str) -> SharedThread {
    let messages: Vec<_> = turns
        .iter()
        .map(|(role, text)| json!({ "role": role, "text": scrub_paths(text, cwd) }))
        .collect();
    SharedThread {
        id: id.to_string(),
        app: env!("CARGO_PKG_VERSION").to_string(),
        note: scrub_paths(note.trim(), cwd),
        transcript: json!(messages),
    }
}

/// What the preview shows: exactly the text that will be sent.
pub fn preview(thread: &SharedThread) -> Vec<String> {
    let mut lines = Vec::new();
    if !thread.note.is_empty() {
        lines.push(format!("Your note: {}", thread.note));
        lines.push(String::new());
    }
    for m in thread.transcript.as_array().into_iter().flatten() {
        let who = match m["role"].as_str() {
            Some("user") => "You",
            _ => "Pathfinder",
        };
        lines.push(format!("{who}:"));
        for l in m["text"].as_str().unwrap_or("").lines() {
            lines.push(format!("  {l}"));
        }
        lines.push(String::new());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_shortened() {
        let cwd = Path::new("/Users/someone/Uni/EET");
        assert_eq!(
            scrub_paths(
                "see /Users/someone/Uni/EET/notes/ch3.pdf and /Users/someone/Uni/EET",
                cwd
            ),
            "see ./notes/ch3.pdf and ."
        );
    }

    #[test]
    fn secrets_are_redacted() {
        let text = "key sk-ant-api03-ABCDEFGHIJKLMNOPQRSTUV and OPENAI_API_KEY=abcdef123456, \
                    Authorization: Bearer abcdefghijklmnopqrstuvwxyz, ghp_abcdefghijklmnopqrstuvwxyz0123, \
                    password: hunter2hunter2";
        let out = redact_secrets(text);
        for leaked in [
            "sk-ant-api03",
            "abcdef123456",
            "abcdefghijklmnopqrstuvwxyz",
            "ghp_",
            "hunter2",
        ] {
            assert!(!out.contains(leaked), "{leaked} in {out}");
        }
        assert!(out.contains("Bearer [redacted]"), "{out}");
        assert_eq!(
            redact_secrets("an ordinary sentence about tokens"),
            "an ordinary sentence about tokens"
        );
    }

    #[test]
    fn the_preview_shows_every_message() {
        let t = thread(
            "0b5d0f7e-6c2a-4b8e-9f00-1a2b3c4d5e6f",
            &[
                ("user".into(), "hi\nthere".into()),
                ("assistant".into(), "hello".into()),
            ],
            Path::new("/tmp/x"),
            "odd reply",
        );
        let p = preview(&t);
        assert!(p.contains(&"  there".to_string()));
        assert!(p.contains(&"Pathfinder:".to_string()));
        assert_eq!(p[0], "Your note: odd reply");
    }
}
