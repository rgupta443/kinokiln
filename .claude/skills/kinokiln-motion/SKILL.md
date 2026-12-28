---
name: kinokiln-motion
description: Make motion graphics films locally with Kinokiln's video_motion tool - product demos, launch and feature videos, explainers, animated UI walkthroughs, kinetic typography, title sequences, animated charts and logo reveals - by writing the film as an HTML/CSS scene that headless Chrome renders frame by frame, with exact text, the product's own fonts and colours, eased motion, camera moves and motion blur, then adding music and voice-over. Use when the user asks for a polished demo or promo of their product, app, extension, website or feature, a launch video, an explainer, an animated walkthrough of a UI, "a video like the ones startups post", motion design, animated text or titles, or any video where words, numbers, logos or interface must be sharp and correct (video models garble them).
---

# Motion graphics with Kinokiln

`video_motion(scene="/abs/path/scene.html")` renders an HTML page to a silent MP4. The
page is the film: it can draw any moment from the time alone, and headless Chrome on this
Mac captures every frame. Text is real text, colours and fonts are the product's own, and
the result is identical on every run.

Use it for anything that shows the product, words, numbers or interface. Video models
(`video_generate`) rewrite on-screen text as gibberish; keep them for b-roll with no
interface in it (people, places, atmosphere), and cut that in with `video_assemble`.

## From one prompt to a film

1. **Read the product before designing anything.** Find the brand in the user's own
   files: colours (CSS variables, theme files), font files, the logo as SVG, the tagline
   and feature copy (landing page, README, store listing), the real interface (components,
   screenshots, screen recordings), shortcuts, pricing and the call to action. The film
   should look like the product made it. Copy fonts, logo and images into the scene
   folder.
2. **Storyboard on a beat grid.** Pick a tempo (120 bpm: a beat is 500 ms, a bar 2 s) and
   give every scene a whole number of bars. A 30-45 s demo is usually: the problem
   (1-2 bars), the name and one-line promise (2 bars), two to four features each shown
   happening (3-4 bars each), what makes it different (2 bars), the call to action
   (2-3 bars). One idea per scene. Write the storyboard as a comment at the top of the
   scene's script.
3. **Make the music first** with `music_generate` (instrumental, `bpm` set to the grid,
   a few seconds longer than the film), so cuts can sit on its beats. See `kinokiln-audio`.
4. **Write the scene** (below) in a folder that will last, `~/Kinokiln/scenes/<name>/`
   unless the user wants it in their project, and tell them where it is.
5. **Check stills, constantly.** `video_motion(scene, stills_at=[...])` returns up to 9
   moments as one sheet in about two seconds. For every scene look at three moments:
   arriving, settled, leaving. Fix what you see (wrapping, overlap, low contrast, things
   off-frame, empty space) before rendering anything.
6. **Watch the motion in drafts.** `video_motion(scene, from_s=8, to_s=16, draft=true)`
   renders one part at half size without motion blur, about six times faster (8 s of
   film in about 4 s). Check the frames with `assets_get(asset_id, frames_at=[...])`.
7. **Render the film**: `video_motion(scene, title=...)`. A 40 s film at 1080p takes
   two to three minutes; expect a job id and follow with `jobs_wait`. Read `warnings`
   (missing files and script errors the page reported).
8. **Finish it with `video_assemble`** (see `kinokiln-edit`): the render as one muted clip,
   the music trimmed to the film with `out_s` and a `fade_out_s`, `loudness_lufs: -16`,
   and optionally a voice-over with captions. Pass `project` so it can be revised, and to
   `video_motion` and the voice and music calls before it, so the draft collects them.
9. **Tell the user plainly** where the film and the scene folder are, and what in it is
   not real (see "What is true" below).

## The scene

One HTML page, with its CSS, script, fonts and images beside it. The kit is already
there as `K`: no script tag is needed. `example/scene.html` in this skill's folder is a
working 12 s film to start from (render it once to see the pieces move). `example/title.html`
is a title with a 3D camera and parallax; `example/cards.html` is a data card and a chapter
card with a wipe between them. `example/blocks.html` shows every ready-made block.

For depth, stack `.layer` elements inside one `world` element, give each a `K.depth`, and
move the camera with `K.cam3`. Backgrounds need to reach past the frame (`inset: -15%` or
more) or a move shows their edges. Generated stills make good far layers.

```html
<body>
  <div class="scene" id="intro"> ... </div>
  <div class="scene" id="feature"> ... </div>
  <script>
    const beat = K.beats(120);
    K.film(beat(24), () => {                      // length in ms; runs after fonts load
      const words = K.split("#intro h1");
      K.scene("#intro", 0, beat(8), (u) => {      // u: ms since this scene began
        K.rise(words, u, 300);
      });
      K.scene("#feature", beat(8), beat(24), (u) => { ... });
    });
  </script>
</body>
```

Rules that make a scene render correctly:

- **Everything is computed from the time.** Frames are drawn in any order on several
  pages at once, so a draw function must set every style it controls on every call, for
  the moments before, during and after each move. No CSS transitions or animations, no
  timers, no `requestAnimationFrame`, no `Date`, no `Math.random` (`K.rng(seed)`).
- **The page is the frame.** `html, body { width: 1920px; height: 1080px; overflow:
  hidden }`, scenes `position: absolute; inset: 0`. For a vertical film lay the page out
  at 1080 x 1920 and pass `width: 1080, height: 1920`. `scale: 2` renders the same layout
  in 4K.
- **Build and measure inside the `K.film` setup**, which runs once fonts, images and
  videos have loaded. Measure positions with `K.rel(el, ancestor)` instead of guessing
  coordinates. SVG shapes have no layout box: wrap the `<svg>` in a div and measure that.
- **Everything is local.** Fonts as `.woff2` files with `@font-face` and relative URLs;
  no CDNs or web fonts (a render must not depend on the network).
- **Scenes cut; they do not cross-fade by themselves.** `K.scene` shows its element only
  between its two times. Animate the exit in the last 300-400 ms of the scene, or overlap
  two scenes' times (the later element in the page is on top).

### The kit

| | |
|---|---|
| `K.film(ms, setup)` | declares the film; `setup` adds the scenes |
| `K.scene(el, from, to, (u, t) => ...)` | a stretch of the film; `u` since it began, `t` film time |
| `K.beats(bpm)` | `beat(n)` is the time of beat `n` in ms |
| `K.p(t, a, b)` | progress 0-1 from `a` to `b` ms |
| `K.tw(t, a, b, ease)` | the same, eased (default `K.ease.out`) |
| `K.ease` | `out` (arrivals), `inOut` (moves across), `drawer` (panels), `in3` (exits), `io3`, `out3`, `outExpo`, `lin`; `K.bez(x1, y1, x2, y2)` for any CSS curve |
| `K.pop(t, at, dur)` | a spring from 0 to 1 with a little overshoot (buttons, badges) |
| `K.lerp(a, b, k)`, `K.clamp`, `K.bump(x, at, width)` | mixing, limits, a short pulse |
| `K.set(el, {x, y, s, r, o, blur})` | translate, scale, rotate, opacity and blur in one call |
| `K.split(el)` | wraps each word in a span and returns them (`<em>` survives) |
| `K.rise(words, t, at, {stagger, dur, dy, blur})` | words come up one by one; `at` may be a list of times, one per word |
| `K.show(el, t, {at, until})` | one element in with a rise, out with a lift |
| `K.keys([{t, v, e}])` | keyframes: a function of time for any number (zoom, opacity) |
| `K.track([{x, y}, {at, d, x, y}])` | a pointer path arriving at each point at `at` after `d` ms, on a slight arc |
| `K.clicks(cursor, times, {color})` | click rings and the pointer's press; returns `(t) => ...` |
| `K.cam(el, {x, y, s}, w, h)` | zoom a `w` x `h` element on a point, never past its edges (`transform-origin: 0 0`) |
| `K.cam3(stage, world, {x, y, z, rx, ry, rz})` | a 3D camera on a stack of layers: move, push in, tilt and orbit with real parallax |
| `K.depth(layer, z)` | place a layer nearer (+) or further (-); it keeps its apparent size at rest |
| `K.wipe(el, k, from, at)` | uncover an element: `left`, `right`, `top`, `bottom`, `diagonal` or an `iris` at `[x%, y%]` |
| `K.shake(t, amp, {hz, seed})` | a smooth repeatable wobble `{x, y, r}`: handheld drift, floating particles, impacts |
| `K.stroke(path, k)` | draw an SVG stroke on |
| `K.type(el, text, k)`, `K.count(el, a, b, k, fmt)` | typed text, counting numbers |
| `K.video(el, seconds)` | show that frame of a `<video>` (a screen recording inside the scene) |
| `K.tc(ms)`, `K.rng(seed)`, `K.rel(el, root)`, `K.$`, `K.$$` | timecode, repeatable randomness, measuring, selecting |

### Ready-made blocks

`B` is there beside `K`: finished, animated pieces to use instead of drawing the same
things again. Set the look once, build each block in the film's setup, and draw it from its
scene. `example/blocks.html` uses all of them in 30 s, in any frame shape.

```js
K.film(8000, () => {
  B.theme("paper", { accent: "#c2452d", display: '"Brand Serif", serif' });
  const intro = B.title("#intro", { kicker: "Field notes", text: "Why the sea <em>comes and goes</em>", until: 3900 });
  const chart = B.bars("#data", { title: "High water, in metres", note: "Source: harbour office",
    data: [{ label: "Wed", value: 4.2 }, { label: "Thu", value: 4.9, on: true }] });
  const cut = B.transition("#cuts", { kind: "panel", at: 4000 });   // #cuts: last in the page
  K.scene("#intro", 0, 4000, (u) => intro(u));
  K.scene("#data", 4000, 8000, (u) => chart(u));
  K.scene(cut.el, 3650, 4350, (_, t) => cut(t));                    // at ± half its `dur`
});
```

| | |
|---|---|
| `B.theme(look, changes)` | first: `ink`, `paper`, `clean` or `poster` with anything changed, or `B.theme({...})` for a look of your own. Colours `bg`, `ink`, `muted`, `panel`, `line`, `accent` (`#rrggbb`); `font`, `display` (headlines), `weight`, `track`; `scale` (all sizes), `round` (corners, 0 is square). The page can use them: `var(--b-accent)` |
| `B.title` | `text`, `kicker`, `sub`, `align: "center"`, `size` (1 is 118 px), `beats` (ms, one per word) |
| `B.lowerThird` | `name`, `role` |
| `B.bars` | `data: [{label, value, on, color}]`, `title`, `note`, `fmt`; `rows: true` for long labels and vertical films. Always from zero |
| `B.line` | `data: [{label, value}]`, `title`, `note`, `fmt`, `min`, `max`, `dur`, `curve: true`, `area: false`, `grid: false`, `thick`; the value follows the line |
| `B.share` | `value` (a percentage) as a ring, `label`, `title`, `note` |
| `B.stat` | `value`, `label`, `prefix`, `suffix`, `from`, `fmt`, `note`, `align` |
| `B.steps` | `items: ["..."]` or `[{text, more}]`, `title`, `beats`, `focus: true` (earlier ones dim), `plain: true` (no numbers) |
| `B.captions` | `lines: [{text, start_s, end_s}]`; `style: "words"` (lights up word by word) or `"boxed"` |
| `B.phone`, `B.browser` | `content`: an `<img>`, `<video>` or interface already in the page, by selector; `turn` (degrees); `url` and `ratio` for the browser. `.screen` on the result is its screen |
| `B.logo` | `mark` (selector), `name`, `line`, `cta` |
| `B.transition` | `at` (film ms of the cut), `kind`: `panel`, `blinds`, `iris`, `flash`; `dur`, `from: "right"` |

All but `theme` and `transition` take `at` (arrives, ms in the scene), `until` (has left) and
`box: {x, y, w, h}` in page pixels; without a box a block fills the frame inside its
margins, so give boxes to two that share a scene. A block sizes itself for 16:9, 1:1 and
9:16. Use at most two kinds of transition in a film, and plain cuts for most cuts. Chart
numbers must come from the user or a source named in `note`.

**The looks are starting points, never a limit.** The user's brand or taste decides:
- If they name a font, colour or style, use it. If they have not and the film is more than a
  quick try, say in one line which look you chose and that all of it can change.
- `font` and `display` take any font installed on this Mac, or a file beside the scene loaded
  with `@font-face`. Check a still: a misspelt name silently falls back.
- `look: {...}` on one block changes only that block, with the same keys as `B.theme`:
  `B.bars("#data", { data, look: { accent: "#7c3aed", font: "Futura", round: 0 } })`.
- Anything else is CSS in the page, which wins over the blocks': `.kb-head { ... }`,
  `.kb-bar i { ... }`. If no block is what they want, draw it with `K`.
- When they ask for a change to a finished film, edit its scene and render again; keep the
  rest as it was.

### Real footage in a scene

A screen recording makes the most honest demo. Put the file in the scene folder (H.264
MP4, re-encoded with a keyframe every second so seeking is quick: `ffmpeg -i in.mov -an
-c:v libx264 -g 30 -pix_fmt yuv420p rec.mp4`), add `<video src="rec.mp4" muted
preload="auto">` inside a rounded, shadowed frame, and in the scene call
`K.video("#rec", startSeconds + u / 1000)`. Then direct it: `K.cam` to push in on what
matters, captions beside it, a highlight ring where the eye should go. Screenshots work
the same way as `<img>`.

When there is no footage, redraw the interface in HTML from the product's real
components and styles, at the size it needs to be read, and say so in the report.

## What makes it look designed

- **Cut on the beat, land on the beat.** Scene changes on bars; words, clicks and zooms on
  beats. Pass `K.rise` a list of beat times to land each word.
- **Arrivals ease out, exits ease in and are faster.** About 500-750 ms in, 300-400 ms
  out. Never linear, never everything at once: stagger siblings by 70-110 ms.
- **Text arrives sharpening**: rise 30-50 px while fading in and losing 12-18 px of blur.
- **One thing moves at a time, and the camera follows it.** Move the pointer on arcs
  (`K.track`), click, then zoom to 1.3-1.6x on the place that changed and ease back.
- **Give words time.** About three words a second, plus half a second. If a line cannot
  be read in its scene, cut words, not time.
- **Type is large.** At 1920 x 1080: headlines 88-150 px, supporting lines 28-34 px,
  labels no smaller than 17 px. Tight tracking (-0.03em) and leading (1.0) on headlines.
  Keep 100 px or more clear of the frame edges.
- **Two typefaces and one accent colour, from the brand.** Emphasis by italic or accent
  on one or two words a line, not by size.
- **Depth, lightly**: a soft radial glow behind the subject, a large soft shadow under
  floating windows, a 1 px light edge on dark surfaces.
- **End on the ask**: logo, the tagline, one call to action, the URL. Hold it two bars.

## What is true

A demo is a claim about the product. Before rendering, and again in the report:

- Use only the user's own name, logo and brand. No other company's logos, product names
  or interface, even as "integrations", unless the user supplies and asks for them.
- Show only what the product does, with its real names, shortcuts, limits and prices.
  If the copy came from the user's files, it can be quoted; do not improve the facts.
- No invented numbers, customers, quotes, ratings or awards. Sample data inside a
  redrawn interface must look like sample data, and the report says it is.
- Say what is a redraw rather than a recording, and anything else that was made up.
- The render has no licence of its own; fonts and music carry theirs. Check the music's
  `commercial_ok` and that the brand fonts are the user's to use.

## Problems

- **"the scene never became ready"**: the page did not call `K.film`, or its script threw
  before it did; the error names what the page reported.
- **`warnings` list a missing file**: a font or image URL is wrong; the fallback font
  changes every measurement, so fix it before judging the layout.
- **A still looks wrong only when frames are out of order** (something stuck on from a
  later moment): a draw function sets a style in one branch and never resets it.
- **Words wrap differently than planned**: set the line breaks yourself with `<br>` and
  give the block a fixed width.
- **Slow render**: time goes to frames where something moves (each is captured six times
  for motion blur); frames where nothing moves are captured twice. `motion_blur: 0` is
  four to five times faster and fine for a film of cuts and fades.
- **No browser**: the tool needs Chrome, Chromium, Edge or Brave in /Applications, or
  `chrome = "/path"` in `~/Kinokiln/config.toml` (`kinokiln doctor` shows which it found).
  An embedded `<video>` needs Chrome or Edge (Chromium has no H.264).
