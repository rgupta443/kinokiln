// Ready-made blocks for scenes: `B`, available to every scene page beside the kit `K`.
//
// A block is built once, in the film's setup, inside an element of the page, and gives back
// a function that draws it at any moment of its scene. Like everything in a scene it
// depends on the time alone.
//
//   K.film(6000, () => {
//     B.theme("ink", { accent: "#ff7a45" });
//     const title = B.title("#intro", { text: "Tides, <em>explained</em>", at: 300, until: 5600 });
//     K.scene("#intro", 0, 6000, (u) => title(u));
//   });
//
// Every block takes `at` (when it arrives, ms in its scene; default 0), `until` (when it has
// left; default it stays) and `box` ({ x, y, w, h } in page pixels; default a margin inside
// the frame). Text may contain <em>, <br>, <b>. The function has `el`, the block's element.
//
// Nothing about the looks is fixed. `look` on a block changes it for that block alone, with
// the same keys as `B.theme`; the page's own CSS wins over the blocks'; charts take a colour
// per value; and a look can be made from nothing with `B.theme({ ... })`.

window.B = (() => {
  const { clamp, lerp, p, tw, ease, pop, set, split, rise, stroke, count } = K;
  const LOOKS = {
    ink: { bg: "#0e1116", ink: "#f3f1ec", muted: "#9aa1ad", panel: "#1a1f28", line: "#2b323e", accent: "#ff8a4c", font: '"SF Pro Text", -apple-system, "Helvetica Neue", sans-serif', display: '"SF Pro Display", -apple-system, "Helvetica Neue", sans-serif', weight: 700, track: "-0.035em" },
    paper: { bg: "#f4efe6", ink: "#22201c", muted: "#78716a", panel: "#fffdf8", line: "#ddd5c7", accent: "#c2452d", font: '"Avenir Next", "Helvetica Neue", sans-serif', display: 'ui-serif, "New York", Georgia, serif', weight: 600, track: "-0.025em" },
    clean: { bg: "#ffffff", ink: "#10131a", muted: "#667085", panel: "#f3f5f8", line: "#dfe3ea", accent: "#2563eb", font: '"SF Pro Text", -apple-system, "Helvetica Neue", sans-serif', display: '"SF Pro Display", -apple-system, "Helvetica Neue", sans-serif', weight: 700, track: "-0.035em" },
    poster: { bg: "#143d35", ink: "#fbf3df", muted: "#a9c2b4", panel: "#1c4f45", line: "#2d6558", accent: "#f6c445", font: '"Avenir Next", "Helvetica Neue", sans-serif', display: '"Avenir Next Condensed", "Avenir Next", sans-serif', weight: 800, track: "-0.015em" },
  };

  // Sizes are written for a frame whose short side is 1080 and follow the real one.
  const CSS = `
  body { background: var(--b-bg); color: var(--b-ink); font-family: var(--b-font); }
  .kb { position: absolute; box-sizing: border-box; display: flex; flex-direction: column; justify-content: center; color: var(--b-ink); font-family: var(--b-font); }
  .kb *, .kb-cover * { box-sizing: border-box; }
  .kb em { font-style: normal; color: var(--b-accent); }
  .kb-big { font-family: var(--b-display); font-weight: var(--b-weight); letter-spacing: var(--b-track); line-height: 1.04; font-size: calc(var(--u) * 118); text-wrap: balance; }
  .kb-kicker { font-size: calc(var(--u) * 27); font-weight: 600; letter-spacing: 0.02em; color: var(--b-accent); margin-bottom: calc(var(--u) * 26); }
  .kb-sub { font-size: calc(var(--u) * 36); line-height: 1.4; color: var(--b-muted); margin-top: calc(var(--u) * 32); max-width: 32em; text-wrap: pretty; }
  .kb-head { font-family: var(--b-display); font-weight: var(--b-weight); letter-spacing: var(--b-track); font-size: calc(var(--u) * 54); line-height: 1.12; margin-bottom: calc(var(--u) * 44); flex: none; }
  .kb-note { font-size: calc(var(--u) * 22); color: var(--b-muted); margin-top: calc(var(--u) * 26); flex: none; }
  .kb-center { text-align: center; align-items: center; }
  .kb-lower { justify-content: flex-end; }
  .kb-lower-card { position: relative; align-self: flex-start; padding: calc(var(--u) * 20) calc(var(--u) * 38) calc(var(--u) * 22) calc(var(--u) * 34); background: var(--b-panel); overflow: hidden; }
  .kb-lower-card::before { content: ""; position: absolute; inset: 0 auto 0 0; width: calc(var(--u) * 8); background: var(--b-accent); }
  .kb-lower-name { font-family: var(--b-display); font-weight: var(--b-weight); font-size: calc(var(--u) * 44); letter-spacing: -0.02em; line-height: 1.15; }
  .kb-lower-role { font-size: calc(var(--u) * 26); color: var(--b-muted); margin-top: calc(var(--u) * 4); }
  .kb-bars { flex: 1; min-height: 0; display: flex; align-items: stretch; gap: calc(var(--u) * 28); border-bottom: 2px solid var(--b-line); }
  .kb-bar { flex: 1 1 0; min-width: 0; display: flex; flex-direction: column; justify-content: flex-end; align-items: center; }
  .kb-bar b { font-size: calc(var(--u) * 36); font-weight: 700; font-variant-numeric: tabular-nums; margin-bottom: calc(var(--u) * 12); }
  .kb-bar i { display: block; width: 100%; max-width: calc(var(--u) * 190); border-radius: calc(var(--u) * 10 * var(--b-round)) calc(var(--u) * 10 * var(--b-round)) 0 0; background: color-mix(in srgb, var(--b-ink) 24%, var(--b-bg)); }
  .kb .kb-on i { background: var(--b-accent); } .kb .kb-on b { color: var(--b-accent); }
  .kb-labels { display: flex; gap: calc(var(--u) * 28); padding-top: calc(var(--u) * 16); font-size: calc(var(--u) * 26); color: var(--b-muted); flex: none; }
  .kb-labels span { flex: 1 1 0; min-width: 0; text-align: center; line-height: 1.25; }
  .kb-rows { display: grid; grid-template-columns: max-content minmax(0, 1fr); gap: calc(var(--u) * 26) calc(var(--u) * 30); align-items: center; font-size: calc(var(--u) * 32); }
  .kb-row { display: flex; align-items: center; gap: calc(var(--u) * 18); }
  .kb-row i { display: block; height: calc(var(--u) * 50); border-radius: calc(var(--u) * 8 * var(--b-round)); background: color-mix(in srgb, var(--b-ink) 24%, var(--b-bg)); }
  .kb-row b { font-variant-numeric: tabular-nums; white-space: nowrap; }
  .kb-plot { flex: 1; min-height: 0; max-height: 62vw; position: relative; }
  .kb-plot svg { position: absolute; inset: 0; width: 100%; height: 100%; overflow: visible; }
  .kb-plot span { position: absolute; font-size: calc(var(--u) * 24); color: var(--b-muted); white-space: nowrap; }
  .kb-plot .kb-tip { font-size: calc(var(--u) * 42); font-weight: 700; color: var(--b-accent); font-variant-numeric: tabular-nums; }
  .kb-share { position: relative; display: grid; place-items: center; }
  .kb-share svg { grid-area: 1 / 1; display: block; }
  .kb-share b { grid-area: 1 / 1; font-family: var(--b-display); font-weight: var(--b-weight); letter-spacing: var(--b-track); font-variant-numeric: tabular-nums; }
  .kb-stat { font-family: var(--b-display); font-weight: var(--b-weight); letter-spacing: var(--b-track); line-height: 1; font-size: calc(var(--u) * 230); font-variant-numeric: tabular-nums; color: var(--b-accent); white-space: nowrap; }
  .kb-steps { display: grid; gap: calc(var(--u) * 34); }
  .kb-step { display: grid; grid-template-columns: calc(var(--u) * 62) minmax(0, 1fr); gap: calc(var(--u) * 28); font-size: calc(var(--u) * 44); line-height: 1.28; }
  .kb-step > b { display: grid; place-items: center; width: calc(var(--u) * 58); height: calc(var(--u) * 58); border-radius: calc(var(--u) * 29 * var(--b-round)); background: var(--b-accent); color: var(--b-on); font-size: calc(var(--u) * 28); }
  .kb-step small { display: block; font-size: calc(var(--u) * 28); color: var(--b-muted); margin-top: calc(var(--u) * 6); }
  .kb-caps { justify-content: flex-end; align-items: center; text-align: center; }
  .kb-cap { font-weight: 700; font-size: calc(var(--u) * 58); line-height: 1.22; max-width: 22em; text-wrap: balance; }
  .kb-cap span { display: inline-block; }
  .kb-boxed .kb-cap { background: rgb(0 0 0 / 0.78); color: #fff; padding: calc(var(--u) * 10) calc(var(--u) * 26) calc(var(--u) * 14); border-radius: calc(var(--u) * 14 * var(--b-round)); font-size: calc(var(--u) * 46); font-weight: 600; }
  .kb-device { align-items: center; }
  .kb-shell { position: relative; flex: none; background: #0b0c0f; box-shadow: 0 calc(var(--u) * 50) calc(var(--u) * 110) rgb(0 0 0 / 0.34), 0 0 0 calc(var(--u) * 2.5) color-mix(in srgb, var(--b-ink) 34%, var(--b-bg)); }
  .kb-screen { position: absolute; overflow: hidden; background: var(--b-panel); }
  .kb-screen > img, .kb-screen > video { display: block; width: 100%; height: 100%; object-fit: cover; object-position: top; }
  .kb-address { position: absolute; left: 50%; transform: translateX(-50%); min-width: 34%; text-align: center; border-radius: 99px; background: rgb(255 255 255 / 0.1); color: #c9ccd3; white-space: nowrap; }
  .kb-dot { position: absolute; border-radius: 50%; }
  .kb-logo-mark { height: calc(var(--u) * 170); margin-bottom: calc(var(--u) * 34); display: grid; place-items: center; }
  .kb-logo-mark > * { height: 100%; width: auto; max-width: calc(var(--u) * 700); }
  .kb-cta { margin-top: calc(var(--u) * 48); padding: calc(var(--u) * 20) calc(var(--u) * 44); border-radius: calc(var(--u) * 50 * var(--b-round)); background: var(--b-accent); color: var(--b-on); font-weight: 700; font-size: calc(var(--u) * 34); }
  .kb-cover { position: absolute; inset: 0; overflow: hidden; pointer-events: none; z-index: 50; }
  .kb-cover i { position: absolute; display: block; }
  `;

  /** Dark or white, whichever reads better on a #rrggbb colour. */
  function on(hex) {
    const m = /^#?([0-9a-f]{6})$/i.exec(hex);
    if (!m) return "#fff";
    const [r, g, b] = [0, 2, 4].map((i) => parseInt(m[1].slice(i, i + 2), 16) / 255).map((c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4));
    const l = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    return 1.05 / (l + 0.05) > (l + 0.05) / 0.055 ? "#fff" : "#14161a";
  }

  let unit = 0, made = 0;
  const KEYS = ["bg", "ink", "muted", "panel", "line", "accent", "font", "display", "weight", "track", "scale", "round"];
  /** Set look values on an element: what is inside it follows them. */
  function dress(el, t, name) {
    for (const [k, v] of Object.entries(t)) {
      if (!KEYS.includes(k)) throw new Error(`${name}: a look has no "${k}"; it has ${KEYS.join(", ")}`);
      if (k === "scale") el.style.setProperty("--u", `${unit * v}px`);
      else el.style.setProperty(`--b-${k}`, v);
    }
    if (t.accent) el.style.setProperty("--b-on", on(t.accent));
  }
  /** The film's look: a named one ("ink", "paper", "clean", "poster") with anything replaced,
   *  or `B.theme({ ... })` for one of your own. Keys: the colours `bg`, `ink` (text), `muted`,
   *  `panel`, `line`, `accent` (#rrggbb); `font` and `display` (headlines), any font on this
   *  Mac or loaded with @font-face; `weight` and `track` of headlines; `scale` for all sizes;
   *  `round` for corners (0 square, 1 as designed). Call it first; without it blocks use "ink". */
  function theme(look = "ink", brand = {}) {
    if (typeof look === "object") {
      // A look of one's own: colours not given are mixed from those that are.
      const { bg = LOOKS.ink.bg, ink = on(bg) === "#fff" ? "#f3f1ec" : "#16181d" } = look, mix = (n) => `color-mix(in srgb, ${ink} ${n}%, ${bg})`;
      brand = { bg, ink, muted: mix(62), panel: mix(8), line: mix(18), ...look };
      if (look.font && !look.display) brand.display = look.font;
      look = "ink";
    }
    if (!LOOKS[look]) throw new Error(`B.theme: no look "${look}"; there are ${Object.keys(LOOKS).join(", ")}, or pass your own as an object`);
    const t = { scale: 1, round: 1, ...LOOKS[look], ...brand };
    unit = Math.min(innerWidth, innerHeight) / 1080;
    const css = document.createElement("style");
    css.textContent = CSS;
    document.head.prepend(css); // the page's own styles win
    dress(document.documentElement, t, "B.theme");
    return t;
  }

  const tall = () => innerHeight > innerWidth;
  const add = (parent, cls, html = "", tag = "div") => {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    e.innerHTML = html;
    parent.append(e);
    return e;
  };
  /** The block's element in `parent`, and `draw` with the block's leaving handled. */
  function block(name, parent, o, cls, build) {
    if (!unit) theme();
    const host = K.$(parent);
    if (!host) throw new Error(`B.${name}: nothing matches ${parent}`);
    if (getComputedStyle(host).position === "static") host.style.position = "relative";
    const el = add(host, `kb ${cls}`);
    if (o.look) dress(el, o.look, `B.${name}: look`);
    const m = (tall() ? 80 : 120) * unit;
    const b = o.box || { x: m, y: tall() ? 200 * unit : m * 0.8, w: innerWidth - 2 * m, h: innerHeight - (tall() ? 460 * unit : m * 1.6) };
    Object.assign(el.style, { left: `${b.x}px`, top: `${b.y}px`, width: `${b.w}px`, height: `${b.h}px` });
    const at = o.at ?? 0, until = o.until ?? Infinity;
    const draw = build(el, at, b);
    const out = (u) => {
      const gone = until === Infinity ? 0 : ease.in3(p(u, until - 340, until));
      el.style.visibility = u < at || u >= until ? "hidden" : "visible";
      set(el, { y: -26 * unit * gone, o: 1 - gone, blur: 10 * unit * gone });
      draw(u);
    };
    out.el = el;
    return Object.assign(out, draw.more);
  }
  const need = (name, o, ...keys) => {
    for (const k of keys) if (o[k] === undefined) throw new Error(`B.${name} needs ${k}`);
  };
  const arrive = (el, u, at, dy = 26) => el && set(el, { y: lerp(dy * unit, 0, tw(u, at, at + 560)), o: p(u, at, at + 340), blur: lerp(9 * unit, 0, tw(u, at, at + 560)) });
  /** Numbers count with as many decimals as the final value has. */
  const plain = (to) => { const d = Math.min(2, (String(to).split(".")[1] || "").length); return (v) => v.toLocaleString("en-US", { minimumFractionDigits: d, maximumFractionDigits: d }); };
  const heading = (el, o) => (o.title ? add(el, "kb-head", o.title) : null);
  const footnote = (el, o) => (o.note ? add(el, "kb-note", o.note) : null);

  /** Headline: `text`, with an optional `kicker` above and `sub` below. `align`: "left"
   *  (default) or "center"; `size` scales the headline; `beats`: a list of ms, one per word. */
  function title(parent, o) {
    need("title", o, "text");
    return block("title", parent, o, o.align === "center" ? "kb-center" : "", (el, at) => {
      const k = o.kicker && add(el, "kb-kicker", o.kicker);
      const h = add(el, "kb-big", o.text);
      if (o.size) h.style.fontSize = `calc(var(--u) * ${118 * o.size})`;
      const s = o.sub && add(el, "kb-sub", o.sub);
      const words = split(h);
      const start = at + (k ? 160 : 0);
      return (u) => {
        arrive(k, u, at, 16);
        rise(words, u, o.beats || start, { dy: 44 * unit, blur: 14 * unit, stagger: Math.min(80, 700 / words.length) });
        arrive(s, u, start + 420 + Math.min(700, words.length * 60));
      };
    });
  }

  /** Lower third: `name` and an optional `role`, on a card at the bottom left. */
  function lowerThird(parent, o) {
    need("lowerThird", o, "name");
    return block("lowerThird", parent, o, "kb-lower", (el, at) => {
      const card = add(el, "kb-lower-card");
      const n = add(card, "kb-lower-name", o.name);
      const r = o.role && add(card, "kb-lower-role", o.role);
      return (u) => {
        K.wipe(card, tw(u, at, at + 620, ease.drawer), "left");
        for (const [e, d] of [[n, 200], [r, 290]]) if (e) set(e, { x: lerp(-34 * unit, 0, tw(u, at + d, at + d + 600)), o: p(u, at + d, at + d + 300) });
      };
    });
  }

  const checked = (name, data) => {
    if (!Array.isArray(data) || !data.length) throw new Error(`B.${name} needs data: [{ label, value }]`);
    for (const d of data) if (!Number.isFinite(d.value) || d.value < 0) throw new Error(`B.${name}: "${d.label}" needs a value of 0 or more`);
    return Math.max(...data.map((d) => d.value)) || 1;
  };

  /** Bar chart from zero: `data` [{ label, value, on, color }] (`on` picks the bar to
   *  notice; `color` gives a bar its own),
   *  `title`, `note` (the source), `fmt(v)`. `rows: true` lays the bars on their side,
   *  which suits long labels and vertical films. */
  function bars(parent, o) {
    const max = checked("bars", o.data);
    return block("bars", parent, o, "", (el, at) => {
      const h = heading(el, o);
      const fmts = o.data.map((d) => o.fmt || plain(d.value));
      const start = at + (h ? 260 : 0), when = (i) => start + i * Math.min(110, 800 / o.data.length);
      let paint;
      if (o.rows) {
        const box = add(el, "kb-rows");
        const parts = o.data.map((d) => {
          const l = add(box, "", d.label, "span"), r = add(box, `kb-row${d.on ? " kb-on" : ""}`);
          return { l, bar: add(r, "", "", "i"), b: add(r, "", "", "b") };
        });
        paint = (u) => parts.forEach(({ l, bar, b }, i) => {
          const d = o.data[i], k = tw(u, when(i), when(i) + 900);
          arrive(l, u, when(i), 14);
          bar.style.width = `${(d.value / max) * 80 * k}%`;
          count(b, 0, d.value, k, fmts[i]);
          b.style.opacity = p(u, when(i), when(i) + 250);
        });
      } else {
        const box = add(el, "kb-bars"), labels = add(el, "kb-labels");
        const parts = o.data.map((d) => {
          const c = add(box, `kb-bar${d.on ? " kb-on" : ""}`);
          return { b: add(c, "", "", "b"), bar: add(c, "", "", "i"), l: add(labels, "", d.label, "span") };
        });
        paint = (u) => parts.forEach(({ b, bar, l }, i) => {
          const d = o.data[i], k = tw(u, when(i), when(i) + 900);
          arrive(l, u, when(i), 14);
          bar.style.height = `${(d.value / max) * 84 * k}%`;
          count(b, 0, d.value, k, fmts[i]);
          b.style.opacity = p(u, when(i), when(i) + 250);
        });
      }
      el.querySelectorAll("i").forEach((e, i) => o.data[i].color && (e.style.background = o.data[i].color));
      const n = footnote(el, o);
      return (u) => { arrive(h, u, at, 20); paint(u); arrive(n, u, start + 700, 12); };
    });
  }

  /** Line chart: `data` [{ label, value }] in order, drawn left to right with the last value
   *  called out. The scale starts at `min` (default 0) and says so at the left. `curve: true`
   *  smooths it, `area: false` and `grid: false` leave those out, `thick` is its width. */
  function line(parent, o) {
    const top = checked("line", o.data);
    if (o.data.length < 2) throw new Error("B.line needs at least two points");
    return block("line", parent, o, "", (el, at) => {
      const h = heading(el, o), plot = add(el, "kb-plot"), n = footnote(el, o);
      const w = plot.clientWidth, t = plot.clientHeight;
      const min = o.min ?? 0, max = o.max ?? top, last = o.data.at(-1), fmt = o.fmt || plain(last.value);
      const L = 90 * unit, R = 190 * unit, T = 40 * unit, D = 56 * unit;
      const pts = o.data.map((d, i) => [L + ((w - L - R) * i) / (o.data.length - 1), T + (t - T - D) * (1 - (d.value - min) / (max - min || 1))]);
      // A smooth curve bends only between its points: it never passes above or below them.
      const path = pts.map(([x, y], i) => {
        const [a, b] = pts[i - 1] || [], m = (a + x) / 2;
        return !i ? `M${x} ${y}` : o.curve ? `C${m} ${b} ${m} ${y} ${x} ${y}` : `L${x} ${y}`;
      }).join("");
      const base = t - D;
      plot.innerHTML = `<svg viewBox="0 0 ${w} ${t}">
        ${(o.grid === false ? [1] : [0, 0.5, 1]).map((k) => `<path d="M${L} ${T + (base - T) * k}H${w - R}" stroke="var(--b-line)" stroke-width="2"/>`).join("")}
        <clipPath id="kb-clip${++made}"><rect x="0" y="0" width="0" height="${t}"/></clipPath>
        <path class="kb-area" clip-path="url(#kb-clip${made})" d="${path}L${pts.at(-1)[0]} ${base}L${L} ${base}Z" fill="var(--b-accent)" opacity="${o.area === false ? 0 : 0.13}"/>
        <path class="kb-line" d="${path}" fill="none" stroke="var(--b-accent)" stroke-width="${(o.thick ?? 7) * unit}" stroke-linejoin="round" stroke-linecap="round"/>
        <circle r="${13 * unit}" fill="var(--b-accent)" stroke="var(--b-bg)" stroke-width="${6 * unit}"/></svg>`;
      const say = (html, css, cls = "") => { const s = add(plot, cls, html, "span"); Object.assign(s.style, css); return s; };
      for (const [k, v] of [[0, max], [1, min]]) say(fmt(v), { right: `${w - L + 16 * unit}px`, top: `${T + (base - T) * k - 17 * unit}px` });
      // As many labels as fit, always with the first and the last.
      const each = Math.ceil(o.data.length / Math.max(2, Math.floor((w - L - R) / (170 * unit))));
      o.data.forEach((d, i) => {
        if (i % each && i !== o.data.length - 1) return;
        if (i !== o.data.length - 1 && o.data.length - 1 - i < each) return;
        say(d.label, { left: `${pts[i][0]}px`, top: `${base + 14 * unit}px`, transform: "translateX(-50%)" });
      });
      const tip = say("", {}, "kb-tip"), svg = plot.firstChild;
      const run = svg.querySelector(".kb-line"), drawn = svg.querySelector("rect"), dot = svg.querySelector("circle");
      const length = run.getTotalLength(), start = at + (h ? 300 : 100), dur = o.dur ?? 1500;
      return (u) => {
        arrive(h, u, at, 20);
        plot.style.opacity = p(u, at, at + 400);
        const k = tw(u, start, start + dur, ease.io3), q = run.getPointAtLength(length * k);
        stroke(run, k);
        drawn.setAttribute("width", q.x);
        dot.setAttribute("cx", q.x);
        dot.setAttribute("cy", q.y);
        dot.style.opacity = p(u, start, start + 120);
        // The value under the dot, so the number is true at every moment.
        const v = min + (1 - (q.y - T) / (base - T)) * (max - min);
        const words = k >= 1 ? fmt(last.value) : fmt(v);
        if (tip.textContent !== words) tip.textContent = words;
        Object.assign(tip.style, { left: `${q.x + 26 * unit}px`, top: `${q.y - 28 * unit}px`, opacity: p(u, start, start + 200) });
        arrive(n, u, start + dur * 0.7, 12);
      };
    });
  }

  /** One share of a whole as a ring: `value` 0-100, with a `title` or `label`. */
  function share(parent, o) {
    need("share", o, "value");
    if (!(o.value >= 0 && o.value <= 100)) throw new Error("B.share: value is a percentage, 0 to 100");
    return block("share", parent, o, "kb-center", (el, at, b) => {
      const d = Math.min(b.w, b.h * (o.title || o.label ? 0.66 : 1), 620 * unit), th = d * 0.12, r = (d - th) / 2;
      const h = heading(el, o), wrap = add(el, "kb-share");
      const ring = (cls, c) => `<circle class="${cls}" cx="${d / 2}" cy="${d / 2}" r="${r}" fill="none" stroke="${c}" stroke-width="${th}" transform="rotate(-90 ${d / 2} ${d / 2})"/>`;
      wrap.innerHTML = `<svg width="${d}" height="${d}">${ring("", "var(--b-line)")}${ring("kb-arc", "var(--b-accent)")}</svg><b></b>`;
      const arc = wrap.querySelector(".kb-arc"), num = wrap.querySelector("b"), full = 2 * Math.PI * r;
      num.style.fontSize = `${d * 0.24}px`;
      const l = o.label && add(el, "kb-sub", o.label), n = footnote(el, o), fmt = plain(o.value);
      return (u) => {
        const k = tw(u, at + 150, at + 1350, ease.io3);
        arrive(h, u, at, 20);
        set(wrap, { s: lerp(0.9, 1, tw(u, at, at + 700)), o: p(u, at, at + 350) });
        arc.style.strokeDasharray = `${(full * o.value * k) / 100} ${full * 2}`;
        count(num, 0, o.value, k, (v) => `${fmt(v)}%`);
        arrive(l, u, at + 500);
        arrive(n, u, at + 800, 12);
      };
    });
  }

  /** One big number: `value` counting from `from` (default 0), `fmt(v)` or `prefix` and
   *  `suffix`, and a `label` that says what it is. */
  function stat(parent, o) {
    need("stat", o, "value", "label");
    return block("stat", parent, o, o.align === "center" ? "kb-center" : "", (el, at) => {
      const n = add(el, "kb-stat"), l = add(el, "kb-sub", o.label), f = footnote(el, o), f0 = plain(o.value);
      const fmt = o.fmt || ((v) => `${o.prefix || ""}${f0(v)}${o.suffix || ""}`);
      n.textContent = fmt(o.value);
      const fit = Math.min(1, el.clientWidth / n.scrollWidth); // a long number stays in the frame
      if (fit < 1) n.style.fontSize = `calc(var(--u) * ${230 * fit * 0.98})`;
      return (u) => {
        arrive(n, u, at, 44);
        count(n, o.from ?? 0, o.value, tw(u, at, at + 1300, ease.outExpo), fmt);
        arrive(l, u, at + 350);
        arrive(f, u, at + 700, 12);
      };
    });
  }

  /** Points or steps, one after another: `items` ["..."] or [{ text, more }]. `beats`: ms
   *  for each (default 450 ms apart). Later ones dim what came before with `focus: true`. */
  function steps(parent, o) {
    need("steps", o, "items");
    return block("steps", parent, o, "", (el, at) => {
      const h = heading(el, o), box = add(el, "kb-steps");
      const rows = o.items.map((it, i) => {
        const x = typeof it === "string" ? { text: it } : it, r = add(box, "kb-step");
        const b = add(r, "", o.plain ? "" : String(i + 1), "b");
        add(r, "", x.text + (x.more ? `<small>${x.more}</small>` : ""));
        return { r, b };
      });
      const when = (i) => o.beats?.[i] ?? at + (h ? 350 : 0) + i * 450;
      return (u) => {
        arrive(h, u, at, 20);
        rows.forEach(({ r, b }, i) => {
          arrive(r, u, when(i), 30);
          if (o.focus && i < rows.length - 1) r.style.opacity = r.style.opacity * lerp(1, 0.35, tw(u, when(i + 1), when(i + 1) + 400));
          b.style.transform = `scale(${pop(u, when(i) + 60, 600)})`;
        });
      };
    });
  }

  /** Captions: `lines` [{ text, start_s, end_s }] in seconds of the scene (as
   *  audio_transcribe gives them). `style`: "words" (each word lights up as it comes) or
   *  "boxed". With `words` [{ word, start_s }] in a line, each lights up on its own time. */
  function captions(parent, o) {
    need("captions", o, "lines");
    return block("captions", parent, o, `kb-caps${o.style === "boxed" ? " kb-boxed" : ""}`, (el) => {
      const rows = o.lines.map((l) => {
        const c = add(el, "kb-cap"), a = l.start_s * 1000, z = l.end_s * 1000;
        c.textContent = l.text;
        const words = split(c), chars = words.reduce((n, w) => n + w.textContent.length, 0) || 1;
        let seen = 0;
        const times = words.map((w, i) => {
          const t = l.words?.[i] ? l.words[i].start_s * 1000 : a + (z - a) * 0.92 * (seen / chars);
          seen += w.textContent.length;
          return t;
        });
        return { c, a, z, words, times };
      });
      return (u) => {
        for (const { c, a, z, words, times } of rows) {
          c.style.display = u >= a && u < z ? "" : "none";
          if (u < a || u >= z) continue;
          set(c, { s: lerp(0.94, 1, tw(u, a, a + 220)), o: p(u, a, a + 90) });
          if (o.style === "boxed") continue;
          words.forEach((w, i) => {
            const now = u >= times[i] && u < (times[i + 1] ?? z);
            w.style.color = now ? "var(--b-accent)" : "";
            w.style.opacity = lerp(0.45, 1, p(u, times[i] - 40, times[i] + 80));
          });
        }
      };
    });
  }

  function device(name, parent, o, build) {
    return block(name, parent, o, "kb-device", (el, at, b) => {
      const shell = add(el, "kb-shell"), screen = add(shell, "kb-screen");
      build(shell, screen, b);
      if (o.src) {
        const v = /\.(mp4|webm|mov)$/i.test(o.src);
        throw new Error(`B.${name}: put ${v ? "<video>" : "<img>"} in the page and pass it as content, so that it is loaded before the film starts`);
      }
      const c = o.content && K.$(o.content);
      if (o.content && !c) throw new Error(`B.${name}: nothing matches ${o.content}`);
      if (c) screen.append(c);
      const draw = (u) => {
        const k = tw(u, at, at + 950);
        shell.style.transform = `perspective(${1800 * unit}px) translateY(${lerp(130 * unit, 0, k)}px) rotateX(${lerp(14, 0, k)}deg) rotateY(${lerp(0, o.turn ?? 0, k)}deg) scale(${lerp(0.93, 1, k)})`;
        shell.style.opacity = p(u, at, at + 380);
      };
      draw.more = { screen, shell };
      return draw;
    });
  }
  /** A phone holding `content` (an element or selector in the page: an <img>, a <video> for
   *  K.video, or an interface laid out in HTML). `turn`: degrees it rests at. The function
   *  has `screen`, to add to or measure. */
  const phone = (parent, o = {}) => device("phone", parent, o, (shell, screen, b) => {
    const h = Math.min(b.h, b.w / 0.49), w = h * 0.49, e = w * 0.035;
    Object.assign(shell.style, { width: `${w}px`, height: `${h}px`, borderRadius: `${w * 0.155}px` });
    Object.assign(screen.style, { inset: `${e}px`, borderRadius: `${w * 0.125}px` });
    const cam = add(shell, "kb-dot");
    Object.assign(cam.style, { width: `${w * 0.27}px`, height: `${w * 0.075}px`, borderRadius: "99px", left: "50%", top: `${e * 2.1}px`, transform: "translateX(-50%)", background: "#0b0c0f" });
  });
  /** A browser window holding `content`, with `url` in its address bar. */
  const browser = (parent, o = {}) => device("browser", parent, o, (shell, screen, b) => {
    const bar = 62 * unit, ratio = o.ratio ?? 16 / 10, w = Math.min(b.w, (b.h - bar) * ratio), h = w / ratio + bar;
    Object.assign(shell.style, { width: `${w}px`, height: `${h}px`, borderRadius: `${20 * unit}px`, overflow: "hidden", background: "#23262d" });
    Object.assign(screen.style, { inset: `${bar}px 0 0 0` });
    ["#ff5f57", "#febc2e", "#28c840"].forEach((c, i) => Object.assign(add(shell, "kb-dot").style, { width: `${16 * unit}px`, height: `${16 * unit}px`, left: `${(24 + i * 27) * unit}px`, top: `${bar / 2 - 8 * unit}px`, background: c }));
    if (o.url) Object.assign(add(shell, "kb-address", o.url).style, { top: `${11 * unit}px`, height: `${40 * unit}px`, lineHeight: `${40 * unit}px`, fontSize: `${21 * unit}px`, padding: `0 ${28 * unit}px` });
  });

  /** The ending: `mark` (the logo, an element or selector in the page), `name`, `line` (the
   *  promise) and `cta` (one call to action or address). */
  function logo(parent, o) {
    need("logo", o, "name");
    return block("logo", parent, o, "kb-center", (el, at) => {
      const m = o.mark && add(el, "kb-logo-mark");
      if (m) {
        const mark = K.$(o.mark);
        if (!mark) throw new Error(`B.logo: nothing matches ${o.mark}`);
        m.append(mark);
      }
      const n = add(el, "kb-big", o.name), l = o.line && add(el, "kb-sub", o.line), c = o.cta && add(el, "kb-cta", o.cta);
      const words = split(n), start = at + (m ? 320 : 0);
      return (u) => {
        if (m) set(m, { s: lerp(0.55, 1, pop(u, at, 900)), r: lerp(-14, 0, tw(u, at, at + 800)), o: p(u, at, at + 220) });
        rise(words, u, start, { dy: 40 * unit, blur: 12 * unit });
        arrive(l, u, start + 380);
        if (c) set(c, { s: pop(u, start + 760, 700), o: p(u, start + 760, start + 900) });
      };
    });
  }

  /** Covers a cut between two scenes at `at` (ms of the film). `kind`: "panel" (a sweep of
   *  the accent), "blinds", "iris" or "flash". Put it in an element on top of the scenes,
   *  with a K.scene of its own over `at` ± `dur` / 2, or call it with the film's time. */
  function transition(parent, { kind = "panel", at, dur = 700, from = "left", look } = {}) {
    if (at === undefined) throw new Error("B.transition needs at: the film time of the cut");
    if (!unit) theme();
    const el = add(K.$(parent), "kb-cover");
    if (look) dress(el, look, "B.transition: look");
    const a = at - dur / 2, z = at + dur / 2;
    const n = { panel: 2, blinds: tall() ? 9 : 7, iris: 1, flash: 1 }[kind];
    if (!n) throw new Error(`B.transition: no kind "${kind}"; there are panel, blinds, iris, flash`);
    const parts = [...Array(n)].map(() => add(el, "", "", "i"));
    const side = from === "right" ? -1 : 1;
    const slide = (t, s, e) => (t < at ? lerp(-101, 0, tw(t, s, Math.min(e, at - 20), ease.io3)) : lerp(0, 101, tw(t, Math.max(s, at + 20), e, ease.io3)));
    const draw = (t) => {
      el.style.display = t > a && t < z ? "" : "none";
      if (t <= a || t >= z) return;
      parts.forEach((e, i) => {
        const css = { inset: "0", background: "var(--b-accent)", transform: "none", opacity: 1 };
        if (kind === "panel") {
          // The background's colour rides just inside the accent, so an edge of it shows.
          const lag = i * dur * 0.09;
          css.background = i ? "var(--b-panel)" : "var(--b-accent)";
          css.transform = `translateX(${side * slide(t, a + (t < at ? lag : 0), z - (t < at ? 0 : lag))}%)`;
        } else if (kind === "blinds") {
          const lag = (i / n) * dur * 0.2, h = 100 / n;
          css.inset = `${i * h - 0.1}% 0 auto 0`;
          css.height = `${h + 0.3}%`;
          css.transform = `translateX(${side * slide(t, a + (t < at ? lag : 0), z - dur * 0.2 + lag)}%)`;
        } else if (kind === "iris") {
          const k = t < at ? tw(t, a, at - 20, ease.io3) : 1 - tw(t, at + 20, z, ease.io3);
          css.background = "var(--b-bg)";
          css.clipPath = `path(evenodd, "M0 0H${innerWidth}V${innerHeight}H0Z${hole(1 - k)}")`;
        } else {
          css.background = "#fff";
          css.opacity = t < at ? ease.in3(p(t, a, at)) : 1 - ease.out3(p(t, at, z));
        }
        Object.assign(e.style, css);
      });
    };
    draw.el = el;
    return draw;
  }
  function hole(k) {
    const r = k * Math.hypot(innerWidth, innerHeight) * 0.51, x = innerWidth / 2, y = innerHeight / 2;
    return r < 1 ? "" : `M${x - r} ${y}a${r} ${r} 0 1 0 ${2 * r} 0a${r} ${r} 0 1 0 ${-2 * r} 0Z`;
  }

  return { looks: Object.keys(LOOKS), theme, title, lowerThird, bars, line, share, stat, steps, captions, phone, browser, logo, transition };
})();
