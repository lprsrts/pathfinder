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
    let html = fs::read_to_string(root().join("public/index.html")).unwrap();
    assert!(html.contains("curl -fsSL https://pathfinder.lprsrts.com/install.sh | sh"));
    assert!(html.contains("irm https://pathfinder.lprsrts.com/install.ps1 | iex"));
    let published = published();
    for file in ["install.sh", "install.ps1"] {
        assert!(published.iter().any(|f| f == file), "{file}");
        assert!(root().join("public").join(file).is_file(), "{file}");
    }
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
