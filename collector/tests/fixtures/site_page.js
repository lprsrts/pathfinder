// Runs the home page's script (public/index.html) against a fake DOM and
// canvas: the figures get drawn, the hero's lines settle and the animation
// stops by itself, a pointer moves them and they rest again, nothing
// animates off screen or with reduced motion, the figures follow the colour
// scheme, the setup command follows the harness picked, and the copy
// buttons copy the commands.
// Usage: node site_page.js <index.html>; exits non-zero on a failure.
const fs = require("fs");
const vm = require("vm");
const html = fs.readFileSync(process.argv[2], "utf8");
const script = html.split("<script>")[1].split("</script>")[0];

function check(ok, what) { if (!ok) throw new Error(what); }

const SIGNAL = /^#f2b51d$/i;
const LIGHT = "235,231,220", DARK = "20,19,17";

function context2d() {
  const g = { draws: [], cur: null, fillStyle: "", strokeStyle: "", lineWidth: 1, font: "", textAlign: "" };
  Object.assign(g, {
    setTransform() {},
    clearRect() { g.cur = { segs: [], strokes: 0, signal: 0, dots: 0, inks: new Set(), texts: [] }; g.draws.push(g.cur); },
    beginPath() { g.path = []; },
    moveTo(x, y) { g.path.push([x, y]); },
    lineTo(x, y) { g.path.push([x, y]); },
    arc() {},
    fillText(t) { g.cur.texts.push(t); },
    stroke() {
      check(g.cur, "stroke before clear");
      check(g.lineWidth > 0 && g.lineWidth <= 1, "hairline width");
      g.cur.strokes++;
      g.cur.segs.push(g.path.slice());
      g.cur.inks.add(g.strokeStyle.replace(/^rgba\((\d+,\d+,\d+),.*$/, "$1"));
    },
    fill() { if (SIGNAL.test(g.fillStyle)) g.cur.signal++; else g.cur.dots++; },
  });
  return g;
}

function element(w, h, extra = {}) {
  const el = {
    width: 0, height: 0, listeners: {}, children: [], g: context2d(), dataset: {},
    getBoundingClientRect: () => ({ left: 0, top: 0, width: w, height: h }),
    getContext() { return el.g; },
    addEventListener(t, f) { el.listeners[t] = f; },
    appendChild(c) { el.children.push(c); return c; },
  };
  return Object.assign(el, extra);
}

function page({ reduce = false, dark = false, clipboard = false, narrow = false } = {}) {
  const hero = element(600, 620), method = element(900, 240);
  const swatches = ["shown", "claimed", "told", "delegated"].map((k) => element(200, 144, { dataset: { kind: k } }));
  const text = (t) => ({ textContent: t });
  // A row holding a command: the install rows have a label, the setup row
  // doesn't.
  const setupCmd = text("pathfinder setup codex"), setupNote = text("Or claude, …");
  const row = (label, code) => {
    const r = element(0, 0, { querySelector: (q) => (q === ".label" && label ? text(label) : null) });
    r.pre = element(0, 0, { parentNode: r, querySelector: () => code });
    return r;
  };
  const rows = [
    row("macOS or Linux", text("curl … | sh")),
    row("Windows PowerShell", text("irm … | iex")),
    row(null, setupCmd),
  ];
  const radios = ["codex", "claude", "claude-desktop", "pi"].map((v, i) => element(0, 0, { value: v, checked: i === 0 }));
  const picker = { hidden: true, querySelectorAll: () => radios };
  const status = { textContent: "" };
  const frames = new Map();
  let nextFrame = 1, now = 1000;
  const query = (matches) => ({ matches, listeners: [], addEventListener(t, f) { this.listeners.push(f); } });
  const motion = query(reduce), scheme = query(dark), wide = query(!narrow);
  const observers = [];
  const copied = [];
  const queries = { "(prefers-reduced-motion: reduce)": motion, "(prefers-color-scheme: dark)": scheme, "(min-width: 60.01rem)": wide };
  const window = {
    devicePixelRatio: 2,
    isSecureContext: true,
    matchMedia: (q) => queries[q] || check(false, "unknown query " + q),
    getComputedStyle: () => ({ getPropertyValue: () => "monospace" }),
    requestAnimationFrame(f) { const id = nextFrame++; frames.set(id, f); return id; },
    cancelAnimationFrame(id) { frames.delete(id); },
    setTimeout() {},
  };
  const document = {
    body: {},
    getElementById: (id) => ({ tangents: hero, method, "setup-cmd": setupCmd, "setup-note": setupNote })[id] || null,
    querySelectorAll: (q) => (q === ".swatch" ? swatches : q === ".install pre, .cmd pre" ? rows.map((r) => r.pre) : []),
    querySelector: (q) => (q === ".install [role=status]" ? status : q === ".picker" ? picker : null),
    createElement: () => ({
      listeners: {}, attrs: {},
      addEventListener(t, f) { this.listeners[t] = f; },
      setAttribute(k, v) { this.attrs[k] = v; },
    }),
  };
  const navigator = clipboard
    ? { clipboard: { writeText: (t) => { copied.push(t); return Promise.resolve(); } } }
    : {};
  class ResizeObserver { constructor(f) { this.f = f; } observe(t) { observers.push({ kind: "resize", f: this.f, t }); } }
  class IntersectionObserver { constructor(f) { this.f = f; } observe(t) { observers.push({ kind: "seen", f: this.f, t }); } }
  vm.runInNewContext(script, { window, document, navigator, ResizeObserver, IntersectionObserver, Math, Promise });

  return {
    hero, method, swatches, rows, radios, picker, setupCmd, setupNote, status, motion, scheme, wide, copied, frames,
    // Runs frames until none is asked for; returns how many ran.
    pump(limit = 2000) {
      let n = 0;
      while (frames.size) {
        check(n < limit, "the animation never stops");
        const [id, f] = frames.entries().next().value;
        frames.delete(id);
        now += 1000 / 60;
        f(now);
        n++;
      }
      return n;
    },
    // Runs at most n frames.
    run(n) {
      for (let i = 0; i < n && frames.size; i++) {
        const [id, f] = frames.entries().next().value;
        frames.delete(id);
        now += 1000 / 60;
        f(now);
      }
    },
    seen(on) { observers.find((o) => o.kind === "seen").f([{ isIntersecting: on }]); },
    resized(el) { observers.find((o) => o.kind === "resize" && o.t === el).f(); },
  };
}

const latest = (el) => el.g.draws[el.g.draws.length - 1];
// The tangent lines of a draw, without the asymptotes' path.
const lines = (d) => d.segs.slice(1).filter((s) => s.length === 2);
// Line ends far off the canvas move a lot for a tiny change of angle, so the
// tolerance grows with the distance from the corner.
const near = (a, b, tol) => Math.abs(a - b) <= tol * (1 + Math.abs(b) / 100);
function same(a, b, tol) {
  const la = lines(a), lb = lines(b);
  if (la.length !== lb.length) return false;
  return la.every((s, i) => s.every((p, j) => near(p[0], lb[i][j][0], tol) && near(p[1], lb[i][j][1], tol)));
}

// Reduced motion: drawn once at rest, and nothing ever animates.
const still = page({ reduce: true });
check(still.frames.size === 0, "no frame with reduced motion");
check(still.hero.g.draws.length === 1, "drawn once with reduced motion");
const rest = still.hero.g.draws[0];
check(lines(rest).length === 124, "every tangent drawn: " + lines(rest).length);
check(rest.signal === 1, "the signal colour marks one point");
check([...rest.inks].every((c) => c === DARK), "ink on paper in the light scheme");
still.hero.listeners.pointermove({ clientX: 198, clientY: 334 });
check(still.frames.size === 0, "a pointer doesn't animate with reduced motion");
still.resized(still.hero);
check(still.hero.g.draws.length === 2 && same(still.hero.g.draws[1], rest, 1e-9), "a resize redraws the figure");
check(still.frames.size === 0, "a resize doesn't animate");

// Fig. 2: the five steps on the curve, the check marked with the signal
// colour and the others in ink, with their letters; drawn once per size.
const m = still.method.g.draws;
check(m.length === 1, "the method figure is drawn once");
check(m[0].signal === 1 && m[0].dots === 4, "one marked step, the others as dots: " + m[0].signal + "/" + m[0].dots);
for (const s of ["A", "B", "C", "D", "E"]) check(m[0].texts.includes(s), "step " + s + " is labelled");
check(lines(m[0]).length >= 64, "the method curve is drawn from its tangents");
still.resized(still.method);
check(still.method.g.draws.length === 2, "a resize redraws the method figure");
// The steps' rules run down to the columns only when the five columns are
// in a row; in a narrower layout they're short ticks.
const drops = (d) => d.segs.filter((s) => s.length === 2 && s[0][0] === s[1][0]);
const bottomOf = (d) => Math.max(...drops(d).map((s) => s[1][1]));
check(drops(m[0]).length === 5 && drops(m[0]).every((s) => s[1][1] === 240), "each step's rule runs to the columns");
const slim = page({ reduce: true, narrow: true });
check(drops(slim.method.g.draws[0]).length === 5 && bottomOf(slim.method.g.draws[0]) < 240, "short ticks when the columns stack");
slim.wide.matches = true;
slim.wide.listeners.forEach((f) => f());
check(bottomOf(latest(slim.method)) === 240, "widening redraws the rules to the columns");

// Fig. 3: tone from density. Shown has the most lines, claimed a few, told
// one drawn outline and delegated only its asymptotes; all light on carbon,
// and none uses the signal colour.
const sw = Object.fromEntries(still.swatches.map((s) => [s.dataset.kind, s.g.draws[0]]));
check(sw.shown.strokes > 4 * sw.claimed.strokes, "shown is denser than claimed");
check(sw.claimed.strokes > sw.told.strokes && sw.told.strokes > sw.delegated.strokes, "claimed, told, delegated thin out");
check(sw.told.segs.some((s) => s.length > 40), "told is one drawn outline");
check(sw.delegated.strokes === 1, "delegated is only the asymptotes");
check(still.swatches.every((s) => s.g.draws[0].signal === 0), "no signal colour in the record");
check(still.swatches.every((s) => [...s.g.draws[0].inks].every((c) => c === LIGHT)), "the record is light on carbon");

// The dark scheme draws the paper figures in light ink, and switching
// redraws them.
const night = page({ reduce: true, dark: true });
check([...night.hero.g.draws[0].inks].every((c) => c === LIGHT), "light ink in the dark scheme");
still.scheme.matches = true;
still.scheme.listeners.forEach((f) => f());
check([...latest(still.hero).inks].every((c) => c === LIGHT), "switching to dark redraws the hero");
check([...latest(still.method).inks].every((c) => c === LIGHT), "switching to dark redraws the method figure");
check(still.frames.size === 0, "switching schemes doesn't animate");

// The lines start scattered, settle onto their places within about two
// seconds, and the loop stops.
const p = page();
check(p.frames.size === 1, "a frame is asked for on load");
check(!same(p.hero.g.draws[0], rest, 0.5), "the lines start scattered");
const settling = p.pump();
check(settling > 30 && settling < 150, "it settles in 0.5 to 2.5 seconds: " + settling + " frames");
const settled = latest(p.hero);
check(same(settled, rest, 0.5), "the lines settle where the still figure has them");
check(settled.signal === 1, "one signal point after settling");

// A pointer near the curve parts the lines; they hold still, and the loop
// stops even though the pointer stays. Leaving lets them return.
const unit = 600 * 0.27, ox = 600 * 0.07, oy = 620 * 0.84;
p.hero.listeners.pointermove({ clientX: ox + unit + 4, clientY: oy - unit - 4 });
check(p.frames.size === 1, "a pointer wakes the figure");
p.pump();
check(!same(latest(p.hero), rest, 0.5), "the pointer moves the lines");
p.hero.listeners.pointerleave();
p.pump();
check(same(latest(p.hero), rest, 0.5), "the lines return after the pointer leaves");

// A pointer outside the figure's quadrant wakes it, and it rests at once.
p.hero.listeners.pointermove({ clientX: 5, clientY: 610 });
check(p.pump() <= 1, "a pointer away from the lines costs one frame");

// Off screen, nothing is drawn.
p.hero.listeners.pointermove({ clientX: ox + unit + 4, clientY: oy - unit - 4 });
p.seen(false);
check(p.frames.size === 0, "leaving the screen cancels the frame");
p.hero.listeners.pointermove({ clientX: ox + unit, clientY: oy - unit });
check(p.frames.size === 0, "no frames off screen");
p.seen(true);
check(p.frames.size === 1, "coming back resumes");
p.pump();

// Turning on reduced motion mid-way puts the lines at rest right away.
const q = page();
q.run(3);
check(q.frames.size === 1, "still settling after three frames");
q.motion.matches = true;
q.motion.listeners.forEach((f) => f());
check(q.frames.size === 0, "no frames once motion is reduced");
check(same(latest(q.hero), rest, 1e-9), "at rest once motion is reduced");

// The harness picker shows once the script runs, and the setup command and
// what to do after it follow the harness picked.
check(p.picker.hidden === false, "the picker shows with the script");
check(p.setupCmd.textContent === "pathfinder setup codex", "Codex by default");
p.radios[0].checked = false;
p.radios[2].checked = true;
p.radios[2].listeners.change();
check(p.setupCmd.textContent === "pathfinder setup claude-desktop", "the command follows the pick");
check(/reopen Claude Desktop/.test(p.setupNote.textContent), "the note says what to do after: " + p.setupNote.textContent);
p.radios[0].listeners.change();
check(p.setupCmd.textContent === "pathfinder setup claude-desktop", "an unchecked radio changes nothing");
p.radios[2].checked = false;
p.radios[1].checked = true;
p.radios[1].listeners.change();
check(p.setupCmd.textContent === "pathfinder setup claude" && /hooks/.test(p.setupNote.textContent), "back to the general note");

// Copy buttons, only where the clipboard works, beside the command rather
// than inside it, each named for its command, copying what it shows now.
check(p.rows.every((r) => r.children.length === 0), "no copy buttons without a clipboard");
const c = page({ clipboard: true });
check(c.rows.every((r) => r.children.length === 1 && r.pre.children.length === 0), "a copy button beside each command");
const button = c.rows[1].children[0];
check(button.attrs["aria-label"] === "Copy the Windows PowerShell command", "the button says which command");
check(c.rows[2].children[0].attrs["aria-label"] === "Copy the setup command", "the setup button is named");
button.listeners.click();
check(c.copied[0] === "irm … | iex", "the button copies its command");
c.radios[0].checked = false;
c.radios[3].checked = true;
c.radios[3].listeners.change();
c.rows[2].children[0].listeners.click();
check(c.copied[1] === "pathfinder setup pi", "the setup button copies the harness picked: " + c.copied[1]);
(async () => {
  await new Promise((r) => setImmediate(r));
  check(c.status.textContent === "Copied the setup command.", "copying is announced: " + c.status.textContent);
  console.log("ok");
})().catch((e) => { console.error(e); process.exit(1); });
