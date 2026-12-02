//! The site's pages (public/index.html, public/privacy/ and the sign-in pages
//! in src/api.rs): every file the home page links to is in public/ and gets
//! published by scripts/release.sh, and nothing loads from other sites.

use std::fs;
use std::path::Path;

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
    for command in [
        "curl -fsSL https://pathfinder.lprsrts.com/install.sh | sh",
        "irm https://pathfinder.lprsrts.com/install.ps1 | iex",
    ] {
        assert_eq!(
            html.matches(&format!("<pre><code>{command}</code></pre>"))
                .count(),
            1,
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
    let pre = css_rule(&html, "pre");
    assert!(!pre.contains("overflow"), "{pre}");
    let code = css_rule(&html, "pre code");
    assert!(code.contains("white-space: pre-wrap"), "{code}");
    assert!(code.contains("overflow-wrap: break-word"), "{code}");
    assert!(!html.contains("overflow-wrap: anywhere"));
    // Every command on the page is a <pre><code>, so this rule is theirs.
    assert_eq!(html.matches("<pre>").count(), 2);
    assert_eq!(html.matches("<pre><code>").count(), 2);
}

#[test]
fn the_home_page_says_where_checks_run_and_who_sends_data() {
    let html = fs::read_to_string(root().join("public/index.html")).unwrap();
    // Claude Desktop is refused checks (no subagents to keep the answer key
    // apart), so the page mustn't let people expect them there.
    assert!(html.contains("checks of understanding don’t run there"));
    // The shared gate and sharing apply to the plugin in a harness too, not
    // only to the terminal app.
    let start = html.find("<h2>Your data</h2>").expect("data section");
    let section = &html[start..];
    let section = &section[..section.find("<p class=\"meta\">Built").unwrap()];
    let data = section
        .split("<p>")
        .find(|p| p.contains("shared gate"))
        .expect("a paragraph on the shared gate");
    let gate = &data[data.find("shared gate").unwrap()..];
    let gate = &gate[..gate.find("TypeSafe").expect("where the gate goes")];
    for who in ["terminal app", "harness"] {
        assert!(gate.contains(who), "{who}: {gate}");
    }
    assert!(!html.contains("terminal app’s gate check"));
    assert!(
        data.contains("only counts checks per person per day"),
        "{data}"
    );
    // Harness users can send bug reports too, with the command.
    assert!(data.contains("<code>pathfinder bug</code>"), "{data}");
}

#[test]
fn every_anchor_on_the_home_page_has_its_target() {
    let html = fs::read_to_string(root().join("public/index.html")).unwrap();
    // Links people already have may point at these.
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
    // tells no one else about it. Links people click are fine. The sign-in
    // pages are written in src/api.rs, with their quotes escaped.
    for page in [
        "public/index.html",
        "public/privacy/index.html",
        "src/api.rs",
    ] {
        let html = fs::read_to_string(root().join(page))
            .unwrap()
            .replace("\\\"", "\"")
            .replace('\'', "\"");
        for loads in [
            "src=\"http",
            "src=\"//",
            "srcset=\"http",
            "poster=\"http",
            "url(http",
            "url(\"http",
            "url(//",
            "@import",
            "fetch(\"http",
            "fetch(`http",
            "rel=\"stylesheet\"",
            "rel=\"preconnect\"",
            "rel=\"dns-prefetch\"",
            "rel=\"preload\"",
            "rel=\"prefetch\"",
            "rel=\"modulepreload\"",
        ] {
            assert!(!html.contains(loads), "{page} has {loads}");
        }
        // A <link> loads what it points to whatever order its attributes
        // come in, so none may point off the site.
        for (at, _) in html.match_indices("<link") {
            let tag = &html[at..at + html[at..].find('>').unwrap()];
            assert!(
                !tag.contains("=\"http") && !tag.contains("=\"//"),
                "{page} has {tag}"
            );
        }
    }
}
