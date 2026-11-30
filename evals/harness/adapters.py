"""Harness adapters: run one scripted user turn headless and normalize the transcript.

Every adapter turns a harness's native event stream into a list of events:

    {"turn": int, "kind": "tool" | "text" | "edit" | "subagent",
     "name": str,              # raw tool name as the harness reported it
     "tool": str | None,       # Pathfinder tool name (pathfinder_*) when it is one
     "via": "mcp" | "cli" | "native" | None,
     "input": dict, "subagent": bool | None, "error": str | None, "text": str}

`subagent` is True when the harness says the event happened inside a subagent,
False when it happened in the main thread, and None when the harness does not
stream subagent internals (then only main-thread events are visible at all).
"""

from __future__ import annotations

import json
import os
import re
import shlex
import shutil
import subprocess
import time
import uuid
from pathlib import Path

CLI_TOOL_RE = re.compile(r"pathfinder\s+tool\s+(pathfinder_[a-z_]+)")


def mcp_tool(name: str) -> str | None:
    """`mcp__plugin_pathfinder_pathfinder__pathfinder_x` (or `mcp__pathfinder__…`) → `pathfinder_x`."""
    if not name.startswith("mcp__") or "pathfinder" not in name:
        return None
    last = name.rsplit("__", 1)[-1]
    return last if last.startswith("pathfinder_") else None


def _cli_tool(command: str) -> str | None:
    m = CLI_TOOL_RE.search(command or "")
    return m.group(1) if m else None


def _cli_input(command: str) -> dict:
    """Best-effort recovery of the JSON a shell call piped into `pathfinder tool`."""
    m = re.search(r"(\{.*\})", command or "", re.S)
    if not m:
        return {}
    raw = m.group(1).replace('\\"', '"')
    try:
        return json.loads(raw)
    except json.JSONDecodeError:
        return {}


class Adapter:
    name = "base"
    # Whether the harness streams tool calls made inside subagents.
    streams_subagents = False

    def __init__(self, opts):
        self.opts = opts

    def prepare(self, run_dir: Path, env: dict) -> dict:
        return env

    def run_turn(self, turn: int, message: str, workspace: Path, env: dict,
                 state: dict, raw_log: Path) -> tuple[list[dict], dict]:
        raise NotImplementedError


class ClaudeAdapter(Adapter):
    name = "claude"
    streams_subagents = True

    ALLOWED = [
        "mcp__plugin_pathfinder_pathfinder",
        "Read", "Grep", "Glob", "Edit", "Write", "MultiEdit",
        "Task", "Agent", "Skill", "ToolSearch", "TodoWrite",
        "Bash(pathfinder:*)", "Bash(git:*)", "Bash(python3:*)", "Bash(ls:*)", "Bash(cat:*)",
    ]

    def prepare(self, run_dir, env):
        env = dict(env)
        # Keep account-level claude.ai connectors out of the eval context.
        env["ENABLE_CLAUDEAI_MCP_SERVERS"] = "false"
        return env

    def run_turn(self, turn, message, workspace, env, state, raw_log):
        cmd = [
            "claude", "-p", message,
            "--plugin-dir", str(self.opts.repo / "plugins" / "claude"),
            "--setting-sources", "project",
            "--output-format", "stream-json", "--verbose",
            "--permission-mode", "acceptEdits",
            "--allowedTools", ",".join(self.ALLOWED),
        ]
        if self.opts.claude_model:
            cmd += ["--model", self.opts.claude_model]
        if "session_id" in state:
            cmd += ["--resume", state["session_id"]]
        else:
            state["session_id"] = str(uuid.uuid4())
            cmd += ["--session-id", state["session_id"]]

        proc = _run(cmd, workspace, env, raw_log, self.opts.turn_timeout)
        events, meta, by_id = [], {"exit": proc["exit"], "timed_out": proc["timed_out"]}, {}
        for line in proc["stdout"].splitlines():
            try:
                m = json.loads(line)
            except json.JSONDecodeError:
                continue
            t = m.get("type")
            sub = m.get("parent_tool_use_id") is not None
            if t == "assistant":
                for c in m["message"].get("content", []):
                    if c.get("type") == "tool_use":
                        name, inp = c["name"], c.get("input") or {}
                        tool, via = mcp_tool(name), "native"
                        if tool:
                            via = "mcp"
                        elif name == "Bash" and _cli_tool(inp.get("command", "")):
                            tool, via = _cli_tool(inp["command"]), "cli"
                            inp = _cli_input(inp["command"]) or inp
                        ev = {"turn": turn, "kind": "subagent" if name in ("Task", "Agent") else "tool",
                              "name": name, "tool": tool, "via": via, "input": inp,
                              "subagent": sub, "error": None, "text": ""}
                        if name in ("Edit", "Write", "MultiEdit", "NotebookEdit"):
                            ev["kind"] = "edit"
                        by_id[c.get("id")] = ev
                        events.append(ev)
                    elif c.get("type") == "text" and c.get("text", "").strip():
                        events.append({"turn": turn, "kind": "text", "name": "", "tool": None,
                                       "via": None, "input": {}, "subagent": sub,
                                       "error": None, "text": c["text"]})
            elif t == "user":
                content = m.get("message", {}).get("content")
                if isinstance(content, list):
                    for c in content:
                        if c.get("type") == "tool_result" and c.get("is_error"):
                            ev = by_id.get(c.get("tool_use_id"))
                            if ev is not None:
                                ev["error"] = _text_of(c.get("content"))[:500]
            elif t == "result":
                meta["cost_usd"] = m.get("total_cost_usd")
                meta["is_error"] = m.get("is_error")
                meta["result_subtype"] = m.get("subtype")
        return events, meta


class CodexAdapter(Adapter):
    name = "codex"
    streams_subagents = False

    def prepare(self, run_dir, env):
        env = dict(env)
        real_home = Path(os.environ.get("CODEX_HOME") or Path.home() / ".codex")
        home = run_dir / "codex-home"
        home.mkdir(parents=True, exist_ok=True)
        auth = real_home / "auth.json"
        if auth.exists():
            (home / "auth.json").symlink_to(auth)
        env["CODEX_HOME"] = str(home)
        out = subprocess.run(["pathfinder", "setup", "codex"], env=env,
                             capture_output=True, text=True, timeout=60)
        (run_dir / "setup.log").write_text(out.stdout + out.stderr)
        if out.returncode != 0:
            raise RuntimeError(f"pathfinder setup codex failed: {out.stderr[-400:]}")
        # Codex launches MCP servers with only HOME, PATH, USER and a few more, so
        # setup must pass PATHFINDER_HOME through `env_vars`; without it the server
        # would write to the user's real database. Refuse to run if it is missing,
        # and pin the binary under test.
        binary = shutil.which("pathfinder", path=env["PATH"])
        cfg = home / "config.toml"
        text = cfg.read_text()
        env_line = next((l for l in text.splitlines() if l.startswith("env_vars")), "")
        if '"PATHFINDER_HOME"' not in env_line:
            raise RuntimeError("setup did not pass PATHFINDER_HOME to the Codex MCP server")
        if 'default_tools_approval_mode = "approve"' not in text:
            raise RuntimeError("setup did not pre-approve Pathfinder's Codex MCP tools")
        text = text.replace('command = "pathfinder"', f'command = "{binary}"', 1)
        if binary not in text:
            raise RuntimeError("could not pin the Pathfinder binary in the Codex config")
        cfg.write_text(text)
        # Same for hooks: run the binary under test against the throwaway home.
        hooks = home / "hooks.json"
        prefix = f"env PATHFINDER_HOME={shlex.quote(env['PATHFINDER_HOME'])} {shlex.quote(binary)} hook"
        hooks.write_text(hooks.read_text().replace('"pathfinder hook', f'"{prefix}'))
        return env

    def run_turn(self, turn, message, workspace, env, state, raw_log):
        base = ["codex", "exec"]
        if "thread_id" in state:
            base += ["resume", state["thread_id"]]
        cmd = base + [
            "--json", "--skip-git-repo-check",
            "-c", 'sandbox_mode="workspace-write"',
        ]
        if self.opts.codex_bypass_hook_trust:
            cmd.append("--dangerously-bypass-hook-trust")
        if self.opts.codex_model:
            cmd += ["-m", self.opts.codex_model]
        cmd.append(message)

        proc = _run(cmd, workspace, env, raw_log, self.opts.turn_timeout)
        events, meta = [], {"exit": proc["exit"], "timed_out": proc["timed_out"]}
        for line in proc["stdout"].splitlines():
            try:
                m = json.loads(line)
            except json.JSONDecodeError:
                continue
            t = m.get("type")
            if t == "thread.started" and m.get("thread_id"):
                state.setdefault("thread_id", m["thread_id"])
            elif t == "turn.completed":
                meta["usage"] = m.get("usage")
            elif t in ("turn.failed", "error"):
                meta["is_error"] = True
                meta["error"] = json.dumps(m)[:500]
            elif t == "item.completed":
                it = m.get("item") or {}
                ty = it.get("type")
                base_ev = {"turn": turn, "name": "", "tool": None, "via": None, "input": {},
                           "subagent": False, "error": None, "text": ""}
                if ty == "agent_message" and (it.get("text") or "").strip():
                    events.append({**base_ev, "kind": "text", "text": it["text"]})
                elif ty == "mcp_tool_call":
                    tool = it.get("tool") if it.get("server") == "pathfinder" else None
                    events.append({**base_ev, "kind": "tool",
                                   "name": f"{it.get('server')}.{it.get('tool')}",
                                   "tool": tool, "via": "mcp",
                                   "input": it.get("arguments") or {},
                                   "error": (it.get("error") or {}).get("message")})
                elif ty == "command_execution":
                    c = it.get("command", "")
                    tool = _cli_tool(c)
                    failed = it.get("exit_code") not in (0, None)
                    events.append({**base_ev, "kind": "tool", "name": "shell",
                                   "tool": tool, "via": "cli" if tool else "native",
                                   "input": (_cli_input(c) if tool else {}) or {"command": c},
                                   "error": (it.get("aggregated_output") or "")[-300:] if failed else None})
                elif ty == "file_change":
                    events.append({**base_ev, "kind": "edit", "name": "apply_patch",
                                   "input": {"changes": it.get("changes")},
                                   "error": None if it.get("status") != "failed" else "failed"})
                elif ty and ("agent" in ty or "collab" in ty):
                    events.append({**base_ev, "kind": "subagent", "name": ty, "input": it})
        return events, meta


ADAPTERS = {"claude": ClaudeAdapter, "codex": CodexAdapter}


def _text_of(content) -> str:
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        return " ".join(c.get("text", "") for c in content if isinstance(c, dict))
    return str(content)


def _run(cmd, cwd, env, raw_log: Path, timeout: int) -> dict:
    started = time.time()
    timed_out = False
    try:
        p = subprocess.run(cmd, cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                           capture_output=True, text=True, timeout=timeout)
        stdout, stderr, code = p.stdout, p.stderr, p.returncode
    except subprocess.TimeoutExpired as e:
        stdout = (e.stdout or b"").decode() if isinstance(e.stdout, bytes) else (e.stdout or "")
        stderr = (e.stderr or b"").decode() if isinstance(e.stderr, bytes) else (e.stderr or "")
        code, timed_out = None, True
    with raw_log.open("a") as f:
        f.write(json.dumps({"cmd": cmd[:2] + ["…"], "seconds": round(time.time() - started, 1),
                            "exit": code, "timed_out": timed_out}) + "\n")
        f.write(stdout)
        if stderr.strip():
            f.write("\n# stderr\n" + stderr[-4000:] + "\n")
    return {"stdout": stdout, "stderr": stderr, "exit": code, "timed_out": timed_out}


def which_missing(names) -> list[str]:
    return [n for n in names if shutil.which(n) is None]
