import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

interface PiToolDefinition {
  name: string;
  label?: string;
  description: string;
  parameters: Record<string, unknown>;
  execute: (
    toolCallId: string,
    params: Record<string, unknown>,
    signal?: AbortSignal,
    onUpdate?: unknown,
    ctx?: { cwd?: string; model?: { provider?: string; id?: string } },
  ) => Promise<{
    content: Array<{ type: "text"; text: string }>;
    details?: Record<string, unknown>;
    isError?: boolean;
  }>;
}

interface PiExtensionApi {
  registerTool: (tool: PiToolDefinition) => void;
  registerCommand?: (
    name: string,
    opts: {
      description: string;
      handler: (args: string, ctx: { cwd?: string; ui?: { notify?: (msg: string) => void } }) => Promise<void> | void;
    },
  ) => void;
  on?: (
    event: string,
    handler: (
      event: { toolName?: string; input?: Record<string, unknown> },
      ctx?: { cwd?: string },
    ) => Promise<{ block?: boolean; reason?: string } | void> | { block?: boolean; reason?: string } | void,
  ) => void;
}

interface ToolSchemaSummary {
  name: string;
  description: string;
  inputSchema?: Record<string, unknown>;
}

const FALLBACK_TOOLS: ToolSchemaSummary[] = [
  { name: "pathfinder_session", description: "start (optionally with map), status, or end a Pathfinder session in the current workspace." },
  { name: "pathfinder_map", description: "set, change, or focus the validated task map." },
  { name: "pathfinder_source", description: "find, open, verify quotes in workspace files and PDFs, or search the web." },
  { name: "pathfinder_record_event", description: "Append a non-verdict event (log_entry, touched, claim, told, revisit, retract_claim)." },
  { name: "pathfinder_report", description: "Show the understanding record (why) or ledger coverage." },
  { name: "pathfinder_check_start", description: "Open an understanding check candidate or exam question." },
  { name: "pathfinder_check_secret_for_judge", description: "Read an active check secret strictly for an isolated Judge subagent." },
  { name: "pathfinder_check_judge", description: "Grade a user verdict, record evidence, and retire the check secret." },
  { name: "pathfinder_gate_check", description: "Check a draft reply against active secrets before replying." },
  { name: "pathfinder_work_begin", description: "Open a handoff or delegate edit grant with a git snapshot." },
  { name: "pathfinder_work_finish", description: "Call alone after all edits: record them in the hash-chained ledger and clear the grant." },
];

function discoverTools(): ToolSchemaSummary[] {
  const res = spawnSync("pathfinder", ["tool", "--list"], {
    encoding: "utf8",
    timeout: 5_000,
  });
  if (res.error || res.status !== 0 || !res.stdout) {
    return FALLBACK_TOOLS;
  }
  try {
    const parsed = JSON.parse(res.stdout) as ToolSchemaSummary[] | { tools?: ToolSchemaSummary[] };
    const list = Array.isArray(parsed) ? parsed : parsed.tools;
    if (Array.isArray(list) && list.length > 0) {
      return list;
    }
  } catch {
    // Fall back to static manifest list.
  }
  return FALLBACK_TOOLS;
}

function callPathfinderTool(
  name: string,
  params: Record<string, unknown>,
  cwd: string,
): { text: string; isError: boolean } {
  const res = spawnSync(
    "pathfinder",
    ["tool", name, "--workspace", cwd, "--stdin"],
    {
      input: JSON.stringify(params ?? {}),
      encoding: "utf8",
      timeout: 60_000,
      env: PI_ENV,
    },
  );
  if (res.error) {
    return {
      text: `Failed to invoke pathfinder CLI (${res.error.message}). Install from https://pathfinder.lprsrts.com/install.sh.`,
      isError: true,
    };
  }
  if (res.status !== 0) {
    return {
      text: res.stderr?.trim() || res.stdout?.trim() || `pathfinder tool ${name} exited with status ${res.status}`,
      isError: true,
    };
  }
  return { text: res.stdout?.trim() || "{}", isError: false };
}

function checkPreToolHook(
  toolName: string,
  toolInput: Record<string, unknown>,
  cwd: string,
): { block: boolean; reason?: string } {
  const payload = JSON.stringify({
    cwd,
    hook_event_name: "PreToolUse",
    tool_name: toolName,
    tool_input: toolInput,
  });
  const res = spawnSync("pathfinder", ["hook", "claude", "--event", "PreToolUse"], {
    input: payload,
    encoding: "utf8",
    timeout: 10_000,
    env: PI_ENV,
  });
  if (res.error) {
    return { block: false };
  }
  if (res.status === 2) {
    return {
      block: true,
      reason:
        res.stderr?.trim() ||
        "Blocked by active Pathfinder session. Authorize /handoff or /delegate first.",
    };
  }
  const stdout = res.stdout?.trim();
  if (stdout) {
    try {
      const parsed = JSON.parse(stdout) as {
        decision?: string;
        reason?: string;
        hookSpecificOutput?: {
          permissionDecision?: string;
          permissionDecisionReason?: string;
        };
      };
      const decision =
        parsed.hookSpecificOutput?.permissionDecision ?? parsed.decision;
      if (decision === "deny" || decision === "block") {
        return {
          block: true,
          reason:
            parsed.hookSpecificOutput?.permissionDecisionReason ??
            parsed.reason ??
            "Blocked by active Pathfinder session.",
        };
      }
    } catch {
      // Ignore non-JSON stdout.
    }
  }
  return { block: false };
}

/**
 * Pi Coding Agent extension for Pathfinder.
 *
 * Registers native Pi tools backed by `pathfinder tool <name> --stdin` (no MCP
 * extension required) and enforces session-gated edit/DB protection via
 * `pathfinder hook` while staying completely dormant outside Pathfinder mode.
 */
// Pi has no built-in subagents, so Examiner and Judge run as a fresh `pi -p`
// process: a separate context that never sees this conversation, with tools
// limited to what the role needs (the Judge gets only the two secret tools).
// Pathfinder's hook and tool commands can't tell Pi from Claude Code by themselves.
const PI_ENV = { ...process.env, PATHFINDER_HARNESS: "pi" };

const SUBAGENT_TOOLS: Record<string, string> = {
  examiner: "read,pathfinder_check_start,pathfinder_source",
  judge: "pathfinder_check_secret_for_judge,pathfinder_check_judge",
};

function extensionPath(): string | undefined {
  try {
    return fileURLToPath(import.meta.url);
  } catch {
    return typeof __filename === "string" ? __filename : undefined;
  }
}

function runSubagent(
  role: string,
  prompt: string,
  cwd: string,
  model?: { provider?: string; id?: string },
): { text: string; isError: boolean } {
  const tools = SUBAGENT_TOOLS[role];
  const ext = extensionPath();
  if (!tools || !ext) {
    return { text: `Unknown role \`${role}\` (use examiner or judge), or extension path not found.`, isError: true };
  }
  const args = [
    "-p", "--mode", "json", "--no-session",
    "--no-extensions", "-e", ext,
    "--no-skills", "--no-context-files", "--no-mcp",
    "--tools", tools,
  ];
  if (model?.provider && model?.id) {
    args.push("--model", `${model.provider}/${model.id}`);
  }
  args.push("--", prompt);
  const res = spawnSync("pi", args, { cwd, encoding: "utf8", timeout: 240_000, maxBuffer: 32 * 1024 * 1024 });
  if (res.error || res.status !== 0) {
    return { text: `Subagent failed: ${res.error?.message ?? res.stderr?.trim() ?? `exit ${res.status}`}`, isError: true };
  }
  // Only the subagent's last reply goes back: never its tool results or reasoning.
  let last = "";
  for (const line of (res.stdout ?? "").split("\n")) {
    try {
      const m = JSON.parse(line);
      if (m.type === "message_end" && m.message?.role === "assistant") {
        const text = (m.message.content ?? [])
          .filter((c: { type?: string }) => c.type === "text")
          .map((c: { text?: string }) => c.text ?? "")
          .join("")
          .trim();
        if (text) last = text;
      }
    } catch {
      // not a JSON line
    }
  }
  return { text: last || "Subagent returned no reply.", isError: !last };
}

export default function pathfinderExtension(pi: PiExtensionApi): void {
  const tools = discoverTools();

  for (const tool of tools) {
    pi.registerTool({
      name: tool.name,
      label: tool.name,
      description: tool.description,
      parameters: tool.inputSchema ?? { type: "object", properties: {} },
      async execute(_toolCallId, params, _signal, _onUpdate, ctx) {
        const cwd = ctx?.cwd || process.cwd();
        const result = callPathfinderTool(tool.name, params, cwd);
        return {
          content: [{ type: "text", text: result.text }],
          isError: result.isError,
        };
      },
    });
  }

  pi.registerTool({
    name: "pathfinder_subagent",
    label: "pathfinder_subagent",
    description:
      "Run the Examiner or Judge as a fresh, isolated Pi process (Pi has no built-in subagents). Pass the role's prompt from the Pathfinder skill. Returns only the subagent's final reply.",
    parameters: {
      type: "object",
      required: ["role", "prompt"],
      properties: {
        role: { type: "string", enum: ["examiner", "judge"] },
        prompt: { type: "string" },
      },
    },
    async execute(_toolCallId, params, _signal, _onUpdate, ctx) {
      const cwd = ctx?.cwd || process.cwd();
      const result = runSubagent(String(params.role ?? ""), String(params.prompt ?? ""), cwd, ctx?.model);
      return { content: [{ type: "text", text: result.text }], isError: result.isError };
    },
  });

  if (pi.on) {
    pi.on("tool_call", (event, ctx) => {
      const toolName = event.toolName ?? "";
      if (!toolName || toolName.startsWith("pathfinder_")) {
        return;
      }
      const cwd = ctx?.cwd || process.cwd();
      const verdict = checkPreToolHook(toolName, event.input ?? {}, cwd);
      if (verdict.block) {
        return { block: true, reason: verdict.reason };
      }
    });
  }

  if (pi.registerCommand) {
    pi.registerCommand("pathfinder", {
      description: "Show Pathfinder session status for the current workspace",
      handler(_args, ctx) {
        const cwd = ctx?.cwd || process.cwd();
        const result = callPathfinderTool("pathfinder_session", { action: "status" }, cwd);
        ctx?.ui?.notify?.(result.text);
      },
    });
  }
}
