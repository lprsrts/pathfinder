<img src="collector/public/icon-512.png" width="64" alt="" align="left">

# Pathfinder

<br clear="left">

Pathfinder helps you understand a task before you hand it to an AI agent. Use it inside Claude Code, Codex, Cursor, Antigravity, Gemini CLI, OpenCode, or Pi. It also runs as a standalone terminal app.

## Start in your harness

1. Install the Pathfinder binary.

   macOS or Linux:

   ```sh
   curl -fsSL https://pathfinder.lprsrts.com/install.sh | sh
   ```

   Windows PowerShell:

   ```powershell
   irm https://pathfinder.lprsrts.com/install.ps1 | iex
   ```

2. Set up your harness. For example, run `pathfinder setup codex` for Codex. The [plugin guide](docs/plugins.md#per-harness-installation) has the command and any extra steps for each harness, including the Claude Desktop MCP setup.
3. Open your working folder in your harness and ask **“Start a Pathfinder session on this folder.”** When you’re done, ask to end the session.

Understanding checks use isolated subagents on your harness’s model. You don’t need separate model credentials in Pathfinder. Apps without subagents, such as Claude Desktop and the Claude and ChatGPT apps, get checks only when the computer running `pathfinder mcp` has a model account connected: Pathfinder’s own model then writes and grades them. [The plugin guide](docs/plugins.md#honest-boundaries-in-host-harnesses-14) explains how edit protection and answer gating depend on the host.

## How it works

- **Verified sources.** Ask a question and Pathfinder points to where your files or online sources address it. You do the reading and reasoning. `/tell` gives an answer when you want one and records it as `told`.
- **Sharpen your judgement.** Explain something in your own words, then judge a short explanation that is either right or has one real mistake. This tracks your understanding.
- **Decide what the agent does for you.** Hand off a part you understand and review the result. Hand off one you don't, and the record is tracked either way.
- **An honest record.** `/why` shows what you demonstrated, claimed, or were told, so you know which parts you can vouch for.

### Demo

**Everyday tasks** — someone works out why their bill went up from quoted lines, judges an explanation, and has the agent draft a letter asking for a real meter reading:

<img src="collector/public/pathfinder-demo.gif" width="820" alt="A standalone terminal session: someone works out why their electricity bill went up from quoted lines in the bill, judges an explanation, then has the agent draft a letter asking for a real meter reading">

**Frontier research** — a researcher works through a preprint on Gaussian mixtures, catches a flawed candidate, reviews staged Python diffs, and delegates the rest:

<img src="collector/public/pathfinder-demo-research.gif" width="820" alt="A standalone terminal session: a scientist works through a preprint on Gaussian mixtures, catches a flawed candidate, reviews staged Python code, and runs the resulting fusion_check.py script">

## Run Pathfinder standalone

```sh
pathfinder auth login     # ChatGPT plan, Anthropic or OpenAI key, or your own server
cd ~/path/to/your/work
pathfinder
```

Talk in plain language; commands are shortcuts. F1 shows the keys.

The standalone app can hold back replies that would reveal the answer while you judge. This uses a decision key (TypeSafe, OpenAI or Gemini) or the shared gate in the [invite-only beta](docs/beta.md).

## Your data

When you use a plugin, your harness and model provider handle the conversation under your account. In the standalone app, your messages and the files the model reads go to your configured model provider, and gate checks can use your configured decision service. Searches can go to OpenAlex, arXiv or Brave. My server sees update checks and, if you join the beta, your sign-in and what you choose to share. See the [privacy notice](https://pathfinder.lprsrts.com/privacy/).

## More

- [Plugin guide](docs/plugins.md) for setup, sessions, and host-specific behavior
- [Standalone guide](docs/guide.md) for a terminal session, step by step
- [Reference](docs/reference.md): every command and setting
- [Theory](docs/theory.md): why it works this way
- [Beta](docs/beta.md), [contributing](CONTRIBUTING.md), [changelog](CHANGELOG.md), [security](SECURITY.md)
- License: [AGPL-3.0-or-later](LICENSE), parts adapted from OpenAI Codex ([NOTICE](NOTICE))
