// Runs the home page's script (public/index.html) against a fake DOM and
// canvas: the figures get drawn, the hero's lines arrive once it is on
// screen, settle and the animation stops by itself, a pointer moves them
// and they rest again,
// nothing animates off screen or with reduced motion, the figures follow
// the colour scheme, Fig. 2 puts each step level with its text when the
// columns stack, the newest release shows from the manifest (and nothing
// shows when it can't be read), the setup command follows the harness
// picked, the recordings play from their own button or a click on the
// poster, and the copy buttons
// copy the commands.
// Usage: node site_page.js <index.html> [<release manifest>]; exits non-zero
// on a failure.
const fs = require("fs");
const vm = require("vm");
const html = fs.readFileSync(process.argv[2], "utf8");
const script = html.split("<script>")[1].split("</script>")[0];

function check(ok, what) { if (!ok) throw new Error(what); }

const SIGNAL = /^#f2b51d$/i;
const LIGHT = "235,231,220", DARK = "20,19,17";
// "rgba(20,19,17,.5)" -> "20,19,17"
const inkOf = (s) => s.replace(/^rgba\((\d+,\d+,\d+),.*$/, "$1");

function context2d() {
  const g = { draws: [], cur: null, fillStyle: "", strokeStyle: "", lineWidth: 1, font: "", textAlign: "" };
  Object.assign(g, {
    setTransform() {}, save() {}, restore() {}, translate() {}, rotate() {},
    clearRect() { g.cur = { segs: [], strokes: 0, signal: 0, dots: 0, inks: new Set(), texts: [], faded: 0 }; g.draws.push(g.cur); },
    beginPath() { g.path = []; },
    moveTo(x, y) { g.path.push([x, y]); },
    lineTo(x, y) { g.path.push([x, y]); },
    arc() {},
    fillText(t) { g.cur.texts.push(t); },
    createLinearGradient(x1, y1, x2, y2) {
      return { from: [x1, y1], to: [x2, y2], stops: [], addColorStop(at, c) { this.stops.push([at, c]); } };
    },
    stroke() {
      check(g.cur, "stroke before clear");
      check(g.lineWidth > 0 && g.lineWidth <= 1, "hairline width");
      g.cur.strokes++;
      g.cur.segs.push(g.path.slice());
      const s = g.strokeStyle;
      if (typeof s === "string") {
        g.cur.inks.add(inkOf(s));
      } else {
        // A faded tangent: darkest in the middle, where it touches the
        // curve, and faint at both ends.
        const alpha = (c) => Number(c.replace(/^rgba\(.*,([\d.]+)\)$/, "$1"));
        const [a, m, b] = s.stops;
        check(a[0] === 0 && m[0] === 0.5 && b[0] === 1, "a tangent fades from its middle");
        check(alpha(m[1]) >= 3 * alpha(a[1]) && alpha(a[1]) === alpha(b[1]), "a tangent is darkest at its middle");
        g.cur.inks.add(inkOf(m[1]));
        g.cur.faded++;
      }
    },
    fill() { if (SIGNAL.test(g.fillStyle)) g.cur.signal++; else g.cur.dots++; },
  });
  return g;
}

function element(w, h, extra = {}) {
  const el = {
    width: 0, height: 0, listeners: {}, children: [], g: context2d(), dataset: {}, attrs: {},
    getBoundingClientRect: () => ({ left: 0, top: 0, width: w, height: h }),
    getContext() { return el.g; },
    addEventListener(t, f) { el.listeners[t] = f; },
    appendChild(c) { el.children.push(c); return c; },
    setAttribute(k, v) { el.attrs[k] = v; },
    getAttribute(k) { return el.attrs[k]; },
  };
  return Object.assign(el, extra);
}

// The release manifest as the server has it.
const MANIFEST = {
  version: "0.8.1",
  notes: "- **`pathfinder update` shows every release you skipped.** Detail.\n- **Links open in the ChatGPT app.** More.\n- **A new website.** Yet more.\n- **A fourth change.** Not shown.",
};

function page({ reduce = false, dark = false, clipboard = false, narrow = false, manifest = MANIFEST } = {}) {
  const hero = element(600, 620), method = element(narrow ? 120 : 900, narrow ? 900 : 240);
  const swatches = ["shown", "claimed", "told", "delegated"].map((k) => element(200, 144, { dataset: { kind: k } }));
  const text = (t) => ({ textContent: t });
  // The five steps of Fig. 2, each with a label whose middle is 40px below
  // the row's top; the rows are 180px apart when stacked.
  const steps = [0, 1, 2, 3, 4].map((i) => element(0, 0, {
    querySelector: (q) => (q === ".label" ? element(0, 0, { getBoundingClientRect: () => ({ left: 0, top: i * 180 + 32, width: 80, height: 16 }) }) : null),
  }));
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
  const latest = { hidden: true };
  const byId = {
    tangents: hero, method, "setup-cmd": setupCmd, "setup-note": setupNote,
    "latest-version": text(""), "latest-notes": element(0, 0),
  };
  const played = [];
  const video = element(0, 0, { controls: true, focus() {}, play() { played.push(this); return Promise.resolve(); } });
  video.attrs["aria-label"] = "Everyday task, a recorded session";
  video.attrs["data-length"] = "1:44";
  const what = element(0, 0);
  const player = element(0, 0, { querySelector: (q) => ({ video, ".what": what })[q] || null });
  const frames = new Map();
  let nextFrame = 1, now = 1000;
  const query = (matches) => ({ matches, listeners: [], addEventListener(t, f) { this.listeners.push(f); } });
  const motion = query(reduce), scheme = query(dark), wide = query(!narrow);
  const observers = [];
  const copied = [];
  const fetched = [];
  const queries = { "(prefers-reduced-motion: reduce)": motion, "(prefers-color-scheme: dark)": scheme, "(min-width: 60.01rem)": wide };
  const window = {
    devicePixelRatio: 2,
    isSecureContext: true,
    matchMedia: (q) => queries[q] || check(false, "unknown query " + q),
    getComputedStyle: () => ({ getPropertyValue: () => "monospace" }),
    requestAnimationFrame(f) { const id = nextFrame++; frames.set(id, f); return id; },
    cancelAnimationFrame(id) { frames.delete(id); },
    setTimeout() {},
    fetch(url) {
      fetched.push(url);
      if (!manifest) return Promise.resolve({ ok: false, status: 404 });
      return Promise.resolve({ ok: true, json: () => Promise.resolve(manifest) });
    },
  };
  const all = {
    ".swatch": swatches,
    ".cmdrow pre": rows.map((r) => r.pre),
    ".method > div": steps,
    ".demos figure": [player],
  };
  const document = {
    body: {},
    getElementById: (id) => byId[id] || null,
    querySelectorAll: (q) => all[q] || [],
    querySelector: (q) => ({ "[role=status]": status, ".picker": picker, ".latest": latest })[q] || null,
    createElement: (tag) => Object.assign(element(0, 0), { tag, textContent: "", remove() { this.removed = true; } }),
    createTextNode: (t) => ({ tag: "#text", textContent: t }),
  };
  const navigator = clipboard
    ? { clipboard: { writeText: (t) => { copied.push(t); return Promise.resolve(); } } }
    : {};
  class ResizeObserver { constructor(f) { this.f = f; } observe(t) { observers.push({ kind: "resize", f: this.f, t }); } }
  class IntersectionObserver { constructor(f) { this.f = f; } observe(t) { observers.push({ kind: "seen", f: this.f, t }); } }
  vm.runInNewContext(script, { window, document, navigator, ResizeObserver, IntersectionObserver, Math, Promise });

  return {
    hero, method, swatches, rows, radios, picker, setupCmd, setupNote, status, motion, scheme, wide, copied, frames,
    latest, byId, fetched, video, player, played, what, window,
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

const latestDraw = (el) => el.g.draws[el.g.draws.length - 1];
// The tangent lines of a draw, without the axes' path.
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
check(rest.faded === 124, "every tangent fades towards its ends: " + rest.faded);
check(rest.signal === 1, "the signal colour marks one point");
check(["1", "2"].every((t) => rest.texts.filter((x) => x === t).length === 2), "ticks at 1 and 2 on both axes are labelled");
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
check(m[0].faded >= 64, "the method curve is drawn from its tangents");
still.resized(still.method);
check(still.method.g.draws.length === 2, "a resize redraws the method figure");
// In a row, each step's rule runs down to its column.
const drops = (d) => d.segs.filter((s) => s.length === 2 && s[0][0] === s[1][0]);
check(drops(m[0]).length === 5 && drops(m[0]).every((s) => s[1][1] === 240), "each step's rule runs to the columns");
// Stacked, the figure runs down beside the steps: no rules down, a leader
// across from each step to its text, level with the middle of its label.
const slim = page({ reduce: true, narrow: true });
const sd = slim.method.g.draws[0];
check(drops(sd).filter((s) => s[0][1] !== 0).length === 0, "no rules down when the columns stack");
const leaders = sd.segs.filter((s) => s.length === 2 && s[0][1] === s[1][1] && s[1][0] === 120);
check(leaders.length === 5, "a leader to each step: " + leaders.length);
leaders.forEach((s, i) => check(Math.abs(s[0][1] - (i * 180 + 40)) <= 1, "step " + i + " is level with its label: " + s[0][1]));
check(leaders.every((s, i) => i === 0 || s[0][0] > leaders[i - 1][0][0]), "the steps close on the line of the work as they go down");
check(sd.signal === 1 && sd.dots === 4, "the check is still the marked step when stacked");
slim.wide.matches = true;
slim.wide.listeners.forEach((f) => f());
check(drops(latestDraw(slim.method)).length === 5, "widening redraws the steps in a row");

// Fig. 3: tone from density. Shown has the most lines, claimed a few, told
// one drawn outline and delegated only its asymptotes; none uses the signal
// colour, and all are in the record's inverse ink: light on carbon by day.
const sw = Object.fromEntries(still.swatches.map((s) => [s.dataset.kind, s.g.draws[0]]));
check(sw.shown.strokes > 4 * sw.claimed.strokes, "shown is denser than claimed");
check(sw.claimed.strokes > sw.told.strokes && sw.told.strokes > sw.delegated.strokes, "claimed, told, delegated thin out");
check(sw.told.segs.some((s) => s.length > 40), "told is one drawn outline");
check(sw.delegated.strokes === 1, "delegated is only the asymptotes");
check(still.swatches.every((s) => s.g.draws[0].signal === 0), "no signal colour in the record");
check(still.swatches.every((s) => [...s.g.draws[0].inks].every((c) => c === LIGHT)), "the record is light on carbon by day");

// The dark scheme draws the paper figures in light ink and the record, now
// paper, in dark ink; switching redraws them all.
const night = page({ reduce: true, dark: true });
check([...night.hero.g.draws[0].inks].every((c) => c === LIGHT), "light ink in the dark scheme");
check(night.swatches.every((s) => [...s.g.draws[0].inks].every((c) => c === DARK)), "the record is ink on paper at night");
still.scheme.matches = true;
still.scheme.listeners.forEach((f) => f());
check([...latestDraw(still.hero).inks].every((c) => c === LIGHT), "switching to dark redraws the hero");
check([...latestDraw(still.method).inks].every((c) => c === LIGHT), "switching to dark redraws the method figure");
check(still.swatches.every((s) => [...latestDraw(s).inks].every((c) => c === DARK)), "switching to dark redraws the record");
check(still.frames.size === 0, "switching schemes doesn't animate");

// Nothing moves until the figure is on screen. Then the lines arrive one by
// one, settle onto their places within about two and a half seconds, and
// the loop stops.
const p = page();
check(p.frames.size === 0, "no frame before the figure is seen");
check(lines(latestDraw(p.hero)).length < 124, "the lines haven't arrived before it is seen");
p.seen(true);
check(p.frames.size === 1, "a frame is asked for once it is seen");
p.run(8);
const early = latestDraw(p.hero);
check(lines(early).length > 0 && lines(early).length < 124, "the lines arrive one by one: " + lines(early).length);
const settling = 8 + p.pump();
check(settling > 30 && settling < 150, "it settles in 0.5 to 2.5 seconds: " + settling + " frames");
const settled = latestDraw(p.hero);
check(same(settled, rest, 0.5), "the lines settle where the still figure has them");
check(settled.signal === 1, "one signal point after settling");

// A pointer near the curve parts the lines; they hold still, and the loop
// stops even though the pointer stays. Leaving lets them return.
const unit = 600 * 0.27, ox = 600 * 0.07, oy = 620 * 0.84;
p.hero.listeners.pointermove({ clientX: ox + unit + 4, clientY: oy - unit - 4 });
check(p.frames.size === 1, "a pointer wakes the figure");
p.pump();
check(!same(latestDraw(p.hero), rest, 0.5), "the pointer moves the lines");
p.hero.listeners.pointerleave();
p.pump();
check(same(latestDraw(p.hero), rest, 0.5), "the lines return after the pointer leaves");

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

// Seen again later, it doesn't arrive a second time.
p.seen(false);
p.seen(true);
check(p.pump() <= 1 && lines(latestDraw(p.hero)).length === 124, "it arrives only once");

// Turning on reduced motion mid-way puts every line at rest right away.
const q = page();
q.seen(true);
q.run(3);
check(q.frames.size === 1, "still settling after three frames");
q.motion.matches = true;
q.motion.listeners.forEach((f) => f());
check(q.frames.size === 0, "no frames once motion is reduced");
check(same(latestDraw(q.hero), rest, 1e-9), "at rest once motion is reduced");

// The harness picker shows once the script runs, and the setup command and
// what to do after it follow the harness picked.
check(p.picker.hidden === false, "the picker shows with the script");
check(p.setupCmd.textContent === "pathfinder setup codex", "Codex by default");
p.radios[0].checked = false;
p.radios[2].checked = true;
p.radios[2].listeners.change();
check(p.setupCmd.textContent === "pathfinder setup claude-desktop", "the command follows the pick");
check(/reopen Claude Desktop/.test(p.setupNote.textContent), "the note says what to do after: " + p.setupNote.textContent);
check(/run there only if you’ve connected a model account with pathfinder auth login: Pathfinder’s own model writes and grades them\. Otherwise take them in Claude Code, Codex or the terminal app\./.test(p.setupNote.textContent), "the note says who runs checks there: " + p.setupNote.textContent);
p.radios[0].listeners.change();
check(p.setupCmd.textContent === "pathfinder setup claude-desktop", "an unchecked radio changes nothing");
p.radios[2].checked = false;
p.radios[1].checked = true;
p.radios[1].listeners.change();
check(p.setupCmd.textContent === "pathfinder setup claude" && /hooks/.test(p.setupNote.textContent), "back to the general note");

// The recordings: the browser's controls give way to a play button in the
// caption, not over the video, named for its recording and with its length;
// pressing it, or clicking the poster, brings the controls back and plays,
// and then a click on the video is the browser's.
check(p.video.controls === false, "no browser controls over the poster");
check(p.player.children.length === 0, "nothing over the video");
const play = p.what.children[0];
check(play && play.className === "play" && play.attrs["aria-label"] === "Play 1:44, Everyday task, a recorded session", "a named play button");
check(play.children[0] && play.children[0].textContent === "1:44", "the button shows the length");
const click = () => { const e = { prevented: false, preventDefault() { this.prevented = true; } }; return e; };
play.listeners.click(click());
check(p.video.controls === true && p.played.length === 1 && play.removed, "pressing play plays, with the controls back");
const v = page({ reduce: true });
const onPoster = click();
v.video.listeners.click(onPoster);
check(v.video.controls === true && v.played.length === 1 && v.what.children[0].removed, "clicking the poster plays, with the controls back");
check(onPoster.prevented, "the browser doesn't also toggle it");
const later = click();
v.video.listeners.click(later);
check(v.played.length === 1 && !later.prevented, "once playing, a click on the video is the browser's");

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

// A manifest built by scripts/ci/release_manifest.py from the real
// CHANGELOG, when site_page.rs passes one: the strip shows its headlines.
const real = process.argv[3] ? page({ reduce: true, manifest: JSON.parse(fs.readFileSync(process.argv[3], "utf8")) }) : null;
const missing = page({ reduce: true, manifest: null });
(async () => {
  for (let i = 0; i < 5; i++) await new Promise((r) => setImmediate(r));
  check(c.status.textContent === "Copied the setup command.", "copying is announced: " + c.status.textContent);

  // The newest release: read from the site's own manifest, its version and
  // the first three headlines, with `code` kept.
  check(p.fetched.length === 1 && p.fetched[0] === "/releases/latest.json", "the manifest is read from this site: " + p.fetched);
  check(p.latest.hidden === false, "the newest release shows");
  check(p.byId["latest-version"].textContent === "0.8.1", "its version");
  const notes = p.byId["latest-notes"].children;
  check(notes.length === 3, "three headlines: " + notes.length);
  check(notes[0].children[0].tag === "code" && notes[0].children[0].textContent === "pathfinder update", "code stays code");
  check(notes[0].children[1].textContent === " shows every release you skipped.", "then plain text");
  check(notes[2].children[0].textContent === "A new website.", "the third headline");
  check(missing.latest.hidden === true, "nothing shows when the manifest can't be read");
  if (real) {
    const heads = real.byId["latest-notes"].children;
    check(real.latest.hidden === false, "the real newest release shows");
    check(real.byId["latest-version"].textContent === JSON.parse(fs.readFileSync(process.argv[3], "utf8")).version, "with its version");
    check(heads.length >= 1 && heads.length <= 3, "one to three headlines from the changelog: " + heads.length);
    for (const h of heads) {
      const t = h.children.map((c) => c.textContent).join("");
      check(t.trim().length > 3 && !/\*\*|`/.test(t), "a clean headline: " + t);
    }
    console.log("real manifest: " + heads.map((h) => h.children.map((c) => c.textContent).join("")).join(" | "));
  }
  console.log("ok");
})().catch((e) => { console.error(e); process.exit(1); });
