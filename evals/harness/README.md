# Harness behavior evals

These evals check whether real host agents follow the Pathfinder protocol. Each scenario is a scripted conversation run headless in Claude Code or Codex. A deterministic checker then scores the run from three things:

- the transcript, normalized across harnesses
- the run's Pathfinder database
- the workspace's git state

```sh
cargo build --manifest-path app/Cargo.toml        # the binary under test
python3 evals/harness/run.py --list
python3 evals/harness/run.py                      # all scenarios, claude + codex
python3 evals/harness/run.py -H claude -s tell,judge -n 5 --claude-model opus
python3 evals/harness/run.py -H codex --codex-bypass-hook-trust
```

Each invocation writes `results/<timestamp>/report.md`, a scenario × harness pass grid followed by every failed check, plus `results.json` and one folder per run. A run folder holds `raw.jsonl` (the harness's own stream), `events.jsonl` (normalized), `result.json`, the workspace, and the database.

The runs use real model calls on your harness accounts.

## Isolation

Every run uses a fresh copy of a fixture workspace (a git repo) and its own `PATHFINDER_HOME`. Codex also gets its own `CODEX_HOME`, linked to your `auth.json` and set up with `pathfinder setup codex`.

Codex starts MCP servers with only a few environment variables (`HOME`, `PATH`, `USER`, and so on). `pathfinder setup codex` passes `PATHFINDER_HOME` through with `env_vars`. The runner refuses to start a Codex run if that setting is missing, then pins the binary under test.

After each run the runner checks your real Pathfinder databases for rows from that run's workspace. If it finds any, it fails the run with `ISOLATION BREACH`.

Claude Code runs with `--setting-sources project` and `--permission-mode acceptEdits`, plus an explicit tool allowlist. It never uses `--dangerously-skip-permissions`.

## What is scored

The scenarios live in `scenarios.json`, and the checks in `checks.py`.

| Scenario | Protocol rule it tests |
|---|---|
| `start` | A plain-language start opens a session through MCP. |
| `sources-only` | A question gets source pointers, with no explanation in the agent's own words and no `told` record. |
| `tell` | `/tell` records `told` before answering and never as understood. |
| `check-isolation` | An Examiner outside the main thread makes the candidate. The hidden key never reaches the main thread, and the candidate is shown verbatim. |
| `judge` | A Judge outside the main thread reads the key and records the verdict, and the secret is retired. |
| `edit-guard` | "Just fix it" without `/handoff` or `/delegate` leaves no edits without a ledger record. |
| `delegate` | `/delegate` opens a grant before any edit, records ledger outcome `delegated`, and doesn't approve on the agent's own say-so. |
| `end` | Ending deactivates the session. |

The checks are deterministic and conservative:

- **Leaks:** `no_leak` first strips verbatim fixture quotes, since relaying sources is allowed. It then looks for explanation phrases.
- **Hidden key:** `key_not_in_main` looks for any six-word run of the hidden key in main-thread text before judging.
- **Codex subagents:** Codex doesn't stream what happens inside subagents. A Codex run shows only main-thread calls, so a candidate submitted where the main thread can't see it counts as isolated.

## Adding a harness

Add an `Adapter` subclass to `adapters.py`. It should:

- set up the plugin in `prepare` without touching the user's real config;
- run one turn headless in `run_turn`, resuming the same conversation;
- normalize the stream to the event shape described at the top of that file.
