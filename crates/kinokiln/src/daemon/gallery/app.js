// Kinokiln gallery: the asset library with its navigation, selection and details, and the
// jobs behind it, live over SSE.
"use strict";

const $ = (sel) => document.querySelector(sel);
const PAGE = 120;
const LIVE = ["queued", "loading", "running"];

// What the person chose stays between visits; where they are is in the address.
// Ingredients start hidden: the library shows results, not the pieces they were made from.
const prefs = Object.assign(
  { finished: true, sort: "newest", size: 200, closed: {} },
  JSON.parse(localStorage.getItem("kinokiln.gallery.prefs") || "{}"),
);
const savePrefs = () => localStorage.setItem("kinokiln.gallery.prefs", JSON.stringify(prefs));

const readAddress = () => {
  const a = new URLSearchParams(location.search);
  return {
    // films | all | image | video | audio | starred | trash
    view: a.get("view") || (a.get("tag") ? "all" : "films"),
    tag: a.get("tag") || "", // e.g. "character:maya" (tools link to ?tag=)
    query: a.get("q") || "",
  };
};
const state = {
  ...readAddress(),
  assets: [], done: false, token: 0,
  counts: null, characters: [], projects: [], status: null,
  trash: null, // in the Trash view: what emptying it would delete and free
  jobs: new Map(), jobFilter: "",
  selected: new Set(), anchor: null,
  current: null,
};

const VIEWS = [
  { id: "films", label: "Films", icon: "film", count: (c) => c.films },
  { id: "all", label: "All media", icon: "grid", count: (c) => c.all },
  { id: "image", label: "Images", icon: "image", count: (c) => c.image },
  { id: "video", label: "Video", icon: "video", count: (c) => c.video },
  { id: "audio", label: "Audio", icon: "audio", count: (c) => c.audio },
  { id: "starred", label: "Starred", icon: "star", count: (c) => c.starred },
];
const TRASH = { id: "trash", label: "Trash", icon: "trash", count: (c) => c.trash };

const api = async (path, opts = {}) => {
  const res = await fetch(path, { headers: { "content-type": "application/json" }, ...opts });
  const body = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(body.error || res.statusText);
  return body;
};

const el = (tag, attrs = {}, ...children) => {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (v === undefined || v === null || v === false) continue;
    if (k === "class") node.className = v;
    else if (k.startsWith("on")) node.addEventListener(k.slice(2), v);
    else node.setAttribute(k, v === true ? "" : v);
  }
  for (const c of children.flat()) if (c !== null && c !== undefined && c !== false && c !== "") node.append(c);
  return node;
};

const ICONS = {
  study: '<circle cx="7" cy="7" r="4.5"/><path d="m10.4 10.4 3.4 3.4M5.8 5.2v3.6L8.9 7z"/>',
  chat: '<path d="M3.5 3h9A1.5 1.5 0 0 1 14 4.5v5a1.5 1.5 0 0 1-1.5 1.5H8l-3.2 2.6V11H3.5A1.5 1.5 0 0 1 2 9.5v-5A1.5 1.5 0 0 1 3.5 3z"/>',
  film: '<rect x="2" y="3" width="12" height="10" rx="1.5"/><path d="M5 3v10M11 3v10M2 6.3h3M2 9.7h3M11 6.3h3M11 9.7h3"/>',
  grid: '<rect x="2.5" y="2.5" width="4.5" height="4.5" rx="1"/><rect x="9" y="2.5" width="4.5" height="4.5" rx="1"/><rect x="2.5" y="9" width="4.5" height="4.5" rx="1"/><rect x="9" y="9" width="4.5" height="4.5" rx="1"/>',
  image: '<rect x="2" y="3" width="12" height="10" rx="2"/><circle cx="5.6" cy="6.4" r="1.1"/><path d="M2.5 11.5 6 8.5l2.5 2 2-1.7 3 2.7"/>',
  video: '<rect x="2" y="3.5" width="9" height="9" rx="2"/><path d="m11 7 3-1.8v5.6L11 9"/>',
  audio: '<path d="M3 6.5v3M5.5 4.5v7M8 2.5v11M10.5 5v6M13 6.5v3"/>',
  star: '<path d="m8 2.2 1.7 3.6 3.9.5-2.9 2.7.8 3.9L8 11l-3.5 1.9.8-3.9-2.9-2.7 3.9-.5z"/>',
  trash: '<path d="M3 4.5h10M6.5 4.5v-2h3v2M4.5 4.5l.6 8.5h5.8l.6-8.5M6.8 7v3.5M9.2 7v3.5"/>',
  person: '<circle cx="8" cy="5.4" r="2.6"/><path d="M3 13.5c.5-2.8 2.4-4.2 5-4.2s4.5 1.4 5 4.2"/>',
  motion: '<path d="M2 12.5 5.5 5 9 12.5M3.2 10h4.6M11.5 4.5H14M11.5 8H14M11.5 11.5H14"/>',
  mic: '<rect x="6" y="2" width="4" height="7.5" rx="2"/><path d="M3.8 7.5a4.2 4.2 0 0 0 8.4 0M8 11.7V14"/>',
  tag: '<path d="M2.5 8.3V3.5a1 1 0 0 1 1-1h4.8l5.2 5.2a1 1 0 0 1 0 1.4l-4.4 4.4a1 1 0 0 1-1.4 0z"/><circle cx="5.4" cy="5.4" r=".9"/>',
};
const icon = (name) => {
  const s = el("span", { class: "ico", "aria-hidden": "true" });
  s.innerHTML = `<svg viewBox="0 0 16 16" width="16" height="16" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round">${ICONS[name] || ""}</svg>`;
  return s;
};

const plural = (n, one, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;
const fmtBytes = (n) => n >= 1e9 ? `${(n / 1e9).toFixed(1)} GB` : n >= 1e6 ? `${Math.round(n / 1e6)} MB` : `${Math.max(1, Math.round(n / 1e3))} KB`;
const listOf = (xs) => xs.length < 2 ? xs.join("") : `${xs.slice(0, -1).join(", ")} and ${xs.at(-1)}`;

const ago = (ts) => {
  const s = Math.max(0, Date.now() / 1000 - ts);
  if (s < 60) return `${Math.round(s)}s ago`;
  if (s < 3600) return `${Math.round(s / 60)}m ago`;
  if (s < 86400) return `${Math.round(s / 3600)}h ago`;
  return new Date(ts * 1000).toLocaleDateString();
};

const fmtDur = (s) => {
  if (!s && s !== 0) return "";
  const m = Math.floor(s / 60);
  const r = s - m * 60;
  return m ? `${m}:${String(Math.round(r)).padStart(2, "0")}` : `${r.toFixed(1)}s`;
};

const dayLabel = (ts) => {
  const d = new Date(ts * 1000);
  const today = new Date();
  const midnight = (x) => new Date(x.getFullYear(), x.getMonth(), x.getDate()).getTime();
  const days = Math.round((midnight(today) - midnight(d)) / 864e5);
  if (days === 0) return "Today";
  if (days === 1) return "Yesterday";
  if (days < 7) return d.toLocaleDateString(undefined, { weekday: "long" });
  return d.toLocaleDateString(undefined, {
    weekday: "short", day: "numeric", month: "long",
    year: d.getFullYear() === today.getFullYear() ? undefined : "numeric",
  });
};

// What a job without a prompt is doing, in words.
const JOB_NAMES = {
  "audio.transcribe": "Transcribe audio", "video.lipsync": "Lip-sync a video", "video.motion": "Render motion graphics", "video.study": "Study a video", "image.transform": "Transform an image",
  upscale: "Upscale an image", remove_background: "Remove a background", crop: "Crop an image", resize: "Resize an image",
};
const jobName = (j) => (j.kind === "engine.pull" ? `Install ${j.engine || "an engine"}` : JOB_NAMES[j.params?.op] || JOB_NAMES[j.kind] || j.kind);
const jobPrompt = (j) => j.params?.prompt_original || j.params?.prompt || j.params?.instruction_original || j.params?.instruction || j.params?.text || (j.kind === "video.assemble" ? assembleLabel(j.params) : jobName(j));
const assembleLabel = (p) => `${p?.title ? `${p.title}: ` : ""}edit of ${p?.timeline?.clips?.length ?? "?"} clips${p?.duration_s ? `, ${fmtDur(p.duration_s)}` : ""}`;
// A film goes by its project's name; its own title counts versions.
const filmName = (a) => { const p = onlyFilms() && state.projects.find((x) => x.id === a.project); return p ? p.title || p.name : ""; };
const caption = (a) => filmName(a) || a.title || a.prompt || a.meta?.transcript?.text || `${a.origin} ${a.kind}`;
const systemTag = (t) => t.startsWith("character:") || t.startsWith("project:");

// ---- where we are ------------------------------------------------------------------

const character = () => state.characters.find((c) => `character:${c.id}` === state.tag);
const project = () => state.projects.find((p) => p.tag === state.tag);
// Ingredients are only hidden when browsing: a search, a tag or the trash shows everything.
const hidingIngredients = () => prefs.finished && !state.tag && !state.query && !["trash", "films"].includes(state.view);
// A draft shows its pieces. Once there is a film, they are ingredients like any other.
const showingPieces = () => { const p = project(); return Boolean(p && !state.query && !(p.done && prefs.finished)); };
// Searching from Films looks through everything.
const onlyFilms = () => state.view === "films" && !state.tag && !state.query;
// The film itself has the page to itself: its other versions are in its player.
const filmAlone = () => Boolean(project()?.done && !state.query && prefs.finished);
const isFilm = (a) => ["assembled", "motion"].includes(a.origin) && a.duration_s > 1;

function go(to, { replace = false } = {}) {
  const moved = ("view" in to && to.view !== state.view) || ("tag" in to && to.tag !== state.tag);
  Object.assign(state, to);
  if (to.tag) state.view = "all";
  const url = new URL(location.href);
  for (const [key, value] of [["view", state.view === (state.tag ? "all" : "films") ? "" : state.view], ["tag", state.tag], ["q", state.query]]) {
    if (value) url.searchParams.set(key, value); else url.searchParams.delete(key);
  }
  // Another place is a step the Back button undoes; typing a search is not.
  history[moved && !replace ? "pushState" : "replaceState"](null, "", url);
  arrive();
}

function arrive() {
  clearSelection();
  document.body.classList.remove("side-open");
  $("#scrim").hidden = true;
  renderNav();
  renderHead();
  window.scrollTo(0, 0);
  loadAssets();
  loadFilm();
  loadPlan().catch((e) => toast(e.message));
}
window.addEventListener("popstate", () => {
  Object.assign(state, readAddress());
  $("#search").value = state.query;
  if ($("#detail").open) $("#detail").close();
  arrive();
});

// ---- navigation --------------------------------------------------------------------

function navItem({ label, count, on, onclick, lead, title }) {
  return el("button", { class: `nav-item${on ? " on" : ""}`, "aria-current": on ? "page" : null, title, onclick },
    lead, el("span", { class: "nav-label" }, label),
    count ? el("span", { class: "nav-count" }, String(count)) : null);
}

function navSection(key, title, items) {
  if (!items.length) return null;
  const closed = Boolean(prefs.closed[key]);
  return el("section", { class: "nav-section" },
    title && el("button", {
      class: "nav-head", "aria-expanded": String(!closed),
      onclick: () => { prefs.closed[key] = !closed; savePrefs(); renderNav(); },
    }, title, el("span", { class: "chev" }, closed ? "›" : "⌄")),
    closed ? null : items);
}

const thumb = (id, blank) => id
  ? el("img", { class: "nav-thumb", src: `/thumbs/${id}`, alt: "", loading: "lazy" })
  : el("span", { class: "nav-thumb blank" }, blank);

function renderNav() {
  const c = state.counts || {};
  renderWaiting();
  const view = (v) => navItem({
    label: v.label, lead: icon(v.icon), count: v.count(c),
    on: !state.tag && state.view === v.id, onclick: () => go({ view: v.id, tag: "" }),
  });
  $("#nav").replaceChildren(...[
    navSection("library", null, VIEWS.map(view)),
    navSection("projects", "Projects", state.projects.map((p) => navItem({
      label: p.title || p.name, lead: thumb(p.latest?.asset_id, "▶"), count: planBadge(p) || (p.done ? p.versions : "draft"),
      title: p.notes || `${p.name}: ${p.done ? plural(p.versions, "version") : "draft"}`,
      on: state.tag === p.tag, onclick: () => go({ tag: p.tag }),
    }))),
    navSection("characters", "Characters", state.characters.map((ch) => navItem({
      label: ch.name, lead: thumb(ch.refs?.[0]?.asset_id, ch.name.slice(0, 1)), count: ch.images,
      title: ch.description || ch.name,
      on: state.tag === `character:${ch.id}`, onclick: () => go({ tag: `character:${ch.id}` }),
    }))),
    navSection("tags", "Tags", (c.tags || []).map((t) => navItem({
      label: t.tag, lead: icon("tag"), count: t.count,
      on: state.tag === t.tag, onclick: () => go({ tag: t.tag }),
    }))),
    navSection("trash", null, [view(TRASH)]),
  ].filter(Boolean));
}

function renderHead() {
  const ch = character();
  const pr = project();
  const c = state.counts;
  let title, sub, lead = null, note = "";
  if (ch) {
    title = ch.name;
    sub = `Character · ${plural(ch.images, "image")} · ${plural(ch.refs.length, "reference")}`;
    lead = thumb(ch.refs?.[0]?.asset_id, ch.name.slice(0, 1));
    note = ch.description || "";
  } else if (pr) {
    title = pr.title || pr.name;
    sub = pr.done ? `Project · ${plural(pr.versions, "version")}${pr.changed_since_render ? " · edited since the last render" : ""}` : planOf(pr) ? "Plan · no film yet" : "Draft · no film yet";
    note = pr.notes || (pr.done || ["waiting", "changes"].includes(planOf(pr)) ? "" : "Everything made for it appears here. When the film is done, Hide ingredients puts the pieces away.");
  } else if (state.tag) {
    title = state.tag;
    sub = "Tag";
  } else {
    const v = [...VIEWS, TRASH].find((x) => x.id === state.view) || VIEWS[0];
    title = v.label;
    sub = c && !state.query ? plural(v.count(c), v.id === "films" ? "film" : "item") : "";
    if (state.view === "trash") {
      const t = state.trash;
      if (t?.count && !state.query) sub += ` · emptying it frees ${fmtBytes(t.bytes)}`;
      note = "Things in the Trash stay on disk, and can be put back, until you empty it.";
    }
  }
  if (state.query) sub = [`Results for “${state.query}”`, sub].filter(Boolean).join(" · ");
  $("#head-title").replaceChildren(
    lead || "",
    el("div", {},
      el("h2", {}, title),
      sub && el("p", { class: "sub" }, sub),
      note && el("p", { class: "note", title: note }, note)),
  );
  const browsing = !state.tag && !state.query && !["trash", "films"].includes(state.view);
  const done = Boolean(pr?.done) && !state.query;
  $("#finished").closest("label").hidden = !done && (!browsing || !c || (!c.ingredients && !prefs.finished));
  $("#empty-trash").hidden = state.view !== "trash" || !c?.trash;
  $("#finished").checked = prefs.finished;
  $("#finished-label").textContent = c?.ingredients && !done ? `Hide ingredients (${c.ingredients})` : "Hide ingredients";
  $("#sort").hidden = $("#size").hidden = filmAlone();
  $("#sort").value = prefs.sort;
  $("#size").value = prefs.size;
}

const purge = (body) => api("/api/trash/purge", { method: "POST", body: JSON.stringify(body) });

async function loadCounts() {
  const counts = api(`/api/library?finished=${hidingIngredients() || (onlyFilms() && prefs.finished)}`);
  // In the Trash, also what emptying it would free.
  state.trash = state.view === "trash" ? await purge({ dry_run: true }).catch(() => null) : null;
  const first = !state.counts;
  state.counts = await counts;
  // Someone who only makes pictures or sound has no films to open on.
  if (first && onlyFilms() && !new URLSearchParams(location.search).get("view") && !state.counts.films && state.counts.all) return go({ view: "all" }, { replace: true });
  renderNav();
  renderHead();
}
let countsTimer;
const countsSoon = () => { clearTimeout(countsTimer); countsTimer = setTimeout(() => loadCounts().catch(() => {}), 250); };

async function loadProjects() {
  const before = showingPieces();
  const names = state.projects.map((p) => p.title || p.name).join();
  state.projects = (await api("/api/projects")).projects;
  renderNav();
  renderHead();
  // The film is done, or the page opened here.
  if (showingPieces() !== before) loadAssets();
  else if (onlyFilms() && names !== state.projects.map((p) => p.title || p.name).join()) renderGrid();
  loadFilm();
  planSoon();
  showNewPlan();
}

async function loadCharacters() {
  state.characters = (await api("/api/characters")).characters;
  renderNav();
  renderHead();
}

// ---- status ------------------------------------------------------------------------

async function refreshStatus() {
  try {
    const s = await api("/api/status");
    state.status = s;
    const sys = s.system;
    const fill = s.memory_budget_gb > 0 ? Math.min(100, (s.memory_used_gb / s.memory_budget_gb) * 100) : 0;
    const loaded = s.loaded.map((l) => `${l.engine} ${l.memory_gb.toFixed(1)} GB`);
    $("#sys").replaceChildren(
      el("div", { class: "sys-row" }, el("span", {}, "Memory"),
        el("b", {}, `${s.memory_used_gb.toFixed(1)} / ${s.memory_budget_gb.toFixed(1)} GB`)),
      el("div", { class: "meter" }, el("i", { style: `width:${fill}%` })),
      sys && el("div", { class: `sys-row pressure-${sys.pressure}`, title: `${s.memory_reserve_gb} GB is kept free for other apps` },
        el("span", {}, el("i", { class: "led" }), `Pressure ${sys.pressure}`),
        el("span", {}, `${sys.available_gb.toFixed(1)} GB free`)),
      el("div", { class: "sys-loaded", title: `Kinokiln ${s.version}` },
        loaded.length ? `Loaded: ${loaded.join(", ")}` : "No models loaded"),
    );
    setConn(true);
  } catch {
    setConn(false);
  }
}

function setConn(ok) {
  const d = $("#conn");
  d.className = `dot ${ok ? "live" : "down"}`;
  d.title = ok ? "connected" : "daemon unreachable";
}

// ---- activity (jobs) ---------------------------------------------------------------

async function loadJobs() {
  const { jobs } = await api("/api/jobs?limit=60");
  state.jobs = new Map(jobs.map((j) => [j.id, j]));
  renderJobs();
}

// What is running first, then what is waiting (next up first), then the newest finished.
const jobRank = (j) => (j.status === "queued" ? 1 : LIVE.includes(j.status) ? 0 : 2);
const sortedJobs = () => [...state.jobs.values()].sort((a, b) =>
  jobRank(a) - jobRank(b) || (jobRank(a) === 1 ? a.created_at - b.created_at : b.created_at - a.created_at));

function renderJobs() {
  const jobs = sortedJobs();
  const live = jobs.filter((j) => LIVE.includes(j.status));
  const badge = $("#activity-count");
  badge.hidden = live.length === 0;
  badge.textContent = String(live.length);
  renderNow(live);
  if (!$("#empty").hidden) renderEmpty();
  if ($("#activity").hidden) return;
  const failed = (j) => ["failed", "interrupted"].includes(j.status);
  const shown = (state.jobFilter === "failed" ? jobs.filter(failed) : jobs).slice(0, 80);
  $("#jobs").replaceChildren(...(shown.length
    ? shown.map(jobRow)
    : [el("li", { class: "empty" }, state.jobFilter ? "Nothing has failed." : "No jobs yet.")]));
}

// The job in progress, always in view above the library.
function renderNow(live) {
  const box = $("#now");
  const j = live[0];
  box.hidden = !j;
  if (!j) return;
  const waiting = live.length - 1;
  const pct = Math.round((j.progress || 0) * 100);
  box.replaceChildren(
    el("span", { class: "spin" }),
    el("span", { class: "now-what" }, jobPrompt(j)),
    el("span", { class: "now-stage" }, [j.kind !== "engine.pull" && j.engine, j.stage || j.status].filter(Boolean).join(" · ")),
    el("span", { class: "bar" }, el("i", { style: `width:${pct}%` })),
    ...(waiting > 0 ? [el("span", { class: "now-more" }, `+${waiting} waiting`)] : []),
    el("button", { class: "cancel", onclick: (e) => { e.stopPropagation(); cancelJob(j.id); } }, "Cancel"),
  );
}

function jobRow(j) {
  const live = LIVE.includes(j.status);
  const pct = Math.round((j.status === "succeeded" ? 1 : j.progress) * 100);
  const when = j.run_s && !live ? `${j.run_s.toFixed(1)}s · ${ago(j.created_at)}` : ago(j.created_at);
  return el("li", { class: `job ${j.status}` },
    el("span", { class: `state ${j.status}`, title: j.status }),
    el("div", { class: "job-main" },
      el("div", { class: "job-prompt", title: jobPrompt(j) }, jobPrompt(j)),
      live && j.status !== "queued" ? el("div", { class: "bar" }, el("i", { style: `width:${pct}%` })) : null,
      el("div", { class: "job-sub" },
        [j.engine || "native", live ? (j.stage || j.status) : (j.status === "succeeded" ? null : j.status), when].filter(Boolean).join(" · ")),
      j.error ? el("div", { class: "err", title: j.error }, j.error) : null),
    live
      ? el("button", { class: "cancel", onclick: () => cancelJob(j.id) }, "Cancel")
      : j.assets?.length
        ? el("div", { class: "job-thumbs" }, j.assets.slice(0, 3).map((a) =>
            el("img", { src: `/thumbs/${a.id}`, alt: "", loading: "lazy", onclick: () => openAsset(a.id) })))
        : null,
  );
}

async function cancelJob(id) {
  try {
    await api(`/api/jobs/${id}/cancel`, { method: "POST" });
  } catch (e) {
    toast(e.message);
  }
}

function setActivity(open) {
  if (open && !$("#chat").hidden) setChat(false);
  $("#activity").hidden = !open;
  $("#activity-open").setAttribute("aria-expanded", String(open));
  document.body.classList.toggle("with-activity", open);
  if (open) renderJobs();
}

// ---- library -----------------------------------------------------------------------

function assetsUrl(limit, offset) {
  const q = new URLSearchParams({ limit: String(limit), offset: String(offset), sort: prefs.sort });
  if (["image", "video", "audio"].includes(state.view)) q.set("kind", state.view);
  if (state.view === "starred") q.set("min_rating", "1");
  if (state.view === "trash") q.set("deleted", "only");
  if (state.query) q.set("q", state.query);
  if (showingPieces()) q.set("pieces_of", project().id);
  else if (state.tag) q.set("tag", state.tag);
  if (onlyFilms()) q.set("films", "true");
  if (hidingIngredients()) q.set("finished", "true");
  return `/api/assets?${q}`;
}

// `more` appends the next page; otherwise the list is read again from the start, keeping
// as much as is on screen (used after changes, so nothing jumps).
async function loadAssets({ more = false, keep = false } = {}) {
  const token = ++state.token;
  const limit = keep ? Math.min(500, Math.max(PAGE, state.assets.length)) : PAGE;
  const { assets } = await api(assetsUrl(limit, more ? state.assets.length : 0));
  if (token !== state.token) return; // a newer request has replaced this one
  if (more) {
    const have = new Set(state.assets.map((a) => a.id));
    state.assets.push(...assets.filter((a) => !have.has(a.id)));
  } else {
    state.assets = assets;
  }
  state.done = assets.length < limit;
  const ids = new Set(state.assets.map((a) => a.id));
  for (const id of [...state.selected]) if (!ids.has(id)) state.selected.delete(id);
  renderGrid();
  renderSelection();
  if (!state.counts) loadCounts().catch(() => {}); else countsSoon();
}
let refreshTimer;
const refreshSoon = () => { clearTimeout(refreshTimer); refreshTimer = setTimeout(() => loadAssets({ keep: true }).catch(() => {}), 300); };

const aspect = (a) => {
  if (a.kind === "audio") return 1.9;
  return a.width && a.height ? Math.min(2.4, Math.max(0.5, a.width / a.height)) : 1;
};

function groupsOf(assets) {
  const groups = [];
  for (const a of assets) {
    const label = prefs.sort === "rating"
      ? (a.rating > 0 ? "★".repeat(a.rating) : "Not rated")
      : dayLabel(a.created_at);
    const last = groups[groups.length - 1];
    if (last && last.label === label) last.items.push(a); else groups.push({ label, items: [a] });
  }
  return groups;
}

function renderGrid() {
  stopPeek();
  $("#groups").hidden = filmAlone();
  $("#groups").classList.toggle("films", onlyFilms());
  $("#groups").replaceChildren(...groupsOf(state.assets).map((g) =>
    el("section", { class: "group" },
      el("div", { class: "group-head" },
        el("h3", {}, g.label),
        el("span", { class: "muted" }, String(g.items.length)),
        el("button", { class: "link", onclick: () => selectMany(g.items.map((a) => a.id)) }, "Select")),
      el("div", { class: "tiles" }, g.items.map(tile)))));
  $("#more").hidden = state.done || state.assets.length === 0 || filmAlone();
  layout();
  requestAnimationFrame(fillScreen);
  renderEmpty();
}

// What to say when there is nothing to show; it changes with the jobs, too.
function renderEmpty() {
  const empty = $("#empty");
  empty.hidden = state.assets.length > 0 || filmAlone() || Boolean(planOf(project()) && !state.query);
  const bare = !state.query && !state.tag && state.view !== "trash" && state.counts && !state.counts.all;
  $("#starters").hidden = !(onlyFilms() || bare);
  if (!empty.hidden) {
    empty.textContent = state.query ? `Nothing matches “${state.query}” here.`
      : state.view === "trash" ? "The Trash is empty."
      : state.view === "starred" ? "Nothing is starred yet. Star something from its tile or its details."
      : state.tag ? "Nothing here yet."
      : [...state.jobs.values()].some((j) => j.kind === "engine.pull" && LIVE.includes(j.status))
        ? "Kinokiln is downloading its models. What you make will appear here; you can close this page and come back."
      : onlyFilms() && state.counts?.all ? "No finished films yet. Everything else is under All media."
      : "Nothing here yet. Pick a start above, write in the box below, or ask your coding agent, for example “generate a cinematic photo of a lighthouse at dusk”.";
  }
}

// Justified rows: each row is filled edge to edge by giving all its tiles one height, as
// near the chosen size as the pictures' shapes allow, so nothing is cropped and the order
// reads left to right. The last row of a group keeps the chosen size.
const GAP = 6;
function layout() {
  const h0 = prefs.size;
  for (const box of document.querySelectorAll(".tiles")) {
    const width = Math.floor(box.getBoundingClientRect().width);
    if (!width) continue;
    let row = [];
    let sum = 0;
    const place = (justify) => {
      const room = width - GAP * (row.length - 1);
      const h = justify ? room / sum : h0;
      let used = 0;
      row.forEach((t, i) => {
        const w = justify && i === row.length - 1 ? room - used : Math.floor(Number(t.dataset.ar) * h);
        used += w;
        t.style.width = `${w}px`;
        t.style.height = `${Math.round(h)}px`;
      });
      row = [];
      sum = 0;
    };
    for (const t of box.children) {
      const ar = Number(t.dataset.ar);
      if (row.length && (sum + ar) * h0 + GAP * row.length > width) {
        // Either close the row before this tile (taller) or squeeze it in (shorter):
        // whichever lands nearer the chosen height.
        const taller = (width - GAP * (row.length - 1)) / sum;
        const shorter = (width - GAP * row.length) / (sum + ar);
        if (taller - h0 <= h0 - shorter) { place(true); row.push(t); sum = ar; }
        else { row.push(t); sum += ar; place(true); }
        continue;
      }
      row.push(t);
      sum += ar;
    }
    if (row.length) place(sum * h0 + GAP * (row.length - 1) > width * 0.85);
  }
}

// The observer only fires when the marker comes into view; if a page did not push it out
// again, ask for the next one.
function fillScreen() {
  const m = $("#more");
  if (!m.hidden && !state.done && m.getBoundingClientRect().top < innerHeight + 800) loadAssets({ more: true }).catch(() => {});
}

function tile(a) {
  const on = state.selected.has(a.id);
  return el("div", {
    class: `tile ${a.kind}${on ? " sel" : ""}`, "data-ar": aspect(a), tabindex: "0", role: "button",
    "data-id": a.id, "aria-label": caption(a), "aria-pressed": on ? "true" : null,
  },
    el("img", { src: `/thumbs/${a.id}`, alt: "", loading: "lazy", draggable: "false" }),
    el("button", { class: "pick", "aria-label": "Select", tabindex: "-1" }, "✓"),
    state.view !== "trash" && el("button", {
      class: `star${a.rating > 0 ? " on" : ""}`, tabindex: "-1", "aria-label": a.rating > 0 ? "Remove the star" : "Star",
    }, "★"),
    a.commercial_ok ? null : el("span", { class: "badge", title: "Licence does not allow commercial use" }, "NON-COMMERCIAL"),
    a.kind === "video" ? el("span", { class: "dur" }, `▶ ${fmtDur(a.duration_s)}`) : null,
    a.kind === "audio" ? el("span", { class: "dur" }, fmtDur(a.duration_s)) : null,
    a.kind === "audio" ? playButton(a.id) : null,
    el("div", { class: "cap" }, el("span", {}, caption(a))),
  );
}

// ---- a look and a listen, without opening --------------------------------------------

// Resting on a clip plays it, silently.
let peek = null;
function stopPeek() {
  if (!peek) return;
  clearTimeout(peek.timer);
  if (peek.video) { peek.video.pause(); peek.video.removeAttribute("src"); peek.video.load(); peek.video.remove(); }
  peek = null;
}
function startPeek(t) {
  if (peek?.tile === t) return;
  stopPeek();
  if (matchMedia("(prefers-reduced-motion: reduce)").matches) return;
  const mine = peek = { tile: t };
  mine.timer = setTimeout(() => {
    const v = mine.video = el("video", { class: "peek", src: `/files/${t.dataset.id}`, loop: true, playsinline: true });
    v.muted = true;
    v.addEventListener("playing", () => v.classList.add("on"));
    t.querySelector("img").after(v);
    v.play().catch(() => {});
  }, 300);
}

// Sound plays from its tile, one at a time.
const sound = new Audio();
let soundId = "";
const showSound = () => {
  for (const b of document.querySelectorAll(".play")) {
    const on = b.dataset.play === soundId && !sound.paused;
    b.textContent = on ? "❚❚" : "▶";
    b.classList.toggle("on", on);
    b.setAttribute("aria-label", on ? "Pause" : "Play");
  }
};
for (const what of ["play", "pause", "ended"]) sound.addEventListener(what, showSound);
const playButton = (id) => {
  const on = id === soundId && !sound.paused;
  return el("button", { class: `play${on ? " on" : ""}`, "data-play": id, "aria-label": on ? "Pause" : "Play" }, on ? "❚❚" : "▶");
};
function toggleSound(id) {
  if (id === soundId && !sound.paused) return sound.pause();
  if (id !== soundId) { soundId = id; sound.src = `/files/${id}`; }
  return sound.play();
}

function matches(a) {
  if (state.view === "trash") return Boolean(a.deleted_at);
  if (a.deleted_at) return false;
  if (["image", "video", "audio"].includes(state.view) && a.kind !== state.view) return false;
  if (state.view === "starred" && !(a.rating > 0)) return false;
  if (onlyFilms() && !isFilm(a)) return false;
  if (state.tag && !showingPieces() && !(a.tags || []).includes(state.tag)) return false;
  if (state.query) {
    const hay = `${a.prompt || ""} ${a.title || ""} ${(a.tags || []).join(" ")} ${a.id}`.toLowerCase();
    if (!hay.includes(state.query.toLowerCase())) return false;
  }
  return true;
}

// Take in one asset as the server now has it (after an edit here, or from the event stream).
function applyAsset(asset, isNews = false) {
  const i = state.assets.findIndex((a) => a.id === asset.id);
  const fits = matches(asset);
  if (i >= 0 && fits) state.assets[i] = asset;
  else if (i >= 0) { state.assets.splice(i, 1); state.selected.delete(asset.id); }
  else if (fits && isNews) {
    // A new result can turn what it was made from into ingredients, and may not sort first.
    if (hidingIngredients() || onlyFilms() || showingPieces() || prefs.sort !== "newest") return refreshSoon();
    state.assets.unshift(asset);
  } else return;
  renderGrid();
  renderSelection();
  countsSoon();
}

const patchAsset = async (id, body) => {
  const { asset } = await api(`/api/assets/${id}`, { method: "PATCH", body: JSON.stringify(body) });
  return asset;
};

// The same change to many assets; `change(asset)` gives each one's patch (null to skip it).
async function patchMany(ids, change) {
  const byId = new Map(state.assets.map((a) => [a.id, a]));
  const done = [];
  for (let i = 0; i < ids.length; i += 6) {
    done.push(...await Promise.all(ids.slice(i, i + 6).map((id) => {
      const body = change(byId.get(id) || { id, tags: [] });
      return body ? patchAsset(id, body) : null;
    })));
  }
  for (const a of done) if (a) applyAsset(a);
  if (state.current && ids.includes(state.current.id)) {
    const fresh = done.find((a) => a && a.id === state.current.id);
    if (fresh) Object.assign(state.current, fresh);
  }
  return done.filter(Boolean);
}

async function moveToTrash(ids) {
  await patchMany(ids, () => ({ deleted: true }));
  toast(`Moved ${plural(ids.length, "item")} to the Trash`, {
    undo: async () => { await patchMany(ids, () => ({ deleted: false })); await loadAssets({ keep: true }); },
  });
}

async function putBack(ids) {
  await patchMany(ids, () => ({ deleted: false }));
  toast(`Put back ${plural(ids.length, "item")}`);
}

// Take assets out of the page that were deleted for good, here or in another window.
function forget(ids) {
  const gone = new Set(ids);
  state.assets = state.assets.filter((a) => !gone.has(a.id));
  for (const id of ids) state.selected.delete(id);
  if (state.current && gone.has(state.current.id)) detail.close();
  renderGrid();
  renderSelection();
  countsSoon();
}

// Delete trashed assets from disk: `ids`, or the whole Trash. The server says first what
// would go and what something still uses; nothing is deleted until that is confirmed.
async function deleteForGood(ids) {
  const plan = await purge({ ...(ids && { ids }), dry_run: true });
  const users = [...new Set(plan.kept.map((k) => k.used_by))];
  const kept = plan.kept.length
    ? `${plural(plan.kept.length, "item")} will stay in the Trash, still used by ${listOf(users)}.`
    : "";
  if (!plan.count) {
    if (kept) await confirmWith({ title: "Nothing can be deleted", text: kept.replace("will stay", plan.kept.length === 1 ? "stays" : "stay") });
    return false;
  }
  const whole = !ids;
  const ok = await confirmWith({
    title: whole ? "Empty the Trash?" : `Delete ${plural(plan.count, "item")} permanently?`,
    text: `${plan.count === 1 ? "1 item" : `${plan.count} items`} will be deleted from disk, freeing ${fmtBytes(plan.bytes)}. This cannot be undone.`,
    note: kept,
    action: whole ? "Empty Trash" : "Delete",
  });
  if (!ok) return false;
  // Exactly what was shown, not whatever has reached the Trash since.
  const done = await purge({ ids: plan.ids });
  forget(done.ids);
  toast(`Deleted ${plural(done.count, "item")} · ${fmtBytes(done.bytes)} freed`);
  return true;
}

// ---- selection ---------------------------------------------------------------------

function renderSelection() {
  const n = state.selected.size;
  document.body.classList.toggle("selecting", n > 0);
  for (const t of document.querySelectorAll(".tile")) {
    const on = state.selected.has(t.dataset.id);
    t.classList.toggle("sel", on);
    if (on) t.setAttribute("aria-pressed", "true"); else t.removeAttribute("aria-pressed");
  }
  $("#selbar").hidden = n === 0;
  $("#sel-count").textContent = `${n} selected`;
  const trash = state.view === "trash";
  for (const id of ["#sel-star", "#sel-unstar", "#sel-tag-form", "#sel-trash"]) $(id).hidden = trash;
  $("#sel-restore").hidden = !trash;
  $("#sel-purge").hidden = !trash;
}

function toggleSelect(id, range = false) {
  const order = state.assets.map((a) => a.id);
  if (range && state.anchor && order.includes(state.anchor)) {
    const [from, to] = [order.indexOf(state.anchor), order.indexOf(id)].sort((a, b) => a - b);
    for (const x of order.slice(from, to + 1)) state.selected.add(x);
  } else if (state.selected.has(id)) state.selected.delete(id);
  else state.selected.add(id);
  state.anchor = id;
  renderSelection();
}

function selectMany(ids) {
  const all = ids.every((id) => state.selected.has(id));
  for (const id of ids) if (all) state.selected.delete(id); else state.selected.add(id);
  renderSelection();
}

function clearSelection() {
  state.selected.clear();
  state.anchor = null;
  renderSelection();
}

// ---- messages ----------------------------------------------------------------------

let toastTimer;
function toast(text, { undo } = {}) {
  const box = $("#toast");
  clearTimeout(toastTimer);
  box.replaceChildren(el("span", {}, text),
    undo ? el("button", { class: "link", onclick: () => { box.hidden = true; undo().catch((e) => toast(e.message)); } }, "Undo") : "");
  box.hidden = false;
  toastTimer = setTimeout(() => { box.hidden = true; }, undo ? 7000 : 3500);
}
const attempt = (work) => Promise.resolve().then(work).catch((e) => toast(e.message));

// Ask before something that cannot be undone; without an `action` it only informs.
// Cancel has the focus, so Return never deletes.
function confirmWith({ title, text, note = "", action = "" }) {
  const box = $("#confirm");
  $("#confirm-title").textContent = title;
  $("#confirm-text").textContent = text;
  $("#confirm-note").textContent = note;
  $("#confirm-note").hidden = !note;
  $("#confirm-ok").textContent = action;
  $("#confirm-ok").hidden = !action;
  $("#confirm-cancel").textContent = action ? "Cancel" : "OK";
  return new Promise((resolve) => {
    box.returnValue = "cancel";
    box.addEventListener("close", () => resolve(box.returnValue === "ok"), { once: true });
    box.showModal();
  });
}

// ---- details -----------------------------------------------------------------------

// What people do next with a thing. Each starts a request in the chat, to finish in words.
const NEXT_STEPS = {
  image: [["Animate it", "Animate this picture: "], ["Change it", "Change this picture: "], ["More like this", "Make another picture like this one, but "]],
  video: [["Change it", "Make this clip again, but "], ["Use in a film", "Make a short film that uses this clip, about "]],
  audio: [["Change it", "Make this again, but "], ["Use in a film", "Make a short film that uses this sound, about "]],
};

const fileName = (a) => {
  const name = caption(a).replace(/[\\/:*?"<>|\s]+/g, " ").trim().slice(0, 60).trim() || a.id;
  return `${name}.${a.path.split(".").pop()}`;
};

async function openAsset(id) {
  const d = await api(`/api/assets/${id}`);
  sound.pause();
  stopPeek();
  $("#film-stage video")?.pause();
  state.current = d;
  const stage = d.kind === "video"
    ? el("video", { src: `/files/${id}`, controls: true, autoplay: true, loop: true })
    : d.kind === "audio"
      ? el("div", { class: "audio-stage" },
          el("img", { src: `/previews/${id}`, alt: "waveform" }),
          el("audio", { src: `/files/${id}`, controls: true, autoplay: true }))
      : el("img", { src: `/files/${id}`, alt: d.prompt || id });
  $("#d-stage").replaceChildren(stage);
  $("#d-kind").textContent = `${d.kind} · ${d.deleted_at ? "in the Trash" : new Date(d.created_at * 1000).toLocaleString()}`;
  $("#d-title").value = d.title || "";
  $("#d-prompt").textContent = d.prompt || "";
  $("#d-prompt").hidden = !d.prompt;
  const terms = (box, rows) => $(box).replaceChildren(...rows
    .filter(([, v]) => v !== null && v !== undefined && v !== "")
    .flatMap(([k, v]) => [el("dt", {}, k), el("dd", { class: k === "Path" || k === "Id" ? "mono" : "" }, String(v))]));
  terms("#d-facts", [
    ["Size", d.width ? `${d.width} × ${d.height}` : null],
    ["Duration", d.duration_s ? `${fmtDur(d.duration_s)}${d.meta?.fps ? ` at ${d.meta.fps} fps` : ""}${d.meta?.has_audio ? ", with audio" : ""}` : null],
    ["Audio", d.kind === "audio" && d.meta?.sample_rate ? `${d.meta.sample_rate / 1000} kHz, ${d.meta.channels === 1 ? "mono" : d.meta.channels === 2 ? "stereo" : `${d.meta.channels} channels`}` : null],
    ["Voice", d.job_params?.mode ? `${d.job_params.voice || d.job_params.voice_description || "cloned from a sample"} (${d.job_params.mode})` : null],
    ["Music", d.kind === "audio" && d.job_params?.task === "music" ? [d.meta?.bpm || d.job_params?.bpm ? `${d.meta?.bpm || d.job_params.bpm} bpm` : null, d.meta?.key || d.job_params?.key || null, d.job_params?.instrumental ? "instrumental" : "with vocals"].filter(Boolean).join(", ") : null],
    ["Transcript", d.meta?.transcript?.text || null],
    ["Edit", d.origin === "assembled" && d.meta?.timeline ? [
      `${d.meta.timeline.clips.length} clips`,
      ...d.meta.timeline.audio.map((a) => a.role),
      d.meta.captions ? `${d.meta.captions.count} captions` : null,
      d.meta.loudness_lufs != null ? `${d.meta.loudness_lufs} LUFS` : null,
    ].filter(Boolean).join(", ") : null],
    ["Warnings", d.meta?.warnings?.length ? d.meta.warnings.join(" ") : null],
    ["Licence", `${d.license || "unknown"}${d.commercial_ok ? "" : " (non-commercial)"}`],
  ]);
  terms("#d-tech", [["Made with", d.engine || d.origin], ["Seed", d.seed], ["Id", d.id], ["Path", d.path]]);
  renderRating(d);
  renderTags(d);
  const home = state.projects.find((p) => p.id === (d.project || d.piece_of));
  const steps = d.project && home // a film is changed as a project
    ? [["Change something", `In the project “${home.title || home.name}” (${home.id}), `, true]]
    : NEXT_STEPS[d.kind] || [];
  $("#d-steps").hidden = !!d.deleted_at;
  $("#d-steps").replaceChildren(
    ...steps.map(([label, text, bare]) => el("button", { onclick: () => attempt(() => { detail.close(); return tellChat(text, bare ? "" : id); }) }, label)),
    home && state.tag !== home.tag ? el("button", { onclick: () => { detail.close(); go({ tag: home.tag, query: "" }); $("#search").value = ""; } }, "Open its project") : "");
  $("#d-open").href = `/files/${id}`;
  $("#d-save").href = `/files/${id}`;
  $("#d-save").download = fileName(d);
  $("#d-copy").textContent = "Copy path";
  $("#d-trash").textContent = d.deleted_at ? "Put back" : "Move to Trash";
  $("#d-trash").classList.toggle("danger", !d.deleted_at);
  $("#d-purge").hidden = !d.deleted_at;
  $("#d-params").textContent = JSON.stringify(d.job_params ?? d.meta ?? {}, null, 2);
  $("#d-lineage").replaceChildren(lineage("Made from", d.parents), lineage("Used in", d.children));
  const i = state.assets.findIndex((a) => a.id === id);
  $("#d-prev").disabled = i <= 0;
  $("#d-next").disabled = i < 0 || i >= state.assets.length - 1;
  if (i >= state.assets.length - 3 && !state.done) loadAssets({ more: true }).catch(() => {});
  const dlg = $("#detail");
  if (!dlg.open) dlg.showModal();
}

function step(by) {
  const i = state.assets.findIndex((a) => a.id === state.current?.id);
  const next = state.assets[i + by];
  if (i >= 0 && next) attempt(() => openAsset(next.id));
}

function lineage(title, items) {
  if (!items?.length) return "";
  return el("div", { class: "lineage" },
    el("h3", {}, title),
    el("div", { class: "thumbs" }, items.map((p) => el("img", { src: `/thumbs/${p.asset_id}`, title: `${p.role}: ${p.asset_id}`, alt: p.role, onclick: () => attempt(() => openAsset(p.asset_id)) }))),
  );
}

function renderRating(d) {
  const stars = [1, 2, 3, 4, 5].map((n) =>
    el("button", { class: (d.rating || 0) >= n ? "on" : "", "aria-label": `${n} star${n > 1 ? "s" : ""}`, onclick: () => attempt(() => rate(d.id, d.rating === n ? 0 : n)) }, "★"));
  $("#d-rating").replaceChildren(...stars);
}

function renderTags(d) {
  const tags = d.tags || [];
  const chip = (t) => systemTag(t)
    ? el("button", { class: "tag system", title: "Show everything with this", onclick: () => { $("#detail").close(); go({ tag: t }); } }, t.replace(":", ": "))
    : el("span", { class: "tag" }, t,
        el("button", { "aria-label": `Remove the tag ${t}`, onclick: () => attempt(() => edit(d.id, { tags: tags.filter((x) => x !== t) })) }, "✕"));
  const add = el("input", { placeholder: "Add a tag", "aria-label": "Add a tag", autocomplete: "off", size: "9" });
  $("#d-tags").replaceChildren(...tags.map(chip),
    el("form", { class: "inline-form", onsubmit: (e) => {
      e.preventDefault();
      const t = add.value.trim();
      if (t && !tags.includes(t)) attempt(() => edit(d.id, { tags: [...tags, t] }));
    } }, add));
}

// One change to the asset in the details pane.
async function edit(id, body) {
  const asset = await patchAsset(id, body);
  applyAsset(asset);
  if (state.current?.id === id) {
    Object.assign(state.current, asset);
    renderRating(state.current);
    renderTags(state.current);
  }
}
const rate = (id, rating) => edit(id, { rating });

// ---- live updates ------------------------------------------------------------------

function connectEvents() {
  const es = new EventSource("/api/events");
  es.onopen = () => {
    setConn(true); loadJobs(); loadAssets({ keep: true }); loadCounts().catch(() => {});
    loadCharacters().catch(() => {}); loadProjects().catch(() => {});
  };
  es.onerror = () => setConn(false);
  es.onmessage = (msg) => {
    const ev = JSON.parse(msg.data);
    if (ev.type === "job") {
      state.jobs.set(ev.job.id, ev.job);
      renderJobs();
      chatJobChanged(ev.job.id);
      const draft = ev.job.request?.project || ev.job.params?.project;
      if (draft && draft === plan.project) planSoon();
      if (draft && !state.projects.some((p) => p.id === draft)) loadProjects().catch(() => {}); // a new one
    } else if (ev.type === "asset") {
      applyAsset(ev.asset, true);
      countsSoon();
      if (ev.asset.character_id) loadCharacters().catch(() => {}); // image counts
      if (ev.asset.project) loadProjects().catch(() => {}); // a new version
    } else if (ev.type === "project") {
      loadProjects().catch(() => {}); // its plan or name
    } else if (ev.type === "purged") {
      forget(ev.ids);
    }
  };
}

// ---- wiring ------------------------------------------------------------------------

let searchTimer;
$("#search").value = state.query;
$("#search").addEventListener("input", (e) => {
  clearTimeout(searchTimer);
  searchTimer = setTimeout(() => go({ query: e.target.value.trim() }), 200);
});
$("#finished").addEventListener("change", (e) => { prefs.finished = e.target.checked; savePrefs(); renderHead(); loadCounts().catch(() => {}); loadAssets(); renderFilm(); });
$("#sort").addEventListener("change", (e) => { prefs.sort = e.target.value; savePrefs(); loadAssets(); });
$("#size").addEventListener("input", (e) => {
  prefs.size = Number(e.target.value);
  savePrefs();
  layout();
});
new ResizeObserver(() => layout()).observe($("#groups"));

$("#groups").addEventListener("click", (e) => {
  const t = e.target.closest(".tile");
  if (!t) return;
  const id = t.dataset.id;
  if (e.target.closest(".star")) {
    const a = state.assets.find((x) => x.id === id);
    return attempt(() => patchAsset(id, { rating: a?.rating > 0 ? 0 : 5 }).then((x) => applyAsset(x)));
  }
  if (e.target.closest(".play")) return attempt(() => toggleSound(id));
  if (e.target.closest(".pick") || state.selected.size || e.metaKey || e.ctrlKey || e.shiftKey) return toggleSelect(id, e.shiftKey);
  openTile(id);
});
// A film opens as its project, with its versions and shots; anything else shows its details.
function openTile(id) {
  const a = state.assets.find((x) => x.id === id);
  const home = onlyFilms() && a?.project && state.projects.find((p) => p.id === a.project);
  if (home) go({ tag: home.tag }); else attempt(() => openAsset(id));
}
$("#groups").addEventListener("mouseover", (e) => {
  const t = e.target.closest(".tile.video");
  if (t && !state.selected.size) startPeek(t); else stopPeek();
});
$("#groups").addEventListener("mouseleave", stopPeek);
$("#groups").addEventListener("keydown", (e) => {
  const t = e.target.closest(".tile");
  if (!t || e.target !== t) return;
  if (e.key === "Enter") openTile(t.dataset.id);
  if (e.key === " " || e.key === "x") { e.preventDefault(); toggleSelect(t.dataset.id, e.shiftKey); }
});

const picked = () => [...state.selected];
$("#sel-all").addEventListener("click", () => { for (const a of state.assets) state.selected.add(a.id); renderSelection(); });
$("#sel-clear").addEventListener("click", clearSelection);
$("#sel-star").addEventListener("click", () => attempt(() => patchMany(picked(), (a) => (a.rating > 0 ? null : { rating: 5 }))));
$("#sel-unstar").addEventListener("click", () => attempt(() => patchMany(picked(), (a) => (a.rating > 0 ? { rating: 0 } : null))));
$("#sel-trash").addEventListener("click", () => attempt(() => moveToTrash(picked())));
$("#sel-restore").addEventListener("click", () => attempt(() => putBack(picked())));
$("#sel-purge").addEventListener("click", () => attempt(() => deleteForGood(picked())));
$("#empty-trash").addEventListener("click", () => attempt(() => deleteForGood()));
$("#sel-tag-form").addEventListener("submit", (e) => {
  e.preventDefault();
  const t = $("#sel-tag").value.trim();
  if (!t) return;
  const ids = picked();
  attempt(async () => {
    await patchMany(ids, (a) => ((a.tags || []).includes(t) ? null : { tags: [...(a.tags || []), t] }));
    $("#sel-tag").value = "";
    toast(`Tagged ${plural(ids.length, "item")} “${t}”`);
  });
});

$("#activity-open").addEventListener("click", () => setActivity($("#activity").hidden));
$("#activity-close").addEventListener("click", () => setActivity(false));
$("#now").addEventListener("click", () => setActivity(true));
$("#now").addEventListener("keydown", (e) => { if (e.key === "Enter" && e.target === e.currentTarget) setActivity(true); });
$("#job-filter").addEventListener("click", (e) => {
  const b = e.target.closest("button");
  if (!b) return;
  state.jobFilter = b.dataset.f;
  for (const x of $("#job-filter").children) x.classList.toggle("on", x === b);
  renderJobs();
});

$("#side-open").addEventListener("click", () => { document.body.classList.add("side-open"); $("#scrim").hidden = false; });
$("#scrim").addEventListener("click", () => { document.body.classList.remove("side-open"); $("#scrim").hidden = true; });

const detail = $("#detail");
$("#d-close").addEventListener("click", () => detail.close());
detail.addEventListener("click", (e) => { if (e.target === detail) detail.close(); });
detail.addEventListener("close", () => { $("#d-stage").replaceChildren(); state.current = null; }); // stops playback
$("#d-prev").addEventListener("click", () => step(-1));
$("#d-next").addEventListener("click", () => step(1));
$("#d-title").addEventListener("change", (e) => {
  const d = state.current;
  if (d && e.target.value.trim() !== (d.title || "")) attempt(() => edit(d.id, { title: e.target.value.trim() }));
});
$("#d-title").addEventListener("keydown", (e) => { if (e.key === "Enter") e.target.blur(); });
$("#d-copy").addEventListener("click", () => navigator.clipboard.writeText(state.current.path).then(() => ($("#d-copy").textContent = "Copied")));
$("#d-trash").addEventListener("click", () => {
  const d = state.current;
  if (!d) return;
  const i = state.assets.findIndex((a) => a.id === d.id);
  const neighbour = state.assets[i + 1] || state.assets[i - 1];
  attempt(async () => {
    if (d.deleted_at) await putBack([d.id]); else await moveToTrash([d.id]);
    if (neighbour) await openAsset(neighbour.id); else detail.close();
  });
});

$("#d-purge").addEventListener("click", () => {
  const d = state.current;
  if (!d) return;
  const i = state.assets.findIndex((a) => a.id === d.id);
  const neighbour = state.assets[i + 1] || state.assets[i - 1];
  attempt(async () => {
    // Deleting closes the details; carry on with the next thing in the Trash.
    if (await deleteForGood([d.id]) && neighbour) await openAsset(neighbour.id);
  });
});

const typing = (e) => ["INPUT", "TEXTAREA", "SELECT"].includes(e.target.tagName);
document.addEventListener("keydown", (e) => {
  if ($("#confirm").open || $("#ai-menu").matches(":popover-open")) return;
  if (detail.open) {
    if (typing(e) || ["VIDEO", "AUDIO"].includes(e.target.tagName)) return;
    if (e.key === "ArrowLeft") step(-1);
    if (e.key === "ArrowRight") step(1);
    return;
  }
  if (e.key === "Escape") {
    if (typing(e)) e.target.blur();
    else if (state.selected.size) clearSelection();
    else if (!$("#chat").hidden) setChat(false);
    else setActivity(false);
    return;
  }
  if (typing(e)) return;
  if (e.key === "/") { e.preventDefault(); $("#search").focus(); }
  if ((e.metaKey || e.ctrlKey) && e.key === "a" && state.assets.length && !filmAlone()) { e.preventDefault(); $("#sel-all").click(); }
  if ((e.key === "Backspace" || e.key === "Delete") && state.selected.size && state.view !== "trash") {
    e.preventDefault();
    $("#sel-trash").click();
  }
});

new IntersectionObserver((entries) => {
  if (entries.some((x) => x.isIntersecting) && !state.done && state.assets.length) loadAssets({ more: true }).catch(() => {});
}, { rootMargin: "800px" }).observe($("#more"));
