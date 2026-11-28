import { spawnSync } from "node:child_process";

interface OpenCodePluginContext {
  directory?: string;
  worktree?: string;
}

interface ToolBeforeInput {
  tool: string;
  sessionID?: string;
  callID?: string;
}

interface ToolBeforeOutput {
  args?: Record<string, unknown>;
}

interface ToolAfterInput {
  tool: string;
  sessionID?: string;
  callID?: string;
}

interface ToolAfterOutput {
  title?: string;
  output?: string;
  metadata?: Record<string, unknown>;
}

interface HookResult {
  allow: boolean;
  reason?: string;
  additionalContext?: string;
}

function runPathfinderHook(
  event: "PreToolUse" | "PostToolUse",
  cwd: string,
  toolName: string,
  toolInput: Record<string, unknown>,
): HookResult {
  const payload = JSON.stringify({
    cwd,
    hook_event_name: event,
    tool_name: toolName,
    tool_input: toolInput,
  });

  const res = spawnSync("pathfinder", ["hook", "claude", "--event", event], {
    input: payload,
    encoding: "utf8",
    timeout: 10_000,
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
  return (
    toolName.startsWith("pathfinder_") ||
    toolName.includes("pathfinder_") ||
    toolName.startsWith("mcp__pathfinder__")
  );
}

/**
 * OpenCode plugin for Pathfinder.
 *
 * Completely dormant during normal work (zero overhead when no Pathfinder
 * session is active for the workspace). When a Pathfinder session is active,
 * blocks unauthorized workspace edits and Pathfinder DB access until the user
 * authorizes `/handoff` or `/delegate`.
 */
export const PathfinderPlugin = async (ctx: OpenCodePluginContext = {}) => {
  const workspaceDir = ctx.worktree || ctx.directory || process.cwd();

  return {
    "tool.execute.before": async (
      input: ToolBeforeInput,
      output: ToolBeforeOutput,
    ) => {
      if (isPathfinderTool(input.tool)) {
        return;
      }
      const verdict = runPathfinderHook(
        "PreToolUse",
        workspaceDir,
        input.tool,
        output.args ?? {},
      );
      if (!verdict.allow) {
        throw new Error(verdict.reason);
      }
    },

    "tool.execute.after": async (
      input: ToolAfterInput,
      output: ToolAfterOutput,
    ) => {
      if (isPathfinderTool(input.tool)) {
        return;
      }
      const verdict = runPathfinderHook(
        "PostToolUse",
        workspaceDir,
        input.tool,
        {},
      );
      if (verdict.additionalContext && typeof output.output === "string") {
        output.output = `${output.output}\n\n${verdict.additionalContext}`;
      }
    },
  };
};

export default PathfinderPlugin;
