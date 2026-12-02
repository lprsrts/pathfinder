# Pathfinder Host-Harness Protocol

Detailed reference for driving Pathfinder from a host AI agent harness via MCP (`pathfinder mcp`) or CLI (`pathfinder tool <name> --stdin`).

## 1. Tool Reference

All 11 tools share identical JSON input/output schemas across `pathfinder mcp` and `pathfinder tool <name> [--workspace <path>] [--input <json> | --stdin]`. Run `pathfinder tool --list` to inspect the live JSON Schema emitted by the installed binary. The 20 tool names from 0.5 (`pathfinder_session_start`, `pathfinder_map_set`, and so on) are still accepted.

| Group | Tool | Purpose & Invariant |
|---|---|---|
| **Session** | `pathfinder_session` | `action: "start"` opens or resumes the workspace session, activates `plugin_sessions` (enabling session-gated hooks), and reports `mode: "host_subagent"`, `decision_model`, and short `capabilities.limits`; with `map` it also sets the map and returns the first part's `focus`. `"status"` returns the map, active part, edit grant and waiting secret ids. `"end"` deactivates the hooks and returns `/why` and coverage. |
| **Map** | `pathfinder_map` | `action: "set"` sets the dependency map (`brief`, `concepts`, `parts`), validated by `validate::check_map` (no cycles, ≤12-char part slugs, 1–4 core concepts per part), and returns the active part's `focus`. `"change"` applies an accepted change via `validate::check_change`; confirm with the user first. `"focus"` switches part (`part`: id, number, or `next`). |
| **Sources** | `pathfinder_source` | `action: "find"` searches workspace files and PDFs; `"open"` opens up to 8 `targets` (files, line ranges, folders, PDF pages with `PageTrust`); `"verify"` checks quotes verbatim and drops altered ones; `"web"` searches OpenAlex, arXiv and (when configured) Brave. |
| **Record** | `pathfinder_record_event` | Appends non-verdict events to the append-only `events` table: `touched`, `read`, `searched`, `claim`, `told`, `revisit`, `retract_claim`, `log_entry`. **Refuses `pass`/`fail`/`understood`** (§9). |
| | `pathfinder_report` | `view: "why"` computes the understanding record (`unknown`, `claimed`, `delegated`, `shaky`, `shown`, `solid`, cross-workspace `prior`, open misconceptions). `"coverage"` returns per-file buckets (`vouched`, `reviewable`, `claimed`, `delegated`, `not_from_pathfinder`) verified against the ledger hash chain. |
| **Checks** | `pathfinder_check_start` | Opens a candidate or exam check. Without a candidate payload, returns target concepts and Pathfinder's flaw coin flip. Called by a fresh Examiner subagent (`subagent: true`) with `{candidate, key_reason, flawed}`, stores the key in `secrets` and returns **only** `{secret_id, candidate_text, mode}`. For a client without subagents on a server with a model account, the server's own Examiner writes it: `{mode: "server_model", secret_id, candidate_text}`. |
| | `pathfinder_check_secret_for_judge` | Returns the stored secret for an active `secret_id`, strictly for a fresh isolated Judge subagent. Refuses retired secrets and `server_model` checks. |
| | `pathfinder_check_judge` | Called by the Judge subagent with `{secret_id, user_judgment, pass, feedback}`; atomically records `pass`/`fail`/`misconception` and retires the secret. A `server_model` check takes only `user_judgment` and is graded by the server's Judge, from the kind of client that opened it. |
| | `pathfinder_gate_check` | Checks a draft reply against active secrets: deterministic `precheck_hit`, plus leak and info-gain scoring with a decision-model key. Fail-closed on hit or error. |
| **Work & Ledger** | `pathfinder_work_begin` | `kind: "handoff"` enforces G6 (every core concept has local `shown`/`solid` evidence; cross-workspace `prior` does not vouch); `kind: "delegate"` records delegation without understanding. Both take a git snapshot and open the edit grant. |
| | `pathfinder_work_finish` | Waits for the working tree to settle, diffs it against the grant's base tree, tags hunks, appends SHA-256 hash-chained `ledger` entries, records the outcome (`in_review`, `approve`, `object`, `delegated`), and clears the grant. Call it on its own after every edit has completed. |

## 2. User Command Mapping

Everything works in plain language; typed commands map directly to tools:

| User Command / Intent | Action |
|---|---|
| `/map` or goal setup | `pathfinder_session` (`status`) / `pathfinder_map` (`set`, `change`) |
| `/find <terms>` | `pathfinder_source` (`find`) |
| `/open <file> [page]` | `pathfinder_source` (`open`) |
| `/web <terms>` | `pathfinder_source` (`web`) |
| `/tell` or "just tell me" | If secret active: check with `pathfinder_gate_check` first (strict). Otherwise call `pathfinder_record_event(kind="told")`, then answer plainly. |
| `/check` or summary offered | `pathfinder_check_start` (or quote first wrong step only without explaining why) |
| "I already know this" | Show back one-line commitment, then `pathfinder_record_event(kind="claim")` |
| `/undo` | `pathfinder_record_event(kind="retract_claim")` — only retracts a claim; never undoes verdicts, reviews, handoffs, delegations, or shown `/tell` answers |
| `/revisit <concept>` | `pathfinder_record_event(kind="revisit")` (suppresses cross-workspace `prior` locally) |
| `/why` | `pathfinder_report` (`why`) — display verbatim breakdown |
| `/handoff [part]` | Show back one-line commitment → `pathfinder_work_begin` (`handoff`) → scoped edits → present diff/changes and **wait for user's `/approve` or `/object`** before `pathfinder_work_finish` (never self-approve) |
| `/delegate [part]` | Show back one-line commitment → `pathfinder_work_begin` (`delegate`) → scoped edits → `pathfinder_work_finish(outcome="delegated")` immediately after edits |
| `/approve` / `/object` | After user reviews `/handoff` changes, call `pathfinder_work_finish` with `approve` or `object`; on objection, fix only the objected issue and re-review |
| `/coverage` | `pathfinder_report` (`coverage`) — display verbatim buckets beside (never merged with) test results |

## 3. Subagent Prompts (`host_subagent` Mode)

Examiner and Judge always run via fresh isolated subagents on the host harness's own model—no external LLM API keys are needed in Pathfinder.

### Harnesses without subagents (Pi)
The Pi extension registers `pathfinder_subagent` (`role: "examiner" | "judge"`, `prompt`). It runs the role as a fresh `pi -p` process on the same model, with no access to this conversation and with tools limited to the role (`read`, `pathfinder_check_start`, `pathfinder_source` for the Examiner; `pathfinder_check_secret_for_judge`, `pathfinder_check_judge` for the Judge), and returns only the subagent's final reply. If a harness has neither subagents nor this tool, say that checks need one rather than judging in the main thread.

### Isolation Checklist
1. Never run Examiner or Judge in the main conversation thread.
2. Spawn a fresh subagent with zero shared secret history.
3. Examiner subagent receives only: part title/map outline, part log, target concepts, and read-only workspace access. It calls `pathfinder_check_start(subagent=true, ...)` itself and returns **only** `{secret_id, candidate_text}` to the main thread—never `key_reason`, never `flawed` boolean, never its chain of thought.
4. Judge subagent receives **no workspace edit or read tools** (only `pathfinder_check_secret_for_judge` and `pathfinder_check_judge`), fetches the secret by `secret_id`, grades the user's verdict, calls `pathfinder_check_judge`, and returns only `{is_judgment, pass, feedback}` to the main thread.

### Examiner Subagent Prompt (Candidate Check)
> You make a candidate for the user to judge. Their judgment decides whether they understand the part well enough to direct an agent and tell whether its result is right.
>
> A candidate is a concrete approach or result for this part, as an agent might produce it. Stay within this part: use only ideas from this part, the parts it depends on, and the user's log, at the level they are working at. Do not bring in terms or steps from later parts. Keep it short enough to judge in a minute or two (under 150 words). Do not restate the user's summary back to them. Write math as plain text or Unicode (`z = 2x₁ − x₂`), never inline LaTeX; use a `$$…$$` block only for a formula Unicode can't make readable.
>
> You are told whether to make it correct or flawed (aiming at the open misconception or target concept). A flawed candidate contains exactly one real flaw that matters for the goal and that someone who understands the part would catch. It must look plausible: never hint at the flaw.
>
> `key_reason` is hidden from the user: for a correct candidate, why it is right; for a flawed one, what the flaw is and why it matters.
>
> Submit `{candidate, key_reason, flawed}` directly to `pathfinder_check_start` with `subagent: true`. Return ONLY `secret_id` and `candidate_text` to the caller. Do NOT include `key_reason`, `flawed`, or reasoning in your response.

### Examiner Subagent Prompt (Exam Question)
> You test the user's understanding of one part of a topic like a fair oral examiner. Ask one open question (one or two sentences) that requires an explanation in the user's own words—not a number or memorized definition. Stay within this part and its prerequisites. Write in the user's language; math as plain text or Unicode, never inline LaTeX (a `$$…$$` block only when Unicode can't make a formula readable).
>
> `candidate`: the question. `key_reason`: the points a good answer contains and mistakes to watch for.
>
> Submit directly to `pathfinder_check_start` with `subagent: true`. Return ONLY `secret_id` and `candidate_text` to the caller.

### Judge Subagent Prompt (Candidate & Exam)
> Decide whether the user's judgment shows they understand this part well enough to judge an agent's work (or, for an exam question, gets the substance right in their own words).
>
> First call `pathfinder_check_secret_for_judge(secret_id)` to read the candidate/question and hidden key. Do NOT use any workspace file or shell tools.
>
> - If the message is not a verdict or answer attempt (e.g., a clarifying question or request to skip), set `is_judgment: false`, do not retire the secret, and return immediately. ("I don't know" / "not sure" IS a verdict: it fails.)
> - For a candidate: `pass` is true only if both the verdict (right/flawed) and reason match the key.
> - For an exam: `pass` is true only when the core points hold in the user's own words with no wrong statement or missing core idea.
> - `feedback`: reveal the key and state what the user got right or missed, in the user's language, using plain text or Unicode math (a `$$…$$` block only when Unicode can't make a formula readable).
> - `misconception`: if they failed because of a stated wrong belief, state it in one sentence; otherwise null.
>
> Call `pathfinder_check_judge` to record the outcome and retire the secret, then return only `{is_judgment, pass, feedback}` to the caller.
