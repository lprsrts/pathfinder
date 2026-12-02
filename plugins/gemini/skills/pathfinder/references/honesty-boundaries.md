# Honesty Boundaries in Host Harnesses (§14)

Pathfinder's core thesis (`docs/theory.md` §9) is that *a model can propose; only the harness records*. When Pathfinder runs as a plugin inside another autonomous AI harness (Claude Code, Antigravity, Codex, Cursor, Gemini CLI, OpenCode, or Pi), the host owns the LLM loop, chat stream, and sandbox.

In keeping with `docs/theory.md` §14, this document states plainly what holds and what degrades compared to the standalone `pathfinder` terminal app.

## Guarantee Comparison

| Guarantee | Standalone `pathfinder` | Host Harness (`host_subagent` + hooks) |
|---|---|---|
| **G1. No reasoning exposure / `/tell` tracking** | **Enforced** (code renders quotes; `/tell` marks `told` atomically) | **Degraded** (host LLM streams prose directly; `UserPromptSubmit` reminds, but cannot buffer or rewrite live tokens) |
| **G2. Verified verbatim quotes & PDF math repair** | **Enforced** (all source answers flow through `sources.rs` + `pdftext.rs`) | **Strong when tools used** (Rust verifies quotes/PDFs; host can still paraphrase on relay or call native file-read tools) |
| **G3. Role & secret separation (least view)** | **Enforced** (separate model calls, dropped thinking, OS-sandboxed DB) | **Degraded** (keys live in Pathfinder's SQLite vault and hooks block DB/config reads, while Examiner/Judge run in fresh host subagents using the host harness's own model; depends on harness subagent transcript isolation) |
| **G4. Buffered fail-closed anti-leakage gate** | **Enforced** (every draft held until `precheck_hit` + decision model clears it) | **Best-effort / voluntary** (`pathfinder_gate_check` runs deterministic `precheck_hit` plus optional decision-model leak/info-gain scoring, but the host harness cannot force-buffer tokens before streaming) |
| **G5. Honest, append-only understanding record** | **Enforced** (SQLite triggers, deterministic folding, `undo` only retracts claims) | **Enforced for schema** (same SQLite DB, same triggers; `pathfinder_record_event` rejects raw `pass`/`fail`; verdict integrity depends on isolated Judge subagent) |
| **G6. Gated handoff before edits** | **Enforced** (agent only runs after `/handoff` check or explicit `/delegate`) | **Enforced via session-gated hooks** (`PreToolUse`/`BeforeTool` blocks mutating edits while session is active until `pathfinder_work_begin` (`handoff` or `delegate`) opens a grant) |
| **G7. Hash-chained provenance & coverage** | **Enforced** (before/after git snapshot, hunk tagging, SHA-256 chain) | **Enforced when `work_finish` runs** (same git snapshot & SHA-256 ledger; optional decision model upgrades hunk tagging, with deterministic part-concept fallback) |
| **G8. Staged handoff & checked review (planted flaws)** | **Enforced** (isolated staging dir, held diffs, probabilistic planter) | **Off by default** (host edits land live in the working tree with visible tool output, so stealth staging does not hold) |

## Specific Boundaries to Disclose to Users

1. **Unbuffered host streaming:** Host harnesses stream assistant replies directly to the UI. Neither MCP tools nor `Stop` hooks can inspect and replace a leaking reply *before* the user sees it. If strict anti-leakage gating during judgments matters, run standalone `pathfinder`.
2. **Checked review defaults off:** Because the host harness shows live file diffs and command output while editing the workspace, Pathfinder cannot stealth-stage a planted conceptual flaw without the host stream contradicting it (§13). Checked review therefore defaults off in host-harness mode.
3. **Zero-key `host_subagent` mode & optional decision model:**
   - The plugin requires **no external LLM API keys** in Pathfinder—Examiner and Judge always run via fresh isolated host subagents on your host harness's own model/subscription, backed by Pathfinder's SQLite secret vault. Over MCP, only Claude Code, Codex, Cursor, Gemini CLI, Antigravity and OpenCode run checks, known by the client name each sends. Any other client, including Claude Desktop, the ChatGPT app and one that doesn't give its name, gets a refusal from the check tools and nothing is recorded, because Pathfinder can't confirm it keeps the key apart from the model talking to the user. The `pathfinder tool` command line isn't gated: it is how Pi runs checks (through its own `pathfinder_subagent`) and the fallback when MCP is down, and it can't tell which app ran it, so an app refused over MCP that can run shell commands could still open a check there. If a harness exposes subagent transcripts to the main thread, secret isolation is degraded and the user should be told.
   - An optional decision-model key (TypeSafe Jev, OpenAI Decisions, Gemini Decision 1, or shared gate) upgrades `pathfinder_gate_check` leak/info-gain scoring and `pathfinder_work_finish` hunk tagging; without one, Pathfinder runs deterministic `precheck_hit` and part-concept tagging with zero keys.
4. **Hook & sandbox boundaries:** Session-gated hooks block mutating tools and reads/writes to Pathfinder's SQLite database best-effort, and stay completely dormant outside an active Pathfinder session. However, hooks cannot stop every obfuscated shell command or user-approved unsandboxed process from touching local files—only standalone Pathfinder's own sandbox confines its agent process (§14).
5. **Shared honest database:** Standalone `pathfinder` and the plugin read and write the exact same local SQLite database (`paths.rs`), so understanding records, misconceptions, and ledger coverage stay consistent whether you work in the terminal app or a host harness.
