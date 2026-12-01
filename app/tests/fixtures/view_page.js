// Runs the session view page's script (app/src/mcp_view.html) against a
// fake MCP Apps host and a minimal DOM: the handshake, host theme and
// display modes, size reports, loading on a tool result, the newest load
// winning, what the view says to do next, how concepts are counted and
// named, why a shaky concept is still shaky, the map's columns and wire
// lanes, notes staying folded until asked for, the error and empty paths,
// and answers to host requests.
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

const ids = { main: node("main"), where: node("div"), refresh: node("button"), expand: node("button"), legend: node("button"), status: node("p") };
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
  check(ids.where.textContent.includes("New") && !ids.where.textContent.includes("Old"), "newest load renders");
  check(/Part 2 of 2 · 1 of 2 concepts shown/.test(shown()), "one line under the map: the part, then concepts shown, got " + shown());
  check(shown().includes("Now") && !/Now · part/i.test(shown()), "the eyebrow doesn't repeat the part's number");
  check(shown().includes("Not checked yet: C two"), "names the concept still to check");
  check(shown().includes("1 of 2 parts understood"), "parts tally");
  check(shown().includes("Light speeds up in glass."), "open misconception in plain words");
  check(shown().includes("Part <img>"), "titles are text");
  check(!shown().includes("a note") && !shown().includes("first <script>"), "notes stay folded");
  check(!("hidden" in ids.legend.attrs), "the marks are explained once there's a map");

  // Open the part, then its notes.
  click(byKey(ids.main, "row-p2"));
  check(shown().includes("Builds on Part <img>") && shown().includes("Needs first: C one"), "part detail says what it builds on");
  // The misconception is one line in Now until it's opened.
  const said = byKey(ids.main, "said-c2");
  check(said && said.attrs["aria-expanded"] === "false", "what you said starts folded to a line");
  click(said);
  check(byKey(ids.main, "said-c2").attrs["aria-expanded"] === "true", "and opens on a tap");
  check(!shown().includes("a note"), "notes still folded in the detail");
  click(byKey(ids.main, "notes-p2"));
  check(shown().includes("a note"), "notes shown on request");

  click(byKey(ids.main, "tab-checks"));
  check(shown().includes("1 of 1") && shown().includes("Right · C one"), "check history");
  click(byKey(ids.main, "tab-concepts"));
  check(shown().includes("Not checked yet") && !shown().includes("Shaky"), "concepts grouped by the same words as the top");

  // Only a verdict makes a concept shaky. A misconception from the log
  // doesn't, and while a check waits it's withheld, so going by it would
  // give the check away.
  check(pf.conceptState({ state: "shown", open_misconceptions: ["x"] }) === "shown", "a log misconception doesn't demote");
  check(pf.conceptState({ state: "shown", open_misconceptions: [], withheld: true }) === "shown", "a waiting check changes nothing");
  check(pf.conceptState({ state: "claimed" }) === "none" && pf.conceptState({ state: "delegated" }) === "none", "claims and hand-offs aren't checks");
  const sv = view("x");
  sv.concepts[1].state = "shaky";
  sv.checks = [
    { at: t0 - 300, kind: "check", passed: false, concepts: ["c2"] },
    { at: t0 - 200, kind: "review", passed: true, concepts: ["c2"] },
  ];
  check(/^Finding the planted flaw in a review didn't clear it\. It stays shaky until you pass a check built on/.test(pf.shakyWhy(sv, sv.concepts[1])), "a caught flaw doesn't clear a misconception");
  sv.concepts[1].open_misconceptions = [];
  check(pf.shakyWhy(sv, sv.concepts[1]).endsWith("until a check on it passes."), "without a misconception, a pass clears it");
  check(pf.shakyWhy(sv, sv.concepts[0]) === null, "nothing to explain for a shown concept");
  const g = pf.conceptGroups({ ...sv, concepts: [...sv.concepts, { id: "c3", label: "C three", state: "unknown" }], active_part: "p1" });
  check(g.shaky.length === 1 && g.shown.length === 1 && g.none.map((c) => c.id).join() === "c3", "groups by the four words");

  // The map strip: a part one column right of what it builds on.
  const d = pf.dagLayout([
    { id: "a" }, { id: "b", depends_on: ["a"] }, { id: "c", depends_on: ["a"] },
    { id: "d", depends_on: ["b", "c"] }, { id: "e", depends_on: ["a", "d"] }, { id: "f", depends_on: ["f", "zz"] },
  ]);
  check(d.cols === 4 && d.at.a.col === 0 && d.at.b.col === 1 && d.at.d.col === 2 && d.at.e.col === 3 && d.at.f.col === 0, "columns by what parts build on, got " + JSON.stringify(d.at));
  check(d.rows === 2 && d.at.b.row !== d.at.c.row, "parts in one column don't overlap");
  check(pf.dagLayout([{ id: "x", depends_on: ["y"] }, { id: "y", depends_on: ["x"] }]).cols >= 1, "a loop in the map doesn't hang it");

  // Notes open with what was read; that becomes a source line.
  const np = pf.noteParts("User read notes.md:7-11 and 41-43. In their words: Earth is closest in January.");
  check(np.src === "notes.md:7-11 and 41-43" && np.text === "Earth is closest in January.", "source split off, got " + JSON.stringify(np));
  check(pf.noteParts("User: null is the default.").text === "Null is the default." && pf.noteParts("I read it twice.").src === null, "other notes kept as they are");
  check(pf.noteParts("User read section 5.4.1 again. Majorities overlap.").src === null, "a section number isn't a file");
  check(pf.noteParts("User read the intro, i.e. the overview. Fine.").src === null && pf.noteParts("User read main.c twice. Ok.").src === "main.c twice", "i.e. isn't a file, main.c is");
  const own = pf.noteParts("User: any two majorities share a node.");
  check(own.said && own.text === "Any two majorities share a node.", "your own words are shown as yours, got " + JSON.stringify(own));
  check(!pf.noteParts("User believes the longer log wins.").said, "the agent's account of you isn't");
  const mid = pf.noteParts("User read section 5.4.1 again. In their words: a new leader holds every entry.");
  check(mid.src === "section 5.4.1 again" && mid.said && mid.text === "A new leader holds every entry." && !mid.lead, "a reading before their words is the source, got " + JSON.stringify(mid));
  const led = pf.noteParts("After a hint, in their words: majorities overlap.");
  check(led.lead === "After a hint," && led.said && led.text === "Majorities overlap.", "the agent's lead-in stays, got " + JSON.stringify(led));
  check(pf.noteParts("User read src/node.rs and the paper. It resets.").src === "src/node.rs and the paper", "a path is");

  // The steps: after a missed check the action is to log again, so Log is
  // where you are; a check without a summary leaves the summary skipped.
  check(pf.stepState({ logs: 3, summary: false, check: "failed" }, 2, 0).join() === "here,skip,bad", "after a miss, got " + pf.stepState({ logs: 3, summary: false, check: "failed" }, 2, 0));
  check(pf.stepState({ logs: 3, summary: true, check: "failed" }, 2, 0).join() === "here,done,bad", "after a miss with a summary");
  check(pf.stepState({ logs: 2, summary: false, check: "none" }, 2, 0).join() === "done,here,", "summary next");
  check(pf.stepState({ logs: 2, summary: true, check: "waiting" }, 2, 0).join() === "done,done,here", "waiting");
  check(pf.stepState({ logs: 0, summary: false, check: "passed" }, 2, 1).join() === ",skip,here", "a pass that left a concept");

  // Solid takes a pass on a flawed answer; two plain passes say why not.
  const twice = { checks: [{ kind: "check", passed: true, concepts: ["c1"] }, { kind: "check", passed: true, concepts: ["c1"] }] };
  check(/^Passed 2 checks, each on a worked answer that was right\. Solid takes/.test(pf.notSolidWhy(twice, { id: "c1", state: "shown" })), "two plain passes explained");
  // A review that found the planted flaw is said to be one, not counted as a pass.
  twice.checks.push({ kind: "review", passed: true, concepts: ["c1"] });
  check(/^Passed 2 checks, .* and you found the planted flaw in a review\. A review doesn't count here/.test(pf.notSolidWhy(twice, { id: "c1", state: "shown" })), "a review catch named, got " + pf.notSolidWhy(twice, { id: "c1", state: "shown" }));
  twice.checks[1].flawed = true;
  check(pf.notSolidWhy(twice, { id: "c1", state: "shown" }) === null, "nothing to explain once a flaw was caught");
  check(pf.notSolidWhy(twice, { id: "c1", state: "shown", withheld: true }) === null, "nor while a check waits");

  // A review that counts is one where you caught the planted flaw.
  pf.render({ ...sv, concepts: view("x").concepts });
  click(byKey(ids.main, "tab-checks"));
  check(shown().includes("Review: found the planted flaw · C two") && !shown().includes("approved"), "a caught flaw is named as one");
  check(/0 of 1 check right · 1 wrong · 1 review, flaw found/.test(shown()), "checks and reviews counted apart, got " + shown());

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
  check("hidden" in ids.legend.attrs, "no marks to explain without a session");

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
