// Runs the session view page's script (app/src/mcp_view.html) against a
// fake MCP Apps host and a minimal DOM: the handshake, loading on a tool
// result, rendering as text, the error path and teardown.
// Usage: node view_page.js <page.html>; exits non-zero on a failure.
const fs = require("fs");
const vm = require("vm");
const html = fs.readFileSync(process.argv[2], "utf8");
const script = html.split("<script>")[1].split("</script>")[0];

function node(tag) {
  return {
    tag, children: [], className: "", textContent: "", title: "", style: { setProperty() {} },
    listeners: {},
    appendChild(c) { this.children.push(c); return c; },
    replaceChildren(...c) { this.children = c; },
    addEventListener(t, f) { this.listeners[t] = f; },
  };
}
const ids = { main: node("main"), goal: node("h1"), refresh: node("button") };
const sent = [];
const listeners = [];
const window = {
  parent: { postMessage(m) { sent.push(m); } },
  addEventListener(t, f) { if (t === "message") listeners.push(f); },
};
const document = {
  getElementById: (id) => ids[id],
  createElement: node,
  documentElement: { style: { setProperty() {} }, scrollWidth: 1, scrollHeight: 1 },
  body: node("body"),
};
const deliver = (m) => listeners.forEach((f) => f({ data: m }));
vm.runInNewContext(script, { window, document, Promise, JSON, Object, String, Error });

const tick = () => new Promise((r) => setImmediate(r));
(async () => {
  const init = sent[0];
  if (init.method !== "ui/initialize" || init.params.protocolVersion !== "2026-01-26") throw new Error("bad init " + JSON.stringify(init));
  deliver({ jsonrpc: "2.0", id: init.id, result: { protocolVersion: "2026-01-26", hostContext: { styles: { variables: { "--x": "1" } } } } });
  await tick();
  if (sent[1].method !== "ui/notifications/initialized") throw new Error("no initialized");
  deliver({ jsonrpc: "2.0", method: "ui/notifications/tool-input", params: { arguments: { action: "status", workspace: "/w" } } });
  deliver({ jsonrpc: "2.0", method: "ui/notifications/tool-result", params: { content: [] } });
  const call = sent[2];
  if (call.method !== "tools/call" || call.params.name !== "pathfinder_view" || call.params.arguments.workspace !== "/w") throw new Error("bad call " + JSON.stringify(call));
  const view = {
    has_session: true, goal: "<b>Learn</b>", active_part: "p1", check_waiting: true,
    parts: [{ id: "p1", title: "Part <img>", status_label: "Working", concepts: ["c1"], log: ["note <script>"], summary: null }],
    concepts: [{ id: "c1", label: "C one", state: "Shown", passes: 1, fails: 0, open_misconceptions: [] }],
  };
  deliver({ jsonrpc: "2.0", id: call.id, result: { content: [{ type: "text", text: JSON.stringify(view) }] } });
  await tick();
  const main = ids.main;
  const texts = [];
  (function walk(n) { if (n.textContent) texts.push(n.textContent); n.children.forEach(walk); })(main);
  console.log("goal:", ids.goal.textContent);
  console.log(texts.join(" | "));
  if (ids.goal.textContent !== "<b>Learn</b>") throw new Error("goal");
  if (!texts.includes("note <script>") || !texts.some((t) => t.startsWith("C one · Shown (1 right"))) throw new Error("render");
  // Error path.
  ids.refresh.listeners.click();
  const again = sent[sent.length - 1];
  deliver({ jsonrpc: "2.0", id: again.id, error: { code: -1, message: "nope" } });
  await tick();
  console.log("error:", main.children[0].textContent);
  // Teardown answers.
  deliver({ jsonrpc: "2.0", id: 99, method: "ui/resource-teardown", params: {} });
  if (sent[sent.length - 1].id !== 99) throw new Error("teardown");
  console.log("ok");
})().catch((e) => { console.error(e); process.exit(1); });
