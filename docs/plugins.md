# Use Pathfinder in your harness

Use Pathfinder from Claude Code, Codex, Cursor, Antigravity, Gemini CLI, OpenCode, or Pi to work through code, papers, documents, or plans. Claude Desktop (Cowork / Code) can connect to the Pathfinder MCP server, without checks of understanding. The same binary also runs the [standalone terminal app](guide.md).

## Quick start

1. Install the `pathfinder` binary.

   macOS or Linux:

   ```sh
   curl -fsSL https://pathfinder.lprsrts.com/install.sh | sh
   ```

   Windows PowerShell:

   ```powershell
   irm https://pathfinder.lprsrts.com/install.ps1 | iex
   ```

2. Run the [setup command for your harness](#per-harness-installation), such as `pathfinder setup codex`. Follow the instructions it prints to reload your harness or approve hooks where applicable.
3. Open your working folder in the harness and ask **“Start a Pathfinder session on this folder.”**

Setup defaults to user scope. Run `pathfinder setup --help` for project scope, dry runs, and removal. The binary includes a built-in skill for setups that install one. To install the full Agent Skill and its references separately, run `npx skills add lprsrts/pathfinder` after installing the binary.

Run `pathfinder doctor` to check your setups. It lists each harness Pathfinder is set up for, says which of its files (skill, plugin, hooks, MCP entry) differ from your binary's version along with the `pathfinder setup` command that fixes them, warns if an older `pathfinder` comes first on your `PATH`, and names the database in use. `pathfinder update` brings every harness already set up (user scope) to the new version on its own; `pathfinder setup --refresh` does the same by hand.

User-scope setup respects `CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `PI_CODING_AGENT_DIR`, `XDG_CONFIG_HOME`, `GEMINI_CLI_HOME`, and `APPDATA` (Windows) when set. For Claude Desktop, Antigravity IDE, and Cursor, it uses an absolute binary path so those apps can find Pathfinder without your shell’s `PATH`.

## How it works

The plugin keeps the model's job and the harness's job separate, backed by the same `pathfinder` Rust binary and local SQLite database as the standalone app:

- **MCP server (`pathfinder mcp`)** and **CLI fallback (`pathfinder tool <name> --stdin`)** expose 11 deterministic tools for sessions, validated maps, verified file/PDF quoting, web paper search, append-only understanding records, checks/gating, handoff/delegate grants, and hash-chained provenance coverage.
- **Session view:** in hosts that show MCP Apps (such as Claude Desktop and VS Code), `pathfinder_session` and `pathfinder_map` results come with an inline view of the session: the map, each part's log entries and summary, and each concept's state with the results of checks taken where checks run. It has a Refresh button and never shows a check's key. In a host where checks don't run (Claude Desktop with no model account connected, for one), its next step says where they do instead of asking for one. Hosts without MCP Apps get the same 11 tools as before.
- **Session-gated hooks (`pathfinder hook <harness>`)**, where installed and supported, activate during a Pathfinder session in a workspace. They guard edits that lack a `/handoff` or `/delegate` grant and protect Pathfinder’s SQLite database and config directory.
- **Zero API keys required (`host_subagent` mode):** You do not need to configure separate LLM API keys inside Pathfinder. In harnesses with subagents, Examiner and Judge always run as fresh, isolated subagents on your host harness's own model/subscription, backed by Pathfinder's SQLite secret vault, even if you've connected a model account for the terminal app.
- **Apps without subagents (`server_model` mode):** In Claude Desktop and other MCP clients without subagents, checks run only when the computer running `pathfinder mcp` has a model account connected (`pathfinder auth login`, an API key, a ChatGPT plan or your own endpoint; not the Claude Code or Codex CLI). Pathfinder's own Examiner writes the candidate and its own Judge, with no tools, grades the user's verdict, each call bounded to 45 seconds: at least two model calls on that account per check. Pathfinder starts no fix of an unusable answer that the time left can't cover, and waits out no provider rate limit when the time left can't cover the wait and the call after it; when a call fails or runs out of time, the app gets a short fixed sentence and nothing is opened or recorded. A check opened this way is graded only from such an app, and once. If the app asks again within ten minutes after giving up waiting, it gets the verdict already recorded for that check. That verdict is kept only in the memory of the `pathfinder mcp` process, so it's lost when the app restarts the server: asked again after that, the app is told no check is waiting. Pathfinder gives the app's model the candidate and then the result, never the key, and the verdict is recorded as `server_model` evidence. While such a check waits, `pathfinder_gate_check` gives every draft the same answer instead of testing it against the key. The app's model has seen the user's open misconceptions, so on these checks one doesn't make the candidate flawed on purpose: the usual coin decides, and the flaw aims at the misconception only when it comes up flawed. Without a model account the check tools refuse, as before.
- **Optional decision model:** Adding a decision-model key (TypeSafe Jev, OpenAI Decisions, or Gemini Decision 1) upgrades `pathfinder_gate_check` leak/info-gain scoring and `pathfinder_work_finish` hunk tagging. Without one, Pathfinder works out of the box using deterministic `precheck_hit` and part-concept tagging.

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
- **MCP setup:** `pathfinder setup claude-desktop`, then quit and reopen Claude Desktop. This user-scoped command registers the MCP server. Use the Claude Code plugin for the Agent Skill and session-gated hooks in Claude Code.
- **Checks of understanding:** Pathfinder can't confirm that Claude Desktop keeps a check's answer key apart from the model you talk to, so Claude Desktop never writes or grades one. If you've connected a model account (`pathfinder auth login`), Pathfinder's own model writes and grades each check (`server_model` mode, above); without one, the check tools refuse and record nothing (setup says so too). Sessions, maps, sources and the session view work either way. Claude Code, Codex and the terminal app run checks too.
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
- **Automated setup:** `pathfinder setup codex` covers Codex CLI and Desktop. With `CODEX_HOME` set (for example `$XDG_CONFIG_HOME/codex`), setup writes the config, hooks, and skill under that directory and never creates `~/.agents`. Otherwise it uses `~/.codex` for config and hooks and `~/.agents/skills/pathfinder` for the skill. Codex still reads `$CODEX_HOME/skills`, though it marks that location as deprecated in favour of `~/.agents/skills`.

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
- **Automated setup:** `pathfinder setup opencode` installs the skill, the MCP server, and the plugin (session-gated hooks and per-message rules) for OpenCode CLI and Desktop 2.x. Restart OpenCode afterwards.
- **Manual:** Merge `plugins/opencode/opencode.json` into your `opencode.json`, copy `plugins/opencode/plugins/pathfinder.ts` into `.opencode/plugins/` (or `~/.config/opencode/plugins/`), and install the skill (`npx skills add lprsrts/pathfinder`).

### Pi (`pi-coding-agent`)
- **Pi package (from local checkout):**
  ```sh
  pi install ./plugins/pi
  ```
  Registers all 11 Pathfinder tools natively via `pathfinder tool` (no MCP extension required), session-gated edit protection, and `pathfinder_subagent`, which runs the Examiner and Judge as isolated `pi -p` processes because Pi has no built-in subagents.
- **Skill setup:** `pathfinder setup pi`, then `/reload` in Pi. Install the Pi package above for native tools and edit hooks.

## Starting and ending a session

In any supported harness, ask in plain language:

> "Start a Pathfinder session on this folder."

The agent starts a session with `pathfinder_session` (mapping the goal in the same call when it is clear), answers questions with verified source pointers instead of dumping answers, checks understanding before `/handoff`, records `/delegate` honestly when you skip understanding, and logs hash-chained coverage on `pathfinder_work_finish`.

When you are done, ask to end Pathfinder mode (`pathfinder_session` with action `end`) to receive your `/why` and coverage summary and return hooks to dormant mode.

## Honest boundaries in host harnesses (§14)

When Pathfinder runs inside another autonomous harness rather than as the standalone terminal app, some guarantees are structurally bounded (`docs/theory.md` §14):

1. **Unbuffered host streaming:** Host harnesses stream model tokens directly to the screen. Neither MCP tools nor `Stop` hooks can inspect and replace a leaking reply before it is displayed. `pathfinder_gate_check` runs the real Rust gate when called, but cannot hard-buffer the host's live stream.
2. **Checked review defaults off:** Because the host edits your working tree directly with live diffs and tool output, Pathfinder cannot stealth-stage a planted conceptual flaw without the host stream contradicting it (§13).
3. **Subagent isolation (`host_subagent` mode):** Because the plugin uses your host harness's own model with zero separate LLM keys in Pathfinder, Examiner/Judge isolation depends on the host harness supporting fresh isolated subagents with separate transcripts. Over MCP, checks run only in Claude Code, Codex, Cursor, Gemini CLI, Antigravity and OpenCode, known by the name each sends (Pi runs them through its own tool). In any other client, including Claude Desktop and the ChatGPT app, the check tools refuse and record nothing, unless the server has a model account: then Pathfinder's own Examiner and Judge run the check (`server_model`) and Pathfinder never gives the client's model the key. For strict OS-level process and model isolation, run standalone `pathfinder`.
4. **Sandbox boundaries:** Session-gated hooks block unauthorized edits and Pathfinder DB reads best-effort, but cannot replace standalone Pathfinder's OS-level process confinement on arbitrary commands.
5. **Shared database:** Both standalone `pathfinder` and the plugins share the same local SQLite store, so your understanding record and ledger carry seamlessly between them.

For the full guarantee matrix, see `skills/pathfinder/references/honesty-boundaries.md`.

## Maintainers: syncing and validating bundles

`skills/pathfinder/` is the single source of truth. After editing the skill or bumping the version in `app/Cargo.toml`, run:

```sh
scripts/sync-plugins.sh          # copy canonical skill to all 7 bundles & validate
scripts/sync-plugins.sh --check  # CI drift and JSON manifest check
```
