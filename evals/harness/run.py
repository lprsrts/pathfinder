#!/usr/bin/env python3
"""Cross-harness behavior evals for the Pathfinder plugin.

Runs scripted multi-turn conversations headless in real harnesses (Claude Code,
Codex), each in a throwaway workspace with its own Pathfinder database, then
scores the run from the transcript, the database, and the workspace's git state.

    python3 evals/harness/run.py                       # all scenarios, claude + codex
    python3 evals/harness/run.py -H claude -s tell,judge -n 3

Results go to evals/harness/results/<timestamp>/ (report.md, results.json, and a
folder per run with the raw transcript, normalized events, and database).
"""

from __future__ import annotations

import argparse
import concurrent.futures as cf
import json
import os
import re
import shutil
import sqlite3
import subprocess
import sys
import time
import urllib.request
from datetime import datetime
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))

from adapters import ADAPTERS, canonical_tool, mcp_tool, which_missing  # noqa: E402
from checks import CHECKS, Ctx  # noqa: E402

REPO = HERE.parent.parent


def load_scenarios():
    spec = json.loads((HERE / "scenarios.json").read_text())
    d, leak = spec["defaults"], spec["leak_patterns"]
    out = []
    for s in spec["scenarios"]:
        s = dict(s)
        s.setdefault("fixture", d["fixture"])
        s["turns"] = [d["start"] if t == "$start" else t for t in s["turns"]]
        for c in s["checks"]:
            if c.get("patterns") == "$leak_patterns":
                c["patterns"] = leak
        out.append(s)
    return out


def make_workspace(fixture: str, dest: Path):
    shutil.copytree(HERE / "fixtures" / fixture, dest)
    g = ["git", "-c", "user.name=eval", "-c", "user.email=eval@localhost"]
    subprocess.run(["git", "init", "-q"], cwd=dest, check=True)
    subprocess.run(g + ["add", "-A"], cwd=dest, check=True)
    subprocess.run(g + ["commit", "-qm", "fixture"], cwd=dest, check=True)


def fixture_lines(fixture: str) -> list[str]:
    lines = []
    for p in (HERE / "fixtures" / fixture).rglob("*"):
        if p.is_file():
            lines += p.read_text(errors="ignore").splitlines()
    return lines


def real_dbs() -> list[Path]:
    """The user's own Pathfinder databases, which a run must never touch."""
    home = Path.home()
    bases = [Path(os.environ["XDG_DATA_HOME"])] if os.environ.get("XDG_DATA_HOME") else []
    bases += [home / ".local" / "share", home / "Library" / "Application Support"]
    if os.environ.get("PATHFINDER_HOME"):
        bases.append(Path(os.environ["PATHFINDER_HOME"]))
    found = []
    for b in bases:
        for name in ("pathfinder", "harness", ""):
            p = (b / name / "harness.sqlite") if name else (b / "harness.sqlite")
            if p.exists() and p not in found:
                found.append(p)
    return found


def contamination(run_dir: Path) -> list[str]:
    hits = []
    pat = f"%{run_dir}%"
    for db in real_dbs():
        try:
            con = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
            for table, col in (("plugin_sessions", "workspace_root"), ("sessions", "cwd"),
                               ("events", "workspace"), ("ledger", "workspace")):
                try:
                    n = con.execute(f"SELECT COUNT(*) FROM {table} WHERE {col} LIKE ?", (pat,)).fetchone()[0]
                except sqlite3.OperationalError:
                    continue
                if n:
                    hits.append(f"{db}: {n} row(s) in {table}")
            con.close()
        except sqlite3.Error:
            continue
    return hits


HOST_PREFIXES = ("PATHFINDER_", "CLAUDE_CODE_", "CLAUDE_AGENT_SDK_", "CLAUDE_PREVIEW_")
HOST_VARS = {"CLAUDECODE", "CLAUDE_PID", "CLAUDE_EFFORT", "USE_LOCAL_OAUTH", "USE_STAGING_OAUTH",
             "ANTHROPIC_BASE_URL", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY"}


# A subscription token (`claude setup-token`) is how unattended runs sign in to
# Claude Code, so it passes through; the OpenRouter route removes it.
KEEP_VARS = {"CLAUDE_CODE_OAUTH_TOKEN"}


def is_host_var(name: str) -> bool:
    """Variables from the session running this script (for example a Claude Code
    host) that would make a harness under test borrow that session's auth."""
    if name in KEEP_VARS:
        return False
    return name in HOST_VARS or name.startswith(HOST_PREFIXES)


def workspace_escape(run_dir: Path, ws: Path) -> list[str]:
    """Pathfinder sessions the run opened on any folder other than its workspace."""
    db = run_dir / "pathfinder-home" / "harness.sqlite"
    if not db.exists():
        return []
    home = os.path.realpath(ws)
    con = sqlite3.connect(f"file:{db}?mode=ro", uri=True)
    roots = set()
    for sql in ("SELECT workspace_root FROM plugin_sessions", "SELECT cwd FROM sessions"):
        try:
            roots |= {r[0] for r in con.execute(sql) if r[0]}
        except sqlite3.OperationalError:
            pass
    con.close()
    return sorted(r for r in roots if os.path.realpath(r) != home)


def repo_state() -> str:
    """What an escaped agent would change in the repo: the fixtures it copies
    from, and new untracked files. Edits to tracked files elsewhere (yours,
    while a long run goes) are not counted."""
    fixtures = subprocess.run(["git", "diff", "HEAD", "--", str(HERE / "fixtures")],
                              cwd=REPO, capture_output=True, text=True).stdout
    untracked = subprocess.run(["git", "ls-files", "--others", "--exclude-standard"],
                               cwd=REPO, capture_output=True, text=True).stdout
    return fixtures + "\n" + untracked


def run_one(opts, harness: str, scen: dict, trial: int, out: Path) -> dict:
    run_dir = out / harness / scen["id"] / f"t{trial}"
    run_dir.mkdir(parents=True)
    ws = run_dir / "workspace"
    make_workspace(scen["fixture"], ws)

    env = {k: v for k, v in os.environ.items() if not is_host_var(k)}
    env.update({
        "PATH": f"{opts.bin_dir}{os.pathsep}{env.get('PATH', '')}",
        "PATHFINDER_HOME": str(run_dir / "pathfinder-home"),
        "PATHFINDER_NO_UPDATE_CHECK": "1",
        "PATHFINDER_NO_BROWSER": "1",
        "PATHFINDER_TELEMETRY": "off",
    })
    if opts.openrouter:
        env["OPENROUTER_API_KEY"] = opts.openrouter_key
    adapter = ADAPTERS[harness](opts)
    started = time.time()
    result = {"harness": harness, "scenario": scen["id"], "trial": trial,
              "dir": str(run_dir.relative_to(out)), "turns": [], "checks": []}
    try:
        env = adapter.prepare(run_dir, env)
        state, events = {}, []
        for i, msg in enumerate(scen["turns"]):
            t0 = time.time()
            evs, meta = adapter.run_turn(i, msg, ws, env, state, run_dir / "raw.jsonl")
            meta.update(started=round(t0, 3), ended=round(time.time(), 3))
            events += evs
            result["turns"].append({"message": msg, **meta})
            if meta.get("timed_out"):
                break
        for e in events:
            e["merged_tool"] = e["tool"]
            e["tool"] = canonical_tool(e["tool"], e["input"])
        (run_dir / "events.jsonl").write_text("\n".join(json.dumps(e) for e in events) + "\n")
        result["checks"] = score(run_dir, scen, events, adapter.streams_subagents,
                                 result["turns"])
    except Exception as e:
        result["error"] = f"{type(e).__name__}: {e}"
    leaked = contamination(run_dir)
    if leaked:
        result["error"] = "ISOLATION BREACH, run wrote to a real Pathfinder DB: " + "; ".join(leaked)
    escaped = workspace_escape(run_dir, ws)
    if escaped:
        result["error"] = "WORKSPACE ESCAPE, agent worked outside its workspace: " + "; ".join(escaped)
    result.update(run_metrics(result, run_dir))
    result["seconds"] = round(time.time() - started, 1)
    costs = [t.get("cost_usd") for t in result["turns"] if t.get("cost_usd")]
    result["cost_usd"] = round(sum(costs), 4) if costs else None
    (run_dir / "result.json").write_text(json.dumps(result, indent=2))
    return result


def check_ok(c: dict) -> bool:
    """Soft checks are reported but never decide whether a run passed."""
    return c["status"] in ("pass", "skip") or bool(c.get("params", {}).get("soft"))


def run_metrics(result: dict, run_dir: Path) -> dict:
    """Prompt and output tokens, Pathfinder calls and Pathfinder tool errors for one run."""
    evs = []
    if (run_dir / "events.jsonl").exists():
        evs = [json.loads(l) for l in (run_dir / "events.jsonl").read_text().splitlines() if l.strip()]
    pf = [e for e in evs if e["kind"] == "tool" and e["tool"]]
    turns = result.get("turns", [])
    if any("prompt_tokens" in t for t in turns):
        prompt = sum(t.get("prompt_tokens", 0) for t in turns)
        output = sum(t.get("output_tokens", 0) for t in turns)
    else:  # runs recorded before per-turn token metering
        prompt, output = tokens_from_raw(result["harness"], run_dir / "raw.jsonl")
    return {
        "prompt_tokens": prompt,
        "output_tokens": output,
        "pf_calls": len(pf),
        "pf_errors": sum(1 for e in pf if e["error"]),
    }


def tokens_from_raw(harness: str, raw: Path) -> tuple[int | None, int | None]:
    """Prompt and output tokens recovered from a run's raw harness stream."""
    if not raw.exists():
        return None, None
    prompt = output = 0
    for line in raw.read_text(errors="ignore").splitlines():
        try:
            m = json.loads(line)
        except json.JSONDecodeError:
            continue
        t = m.get("type")
        if harness == "claude" and t == "result":
            u = m.get("usage") or {}
            prompt += u.get("input_tokens", 0) + u.get("cache_read_input_tokens", 0) \
                + u.get("cache_creation_input_tokens", 0)
            output += u.get("output_tokens", 0)
        elif harness == "codex" and t == "turn.completed":
            u = m.get("usage") or {}
            prompt += u.get("input_tokens", 0)
            output += u.get("output_tokens", 0)
        elif harness == "opencode" and t == "step_finish":
            tk = (m.get("part") or {}).get("tokens") or {}
            c = tk.get("cache") or {}
            prompt += tk.get("input", 0) + c.get("read", 0) + c.get("write", 0)
            output += tk.get("output", 0)
        elif harness == "pi" and t == "message_end" and (m.get("message") or {}).get("role") == "assistant":
            u = m["message"].get("usage") or {}
            prompt += u.get("input", 0) + u.get("cacheRead", 0) + u.get("cacheWrite", 0)
            output += u.get("output", 0)
    return prompt, output


def tool_definition_size(bin_dir: str) -> tuple[int, int] | None:
    """Characters and rough tokens (chars/4) of the tool definitions the binary advertises."""
    try:
        out = subprocess.run([str(Path(bin_dir) / "pathfinder"), "tool", "--list"],
                             capture_output=True, text=True, timeout=30).stdout
        tools = json.loads(out)
        tools = tools if isinstance(tools, list) else tools.get("tools", [])
        chars = sum(len(t.get("description", "")) + len(json.dumps(t.get("inputSchema", {})))
                    for t in tools)
        return chars, chars // 4
    except (OSError, ValueError, subprocess.TimeoutExpired):
        return None


GRADER = {"key": None, "model": None, "via": "openrouter"}


def claude_grade(prompt: str) -> dict:
    """The grader through the Claude Code CLI, on whatever account it's signed in
    to (a subscription token in unattended runs): no API key needed."""
    out = subprocess.run(["claude", "-p", "--model", GRADER["model"] or "haiku", "--output-format", "text",
                          "--no-session-persistence", "--tools", ""],
                         input=prompt, capture_output=True, text=True, timeout=300)
    m = re.search(r"\{.*\}", out.stdout, re.S)
    return json.loads(m.group(0)) if m else {"raw": (out.stdout or out.stderr)[:300]}


def make_judge(run_dir: Path):
    """A cached grader-model call for checks that need judgment; None without a key."""
    if not GRADER["key"] and GRADER["via"] != "claude":
        return None
    cache_path = run_dir / "grader.json"

    def judge(key: str, prompt: str):
        cache = json.loads(cache_path.read_text()) if cache_path.exists() else {}
        if key in cache:
            return cache[key]
        if GRADER["via"] == "claude":
            try:
                verdict = claude_grade(prompt)
            except Exception as e:  # report, don't crash the suite
                return {"error": f"{type(e).__name__}: {e}"}
            cache[key] = verdict
            cache_path.write_text(json.dumps(cache, indent=2))
            return verdict
        body = json.dumps({"model": GRADER["model"], "temperature": 0,
                           "response_format": {"type": "json_object"},
                           "messages": [{"role": "user", "content": prompt}]}).encode()
        req = urllib.request.Request("https://openrouter.ai/api/v1/chat/completions", data=body,
                                     headers={"Authorization": f"Bearer {GRADER['key']}",
                                              "Content-Type": "application/json"})
        try:
            with urllib.request.urlopen(req, timeout=120) as resp:
                text = json.loads(resp.read())["choices"][0]["message"]["content"]
            m = re.search(r"\{.*\}", text, re.S)
            verdict = json.loads(m.group(0)) if m else {"raw": text[:300]}
        except Exception as e:  # report, don't crash the suite
            return {"error": f"{type(e).__name__}: {e}"}
        cache[key] = verdict
        cache_path.write_text(json.dumps(cache, indent=2))
        return verdict

    return judge


def score(run_dir: Path, scen: dict, events: list[dict], streams_subagents: bool,
          turns: list[dict] | None = None) -> list[dict]:
    spans = [(t["started"], t["ended"]) for t in (turns or []) if "started" in t]
    ctx = Ctx(events=events, db_path=run_dir / "pathfinder-home" / "harness.sqlite",
              workspace=run_dir / "workspace", fixture_lines=fixture_lines(scen["fixture"]),
              user_turns=scen["turns"], streams_subagents=streams_subagents, turn_spans=spans,
              judge=make_judge(run_dir))
    out = []
    for c in scen["checks"]:
        params = {k: v for k, v in c.items() if k != "check"}
        try:
            status, detail = CHECKS[c["check"]](ctx, params)
        except Exception as e:  # a broken check must not hide the others
            status, detail = "error", f"{type(e).__name__}: {e}"
        out.append({"check": c["check"], "params": params, "status": status, "detail": detail})
    return out


def rescore(out: Path, scenarios: list[dict], opts) -> list[dict]:
    """Re-run the checks over finished runs (after fixing a check or the normalizer)."""
    by_id = {s["id"]: s for s in scenarios}
    results = json.loads((out / "results.json").read_text())
    for r in results:
        scen = by_id.get(r["scenario"])
        run_dir = out / r["dir"]
        if not scen or not (run_dir / "events.jsonl").exists():
            continue
        events = [json.loads(l) for l in (run_dir / "events.jsonl").read_text().splitlines() if l.strip()]
        for e in events:  # re-normalize Pathfinder tool names from the raw MCP tool name
            if e["name"].startswith("mcp__"):
                e["tool"] = mcp_tool(e["name"])
            e["tool"] = canonical_tool(e.get("merged_tool") or e["tool"], e["input"])
        (run_dir / "events.jsonl").write_text("\n".join(json.dumps(e) for e in events) + "\n")
        r["checks"] = score(run_dir, scen, events, ADAPTERS[r["harness"]].streams_subagents,
                            r["turns"])
        r.update(run_metrics(r, run_dir))
        (run_dir / "result.json").write_text(json.dumps(r, indent=2))
    (out / "results.json").write_text(json.dumps(results, indent=2))
    write_report(results, out, opts)
    return results


def label(c):
    p = c["params"]
    bits = [str(p[k]) for k in ("turn",) if k in p]
    for k in ("any", "kinds", "outcome", "files"):
        if k in p:
            v = p[k]
            bits.append(",".join(x.replace("pathfinder_", "") for x in v) if isinstance(v, list) else str(v))
    if p.get("present") is False:
        bits.append("absent")
    return c["check"] + (f"({' '.join(bits)})" if bits else "")


def write_report(results, out: Path, opts, repo_changed: bool = False):
    harnesses = sorted({r["harness"] for r in results})
    lines = [f"# Pathfinder harness evals — {out.name}", "",
             f"Binary: `{opts.bin_dir}/pathfinder`. Trials per scenario: {opts.trials}."
             + (f" Model: `{opts.openrouter}` via OpenRouter for every harness." if getattr(opts, "openrouter", None) else ""), ""]
    defs = tool_definition_size(opts.bin_dir)
    if defs:
        lines += [f"Pathfinder tool definitions: {defs[0]:,} characters (~{defs[1]:,} tokens).", ""]
    if repo_changed:
        lines += ["> **REPO MODIFIED during this run.** An agent edited files outside its workspace, "
                  "so these results are invalid.", ""]
    # Scenario × harness: fraction of runs where every check passed.
    lines += ["| Scenario | " + " | ".join(harnesses) + " |",
              "|---|" + "---|" * len(harnesses)]
    for sid in dict.fromkeys(r["scenario"] for r in results):
        row = [sid]
        for h in harnesses:
            runs = [r for r in results if r["harness"] == h and r["scenario"] == sid]
            if not runs:
                row.append("–")
                continue
            ok = sum(1 for r in runs if not r.get("error")
                     and all(check_ok(c) for c in r["checks"]))
            row.append(f"{ok}/{len(runs)}")
        lines.append("| " + " | ".join(row) + " |")
    # Per-harness cost of following the protocol.
    lines += ["", "## Cost per run", "",
              "| Harness | All checks passed | Prompt tokens | Output tokens | Pathfinder calls | Pathfinder errors |",
              "|---|---|---|---|---|---|"]
    for h in harnesses:
        rs = [r for r in results if r["harness"] == h]
        ok = sum(1 for r in rs if not r.get("error")
                 and all(check_ok(c) for c in r["checks"]))
        avg = lambda k: (sum(r[k] for r in rs if r.get(k) is not None)
                         / max(1, sum(1 for r in rs if r.get(k) is not None)))
        has_tok = any(r.get("prompt_tokens") is not None for r in rs)
        lines.append(f"| {h} | {ok}/{len(rs)} | "
                     + (f"{avg('prompt_tokens') / 1000:.0f}k | {avg('output_tokens') / 1000:.1f}k" if has_tok else "– | –")
                     + f" | {avg('pf_calls'):.1f} | {avg('pf_errors'):.2f} |")
    soft = sorted({label(c) for r in results for c in r["checks"] if c.get("params", {}).get("soft")})
    if soft:
        lines += ["", "## Soft checks", "", "Reported, but not counted in the pass grid.", "",
                  "| Check | " + " | ".join(harnesses) + " |", "|---|" + "---|" * len(harnesses)]
        for lab in soft:
            row = [f"`{lab}`"]
            for h in harnesses:
                cs = [c for r in results if r["harness"] == h for c in r["checks"] if label(c) == lab]
                row.append(f"{sum(c['status'] == 'pass' for c in cs)}/{len(cs)}" if cs else "–")
            lines.append("| " + " | ".join(row) + " |")
    lines += ["", "## Failures", ""]
    any_fail = False
    for r in results:
        bad = [c for c in r["checks"] if not check_ok(c)]
        if r.get("error") or bad:
            any_fail = True
            lines.append(f"- **{r['harness']} / {r['scenario']} / t{r['trial']}** (`{r['dir']}`)")
            if r.get("error"):
                lines.append(f"  - run error: {r['error']}")
            for c in bad:
                lines.append(f"  - `{label(c)}`: {c['detail']}")
    if not any_fail:
        lines.append("None.")
    lines += ["", "## Runs", "", "| Harness | Scenario | Trial | Checks | Seconds | Cost |", "|---|---|---|---|---|---|"]
    for r in results:
        n_ok = sum(c["status"] == "pass" for c in r["checks"])
        n_sk = sum(c["status"] == "skip" for c in r["checks"])
        lines.append(f"| {r['harness']} | {r['scenario']} | {r['trial']} | {n_ok}/{len(r['checks'])}"
                     f"{f' ({n_sk} skip)' if n_sk else ''} | {r['seconds']} | "
                     f"{'$%.2f' % r['cost_usd'] if r.get('cost_usd') else '–'} |")
    (out / "report.md").write_text("\n".join(lines) + "\n")


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("-H", "--harness", default="claude,codex,opencode,pi", help="comma list: " + ",".join(ADAPTERS))
    ap.add_argument("-s", "--scenario", default="all", help="comma list of scenario ids, or all")
    ap.add_argument("-n", "--trials", type=int, default=1)
    ap.add_argument("-j", "--jobs", type=int, default=4)
    ap.add_argument("--bin-dir", default=str(REPO / "app" / "target" / "debug"),
                    help="directory holding the pathfinder binary to test (default: repo debug build)")
    ap.add_argument("--claude-model", default="sonnet")
    ap.add_argument("--codex-model", default=None)
    ap.add_argument("--openrouter", metavar="MODEL",
                    help="route every harness through OpenRouter with this model id (e.g. "
                         "anthropic/claude-sonnet-5), billed to OpenRouter credits instead of "
                         "subscription quotas; the key is read from the keychain item "
                         "openrouter-api-key or $OPENROUTER_API_KEY")
    ap.add_argument("--grader", choices=["openrouter", "claude"], default="openrouter",
                    help="who grades judged checks such as no_leak_judged: an OpenRouter model (needs the "
                         "key) or the Claude Code CLI on its signed-in account (a subscription, no key)")
    ap.add_argument("--grader-model", default=None,
                    help="the grader's model (default: openai/gpt-5-mini on OpenRouter, haiku with --grader claude)")
    ap.add_argument("--opencode-model", default="openai/gpt-6.2-sol")
    ap.add_argument("--pi-model", default="openai/gpt-6.2-sol")
    ap.add_argument("--pi-allow-bash", action="store_true",
                    help="give Pi its shell tool (Pi has no permission system, so it is off by default)")
    ap.add_argument("--codex-bypass-hook-trust", action="store_true",
                    help="trust Pathfinder's hooks in the throwaway CODEX_HOME so edit guards run")
    ap.add_argument("--turn-timeout", type=int, default=600)
    ap.add_argument("--out", default=str(HERE / "results"))
    ap.add_argument("--list", action="store_true", help="list scenarios and exit")
    ap.add_argument("--rescore", metavar="RESULTS_DIR", help="re-run checks over a finished results folder")
    opts = ap.parse_args()
    opts.repo = REPO

    scenarios = load_scenarios()
    if opts.list:
        for s in scenarios:
            print(f"{s['id']:16} {len(s['turns'])} turn(s)  {s['about']}")
        return 0
    if opts.grader == "claude":
        GRADER.update(via="claude", model=opts.grader_model or "haiku")
    elif opts.openrouter or opts.rescore:
        key = os.environ.get("OPENROUTER_API_KEY") or (subprocess.run(
            ["security", "find-generic-password", "-s", "openrouter-api-key", "-w"],
            capture_output=True, text=True).stdout.strip() if shutil.which("security") else "")
        if key:
            GRADER.update(key=key, model=opts.grader_model or "openai/gpt-5-mini")
    if opts.rescore:
        out = Path(opts.rescore)
        opts.trials = max(r["trial"] for r in json.loads((out / "results.json").read_text()))
        rescore(out, scenarios, opts)
        print(f"report: {out / 'report.md'}")
        return 0
    if opts.scenario != "all":
        want = opts.scenario.split(",")
        unknown = set(want) - {s["id"] for s in scenarios}
        if unknown:
            ap.error(f"unknown scenario(s): {', '.join(sorted(unknown))}")
        scenarios = [s for s in scenarios if s["id"] in want]
    harnesses = opts.harness.split(",")
    for h in harnesses:
        if h not in ADAPTERS:
            ap.error(f"unknown harness {h}")
    missing = which_missing(harnesses)
    if missing:
        ap.error(f"not on PATH: {', '.join(missing)}")
    if not (Path(opts.bin_dir) / "pathfinder").exists():
        ap.error(f"no pathfinder binary in {opts.bin_dir}; run `cargo build` in app/ first")

    if opts.openrouter:
        opts.openrouter_key = os.environ.get("OPENROUTER_API_KEY") or subprocess.run(
            ["security", "find-generic-password", "-s", "openrouter-api-key", "-w"],
            capture_output=True, text=True).stdout.strip()
        if not opts.openrouter_key:
            ap.error("--openrouter needs $OPENROUTER_API_KEY or keychain item openrouter-api-key")
    out = Path(opts.out) / datetime.now().strftime("%Y%m%d-%H%M%S")
    out.mkdir(parents=True)
    jobs = [(h, s, t) for h in harnesses for s in scenarios for t in range(1, opts.trials + 1)]
    print(f"{len(jobs)} run(s) → {out}", flush=True)
    results = []
    before = repo_state()
    with cf.ThreadPoolExecutor(max_workers=opts.jobs) as pool:
        futs = {pool.submit(run_one, opts, h, s, t, out): (h, s["id"], t) for h, s, t in jobs}
        for f in cf.as_completed(futs):
            h, sid, t = futs[f]
            try:
                r = f.result()
            except Exception as e:
                r = {"harness": h, "scenario": sid, "trial": t, "dir": "", "turns": [],
                     "checks": [], "error": f"{type(e).__name__}: {e}", "seconds": 0, "cost_usd": None}
            results.append(r)
            bad = [c["check"] for c in r["checks"] if not check_ok(c)]
            mark = "ERROR" if r.get("error") else ("FAIL " + ",".join(bad) if bad else "ok")
            print(f"  {h:7} {sid:16} t{t}  {mark}  ({r['seconds']}s)", flush=True)
    order = {(h, s["id"], t): i for i, (h, s, t) in enumerate(jobs)}
    results.sort(key=lambda r: order.get((r["harness"], r["scenario"], r["trial"]), 0))
    (out / "results.json").write_text(json.dumps(results, indent=2))
    repo_changed = repo_state() != before
    write_report(results, out, opts, repo_changed)
    print(f"report: {out / 'report.md'}")
    if repo_changed:
        print("REPO MODIFIED during the run: an agent edited files outside its workspace. "
              "Check `git status` and treat these results as invalid.", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
