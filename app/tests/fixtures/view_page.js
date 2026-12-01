// Runs the session view page's script (app/src/mcp_view.html) against a
// fake MCP Apps host and a minimal DOM: the handshake, host theme and
// display modes, size reports, loading on a tool result, the newest load
// winning, what the view says to do next, the map's wire lanes, notes
// staying folded until asked for, the error and empty paths, and answers
// to host requests.
// Usage: node view_page.js <page.html>; exits non-zero on a failure.
const fs = require("fs");
const vm = require("vm");
const html = fs.readFileSync(process.argv[2], "utf8");
const script = html.split("<script>")[1].split("</script>")[0];

function check(ok, what) { if (!ok) throw new Error(what); }

function node(tag) {
  return {
    tag, children: [], attrs: {}, listeners: {}, style: { setProperty(k, v) { this[k] = v; } },
    _text: "",
    get textContent() { return this._text + this.children.map((c) => c.textContent).join(""); },
    set textContent(v) { this._text = String(v); this.children = []; },
    setAttribute(k, v) { this.attrs[k] = String(v); },
    getAttribute(k) { return k in this.attrs ? this.attrs[k] : null; },
    removeAttribute(k) { delete this.attrs[k]; },
    appendChild(c) { this.children.push(c); return c; },
    replaceChildren(...c) { this.children = c; this._text = ""; },
    addEventListener(t, f) { this.listeners[t] = f; },
    focus() {},
    getBoundingClientRect() { return { width: 300.2, height: 120.6 }; },
  };
}
function text(v) { return { children: [], textContent: String(v) }; }
function all(n, pred, out = []) { if (pred(n)) out.push(n); (n.children || []).forEach((c) => all(c, pred, out)); return out; }
const byKey = (root, k) => all(root, (n) => n.attrs && n.attrs["data-k"] === k)[0];
const click = (n) => n.listeners.click({ preventDefault() {} });

const ids = { main: node("main"), where: node("span"), refresh: node("button"), expand: node("button") };
ids.expand.attrs.hidden = "";
const root = node("html");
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
  createElementNS: (_, tag) => node(tag),
  createTextNode: text,
  documentElement: root,
  body: node("body"),
};
class ResizeObserver { constructor(f) { this.f = f; } observe(t) { observed = { f: this.f, t }; } }
const deliver = (m) => listeners.forEach((f) => f({ data: m, source: window.parent }));
const last = () => sent[sent.length - 1];
const tick = () => new Promise((r) => setImmediate(r));
vm.runInNewContext(script, { window, document, ResizeObserver, Promise, setImmediate });
const pf = window.pathfinderView;
const shown = () => ids.main.textContent;

const t0 = Math.floor(Date.now() / 1000);
const view = (goal) => ({
  has_session: true, ended: false, goal, active_part: "p2", check_waiting: false, check_waiting_part: null,
  parts: [
    { id: "p1", title: "Part <img>", status: "understood", depends_on: [], concepts: ["c1"], log: ["first <script>"], log_count: 1, summary: "mine" },
    { id: "p2", title: "Second part", status: "open", depends_on: ["p1"], concepts: ["c1", "c2"], log: ["a note"], log_count: 1, summary: null },
  ],
  concepts: [
    { id: "c1", label: "C one", state: "shown", passes: 1, fails: 0, open_misconceptions: [], needs: [] },
    { id: "c2", label: "C two", state: "unknown", passes: 0, fails: 0, open_misconceptions: ["Light speeds up in glass."], needs: ["c1"] },
  ],
  checks: [{ at: t0 - 60, kind: "check", passed: true, concepts: ["c1"] }],
  next_question: null,
});

(async () => {
  const init = sent[0];
  check(init.method === "ui/initialize" && init.params.protocolVersion === "2026-01-26" && init.params.appInfo.name, "initialize request");
  check(init.params.appCapabilities.availableDisplayModes.includes("fullscreen"), "offers full screen");
  deliver({ jsonrpc: "2.0", id: init.id, result: { protocolVersion: "2026-01-26", hostContext: {
    theme: "dark", displayMode: "inline", availableDisplayModes: ["inline", "fullscreen"],
    styles: { variables: { "--color-text-primary": "#111" } },
  } } });
  await tick();
  check(last().method === "ui/notifications/initialized", "initialized after the handshake");
  check(root.style["--color-text-primary"] === "#111", "host variables applied");
  check(root.attrs["data-theme"] === "dark" && root.style.colorScheme === "dark", "host theme followed");
  check(!("hidden" in ids.expand.attrs), "full screen button shown when the host has it");

  check(observed && observed.t === document.body, "body observed");
  observed.f();
  check(last().method === "ui/notifications/size-changed" && last().params.height === 121 && last().params.width === 301, "size from the body's box");

  deliver({ jsonrpc: "2.0", method: "ui/notifications/tool-input", params: { arguments: { action: "status", workspace: "/w" } } });
  deliver({ jsonrpc: "2.0", method: "ui/notifications/tool-result", params: { content: [{ type: "text", text: JSON.stringify({ session_id: "s-7" }) }] } });
  const first = last();
  check(first.method === "tools/call" && first.params.name === "pathfinder_view", "loads the view");
  check(first.params.arguments.workspace === "/w" && first.params.arguments.session_id === "s-7", "for the tool's workspace and session");

  // A Refresh while the first load is out: the older reply mustn't win.
  click(ids.refresh);
  const second = last();
  check(second.id !== first.id, "refresh loads again");
  deliver({ jsonrpc: "2.0", id: second.id, result: { structuredContent: view("New") } });
  await tick();
  deliver({ jsonrpc: "2.0", id: first.id, result: { content: [{ type: "text", text: JSON.stringify(view("Old")) }] } });
  await tick();
  check(shown().includes("New") && !shown().includes("Old"), "newest load renders");
  check(shown().includes("1 of 2 concepts shown in a check"), "headline counts shown concepts");
  check(shown().includes("C two isn't checked yet"), "names the concept still to check");
  check(shown().includes("1 of 2 parts understood"), "parts tally");
  check(shown().includes("Light speeds up in glass."), "open misconception in plain words");
  check(shown().includes("Part <img>"), "titles are text");
  check(!shown().includes("a note") && !shown().includes("first <script>"), "notes stay folded");

  // Open the part, then its notes.
  click(byKey(ids.main, "row-p2"));
  check(shown().includes("Builds on") && shown().includes("Needs first: C one"), "part detail shows what it builds on");
  check(!shown().includes("a note"), "notes still folded in the detail");
  click(byKey(ids.main, "notes-p2"));
  check(shown().includes("a note"), "notes shown on request");

  click(byKey(ids.main, "tab-checks"));
  check(shown().includes("1 of 1") && shown().includes("Right · C one"), "check history");
  click(byKey(ids.main, "tab-concepts"));
  check(shown().includes("Still shaky") && shown().includes("Not checked yet") === false, "concepts grouped by state");

  // What to do next.
  const v = view("x");
  check(pf.nextAction({ ...v, checks: [] }).title === "Put the part in your own words", "after logging: summary");
  check(/still to check/.test(pf.nextAction(v).title) && pf.nextAction(v).text.startsWith("C two"), "a passed check that left a concept names it");
  check(pf.nextAction({ ...v, check_waiting: true, check_waiting_part: "p2" }).kind === "check", "a waiting check comes first");
  check(pf.nextAction({ ...v, ended: true }).title === "This session has ended", "ended session");
  check(pf.nextAction({ ...v, parts: [] }).title === "The map comes next", "no map yet");
  const review = view("x");
  review.parts[1].status = "in_review";
  check(pf.nextAction(review).title === "Review the agent's result", "in review");
  const failed = view("x");
  failed.checks.push({ at: t0, kind: "check", passed: false, concepts: ["c2"] });
  failed.concepts[1].state = "shaky";
  check(pf.nextAction(failed).title === "Go back over C two", "after a failed check");
  const statuses = [{ id: "a", status: "understood" }, { id: "b", status: "open", depends_on: ["a"] }, { id: "c", status: "open", depends_on: ["b"] }];
  check(pf.ready(statuses).map((p) => p.id).join() === "b", "ready parts have settled prerequisites");
  // Older servers sent only the label.
  check(pf.tally([{ status_label: "understood, done" }, { status_label: "claimed as known" }, { status_label: "open" }]).understood === 1, "status from the label");

  // Wires: neighbours on the rail, longer spans on lanes that never overlap.
  const e = pf.lanes([{ a: 0, b: 1 }, { a: 0, b: 3 }, { a: 1, b: 3 }, { a: 4, b: 6 }]);
  check(e[0].lane === 0, "neighbours share the rail");
  check(e[2].lane === 1 && e[1].lane === 2, "nearer pairs inside, overlapping wires apart");
  check(e[3].lane === 1, "a lane is reused where wires don't overlap");
  const parts = Array.from({ length: 12 }, (_, i) => ({ id: "p" + i }));
  const w = pf.windowRows(parts, "p9", false);
  check(w.from === 5 && w.to === 12, "the inline map shows a window around the active part, got " + JSON.stringify(w));
  check(pf.windowRows(parts, "p9", true).to === 12 && pf.windowRows(parts.slice(0, 8), "p0", false).to === 8, "all parts when asked or few");
  check(pf.relTime(t0 - 7200, t0) === "2 h ago" && pf.relTime(t0 - 100000, t0) === "yesterday", "relative times");

  // Full screen is asked for from a click, and the host's answer is followed.
  click(ids.expand);
  const ask = last();
  check(ask.method === "ui/request-display-mode" && ask.params.mode === "fullscreen", "asks for full screen");
  deliver({ jsonrpc: "2.0", id: ask.id, result: { mode: "fullscreen" } });
  await tick();
  check(root.attrs.class === "full" && ids.expand.attrs["aria-label"] === "Back to the chat", "in full screen");

  click(ids.refresh);
  deliver({ jsonrpc: "2.0", id: last().id, error: { code: -1, message: "nope" } });
  await tick();
  check(shown().includes("Couldn't load the session") && shown().includes("nope") && shown().includes("Try again"), "error shown, got " + shown());

  click(ids.refresh);
  deliver({ jsonrpc: "2.0", id: last().id, result: { structuredContent: { has_session: false } } });
  await tick();
  check(shown().includes("No session in this folder yet") && shown().includes("You could say"), "no session gets people started");

  deliver({ jsonrpc: "2.0", method: "ui/notifications/host-context-changed", params: { theme: "light" } });
  check(root.attrs["data-theme"] === "light", "theme change followed");

  deliver({ jsonrpc: "2.0", id: 98, method: "ping" });
  check(last().id === 98 && last().result, "ping answered");
  deliver({ jsonrpc: "2.0", id: 99, method: "ui/resource-teardown", params: {} });
  check(last().id === 99 && last().result, "teardown answered");
  deliver({ jsonrpc: "2.0", id: 100, method: "something/else" });
  check(last().id === 100 && last().error.code === -32601, "unknown request refused");
  console.log("ok");
})().catch((e) => { console.error(e); process.exit(1); });
