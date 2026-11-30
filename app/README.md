# pathfinder (the app)

The Pathfinder program: the terminal UI, the model routes, the sandbox, the gate and the understanding record.

```sh
cargo build --release   # target/release/pathfinder
cargo test
```

See the [repository README](../README.md) for what Pathfinder is, and [docs/reference.md](../docs/reference.md) for how it works.

- `src/main.rs`: the commands
- `src/runtime.rs`: a turn, from your message to the reply; `src/runtime/`: one module per part of the theory (onboarding, evidence, skips, handoff, record, the gate, concepts, checked review, provenance, plain-word commitments, the next step, evals)
- `src/sources.rs`: quote matching and checking, `/find`, `/open`, sourced replies; `src/web.rs`: OpenAlex, arXiv and Brave; `src/runtime/cite.rs`: questions, `/tell`, `/check`, `/web`
- `src/tui/`: the terminal UI; `src/serve.rs`: the bridge the macOS app talks to
- `src/mcp.rs`, `src/tool_api.rs`: the MCP server and its tools (also `pathfinder tool`); `src/hook.rs`, `src/plugin_state.rs`: the hooks and the sessions they check; `src/setup.rs`, `src/doctor.rs`: wiring a harness up and checking it
- `src/agent/`: Pathfinder's own agent loop, tools and sandbox
- `src/llm/`: the model providers; `src/auth/`: keys and Sign in with ChatGPT
- `src/telemetry/`: consent, the usage-event queue, sign-in and sharing
- `src/store.rs`, `src/understanding.rs`, `src/ledger.rs`: the record
- `evals/`: the eval fixtures and the gate analysis script
