// Kinokiln motion kit: `K`, available to every scene page before its own scripts run.
//
// A scene draws any moment of the film from the time alone, so frames can be rendered in
// any order, on several pages at once, and come out the same every time. Nothing here
// uses clocks, timers, CSS animations or Math.random.
//
//   K.film(12000, () => {                        // the film is 12 s long
//     const words = K.split(K.$("#intro h1"));   // runs once fonts and images are loaded
//     K.scene("#intro", 0, 4000, (u) => {        // u: ms since this scene began
//       K.rise(words, u, 200);
//     });
//   });

window.K = (() => {
  const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x));
  const lerp = (a, b, t) => a + (b - a) * t;
  /** Progress from 0 to 1 as `t` goes from `a` to `b`. */
  const p = (t, a, b) => clamp((t - a) / (b - a));

  /** A CSS cubic-bezier easing as a function. */
  function bez(x1, y1, x2, y2) {
    const cx = 3 * x1, bx = 3 * (x2 - x1) - cx, ax = 1 - cx - bx;
    const cy = 3 * y1, by = 3 * (y2 - y1) - cy, ay = 1 - cy - by;
    const fx = (t) => ((ax * t + bx) * t + cx) * t;
    const fy = (t) => ((ay * t + by) * t + cy) * t;
    return (x) => {
      if (x <= 0) return 0;
      if (x >= 1) return 1;
      let t = x;
      for (let i = 0; i < 8; i++) {
        const d = (3 * ax * t + 2 * bx) * t + cx;
        if (Math.abs(d) < 1e-6) break;
        t -= (fx(t) - x) / d;
      }
      return fy(clamp(t));
    };
  }
  const ease = {
    lin: (x) => x,
    out: bez(0.23, 1, 0.32, 1), // quick start, long settle: things arriving
    inOut: bez(0.77, 0, 0.175, 1), // things moving across the frame
    drawer: bez(0.32, 0.72, 0, 1), // panels and sheets
    io3: (x) => (x < 0.5 ? 4 * x * x * x : 1 - Math.pow(-2 * x + 2, 3) / 2),
    in3: (x) => x * x * x, // things leaving
    out3: (x) => 1 - Math.pow(1 - x, 3),
    outExpo: (x) => (x >= 1 ? 1 : 1 - Math.pow(2, -10 * x)),
  };
  /** A damped spring from 0 to 1 with a small overshoot; `x` is 0..1 over its run. */
  const spring = (x, damp = 6.5, freq = 9.5) =>
    x <= 0 ? 0 : x >= 1 ? 1 : 1 - Math.exp(-damp * x) * Math.cos(freq * x);
  /** Eased progress from `a` to `b` ms. */
  const tw = (t, a, b, e = ease.out) => e(p(t, a, b));
  /** A spring that starts at `at` ms and settles within `dur`. */
  const pop = (t, at, dur = 650) => spring(p(t, at, at + dur));
  /** 0, up to 1 at `x = a`, back to 0: a pulse `w` wide. */
  const bump = (x, a, w) => Math.max(0, 1 - Math.abs(x - a) / w);

  const $ = (s, root = document) => (typeof s === "string" ? root.querySelector(s) : s);
  const $$ = (s, root = document) => [...root.querySelectorAll(s)];

  /** Position, rotation, scale, opacity and blur in one call. */
  function set(el, o) {
    if (!el) return;
    const t = [];
    if (o.x !== undefined || o.y !== undefined) t.push(`translate(${o.x ?? 0}px, ${o.y ?? 0}px)`);
    if (o.r !== undefined) t.push(`rotate(${o.r}deg)`);
    if (o.s !== undefined) t.push(`scale(${o.s})`);
    if (o.sx !== undefined || o.sy !== undefined) t.push(`scale(${o.sx ?? 1}, ${o.sy ?? 1})`);
    if (t.length) el.style.transform = t.join(" ");
    if (o.o !== undefined) el.style.opacity = clamp(o.o);
    if (o.blur !== undefined) el.style.filter = o.blur > 0.05 ? `blur(${o.blur}px)` : "none";
  }

  /** Wrap each word of an element in a span (nested tags such as <em> survive). */
  function split(el) {
    const out = [];
    (function walk(node) {
      for (const child of [...node.childNodes]) {
        if (child.nodeType === 3) {
          const frag = document.createDocumentFragment();
          for (const part of child.textContent.split(/(\s+)/)) {
            if (!part) continue;
            if (/^\s+$/.test(part)) { frag.append(" "); continue; }
            const w = document.createElement("span");
            w.className = "w";
            w.style.display = "inline-block";
            w.style.whiteSpace = "nowrap";
            w.textContent = part;
            out.push(w);
            frag.append(w);
          }
          child.replaceWith(frag);
        } else if (child.nodeType === 1 && child.tagName !== "BR") walk(child);
      }
    })($(el));
    return out;
  }

  /** Words come up one after another from `at`: fade, rise and sharpen. `at` may be a
   *  list of times, one per word, to land words on beats. */
  function rise(spans, t, at, { stagger = 70, dur = 620, dy = 34, blur = 14 } = {}) {
    spans.forEach((w, i) => {
      const a = Array.isArray(at) ? at[Math.min(i, at.length - 1)] : at + i * stagger;
      const k = tw(t, a, a + dur);
      set(w, { y: lerp(dy, 0, k), o: p(t, a, a + dur * 0.55), blur: lerp(blur, 0, k) });
    });
  }

  /** One element: in with a rise at `at`, out with a lift and a blur before `until`. */
  function show(el, t, { at = 0, until = Infinity, dur = 520, out = 320, dy = 26, blur = 10 } = {}) {
    const a = tw(t, at, at + dur);
    const b = until === Infinity ? 0 : ease.in3(p(t, until - out, until));
    set($(el), { y: lerp(dy, 0, a) - b * dy, o: p(t, at, at + dur * 0.6) * (1 - b), blur: lerp(blur, 0, a) + b * blur });
  }

  /** Keyframes: [{ t, v, e? }] gives a function of time, eased by the arriving key and
   *  held before the first and after the last. */
  function keys(list) {
    return (t) => {
      if (t <= list[0].t) return list[0].v;
      for (let i = 1; i < list.length; i++) {
        const a = list[i - 1], b = list[i];
        if (t <= b.t) return lerp(a.v, b.v, (b.e ?? ease.io3)(p(t, a.t, b.t)));
      }
      return list[list.length - 1].v;
    };
  }

  /** A pointer path: [{ x, y }, { at, d, x, y }, ...] arrives at each point at `at` after
   *  travelling for `d` ms on a slight arc, and rests in between. Gives (t) => { x, y }. */
  function track(list) {
    return (t) => {
      let pos = { x: list[0].x, y: list[0].y };
      for (let i = 1; i < list.length; i++) {
        const k = list[i], from = { x: list[i - 1].x, y: list[i - 1].y };
        if (t <= k.at - k.d) return pos;
        const e = ease.io3(p(t, k.at - k.d, k.at));
        const dx = k.x - from.x, dy = k.y - from.y;
        const bend = Math.sin(Math.PI * e) * (k.bend ?? 0.07);
        pos = { x: from.x + dx * e - dy * bend, y: from.y + dy * e + dx * bend };
        if (t < k.at) return pos;
      }
      return pos;
    };
  }

  /** Click rings for a pointer element, and the press of the arrow inside it (`arrow`,
   *  default its first child). Gives (t) => void to call from the scene. */
  function clicks(cursor, times, { color = "rgba(255, 206, 84, 0.9)", size = 64, arrow } = {}) {
    cursor = $(cursor);
    const tip = arrow ? $(arrow, cursor) : cursor.firstElementChild;
    const rings = times.map(() => {
      const r = document.createElement("div");
      Object.assign(r.style, {
        position: "absolute", left: `${-size / 2}px`, top: `${-size / 2}px`, width: `${size}px`, height: `${size}px`,
        borderRadius: "50%", border: `3px solid ${color}`, opacity: 0, pointerEvents: "none",
      });
      cursor.prepend(r);
      return r;
    });
    return (t) => {
      let press = 0;
      times.forEach((c, i) => {
        const r = p(t, c, c + 520);
        rings[i].style.opacity = t >= c && r < 1 ? (1 - r) * 0.95 : 0;
        rings[i].style.transform = `scale(${lerp(0.25, 1.25, ease.out(r))})`;
        if (t >= c - 60 && t < c + 200) press = Math.max(press, Math.sin(Math.PI * p(t, c - 60, c + 200)));
      });
      if (tip) tip.style.transform = `scale(${1 - press * 0.16})`;
    };
  }

  /** Draw an SVG stroke on from its start: `k` from 0 to 1. */
  function stroke(el, k) {
    el = $(el);
    if (!el) return;
    if (el.getAttribute("pathLength") !== "1") el.setAttribute("pathLength", "1");
    el.style.strokeDasharray = 1;
    el.style.strokeDashoffset = 1 - clamp(k);
    el.style.visibility = k <= 0.001 ? "hidden" : "visible";
  }

  /** Type text on: the first `k` (0..1) of `text`, with whole characters only. */
  function type(el, text, k) {
    const n = Math.round(clamp(k) * [...text].length);
    const s = [...text].slice(0, n).join("");
    if (el.textContent !== s) el.textContent = s;
  }

  /** A number counting from `a` to `b` as `k` goes 0 to 1, written with `fmt`. */
  function count(el, a, b, k, fmt = (v) => Math.round(v).toLocaleString("en-US")) {
    const s = fmt(lerp(a, b, clamp(k)));
    if (el.textContent !== s) el.textContent = s;
  }

  /** A camera on a `w` x `h` element: zoom `s` (1 = all of it) centred on (x, y) in the
   *  element's own pixels, never showing past its edges. Set `transform-origin: 0 0`. */
  function cam(el, { x, y, s }, w, h) {
    const tx = clamp(w / 2 - x * s, w - w * s, 0), ty = clamp(h / 2 - y * s, h - h * s, 0);
    $(el).style.transform = `translate(${tx}px, ${ty}px) scale(${s})`;
  }

  /** A 3D camera. `stage` (the frame) looks at `world` (its child, holding `K.depth`
   *  layers): the camera sits at (x, y), `z` px closer, turned by `rx`, `ry`, `rz` degrees.
   *  Layers further away move less, so any x/y/z move gives parallax. */
  function cam3(stage, world, { x = 0, y = 0, z = 0, rx = 0, ry = 0, rz = 0 } = {}, lens = 1600) {
    stage = $(stage);
    world = $(world);
    stage.style.perspective = `${lens}px`;
    stage.style.perspectiveOrigin = "50% 50%";
    world.style.transformStyle = "preserve-3d";
    world.style.transformOrigin = "50% 50%";
    world.style.transform = `translateZ(${z}px) rotateX(${rx}deg) rotateY(${ry}deg) rotateZ(${rz}deg) translate3d(${-x}px, ${-y}px, 0)`;
  }

  /** Put a layer `z` px towards (+) or away from (-) the camera. With `fit` it is scaled so
   *  that it looks its own size while the camera is at rest. */
  function depth(el, z, { fit = true, lens = 1600, x = 0, y = 0, r = 0 } = {}) {
    const s = fit ? (lens - z) / lens : 1;
    $(el).style.transform = `translate3d(${x}px, ${y}px, ${z}px) rotate(${r}deg) scale(${s})`;
  }

  /** Uncover (`k` 0 to 1) an element with a moving edge: from "left", "right", "top" or
   *  "bottom", as a "diagonal", or as an "iris" opening at `at` ([x%, y%]). */
  function wipe(el, k, from = "left", at = [50, 50]) {
    k = clamp(k);
    const c = (1 - k) * 100, d = k * 140;
    $(el).style.clipPath = k >= 1 ? "none" : {
      left: `inset(0 ${c}% 0 0)`,
      right: `inset(0 0 0 ${c}%)`,
      top: `inset(0 0 ${c}% 0)`,
      bottom: `inset(${c}% 0 0 0)`,
      diagonal: `polygon(0 0, ${d}% 0, ${d - 40}% 100%, 0 100%)`,
      iris: `circle(${k * 150}% at ${at[0]}% ${at[1]}%)`,
    }[from];
  }

  /** Handheld drift or an impact: a smooth, repeatable wobble `{x, y, r}` of `amp` px. For
   *  an impact, multiply `amp` by something that decays. */
  function shake(t, amp = 6, { hz = 1.1, seed = 1 } = {}) {
    const w = (t / 1000) * hz * Math.PI * 2, a = seed * 1.7;
    const n = (k) => (Math.sin(w + a * k) + 0.6 * Math.sin(w * 1.73 + a * k * 2.3) + 0.35 * Math.sin(w * 2.91 + a * k * 3.1)) / 1.95;
    return { x: amp * n(1), y: amp * n(2), r: amp * 0.04 * n(3) };
  }

  /** A timecode for a time in ms: 00:00:07:15. */
  function tc(ms, fps = 30) {
    const s = Math.floor(ms / 1000), two = (n) => String(n).padStart(2, "0");
    return `${two(Math.floor(s / 3600))}:${two(Math.floor(s / 60) % 60)}:${two(s % 60)}:${two(Math.floor(((ms % 1000) / 1000) * fps))}`;
  }

  /** The time in ms of beat `n` (from 0) at `bpm`: cut and land things on these. */
  const beats = (bpm) => (n) => (n * 60000) / bpm;

  /** The same pseudo-random numbers on every run (never Math.random in a scene). */
  function rng(seed = 7) {
    let s = seed;
    return () => ((s = (s * 16807) % 2147483647) - 1) / 2147483646;
  }

  /** Where an HTML element sits inside an ancestor, before any transform is applied.
   *  (SVG shapes have no layout box: wrap the <svg> in a div and measure that.) */
  function rel(el, root) {
    el = $(el);
    root = $(root);
    let x = 0, y = 0, n = el;
    while (n && n !== root) { x += n.offsetLeft; y += n.offsetTop; n = n.offsetParent; }
    return { x, y, w: el.offsetWidth, h: el.offsetHeight, cx: x + el.offsetWidth / 2, cy: y + el.offsetHeight / 2 };
  }

  // Work a frame has to wait for before it can be captured (a video reaching its frame).
  const waits = [];

  /** Show the frame of a <video> at `s` seconds (a screen recording inside a scene). The
   *  video must be muted and have no `autoplay`; the film's sound is added afterwards. */
  function video(el, s) {
    el = $(el);
    const t = clamp(s, 0, Math.max(0, (el.duration || 0) - 0.02));
    if (!el.seeking && Math.abs(el.currentTime - t) < 0.001) return;
    waits.push(new Promise((done, fail) => {
      const late = setTimeout(() => fail(new Error(`the video ${el.currentSrc.split("/").pop()} did not reach ${t.toFixed(2)} s`)), 10000);
      el.addEventListener("seeked", () => { clearTimeout(late); done(); }, { once: true });
      el.currentTime = t;
    }));
  }

  const scenes = [];
  /** A stretch of the film shown from `from` to `to` ms: `draw(u, t)` gets the time
   *  since it began and the film time. Scenes may overlap (a later one is on top). */
  function scene(el, from, to, draw) {
    scenes.push({ el: $(el), from, to, draw });
  }

  function seek(t) {
    for (const s of scenes) {
      const on = t >= s.from && t < s.to;
      if (s.el) s.el.style.display = on ? "" : "none";
      if (on) s.draw(t - s.from, t);
    }
    if (waits.length) return Promise.all(waits.splice(0)).then(() => undefined);
  }

  /** Declare the film: `duration` in ms, and `setup`, which runs once the page, its
   *  fonts, images and videos are loaded (so measurements are right) and adds the scenes. */
  function film(duration, setup) {
    window.duration = duration;
    window.ready = (async () => {
      try {
        if (document.readyState !== "complete") await new Promise((r) => window.addEventListener("load", r, { once: true }));
        await Promise.all([...document.fonts].map((f) => f.load().catch(() => {})));
        await document.fonts.ready;
        await Promise.all([...document.images].map((i) => i.decode().catch(() => {})));
        await Promise.all($$("video").map((v) => {
          v.muted = true;
          v.pause();
          return v.readyState >= 2 ? null : new Promise((r, fail) => {
            const name = (v.currentSrc || v.src).split("/").pop();
            const no = (why) => fail(new Error(`the video ${name} ${why} (use H.264 MP4 or WebM)`));
            const late = setTimeout(() => no("did not load"), 15000);
            v.addEventListener("loadeddata", () => { clearTimeout(late); r(); }, { once: true });
            v.addEventListener("error", () => { clearTimeout(late); no("cannot be played"); }, { once: true });
            v.preload = "auto";
            v.load();
          });
        }));
        await setup?.();
        window.seek = seek;
        await seek(0);
      } catch (e) {
        window.__sceneError = String((e && e.stack) || e).split("\n").slice(0, 2).join(" ");
        throw e;
      }
    })();
    return window.ready;
  }

  return {
    clamp, lerp, p, bez, ease, spring, tw, pop, bump, $, $$, set, split, rise, show, keys, track, clicks, stroke,
    type, count, cam, cam3, depth, wipe, shake, tc, beats, rng, rel, video, scene, seek, film,
  };
})();
