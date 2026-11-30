# Pathfinder Package for Pi

Provides the Pathfinder Agent Skill (`skills/pathfinder/SKILL.md`) and a zero-dependency TypeScript Pi extension (`extensions/pathfinder.ts`) that registers all 11 Pathfinder tools natively via `pathfinder tool` (no external MCP client needed), session-gated edit and DB protection, and `pathfinder_subagent`, which runs understanding checks' Examiner and Judge as isolated `pi -p` processes.

## Prerequisites

Install the `pathfinder` binary:

```sh
curl -fsSL https://pathfinder.lprsrts.com/install.sh | sh
```

## Install

```sh
# From a local checkout of Pathfinder:
pi install ./plugins/pi

# Or automated skill/setup helper:
pathfinder setup pi
```

You can also install only the skill via `npx skills add lprsrts/pathfinder` and let Pi invoke `pathfinder tool <name> --stdin` through its built-in `bash` tool.

## Behavior

- **Dormant outside Pathfinder mode:** `tool_call` gating is a no-op when no Pathfinder session is active in the workspace.
- **Active in Pathfinder mode:** Call `pathfinder_session` with action `start` (or `/pathfinder` to inspect status). Edits are blocked until `/handoff` or `/delegate` opens an edit grant.
- **Honesty boundaries (§14):** See `skills/pathfinder/references/honesty-boundaries.md` and `docs/plugins.md`.
