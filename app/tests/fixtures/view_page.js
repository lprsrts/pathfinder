// Runs the session view page's script (app/src/mcp_view.html) against a
// fake MCP Apps host and a minimal DOM: the handshake, theme, size
// reports, loading on a tool result, the newest load winning, the error
// path, and answers to host requests.
// Usage: node view_page.js <page.html>; exits non-zero on a failure.
const fs = require("fs");
const vm = require("vm");
const html = fs.readFileSync(process.argv[2], "utf8");
const script = html.split("<script>")[1].split("</script>")[0];

function check(ok, what) { if (!ok) throw new Error(what); }

function node(tag) {
  return {
    tag, children: [], className: "", textContent: "", title: "", listeners: {},
    appendChild(c) { this.children.push(c); return c; },
    replaceChildren(...c) { this.children = c; },
    addEventListener(t, f) { this.listeners[t] = f; },
    getBoundingClientRect() { return { width: 300.2, height: 120.6 }; },
  };
}
function texts(n, out = []) { if (n.textContent) out.push(n.textContent); n.children.forEach((c) => texts(c, out)); return out; }

const ids = { main: node("main"), goal: node("h1"), refresh: node("button") };
const theme = {};
const sent = [];
const listeners = [];
let observed = null;
const window = {
  parent: { postMessage(m) { sent.push(m); } },
  addEventListener(t, f) { if (t === "message") listeners.push(f); },
};
const document = {
  getElementById: (id) => ids[id],
  createElement: node,
  documentElement: { style: { setProperty(k, v) { theme[k] = v; } } },
  body: node("body"),
};
class ResizeObserver { constructor(f) { this.f = f; } observe(t) { observed = { f: this.f, t }; } }
const deliver = (m) => listeners.forEach((f) => f({ data: m }));
const last = () => sent[sent.length - 1];
const tick = () => new Promise((r) => setImmediate(r));
vm.runInNewContext(script, { window, document, ResizeObserver, Promise, JSON, Object, String, Error, Math });

const view = (goal) => ({
  has_session: true, goal, active_part: "p1", check_waiting: true,
  parts: [{ id: "p1", title: "Part <img>", status_label: "Working", concepts: ["c1"], log: ["note <script>"], summary: "mine" }],
  concepts: [{ id: "c1", label: "C one", state: "Shown", passes: 1, fails: 0, open_misconceptions: [] }],
});

(async () => {
  const init = sent[0];
  check(init.method === "ui/initialize" && init.params.protocolVersion === "2026-01-26" && init.params.appInfo.name, "initialize request");
  deliver({ jsonrpc: "2.0", id: init.id, result: { protocolVersion: "2026-01-26", hostContext: { styles: { variables: { "--color-text-primary": "#111" } } } } });
  await tick();
  check(last().method === "ui/notifications/initialized", "initialized after the handshake");
  check(theme["--color-text-primary"] === "#111", "host theme applied");

  check(observed && observed.t === document.body, "body observed");
  observed.f();
  check(last().method === "ui/notifications/size-changed" && last().params.height === 121 && last().params.width === 301, "size from the body's box");

  deliver({ jsonrpc: "2.0", method: "ui/notifications/tool-input", params: { arguments: { action: "status", workspace: "/w" } } });
  deliver({ jsonrpc: "2.0", method: "ui/notifications/tool-result", params: { content: [] } });
  const first = last();
  check(first.method === "tools/call" && first.params.name === "pathfinder_view" && first.params.arguments.workspace === "/w", "loads the view for the tool's workspace");

  // A Refresh while the first load is out: the older reply mustn't win.
  ids.refresh.listeners.click();
  const second = last();
  check(second.id !== first.id, "refresh loads again");
  deliver({ jsonrpc: "2.0", id: second.id, result: { structuredContent: view("New") } });
  await tick();
  deliver({ jsonrpc: "2.0", id: first.id, result: { content: [{ type: "text", text: JSON.stringify(view("Old")) }] } });
  await tick();
  check(ids.goal.textContent === "New", "newest load renders, got " + ids.goal.textContent);
  const shown = texts(ids.main);
  check(shown.includes("note <script>"), "log entry shown");
  check(shown.some((t) => t.startsWith("C one · Shown (1 right, 0 wrong)")), "concept with check counts");
  check(shown.includes("A check is waiting for your answer."), "waiting check");
  check(shown.includes("Your summary: mine"), "summary");

  // The text fallback when a host passes only content.
  ids.refresh.listeners.click();
  deliver({ jsonrpc: "2.0", id: last().id, result: { content: [{ type: "text", text: JSON.stringify(view("Text")) }] } });
  await tick();
  check(ids.goal.textContent === "Text", "content text fallback");

  ids.refresh.listeners.click();
  deliver({ jsonrpc: "2.0", id: last().id, error: { code: -1, message: "nope" } });
  await tick();
  check(texts(ids.main).join() === "Couldn't load the session: nope", "error shown, got " + texts(ids.main).join());

  ids.refresh.listeners.click();
  deliver({ jsonrpc: "2.0", id: last().id, result: { structuredContent: { has_session: false } } });
  await tick();
  check(texts(ids.main).join() === "No session in this folder yet.", "no session");

  deliver({ jsonrpc: "2.0", id: 98, method: "ping" });
  check(last().id === 98 && last().result, "ping answered");
  deliver({ jsonrpc: "2.0", id: 99, method: "ui/resource-teardown", params: {} });
  check(last().id === 99 && last().result, "teardown answered");
  deliver({ jsonrpc: "2.0", id: 100, method: "something/else" });
  check(last().id === 100 && last().error.code === -32601, "unknown request refused");
  console.log("ok");
})().catch((e) => { console.error(e); process.exit(1); });
