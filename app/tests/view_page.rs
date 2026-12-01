//! The session view page's script, run with Node against a fake MCP Apps
//! host (tests/fixtures/view_page.js). Skipped where `node` isn't
//! installed, except on GitHub-hosted runners.

use std::path::Path;
use std::process::Command;

#[test]
fn the_view_page_talks_to_its_host_and_renders_the_session() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = match Command::new("node")
        .arg(root.join("tests/fixtures/view_page.js"))
        .arg(root.join("src/mcp_view.html"))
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
