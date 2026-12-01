// Runs the home page's script (public/index.html) against a fake DOM and
// canvas: the figures get drawn, the lines settle and the animation stops by
// itself, a pointer moves them and they rest again, nothing animates off
// screen or with reduced motion, and the copy buttons copy the commands.
// Usage: node site_page.js <index.html>; exits non-zero on a failure.
const fs = require("fs");
const vm = require("vm");
const html = fs.readFileSync(process.argv[2], "utf8");
const script = html.split("<script>")[1].split("</script>")[0];

function check(ok, what) { if (!ok) throw new Error(what); }

const SIGNAL = /^#f2b51d$/i;

function context2d() {
  const g = { draws: [], cur: null, fillStyle: "", strokeStyle: "", lineWidth: 1 };
  Object.assign(g, {
    setTransform() {},
    clearRect() { g.cur = { segs: [], strokes: 0, signal: 0 }; g.draws.push(g.cur); },
    beginPath() { g.path = []; },
    moveTo(x, y) { g.path.push([x, y]); },
    lineTo(x, y) { g.path.push([x, y]); },
    arc() {},
    stroke() {
      check(g.cur, "stroke before clear");
      check(g.lineWidth > 0 && g.lineWidth <= 1, "hairline width");
      g.cur.strokes++;
      g.cur.segs.push(g.path.slice());
    },
    fill() { if (SIGNAL.test(g.fillStyle)) g.cur.signal++; },
  });
  return g;
}

function element(w, h) {
  const el = {
    width: 0, height: 0, listeners: {}, children: [], g: context2d(),
    getBoundingClientRect: () => ({ left: 0, top: 0, width: w, height: h }),
    getContext() { return el.g; },
    addEventListener(t, f) { el.listeners[t] = f; },
    appendChild(c) { el.children.push(c); return c; },
  };
  return el;
}

function page({ reduce = false, clipboard = false } = {}) {
  const hero = element(600, 620), field = element(1200, 520);
  const text = (t) => ({ textContent: t });
  // An install row: its label, and the <pre> holding the command.
  const row = (label, command) => {
    const r = Object.assign(element(0, 0), { querySelector: () => text(label) });
    r.pre = Object.assign(element(0, 0), { parentNode: r, querySelector: () => text(command) });
    return r;
  };
  const rows = [row("macOS or Linux", "curl … | sh"), row("Windows PowerShell", "irm … | iex")];
  const pres = rows.map((r) => r.pre);
  const status = { textContent: "" };
  const frames = new Map();
  let nextFrame = 1, now = 1000;
  const media = { matches: reduce, listeners: [], addEventListener(t, f) { media.listeners.push(f); } };
  const observers = [];
  const copied = [];
  const window = {
    devicePixelRatio: 2,
    isSecureContext: true,
    matchMedia: () => media,
    requestAnimationFrame(f) { const id = nextFrame++; frames.set(id, f); return id; },
    cancelAnimationFrame(id) { frames.delete(id); },
    setTimeout() {},
  };
  const document = {
    getElementById: (id) => ({ tangents: hero, contours: field })[id] || null,
    querySelectorAll: (q) => (q === ".install pre" ? pres : []),
    querySelector: (q) => (q === ".install [role=status]" ? status : null),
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
    hero, field, rows, status, media, copied, frames,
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
still.hero.listeners.pointermove({ clientX: 198, clientY: 334 });
check(still.frames.size === 0, "a pointer doesn't animate with reduced motion");
check(still.field.g.draws.length === 1 && still.field.g.draws[0].strokes >= 26 * 4, "the field is drawn");
still.resized(still.hero);
still.resized(still.field);
check(still.hero.g.draws.length === 2 && same(still.hero.g.draws[1], rest, 1e-9), "a resize redraws the figure");
check(still.field.g.draws.length === 2, "a resize redraws the field");
check(still.frames.size === 0, "a resize doesn't animate");

// The lines start scattered, settle onto their places, and the loop stops.
const p = page();
check(p.frames.size === 1, "a frame is asked for on load");
check(!same(p.hero.g.draws[0], rest, 0.5), "the lines start scattered");
const settling = p.pump();
check(settling > 30, "it animates while it settles: " + settling);
const settled = p.hero.g.draws[p.hero.g.draws.length - 1];
check(same(settled, rest, 0.5), "the lines settle where the still figure has them");
check(settled.signal === 1, "one signal point after settling");

// A pointer near the curve parts the lines; they hold still, and the loop
// stops even though the pointer stays. Leaving lets them return.
const unit = 600 * 0.27, ox = 600 * 0.06, oy = 620 * 0.8;
p.hero.listeners.pointermove({ clientX: ox + unit + 4, clientY: oy - unit - 4 });
check(p.frames.size === 1, "a pointer wakes the figure");
p.pump();
const parted = p.hero.g.draws[p.hero.g.draws.length - 1];
check(!same(parted, rest, 0.5), "the pointer moves the lines");
p.hero.listeners.pointerleave();
p.pump();
check(same(p.hero.g.draws[p.hero.g.draws.length - 1], rest, 0.5), "the lines return after the pointer leaves");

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
q.media.matches = true;
q.media.listeners.forEach((f) => f());
check(q.frames.size === 0, "no frames once motion is reduced");
check(same(q.hero.g.draws[q.hero.g.draws.length - 1], rest, 1e-9), "at rest once motion is reduced");

// Copy buttons, only where the clipboard works, beside the command rather
// than inside it, each named for its command.
check(p.rows.every((r) => r.children.length === 0), "no copy buttons without a clipboard");
const c = page({ clipboard: true });
check(c.rows.every((r) => r.children.length === 1 && r.pre.children.length === 0), "a copy button beside each command");
const button = c.rows[1].children[0];
check(button.attrs["aria-label"] === "Copy the Windows PowerShell command", "the button says which command");
button.listeners.click();
check(c.copied[0] === "irm … | iex", "the button copies its command");
(async () => {
  await new Promise((r) => setImmediate(r));
  check(c.status.textContent === "Copied the Windows PowerShell command.", "copying is announced");
  console.log("ok");
})().catch((e) => { console.error(e); process.exit(1); });
