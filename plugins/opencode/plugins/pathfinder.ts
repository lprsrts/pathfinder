import { spawnSync } from "node:child_process";

// OpenCode 2.x plugin API (`export default { id, setup }`), only the parts used here.
interface ToolEvent {
  tool: string;
  sessionID?: string;
  input?: Record<string, unknown>;
  result?: { content?: Array<{ type: string; text?: string }> };
}

interface PromptEvent {
  sessionID: string;
  prompt?: { text?: string };
}

interface ContextEvent {
  sessionID: string;
  messages: Array<{ role: string; content?: unknown }>;
}

interface PluginContext {
  location?: { directory?: string };
  session: {
    hook(name: "prompt", fn: (e: PromptEvent) => void): unknown;
    hook(name: "context", fn: (e: ContextEvent) => void): unknown;
  };
  tool: {
    hook(name: "execute.before" | "execute.after", fn: (e: ToolEvent) => void): unknown;
  };
}

interface HookResult {
  allow: boolean;
  reason?: string;
  additionalContext?: string;
}

type HookEventName = "PreToolUse" | "PostToolUse" | "UserPromptSubmit";

function runPathfinderHook(
  event: HookEventName,
  cwd: string,
  fields: Record<string, unknown>,
): HookResult {
  const res = spawnSync("pathfinder", ["hook", "claude", "--event", event], {
    input: JSON.stringify({ cwd, hook_event_name: event, ...fields }),
    encoding: "utf8",
    timeout: 10_000,
    // The hook speaks Claude Code's protocol; this says which harness it is.
    env: { ...process.env, PATHFINDER_HARNESS: "opencode" },
  });

  if (res.error) {
    // Stay dormant if the pathfinder binary is not installed on PATH.
    return { allow: true };
  }

  if (res.status === 2) {
    const reason =
      res.stderr?.trim() ||
      "Blocked by active Pathfinder session. Authorize /handoff or /delegate first.";
    return { allow: false, reason };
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
          additionalContext?: string;
        };
      };
      const decision =
        parsed.hookSpecificOutput?.permissionDecision ?? parsed.decision;
      if (decision === "deny" || decision === "block") {
        return {
          allow: false,
          reason:
            parsed.hookSpecificOutput?.permissionDecisionReason ??
            parsed.reason ??
            "Blocked by active Pathfinder session.",
        };
      }
      if (parsed.hookSpecificOutput?.additionalContext) {
        return {
          allow: true,
          additionalContext: parsed.hookSpecificOutput.additionalContext,
        };
      }
    } catch {
      // Non-JSON output is treated as non-blocking.
    }
  }

  return { allow: true };
}

function isPathfinderTool(toolName: string): boolean {
  return toolName.startsWith("pathfinder_") || toolName.includes("pathfinder_");
}

/**
 * OpenCode plugin for Pathfinder (OpenCode 2.x).
 *
 * Dormant outside a Pathfinder session: `pathfinder hook` returns nothing
 * unless the workspace has an active session. During one it
 * - blocks workspace edits without a `/handoff` or `/delegate` grant, and
 *   access to Pathfinder's database and config,
 * - adds the per-message Pathfinder rules (sources only unless `/tell`, open
 *   checks with an Examiner, keep secrets) to the model's view of the user's
 *   latest message, as Claude Code and Codex get from their prompt hook. The
 *   note is added to each model request only; the saved message is unchanged.
 */
const notes = new Map<string, string>();

export default {
  id: "pathfinder",
  setup(ctx: PluginContext) {
    const cwd = () => ctx.location?.directory || process.cwd();

    ctx.session.hook("prompt", (e) => {
      const verdict = runPathfinderHook("UserPromptSubmit", cwd(), {
        prompt: e.prompt?.text ?? "",
      });
      if (verdict.additionalContext) {
        notes.set(e.sessionID, verdict.additionalContext);
      } else {
        notes.delete(e.sessionID);
      }
    });

    ctx.session.hook("context", (e) => {
      const note = notes.get(e.sessionID);
      if (!note) {
        return;
      }
      const last = [...e.messages].reverse().find((m) => m.role === "user");
      if (last && Array.isArray(last.content)) {
        last.content.push({ type: "text", text: `<pathfinder>\n${note}\n</pathfinder>` });
      }
    });

    ctx.tool.hook("execute.before", (e) => {
      if (isPathfinderTool(e.tool)) {
        return;
      }
      const verdict = runPathfinderHook("PreToolUse", cwd(), {
        tool_name: e.tool,
        tool_input: e.input ?? {},
      });
      if (!verdict.allow) {
        throw new Error(verdict.reason);
      }
    });

    ctx.tool.hook("execute.after", (e) => {
      if (isPathfinderTool(e.tool)) {
        return;
      }
      const verdict = runPathfinderHook("PostToolUse", cwd(), {
        tool_name: e.tool,
        tool_input: e.input ?? {},
      });
      if (verdict.additionalContext && Array.isArray(e.result?.content)) {
        e.result.content.push({ type: "text", text: verdict.additionalContext });
      }
    });
  },
};
