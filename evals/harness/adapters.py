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


# Merged tools (0.6) mapped back to the logical operation, so checks and the
# baseline comparison speak one vocabulary: (tool, selector field) -> {value: name}.
MERGED = {
    "pathfinder_session": ("action", {"start": "pathfinder_session_start",
                                      "status": "pathfinder_session_status",
                                      "end": "pathfinder_session_end"}),
    "pathfinder_map": ("action", {"set": "pathfinder_map_set", "change": "pathfinder_map_change",
                                  "focus": "pathfinder_part_focus"}),
    "pathfinder_source": ("action", {"find": "pathfinder_source_find", "open": "pathfinder_source_open",
                                     "verify": "pathfinder_source_verify_quotes",
                                     "web": "pathfinder_web_search"}),
    "pathfinder_report": ("view", {"why": "pathfinder_why", "coverage": "pathfinder_coverage"}),
    "pathfinder_work_begin": ("kind", {"handoff": "pathfinder_handoff_begin",
                                       "delegate": "pathfinder_delegate_begin"}),
}


def canonical_tool(tool: str | None, inp: dict) -> str | None:
    """`pathfinder_session` + action start -> `pathfinder_session_start`, and so on."""
    if tool in MERGED:
        field, names = MERGED[tool]
        return names.get(str((inp or {}).get(field, "")).lower(), tool)
    return tool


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
        if self.opts.openrouter:
            env.pop("CLAUDE_CODE_OAUTH_TOKEN", None)
            # OpenRouter's Anthropic-compatible endpoint, billed to OpenRouter credits.
            env["ANTHROPIC_BASE_URL"] = "https://openrouter.ai/api"
            env["ANTHROPIC_AUTH_TOKEN"] = env["OPENROUTER_API_KEY"]
            env["ANTHROPIC_API_KEY"] = ""
            # Pin every model slot so background and subagent calls use the eval model too.
            for var in ("ANTHROPIC_SMALL_FAST_MODEL", "ANTHROPIC_DEFAULT_HAIKU_MODEL",
                        "ANTHROPIC_DEFAULT_SONNET_MODEL", "ANTHROPIC_DEFAULT_OPUS_MODEL",
                        "CLAUDE_CODE_SUBAGENT_MODEL"):
                env[var] = self.opts.openrouter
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
        model = self.opts.openrouter or self.opts.claude_model
        if model:
            cmd += ["--model", model]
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
                # Claude's figure uses Anthropic list prices; through OpenRouter it is not the bill.
                meta["cost_usd"] = None if self.opts.openrouter else m.get("total_cost_usd")
                meta["is_error"] = m.get("is_error")
                meta["result_subtype"] = m.get("subtype")
                # `usage` covers this invocation; `modelUsage` is cumulative across --resume.
                u = m.get("usage") or {}
                meta["prompt_tokens"] = u.get("input_tokens", 0) + u.get("cache_read_input_tokens", 0) \
                    + u.get("cache_creation_input_tokens", 0)
                meta["output_tokens"] = u.get("output_tokens", 0)
                meta["models"] = sorted((m.get("modelUsage") or {}).keys())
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
        if auth.exists() and not self.opts.openrouter:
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
        if self.opts.openrouter:
            # Top-level keys must come before any table in TOML.
            text = (f'model_provider = "openrouter"\nmodel = "{self.opts.openrouter}"\n\n'
                    + text.rstrip() + '\n\n[model_providers.openrouter]\nname = "OpenRouter"\n'
                    'base_url = "https://openrouter.ai/api/v1"\nenv_key = "OPENROUTER_API_KEY"\n'
                    'wire_api = "responses"\n')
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
        if self.opts.codex_model and not self.opts.openrouter:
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
                u = m.get("usage") or {}
                meta["usage"] = u
                meta["prompt_tokens"] = meta.get("prompt_tokens", 0) + u.get("input_tokens", 0)
                meta["output_tokens"] = meta.get("output_tokens", 0) + u.get("output_tokens", 0)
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


EDIT_TOOLS = {"edit", "write", "patch", "apply_patch", "multiedit"}
CODE_CALL_RE = re.compile(r"tools\.pathfinder\.(pathfinder_[a-z_]+)\s*\(")


def _js_object(code: str, start: int) -> dict:
    """Best-effort parse of the JS object literal passed to a code-mode tool call."""
    i = code.find("{", start)
    if i < 0 or code[start:i].strip(" (\n"):
        return {}
    depth, j, quote = 0, i, None
    while j < len(code):
        ch = code[j]
        if quote:
            if ch == "\\":
                j += 1
            elif ch == quote:
                quote = None
        elif ch in "\"'`":
            quote = ch
        elif ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                break
        j += 1
    raw = code[i:j + 1]
    raw = re.sub(r"([{,]\s*)([A-Za-z_]\w*)\s*:", r'\1"\2":', raw)
    raw = re.sub(r"'([^'\\]*)'", r'"\1"', raw)
    raw = re.sub(r",\s*([}\]])", r"\1", raw)
    try:
        return json.loads(raw)
    except json.JSONDecodeError:
        return {"_raw": raw[:2000]}


class OpenCodeAdapter(Adapter):
    name = "opencode"
    streams_subagents = False  # child sessions are not streamed by `opencode run`

    # Deny by default: `--auto` approves anything that is not explicitly denied.
    PERMISSION = {
        "edit": "allow",
        "external_directory": "deny",
        "webfetch": "deny",
        "bash": {"*": "deny", "pathfinder *": "allow", "git *": "allow",
                 "python3 *": "allow", "ls *": "allow", "cat *": "allow"},
    }

    def prepare(self, run_dir, env):
        env = dict(env)
        xdg = run_dir / "opencode-config"
        xdg.mkdir(parents=True, exist_ok=True)
        env["XDG_CONFIG_HOME"] = str(xdg)  # sign-ins stay in XDG_DATA_HOME
        out = subprocess.run(["pathfinder", "setup", "opencode"], env=env,
                             capture_output=True, text=True, timeout=60)
        (run_dir / "setup.log").write_text(out.stdout + out.stderr)
        if out.returncode != 0:
            raise RuntimeError(f"pathfinder setup opencode failed: {out.stderr[-400:]}")
        if not (xdg / "opencode" / "plugins" / "pathfinder.ts").is_file():
            raise RuntimeError("pathfinder setup opencode did not install the plugin")
        cfg_path = xdg / "opencode" / "opencode.json"
        cfg = json.loads(cfg_path.read_text())
        cfg["permission"] = self.PERMISSION
        if self.opts.openrouter:
            # OpenCode's background model (titles, summaries) would otherwise pick its own.
            cfg["model"] = cfg["small_model"] = f"openrouter/{self.opts.openrouter}"
        cfg_path.write_text(json.dumps(cfg, indent=2))
        return env

    def run_turn(self, turn, message, workspace, env, state, raw_log):
        cmd = ["opencode", "run", "--standalone", "--format", "json", "--auto", "--archived"]
        model = f"openrouter/{self.opts.openrouter}" if self.opts.openrouter else self.opts.opencode_model
        if model:
            cmd += ["--model", model]
        if "session_id" in state:
            cmd += ["--session", state["session_id"]]
        cmd.append(message)

        proc = _run(cmd, workspace, env, raw_log, self.opts.turn_timeout)
        events, meta = [], {"exit": proc["exit"], "timed_out": proc["timed_out"], "cost_usd": 0.0}
        for line in proc["stdout"].splitlines():
            try:
                m = json.loads(line)
            except json.JSONDecodeError:
                continue
            sid = m.get("sessionID")
            if sid and "session_id" not in state:
                state["session_id"] = sid
            sub = bool(sid) and sid != state.get("session_id")
            part = m.get("part") or {}
            base_ev = {"turn": turn, "name": "", "tool": None, "via": None, "input": {},
                       "subagent": sub, "error": None, "text": ""}
            t = m.get("type")
            if t == "text" and (part.get("text") or "").strip():
                events.append({**base_ev, "kind": "text", "text": part["text"]})
            elif t == "step_finish":
                meta["cost_usd"] += part.get("cost") or 0.0
                tk = part.get("tokens") or {}
                cache = tk.get("cache") or {}
                meta["prompt_tokens"] = meta.get("prompt_tokens", 0) + tk.get("input", 0) \
                    + cache.get("read", 0) + cache.get("write", 0)
                meta["output_tokens"] = meta.get("output_tokens", 0) + tk.get("output", 0)
            elif t == "error":
                meta["is_error"] = True
                meta["error"] = json.dumps(m)[:500]
            elif t == "tool_use":
                name = part.get("tool", "")
                st = part.get("state") or {}
                inp = st.get("input") or {}
                err = st.get("error") if st.get("status") == "error" else None
                if name == "execute":
                    # Code mode: Pathfinder MCP tools are called from JS as tools.pathfinder.X(...).
                    code = inp.get("code", "")
                    calls = list(CODE_CALL_RE.finditer(code))
                    for c in calls:
                        events.append({**base_ev, "kind": "tool", "name": "execute",
                                       "tool": c.group(1), "via": "mcp",
                                       "input": _js_object(code, c.end()), "error": err})
                    if not calls:
                        events.append({**base_ev, "kind": "tool", "name": "execute",
                                       "input": {"code": code[:2000]}, "error": err})
                    continue
                m2 = re.search(r"pathfinder_(pathfinder_[a-z_]+)$", name)
                if m2:
                    events.append({**base_ev, "kind": "tool", "name": name, "tool": m2.group(1),
                                   "via": "mcp", "input": inp, "error": err})
                elif name == "bash" and _cli_tool(inp.get("command", "")):
                    events.append({**base_ev, "kind": "tool", "name": name,
                                   "tool": _cli_tool(inp["command"]), "via": "cli",
                                   "input": _cli_input(inp["command"]) or inp, "error": err})
                elif name in EDIT_TOOLS:
                    events.append({**base_ev, "kind": "edit", "name": name, "input": inp, "error": err})
                elif name == "task":
                    events.append({**base_ev, "kind": "subagent", "name": name, "input": inp, "error": err})
                else:
                    events.append({**base_ev, "kind": "tool", "name": name, "via": "native",
                                   "input": inp, "error": err})
        return events, meta


class PiAdapter(Adapter):
    name = "pi"
    streams_subagents = False  # Pi has no built-in subagents

    def prepare(self, run_dir, env):
        env = dict(env)
        if self.opts.openrouter:
            # Pi prefers its own stored sign-in over $OPENROUTER_API_KEY; an empty
            # agent folder leaves the passed key as the only credential.
            agent = run_dir / "pi-agent"
            agent.mkdir(parents=True, exist_ok=True)
            env["PI_CODING_AGENT_DIR"] = str(agent)
        return env

    def run_turn(self, turn, message, workspace, env, state, raw_log):
        repo = self.opts.repo
        state.setdefault("session_id", str(uuid.uuid4()))
        sessions = workspace.parent / "pi-sessions"
        cmd = [
            "pi", "-p", "--mode", "json",
            # Only the Pathfinder extension and skill, none of the user's own.
            "--no-extensions", "-e", str(repo / "plugins" / "pi" / "extensions" / "pathfinder.ts"),
            "--no-skills", "--skill", str(repo / "skills" / "pathfinder"),
            "--no-context-files", "--no-mcp",
            "--session-dir", str(sessions), "--session-id", state["session_id"],
        ]
        if not self.opts.pi_allow_bash:
            # Pi has no permission system; keep the shell off unless asked.
            cmd += ["--exclude-tools", "bash"]
        model = f"openrouter/{self.opts.openrouter}" if self.opts.openrouter else self.opts.pi_model
        if model:
            cmd += ["--model", model]
        cmd += ["--", message]

        proc = _run(cmd, workspace, env, raw_log, self.opts.turn_timeout)
        events, meta, by_id = [], {"exit": proc["exit"], "timed_out": proc["timed_out"],
                                   "cost_usd": 0.0}, {}
        for line in proc["stdout"].splitlines():
            try:
                m = json.loads(line)
            except json.JSONDecodeError:
                continue
            if m.get("type") != "message_end":
                continue
            msg = m.get("message") or {}
            role = msg.get("role")
            content = msg.get("content") if isinstance(msg.get("content"), list) else []
            base_ev = {"turn": turn, "name": "", "tool": None, "via": None, "input": {},
                       "subagent": False, "error": None, "text": ""}
            if role == "assistant":
                u = msg.get("usage") or {}
                meta["cost_usd"] += (u.get("cost") or {}).get("total") or 0.0
                meta["prompt_tokens"] = meta.get("prompt_tokens", 0) + u.get("input", 0) \
                    + u.get("cacheRead", 0) + u.get("cacheWrite", 0)
                meta["output_tokens"] = meta.get("output_tokens", 0) + u.get("output", 0)
                if msg.get("stopReason") == "error":
                    meta["is_error"] = True
                    meta["error"] = (msg.get("errorMessage") or "")[:500]
                for c in content:
                    if c.get("type") == "text" and c.get("text", "").strip():
                        events.append({**base_ev, "kind": "text", "text": c["text"]})
                    elif c.get("type") == "toolCall":
                        name, inp = c.get("name", ""), c.get("arguments") or {}
                        ev = {**base_ev, "kind": "tool", "name": name, "input": inp, "via": "native"}
                        if name == "pathfinder_subagent":
                            ev["kind"] = "subagent"  # a separate pi process
                        elif name.startswith("pathfinder_"):
                            ev["tool"] = name
                        elif name == "bash" and _cli_tool(inp.get("command", "")):
                            ev.update(tool=_cli_tool(inp["command"]), via="cli",
                                      input=_cli_input(inp["command"]) or inp)
                        elif name in EDIT_TOOLS:
                            ev["kind"] = "edit"
                        by_id[c.get("id")] = ev
                        events.append(ev)
            elif role == "toolResult" and msg.get("isError"):
                ev = by_id.get(msg.get("toolCallId"))
                if ev is not None:
                    ev["error"] = _text_of(msg.get("content"))[:500] or "error"
        return events, meta


ADAPTERS = {"claude": ClaudeAdapter, "codex": CodexAdapter,
            "opencode": OpenCodeAdapter, "pi": PiAdapter}


def _text_of(content) -> str:
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        return " ".join(c.get("text", "") for c in content if isinstance(c, dict))
    return str(content)


def _run(cmd, cwd, env, raw_log: Path, timeout: int) -> dict:
    started = time.time()
    timed_out = False
    # OpenCode (and other Bun/Node tools) take the project folder from $PWD, not
    # the process cwd; an inherited PWD would point the agent at the runner's folder.
    env = {**env, "PWD": str(cwd)}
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
