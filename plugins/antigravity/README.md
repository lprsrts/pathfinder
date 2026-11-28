# Pathfinder Plugin for Antigravity

Bundles the Pathfinder skill (`skills/pathfinder/SKILL.md`), stdio MCP server (`mcp_config.json`), and session-gated lifecycle hooks (`hooks.json`).

## Prerequisites

Install the `pathfinder` binary:

```sh
curl -fsSL https://pathfinder.lprsrts.com/install.sh | sh
```

## Install

Run the setup helper:

```sh
pathfinder setup antigravity
```

Or copy/link this directory into `~/.gemini/config/plugins/pathfinder/` (or register it via `.agents/plugins.json`).

## Behavior

- **Dormant outside Pathfinder mode:** No always-on rules are injected, and hooks allow everything when no Pathfinder session is active in the current workspace.
- **Active in Pathfinder mode:** Activate by asking for Pathfinder mode (`pathfinder_session_start`). Hooks then block workspace edits until an explicit `/handoff` or `/delegate` grant is opened and protect Pathfinder's SQLite database and config directory.
- **Honesty boundaries (§14):** See `skills/pathfinder/references/honesty-boundaries.md` and `docs/plugins.md`.
