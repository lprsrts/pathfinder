# Honesty Boundaries in Host Harnesses (§14)

Pathfinder's core thesis (`docs/theory.md` §9) is that *a model can propose; only the harness records*. When Pathfinder runs as a plugin inside another autonomous AI harness (Claude Code, Antigravity, Codex, Cursor, Gemini CLI, OpenCode, or Pi), the host owns the LLM loop, chat stream, and sandbox.

In keeping with `docs/theory.md` §14, this document states plainly what holds and what degrades compared to the standalone `pathfinder` terminal app.

## Guarantee Comparison

| Guarantee | Standalone `pathfinder` | Host Harness (`isolated_core` + hooks) | Host Harness (`host_subagent` + hooks) |
|---|---|---|---|
| **G1. No reasoning exposure / `/tell` tracking** | **Enforced** (code renders quotes; `/tell` marks `told` atomically) | **Degraded** (host LLM streams prose directly; `UserPromptSubmit` reminds, but cannot buffer or rewrite live tokens) | **Degraded** (same host-stream limit) |
| **G2. Verified verbatim quotes & PDF math repair** | **Enforced** (all source answers flow through `sources.rs` + `pdftext.rs`) | **Strong when tools used** (Rust verifies quotes/PDFs; host can still paraphrase on relay or call native file-read tools) | **Strong when tools used** |
| **G3. Role & secret separation (least view)** | **Enforced** (separate model calls, dropped thinking, OS-sandboxed DB) | **Strong for Examiner/Judge** (keys stay inside `pathfinder` binary; hooks block host reads of Pathfinder DB/config) | **Degraded** (depends on harness subagent isolation and separate transcripts; fails if harness lacks isolated subagents) |
| **G4. Buffered fail-closed anti-leakage gate** | **Enforced** (every draft held until `precheck_hit` + decision model clears it) | **Best-effort / voluntary** (`pathfinder_gate_check` runs the real Rust gate, but the host harness cannot force-buffer tokens before streaming) | **Best-effort / voluntary** |
| **G5. Honest, append-only understanding record** | **Enforced** (SQLite triggers, deterministic folding, `undo` only retracts claims) | **Enforced** (same SQLite DB, same triggers; `pathfinder_record_event` rejects raw `pass`/`fail`) | **Enforced for schema** (verdict integrity depends on isolated Judge subagent) |
| **G6. Gated handoff before edits** | **Enforced** (agent only runs after `/handoff` check or explicit `/delegate`) | **Enforced via session-gated hooks** (`PreToolUse`/`BeforeTool` blocks mutating edits while session is active until `pathfinder_handoff_begin` or `pathfinder_delegate_begin` opens a grant) | **Enforced via session-gated hooks** |
| **G7. Hash-chained provenance & coverage** | **Enforced** (before/after git snapshot, hunk tagging, SHA-256 chain) | **Enforced when `work_finish` runs** (same git snapshot & SHA-256 ledger; hooks enforce grant opening and remind on post-edit) | **Enforced when `work_finish` runs** |
| **G8. Staged handoff & checked review (planted flaws)** | **Enforced** (isolated staging dir, held diffs, probabilistic planter) | **Off by default** (host edits land live in the working tree with visible tool output, so stealth staging does not hold) | **Off by default** |

## Specific Boundaries to Disclose to Users

1. **Unbuffered host streaming:** Host harnesses stream assistant replies directly to the UI. Neither MCP tools nor `Stop` hooks can inspect and replace a leaking reply *before* the user sees it. If strict anti-leakage gating during judgments matters, run standalone `pathfinder`.
2. **Checked review defaults off:** Because the host harness shows live file diffs and command output while editing the workspace, Pathfinder cannot stealth-stage a planted conceptual flaw without the host stream contradicting it (§13). Checked review therefore defaults off in host-harness mode.
3. **`isolated_core` vs `host_subagent` mode:**
   - When Pathfinder has its own configured LLM/decision keys (`pathfinder auth login`), `pathfinder_check_start`, `pathfinder_check_judge`, and `pathfinder_gate_check` execute inside the Rust binary (`isolated_core`), keeping keys out of the host LLM's context.
   - Without Pathfinder keys, the plugin falls back to `host_subagent` mode, relying on fresh host subagents for Examiner and Judge. If the host harness does not support isolated subagents (or exposes subagent transcripts to the main thread), secret isolation is degraded and the user should be told.
4. **Hook & sandbox boundaries:** Session-gated hooks block mutating tools and reads/writes to Pathfinder's SQLite database best-effort, and stay completely dormant outside an active Pathfinder session. However, hooks cannot stop every obfuscated shell command or user-approved unsandboxed process from touching local files—only standalone Pathfinder's own sandbox confines its agent process (§14).
5. **Shared honest database:** Standalone `pathfinder` and the plugin read and write the exact same local SQLite database (`paths.rs`), so understanding records, misconceptions, and ledger coverage stay consistent whether you work in the terminal app or a host harness.
