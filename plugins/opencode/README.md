# Pathfinder Plugin for OpenCode

Combines the Pathfinder Agent Skill (`skills/pathfinder/SKILL.md`), OpenCode MCP config (`opencode.json`), and a zero-dependency TypeScript hook plugin (`plugins/pathfinder.ts`).

## Prerequisites

Install the `pathfinder` binary:

```sh
curl -fsSL https://pathfinder.lprsrts.com/install.sh | sh
```

## Install

1. **Automated setup:**
   ```sh
   pathfinder setup opencode
   ```
2. **Manual setup:**
   - Merge `opencode.json` into your project `opencode.json` or `~/.config/opencode/opencode.json`.
   - Copy `plugins/pathfinder.ts` into `.opencode/plugins/pathfinder.ts` (project) or `~/.config/opencode/plugins/pathfinder.ts` (global).
   - Install the skill via `npx skills add lprsrts/pathfinder`, or copy `skills/pathfinder/` into `.opencode/skills/pathfinder/` (or `~/.config/opencode/skills/pathfinder/`).

## Behavior

- **Dormant outside Pathfinder mode:** `plugins/pathfinder.ts` stays a no-op until `pathfinder_session` (action `start`) activates a session for the workspace.
- **Session-gated enforcement:** While active, `tool.execute.before` blocks workspace edits without a `/handoff` or `/delegate` grant and protects Pathfinder's SQLite database/config paths.
- **Honesty boundaries (§14):** See `skills/pathfinder/references/honesty-boundaries.md` and `docs/plugins.md`.
