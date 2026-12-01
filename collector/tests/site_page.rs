//! The site's home page (public/index.html): every file it links to is in
//! public/ and gets published by scripts/release.sh, and its script runs
//! (tests/fixtures/site_page.js, with Node; skipped where `node` isn't
//! installed, except on GitHub-hosted runners).

use std::fs;
use std::path::Path;
use std::process::Command;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// The site paths an attribute in the page points to, like `/icon-32.png`.
fn local_links(html: &str) -> Vec<String> {
    let mut out = Vec::new();
    for attr in ["href=\"/", "src=\"/", "poster=\"/"] {
        for (at, _) in html.match_indices(attr) {
            let rest = &html[at + attr.len() - 1..];
            let end = rest.find('"').expect("closing quote");
            out.push(rest[..end].to_string());
        }
    }
    out
}

/// The top-level files release.sh copies into the published folder.
fn published() -> Vec<String> {
    let script = fs::read_to_string(root().join("../scripts/release.sh")).unwrap();
    let line = script
        .lines()
        .find(|l| l.starts_with("for f in index.html "))
        .expect("release.sh's list of public files");
    line.trim_start_matches("for f in ")
        .trim_end_matches("; do")
        .split_whitespace()
        .map(String::from)
        .collect()
}

#[test]
fn every_file_the_home_page_links_to_is_published() {
    let html = fs::read_to_string(root().join("public/index.html")).unwrap();
    let links = local_links(&html);
    assert!(links.iter().any(|l| l == "/privacy/"), "{links:?}");
    let published = published();
    for link in links {
        let path = link.trim_start_matches('/');
        let file = if path.is_empty() || path.ends_with('/') {
            format!("{path}index.html")
        } else {
            path.to_string()
        };
        assert!(
            root().join("public").join(&file).is_file(),
            "{link} isn't in public/"
        );
        // release.sh copies privacy/ whole and the top-level files by name.
        assert!(
            file.starts_with("privacy/") || published.contains(&file),
            "{link} isn't published by scripts/release.sh"
        );
    }
}

#[test]
fn the_home_page_names_both_installers_and_they_are_published() {
    // The pipe is wrapped in a span that keeps it on one line; what you copy
    // or select is the command's text, without the tags.
    let html = fs::read_to_string(root().join("public/index.html"))
        .unwrap()
        .replace("<span class=\"pipe\">", "")
        .replace("</span></code>", "</code>");
    for command in [
        "curl -fsSL https://pathfinder.lprsrts.com/install.sh | sh",
        "irm https://pathfinder.lprsrts.com/install.ps1 | iex",
    ] {
        assert_eq!(
            html.matches(&format!("<code>{command}</code>")).count(),
            2,
            "{command}"
        );
    }
    let published = published();
    for file in ["install.sh", "install.ps1"] {
        assert!(published.iter().any(|f| f == file), "{file}");
        assert!(root().join("public").join(file).is_file(), "{file}");
    }
}

/// The page's top-level CSS rule for `selector`, like `.install code { ... }`.
/// Rules inside media queries are indented further, so they don't match.
fn css_rule<'a>(html: &'a str, selector: &str) -> &'a str {
    let start = html
        .find(&format!("\n  {selector} {{"))
        .unwrap_or_else(|| panic!("no rule for {selector}"));
    let rest = &html[start..];
    &rest[..rest.find('}').unwrap()]
}

#[test]
fn the_install_commands_wrap_instead_of_scrolling() {
    // A command cut off at the box's edge hides what gets piped into a
    // shell, and a scrolling box is a keyboard stop of its own (axe:
    // scrollable-region-focusable).
    // They break at spaces, and split a word only when it can't fit on a
    // line of its own: "anywhere" cut the address mid-word on phones.
    let html = fs::read_to_string(root().join("public/index.html")).unwrap();
    let pre = css_rule(&html, ".cmdrow pre");
    assert!(!pre.contains("overflow"), "{pre}");
    let code = css_rule(&html, ".cmdrow code");
    assert!(code.contains("white-space: pre-wrap"), "{code}");
    assert!(code.contains("overflow-wrap: break-word"), "{code}");
    assert!(!html.contains("overflow-wrap: anywhere"));
    // Every command on the page sits in a .cmdrow, so this rule is theirs.
    let commands = html.matches("<pre><code").count();
    let in_rows = html
        .matches("class=\"cmdrow\"><span class=\"label\">")
        .count()
        + html.matches("class=\"cmdrow\"><pre>").count();
    assert_eq!(commands, in_rows);
}

#[test]
fn the_privacy_notice_and_sign_in_keep_the_home_pages_column() {
    // The bar and the content sit in the same column on every page, so the
    // mark doesn't jump when you go from one to another.
    let home = fs::read_to_string(root().join("public/index.html")).unwrap();
    let privacy = fs::read_to_string(root().join("public/privacy/index.html")).unwrap();
    let sign_in = fs::read_to_string(root().join("src/api.rs")).unwrap();
    let column = ".wrap { max-width: 78rem; margin: 0 auto; padding: 0 var(--pad); }";
    let pad = "--pad: clamp(1.1rem, 4vw, 3rem);";
    for (page, html) in [("home", &home), ("privacy", &privacy)] {
        assert!(html.contains(column) && html.contains(pad), "{page}");
        assert!(html.contains("<header class=\"bar\">"), "{page}");
    }
    let doubled = column.replace('{', "{{").replace('}', "}}");
    assert!(
        sign_in.contains(&doubled) && sign_in.contains(pad),
        "sign-in"
    );
    assert!(sign_in.contains("<header class=\"bar\">"), "sign-in");
}

#[test]
fn every_anchor_on_the_home_page_has_its_target() {
    let html = fs::read_to_string(root().join("public/index.html")).unwrap();
    // Links from before the redesign may point at these.
    for kept in ["setup", "standalone"] {
        assert!(html.contains(&format!("id=\"{kept}\"")), "#{kept}");
    }
    for (at, _) in html.match_indices("href=\"#") {
        let rest = &html[at + "href=\"#".len()..];
        let id = &rest[..rest.find('"').unwrap()];
        assert!(
            html.contains(&format!("id=\"{id}\"")),
            "#{id} has no target"
        );
    }
}

#[test]
fn the_pages_load_nothing_from_other_sites() {
    // Fonts, scripts and images come from the site itself, so a visit
    // tells no one else about it. Links people click are fine.
    for page in ["public/index.html", "public/privacy/index.html"] {
        let html = fs::read_to_string(root().join(page)).unwrap();
        for loads in [
            "src=\"http",
            "poster=\"http",
            "url(http",
            "@import",
            "rel=\"stylesheet\"",
        ] {
            assert!(!html.contains(loads), "{page} has {loads}");
        }
    }
}

#[test]
fn the_home_page_script_draws_settles_and_rests() {
    let out = match Command::new("node")
        .arg(root().join("tests/fixtures/site_page.js"))
        .arg(root().join("public/index.html"))
        .output()
    {
        Ok(out) => out,
        Err(e) => {
            // GitHub's own runners ship Node, so there a missing node is a
            // broken setup, not a reason to skip.
            assert_ne!(
                std::env::var("RUNNER_ENVIRONMENT").as_deref(),
                Ok("github-hosted"),
                "can't run node: {e}"
            );
            eprintln!("skipped: can't run node ({e})");
            return;
        }
    };
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.trim_end().ends_with("ok"),
        "stdout:\n{stdout}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
