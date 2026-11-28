# Using Pathfinder in Other Agent Harnesses

Pathfinder runs standalone in your terminal (`pathfinder`), and it also ships as a cross-harness **Agent Skill** and **plugin bundle** so you can use it inside Claude Code, Claude Desktop (Cowork / Code), Antigravity IDE, OpenAI Codex (CLI & Desktop app), Cursor, Gemini CLI, OpenCode (CLI & Desktop), and Pi.

Pathfinder is for general work — code, papers, documents, study, analysis, and plans — not only coding.

## How it works

The plugin keeps the model's job and the harness's job separate, backed by the same `pathfinder` Rust binary and local SQLite database as the standalone app:

- **MCP server (`pathfinder mcp`)** and **CLI fallback (`pathfinder tool <name> --stdin`)** expose 20 deterministic tools for sessions, validated maps, verified file/PDF quoting, web paper search, append-only understanding records, checks/gating, handoff/delegate grants, and hash-chained provenance coverage.
- **Session-gated hooks (`pathfinder hook <harness>`)** stay **completely dormant** during normal work. Only while a Pathfinder session is active in a workspace (`pathfinder_session_start` until `pathfinder_session_end`) do hooks block edits without an explicit `/handoff` or `/delegate` grant and protect Pathfinder's SQLite database and config directory.
- **Zero API keys required (`host_subagent` mode):** You do not need to configure separate LLM API keys inside Pathfinder. Examiner and Judge always run as fresh, isolated subagents on your host harness's own model/subscription, backed by Pathfinder's SQLite secret vault.
- **Optional decision model:** Adding a decision-model key (TypeSafe Jev, OpenAI Decisions, or Gemini Decision 1) upgrades `pathfinder_gate_check` leak/info-gain scoring and `pathfinder_work_finish` hunk tagging. Without one, Pathfinder works out of the box using deterministic `precheck_hit` and part-concept tagging.

## Prerequisites

Install the `pathfinder` binary:

```sh
curl -fsSL https://pathfinder.lprsrts.com/install.sh | sh
```

No API keys are required in Pathfinder to use the plugin. (If you want calibrated decision-model leak gating and hunk tagging, you can optionally configure a TypeSafe, OpenAI Decisions, or Gemini Decision 1 key.)

## Quick install

Install the universal Agent Skill into any supported harness:

```sh
npx skills add lprsrts/pathfinder
```

Wire MCP, session-gated hooks, and skills automatically for one or all harnesses:

```sh
pathfinder setup <claude|claude-desktop|antigravity|codex|gemini|cursor|opencode|pi|all>
# Optional flags: --scope user|project, --dry-run, --uninstall
```

User-scope setup respects `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `PI_CODING_AGENT_DIR`, `XDG_CONFIG_HOME`, `GEMINI_CLI_HOME`, and `APPDATA` (Windows) when set. For GUI desktop apps that do not inherit interactive shell `PATH` entries like `~/.local/bin` (Claude Desktop, Antigravity IDE, and Cursor), user-scope setup writes the resolved absolute path to the `pathfinder` binary.

## Per-harness installation

Each CLI harness also has an isolated, self-contained bundle under `plugins/<harness>/` generated from the single canonical skill at `skills/pathfinder/`:

### Claude Code
- **Marketplace:**
  ```sh
  claude plugin marketplace add https://github.com/lprsrts/pathfinder
  claude plugin install pathfinder@pathfinder
  ```
- **Local dev:** `claude --plugin-dir ./plugins/claude`
- **Automated setup:** `pathfinder setup claude`

### Claude Desktop (Cowork / Code)
- **Automated setup:** `pathfinder setup claude-desktop` (user-scoped only; included in `pathfinder setup all` and skipped cleanly for `--scope project`).
- **Config location:**
  - macOS: `~/Library/Application Support/Claude/claude_desktop_config.json`
  - Windows: `%APPDATA%\Claude\claude_desktop_config.json`
  - Linux: `$XDG_CONFIG_HOME/Claude/claude_desktop_config.json` (fallback `~/.config/Claude/claude_desktop_config.json`)
- Merges only `mcpServers.pathfinder` using the resolved absolute `pathfinder` binary path while preserving existing keys (such as `coworkUserFilesPath`, `preferences`, and other MCP servers).

### Antigravity (IDE & CLI)
- **Automated setup:** `pathfinder setup antigravity` (installs into `~/.gemini/config/plugins/pathfinder/` without editing `config.json`, covering both Antigravity IDE and CLI).
- **Manual:** Copy or link `plugins/antigravity/` into `~/.gemini/config/plugins/pathfinder/`, or point `.agents/plugins.json` at `plugins/antigravity/`.

### OpenAI Codex (CLI & Desktop app)
- **Marketplace:**
  ```sh
  codex plugin marketplace add https://github.com/lprsrts/pathfinder
  ```
  Then enable `pathfinder` in `/plugins` and approve its hooks in `/hooks`.
- **Automated setup:** `pathfinder setup codex` (the Codex Desktop app shares `$CODEX_HOME/config.toml`, `$CODEX_HOME/hooks.json`, and `~/.agents/skills/pathfinder` with Codex CLI, so this covers both).

### Cursor
- **Marketplace / repo:** Point Cursor at `.cursor-plugin/marketplace.json` (which indexes `./plugins/cursor`), or copy `plugins/cursor/{mcp.json,hooks/hooks.json}` and `skills/pathfinder/`.
- **Automated setup:** `pathfinder setup cursor` (installs into `~/.cursor/{mcp.json,hooks.json,skills/pathfinder}` for the Cursor desktop app).

### Gemini CLI
- **Extension install (from local checkout):**
  ```sh
  gemini extensions install ./plugins/gemini
  ```
- **Automated setup:** `pathfinder setup gemini`

### OpenCode (CLI & Desktop)
- **Automated setup:** `pathfinder setup opencode` (OpenCode Desktop shares `$XDG_CONFIG_HOME/opencode/opencode.json` — fallback `~/.config/opencode/opencode.json` — and skills with OpenCode CLI/TUI, so this covers both).
- **Manual:** Merge `plugins/opencode/opencode.json` into your `opencode.json`, copy `plugins/opencode/plugins/pathfinder.ts` into `.opencode/plugins/` (or `~/.config/opencode/plugins/`), and install the skill (`npx skills add lprsrts/pathfinder`).

### Pi (`pi-coding-agent`)
- **Pi package (from local checkout):**
  ```sh
  pi install ./plugins/pi
  ```
  Registers all 20 Pathfinder tools natively via `pathfinder tool` (no MCP extension required) plus session-gated edit protection.
- **Automated setup:** `pathfinder setup pi`

## Starting and ending a session

In any supported harness, ask in plain language:

> "Start a Pathfinder session on this folder."

The agent calls `pathfinder_session_start`, sketches the map, answers questions with verified source pointers instead of dumping answers, checks understanding before `/handoff`, records `/delegate` honestly when you skip understanding, and logs hash-chained coverage on `pathfinder_work_finish`.

When you are done, ask to end Pathfinder mode (`pathfinder_session_end`) to receive your `/why` and coverage summary and return hooks to dormant mode.

## Honest boundaries in host harnesses (§14)

When Pathfinder runs inside another autonomous harness rather than as the standalone terminal app, some guarantees are structurally bounded (`docs/theory.md` §14):

1. **Unbuffered host streaming:** Host harnesses stream model tokens directly to the screen. Neither MCP tools nor `Stop` hooks can inspect and replace a leaking reply before it is displayed. `pathfinder_gate_check` runs the real Rust gate when called, but cannot hard-buffer the host's live stream.
2. **Checked review defaults off:** Because the host edits your working tree directly with live diffs and tool output, Pathfinder cannot stealth-stage a planted conceptual flaw without the host stream contradicting it (§13).
3. **Subagent isolation (`host_subagent` mode):** Because the plugin uses your host harness's own model with zero separate LLM keys in Pathfinder, Examiner/Judge isolation depends on the host harness supporting fresh isolated subagents with separate transcripts. For strict OS-level process and model isolation, run standalone `pathfinder`.
4. **Sandbox boundaries:** Session-gated hooks block unauthorized edits and Pathfinder DB reads best-effort, but cannot replace standalone Pathfinder's OS-level process confinement on arbitrary commands.
5. **Shared database:** Both standalone `pathfinder` and the plugins share the same local SQLite store, so your understanding record and ledger carry seamlessly between them.

For the full guarantee matrix, see `skills/pathfinder/references/honesty-boundaries.md`.

## Maintainers: syncing and validating bundles

`skills/pathfinder/` is the single source of truth. After editing the skill or bumping the version in `app/Cargo.toml`, run:

```sh
scripts/sync-plugins.sh          # copy canonical skill to all 7 bundles & validate
scripts/sync-plugins.sh --check  # CI drift and JSON manifest check
```
