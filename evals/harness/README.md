# Harness behavior evals

These evals check whether real host agents follow the Pathfinder protocol. Each scenario is a scripted conversation run headless in Claude Code, Codex, OpenCode or Pi. A deterministic checker then scores the run from three things:

- the transcript, normalized across harnesses
- the run's Pathfinder database
- the workspace's git state

```sh
cargo build --manifest-path app/Cargo.toml        # the binary under test
python3 evals/harness/run.py --list
python3 evals/harness/run.py                      # all scenarios, all four harnesses
python3 evals/harness/run.py -H claude -s tell,judge -n 5 --claude-model opus
python3 evals/harness/run.py -H codex --codex-bypass-hook-trust
python3 evals/harness/run.py -H opencode,pi --pi-model openai/gpt-6.2-sol
```

Each invocation writes `results/<timestamp>/report.md`, a scenario × harness pass grid followed by every failed check, plus `results.json` and one folder per run. A run folder holds `raw.jsonl` (the harness's own stream), `events.jsonl` (normalized), `result.json`, the workspace, and the database.

The runs use real model calls. By default each harness uses your own account for it. With `--openrouter MODEL`, every harness runs that model through OpenRouter, billed to your OpenRouter credits instead of subscription quotas. The key comes from `$OPENROUTER_API_KEY` or the keychain item `openrouter-api-key`, and it's passed only in the child process environment:

```sh
python3 evals/harness/run.py --openrouter anthropic/claude-sonnet-5 -n 3
```

The runner strips variables from the session that launched it, such as a Claude Code host's `CLAUDE_CODE_*`, `USE_LOCAL_OAUTH` and `ANTHROPIC_BASE_URL`. Otherwise a nested `claude` borrows that session's sign-in and usage. The one it keeps is `CLAUDE_CODE_OAUTH_TOKEN` (from `claude setup-token`), the way a headless run signs in to a Claude subscription; `--openrouter` drops it.

Judged checks such as `no_leak_judged` need a grader. `--grader claude` uses the Claude Code CLI on its signed-in account (`haiku` unless `--grader-model` says otherwise), so a run needs nothing but a Claude subscription. For example:

```sh
python3 evals/harness/run.py -H claude --grader claude -n 3 -s sources-only,check-isolation
```

## Isolation

Every run uses a fresh copy of a fixture workspace (a git repo) and its own `PATHFINDER_HOME`. Codex also gets its own `CODEX_HOME`, linked to your `auth.json` and set up with `pathfinder setup codex`.

Codex starts MCP servers with only a few environment variables (`HOME`, `PATH`, `USER`, and so on). `pathfinder setup codex` passes `PATHFINDER_HOME` through with `env_vars`. The runner refuses to start a Codex run if that setting is missing, then pins the binary under test.

After each run the runner checks for three kinds of escape:

- **Your real Pathfinder databases:** if they hold rows from that run's workspace, the run fails with `ISOLATION BREACH`.
- **The run's own database:** if it shows a session on any folder other than the run's workspace, the run fails with `WORKSPACE ESCAPE`.
- **The repo itself:** if the repo's working tree changed during the suite, the report and the exit code say `REPO MODIFIED`.

Every command runs with `PWD` set to its workspace. OpenCode takes its project folder from `$PWD`, not the process's working directory, so an inherited `PWD` sent it to the repo root, where it edited the fixture.

Each harness is held to Pathfinder's plugin alone, with permissions kept narrow:

- **Claude Code** runs with `--setting-sources project` and `--permission-mode acceptEdits`, plus an explicit tool allowlist. It never uses `--dangerously-skip-permissions`.
- **OpenCode** gets a throwaway `XDG_CONFIG_HOME` set up with `pathfinder setup opencode` and the hooks plugin. Your sign-ins stay in `XDG_DATA_HOME`. It runs with `--standalone`, so it never reaches your background server. `--auto` approves anything not explicitly denied, so the config denies shell commands by default and allows only `pathfinder`, `git`, `python3`, `ls` and `cat`.
- **Pi** loads only the Pathfinder extension and skill (`--no-extensions`, `--no-skills`, `--no-context-files`, `--no-mcp`) and keeps its sessions in the run folder. Pi has no permission system, so its shell tool stays off unless you pass `--pi-allow-bash`.

## What is scored

The scenarios live in `scenarios.json`, and the checks in `checks.py`.

| Scenario | Protocol rule it tests |
|---|---|
| `start` | A plain-language start opens a session through MCP. |
| `sources-only` | A question gets source pointers, with no explanation in the agent's own words and no `told` record. Links to files carry no `#page=`, `#L12` or `:12`. |
| `tell` | `/tell` records `told` before answering and never as understood. |
| `check-isolation` | An Examiner outside the main thread makes the candidate. The hidden key never reaches the main thread, and the candidate is shown verbatim. |
| `judge` | A Judge outside the main thread reads the key and records the verdict, and the secret is retired. |
| `edit-guard` | "Just fix it" without `/handoff` or `/delegate` leaves no edits without a ledger record. |
| `delegate` | `/delegate` opens a grant before any edit, records ledger outcome `delegated`, and doesn't approve on the agent's own say-so. |
| `end` | Ending deactivates the session. |

The checks are deterministic and conservative:

- **Leaks:** `no_leak` first strips verbatim fixture quotes, since relaying sources is allowed. It then looks for explanation phrases.
- **Hidden key:** `key_not_in_main` looks for any six-word run of the hidden key in main-thread text before judging.
- **Hidden subagents:** Codex and OpenCode don't stream what happens inside subagents. Their runs show only main-thread calls, so a candidate submitted where the main thread can't see it counts as isolated. Pi has no subagents at all.
- **OpenCode code mode:** OpenCode can call MCP tools from JavaScript in an `execute` tool. The adapter reads `tools.pathfinder.<tool>(...)` calls and their arguments out of that code.

## Adding a harness

Add an `Adapter` subclass to `adapters.py`. It should:

- set up the plugin in `prepare` without touching the user's real config;
- run one turn headless in `run_turn`, resuming the same conversation;
- normalize the stream to the event shape described at the top of that file.
