// Kinokiln gallery: read-mostly view of jobs and the asset library, live over SSE.
"use strict";

const $ = (sel) => document.querySelector(sel);
const state = {
  jobs: new Map(), assets: [], characters: [], projects: [], kind: "", query: "", current: null,
  // Optional tag filter, e.g. "character:maya" (also read from ?tag= so tools can link to it).
  tag: new URLSearchParams(location.search).get("tag") || "",
};

const api = async (path, opts = {}) => {
  const res = await fetch(path, { headers: { "content-type": "application/json" }, ...opts });
  const body = await res.json().catch(() => ({}));
  if (!res.ok) throw new Error(body.error || res.statusText);
  return body;
};

const el = (tag, attrs = {}, ...children) => {
  const node = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k === "class") node.className = v;
    else if (k.startsWith("on")) node.addEventListener(k.slice(2), v);
    else if (v !== undefined && v !== null && v !== false) node.setAttribute(k, v);
  }
  for (const c of children.flat()) if (c !== null && c !== undefined) node.append(c);
  return node;
};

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

const jobPrompt = (j) => j.params?.prompt_original || j.params?.prompt || j.params?.instruction_original || j.params?.instruction || j.params?.text || (j.kind === "video.assemble" ? assembleLabel(j.params) : j.kind);
const assembleLabel = (p) => `${p?.title ? `${p.title}: ` : ""}edit of ${p?.timeline?.clips?.length ?? "?"} clips${p?.duration_s ? `, ${fmtDur(p.duration_s)}` : ""}`;

// ---- status ------------------------------------------------------------------------

async function refreshStatus() {
  try {
    const s = await api("/api/status");
    const loaded = s.loaded.map((l) => `${l.engine} ${l.memory_gb.toFixed(1)} GB`).join(", ") || "none";
    $("#status").replaceChildren(
      el("span", { class: "chip" }, "queue ", el("b", {}, String(s.queued))),
      el("span", { class: "chip" }, "loaded ", el("b", {}, loaded)),
      el("span", { class: "chip" }, "memory ", el("b", {}, `${s.memory_used_gb.toFixed(1)} / ${s.memory_budget_gb.toFixed(1)} GB`)),
      s.system && el("span", { class: `chip pressure-${s.system.pressure}`, title: `${s.system.available_gb.toFixed(1)} of ${s.system.total_gb.toFixed(0)} GB available on this Mac; ${s.memory_reserve_gb} GB kept free for other apps` },
        "pressure ", el("b", {}, s.system.pressure)),
      el("span", { class: "chip" }, `v${s.version}`),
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

// ---- jobs --------------------------------------------------------------------------

async function loadJobs() {
  const { jobs } = await api("/api/jobs?limit=40");
  state.jobs = new Map(jobs.map((j) => [j.id, j]));
  renderJobs();
}

function renderJobs() {
  const jobs = [...state.jobs.values()].sort((a, b) => b.created_at - a.created_at).slice(0, 60);
  const active = jobs.filter((j) => ["queued", "loading", "running"].includes(j.status)).length;
  $("#job-count").textContent = active ? `${active} active` : "";
  $("#jobs").replaceChildren(...jobs.map(jobCard));
}

function jobCard(j) {
  const live = ["queued", "loading", "running"].includes(j.status);
  const pct = Math.round((j.status === "succeeded" ? 1 : j.progress) * 100);
  const timing = j.run_s ? `${j.run_s.toFixed(1)}s` : ago(j.created_at);
  return el("li", { class: "job" },
    el("div", { class: "job-top" },
      el("span", { class: `pill ${j.status}` }, j.status),
      live ? el("button", { class: "cancel", onclick: () => cancelJob(j.id) }, "Cancel") : el("span", { class: "muted mono" }, timing),
    ),
    el("div", { class: "job-prompt" }, jobPrompt(j)),
    live ? el("div", { class: "bar" }, el("i", { style: `width:${pct}%` })) : null,
    el("div", { class: "job-sub" },
      el("span", {}, j.engine || "native"),
      el("span", {}, live ? (j.stage || "") : (j.kind || "")),
    ),
    j.error ? el("div", { class: "err" }, j.error) : null,
    j.assets?.length
      ? el("div", { class: "job-thumbs" }, j.assets.map((a) => el("img", { src: `/thumbs/${a.id}`, alt: "", loading: "lazy", onclick: () => openAsset(a.id) })))
      : null,
  );
}

async function cancelJob(id) {
  try {
    await api(`/api/jobs/${id}/cancel`, { method: "POST" });
  } catch (e) {
    alert(e.message);
  }
}

// ---- library -----------------------------------------------------------------------

async function loadAssets() {
  const q = new URLSearchParams({ limit: "200" });
  if (state.kind) q.set("kind", state.kind);
  if (state.query) q.set("q", state.query);
  if (state.tag) q.set("tag", state.tag);
  const { assets } = await api(`/api/assets?${q}`);
  state.assets = assets;
  renderGrid();
}

function setTag(tag) {
  state.tag = tag;
  const url = new URL(location.href);
  if (tag) url.searchParams.set("tag", tag); else url.searchParams.delete("tag");
  history.replaceState(null, "", url);
  renderTagFilter();
  renderCharacters();
  renderProjects();
  loadAssets();
}

function renderTagFilter() {
  const b = $("#tag-filter");
  b.hidden = !state.tag;
  const c = state.characters.find((x) => `character:${x.id}` === state.tag)
    || state.projects.find((x) => x.tag === state.tag);
  b.textContent = state.tag ? `${c ? c.name : state.tag} ✕` : "";
}

// ---- projects (saved edits) ----------------------------------------------------------

async function loadProjects() {
  const { projects } = await api("/api/projects");
  state.projects = projects;
  renderProjects();
  renderTagFilter();
}

function renderProjects() {
  const box = $("#projects");
  box.hidden = state.projects.length === 0;
  box.replaceChildren(...state.projects.map((p) => {
    const cover = p.latest?.asset_id;
    const n = p.versions;
    return el("button", {
      class: `char${state.tag === p.tag ? " on" : ""}`,
      title: p.notes || p.name,
      onclick: () => setTag(state.tag === p.tag ? "" : p.tag),
    },
      cover ? el("img", { src: `/thumbs/${cover}`, alt: "" }) : el("span", { class: "char-blank" }, "▶"),
      el("span", { class: "char-name" }, p.name),
      el("span", { class: "char-sub muted" },
        `${n} version${n === 1 ? "" : "s"}${p.changed_since_render ? " · edited" : ""}`),
    );
  }));
}

// ---- characters --------------------------------------------------------------------

async function loadCharacters() {
  const { characters } = await api("/api/characters");
  state.characters = characters;
  renderCharacters();
  renderTagFilter();
}

function renderCharacters() {
  const box = $("#chars");
  box.hidden = state.characters.length === 0;
  box.replaceChildren(...state.characters.map((c) => {
    const tag = `character:${c.id}`;
    const cover = c.refs?.[0]?.asset_id;
    return el("button", {
      class: `char${state.tag === tag ? " on" : ""}`,
      title: c.description || c.name,
      onclick: () => setTag(state.tag === tag ? "" : tag),
    },
      cover ? el("img", { src: `/thumbs/${cover}`, alt: "" }) : el("span", { class: "char-blank" }, c.name.slice(0, 1)),
      el("span", { class: "char-name" }, c.name),
      el("span", { class: "char-sub muted" }, `${c.images} image${c.images === 1 ? "" : "s"} · ${c.refs.length} ref${c.refs.length === 1 ? "" : "s"}`),
    );
  }));
}

function renderGrid() {
  $("#grid").replaceChildren(...state.assets.map(assetCard));
  $("#empty").hidden = state.assets.length > 0;
}

function assetCard(a) {
  const media = a.thumb
    ? el("img", { src: `/thumbs/${a.id}`, alt: a.prompt || a.title || a.id, loading: "lazy", width: a.width, height: a.height })
    : el("div", { class: "muted", style: "padding:40px 12px;text-align:center" }, a.kind);
  return el("div", { class: "card", tabindex: "0", onclick: () => openAsset(a.id), onkeydown: (e) => e.key === "Enter" && openAsset(a.id) },
    media,
    a.commercial_ok ? null : el("span", { class: "badge", title: "Licence does not allow commercial use" }, "NON-COMMERCIAL"),
    a.kind === "video" ? el("span", { class: "dur" }, `▶ ${fmtDur(a.duration_s)}`) : null,
    a.kind === "audio" ? el("span", { class: "dur" }, `♪ ${fmtDur(a.duration_s)}`) : null,
    el("div", { class: "cap" }, a.title || a.prompt || a.id),
  );
}

function matchesFilter(a) {
  if (a.deleted_at) return false;
  if (state.kind && a.kind !== state.kind) return false;
  if (state.tag && !(a.tags || []).includes(state.tag)) return false;
  if (state.query) {
    const hay = `${a.prompt || ""} ${a.title || ""} ${(a.tags || []).join(" ")} ${a.id}`.toLowerCase();
    if (!hay.includes(state.query.toLowerCase())) return false;
  }
  return true;
}

// ---- detail ------------------------------------------------------------------------

async function openAsset(id) {
  const d = await api(`/api/assets/${id}`);
  state.current = d;
  const stage = d.kind === "video"
    ? el("video", { src: `/files/${id}`, controls: true, autoplay: true, loop: true })
    : d.kind === "audio"
      ? el("div", { class: "audio-stage" },
          el("img", { src: `/previews/${id}`, alt: "waveform" }),
          el("audio", { src: `/files/${id}`, controls: true, autoplay: true }))
      : el("img", { src: `/files/${id}`, alt: d.prompt || id });
  $("#d-stage").replaceChildren(stage);
  $("#d-id").textContent = id;
  $("#d-prompt").textContent = d.prompt || d.title || "";
  const facts = [
    ["Engine", d.engine || d.origin],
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
    ["Seed", d.seed],
    ["Licence", `${d.license || "unknown"}${d.commercial_ok ? "" : " (non-commercial)"}`],
    ["Created", new Date(d.created_at * 1000).toLocaleString()],
    ["Character", d.character_id],
    ["Project", d.project],
    ["Tags", d.tags?.length ? d.tags.join(", ") : null],
    ["Path", d.path],
  ].filter(([, v]) => v !== null && v !== undefined);
  $("#d-facts").replaceChildren(...facts.flatMap(([k, v]) => [el("dt", {}, k), el("dd", { class: k === "Path" ? "mono" : "" }, String(v))]));
  renderRating(d);
  $("#d-open").href = `/files/${id}`;
  $("#d-copy").onclick = () => navigator.clipboard.writeText(d.path).then(() => ($("#d-copy").textContent = "Copied"));
  $("#d-copy").textContent = "Copy path";
  $("#d-params").textContent = JSON.stringify(d.job_params ?? d.meta ?? {}, null, 2);
  $("#d-lineage").replaceChildren(lineage("Made from", d.parents), lineage("Used in", d.children));
  const dlg = $("#detail");
  if (!dlg.open) dlg.showModal();
}

function lineage(title, items) {
  if (!items?.length) return "";
  return el("div", { class: "lineage" },
    el("h3", {}, title),
    el("div", { class: "thumbs" }, items.map((p) => el("img", { src: `/thumbs/${p.asset_id}`, title: `${p.role}: ${p.asset_id}`, alt: p.role, onclick: () => openAsset(p.asset_id) }))),
  );
}

function renderRating(d) {
  const stars = [1, 2, 3, 4, 5].map((n) =>
    el("button", { class: (d.rating || 0) >= n ? "on" : "", "aria-label": `${n} star${n > 1 ? "s" : ""}`, onclick: () => rate(d.id, d.rating === n ? 0 : n) }, "★"));
  $("#d-rating").replaceChildren(...stars);
}

async function rate(id, rating) {
  const { asset } = await api(`/api/assets/${id}`, { method: "PATCH", body: JSON.stringify({ rating }) });
  if (state.current?.id === id) {
    state.current.rating = asset.rating;
    renderRating(state.current);
  }
}

// ---- live updates ------------------------------------------------------------------

function connectEvents() {
  const es = new EventSource("/api/events");
  es.onopen = () => {
    setConn(true); loadJobs(); loadAssets();
    loadCharacters().catch(() => {}); loadProjects().catch(() => {});
  };
  es.onerror = () => setConn(false);
  es.onmessage = (msg) => {
    const ev = JSON.parse(msg.data);
    if (ev.type === "job") {
      state.jobs.set(ev.job.id, ev.job);
      renderJobs();
    } else if (ev.type === "asset") {
      const i = state.assets.findIndex((a) => a.id === ev.asset.id);
      if (i >= 0) state.assets[i] = ev.asset;
      else if (matchesFilter(ev.asset)) state.assets.unshift(ev.asset);
      state.assets = state.assets.filter(matchesFilter);
      renderGrid();
      if (ev.asset.character_id) loadCharacters().catch(() => {}); // image counts
      if (ev.asset.project) loadProjects().catch(() => {}); // a new version
    }
  };
}

// ---- wiring ------------------------------------------------------------------------

let searchTimer;
$("#search").addEventListener("input", (e) => {
  clearTimeout(searchTimer);
  searchTimer = setTimeout(() => { state.query = e.target.value.trim(); loadAssets(); }, 200);
});
$("#kind").addEventListener("click", (e) => {
  const b = e.target.closest("button");
  if (!b) return;
  state.kind = b.dataset.kind;
  for (const x of $("#kind").children) x.classList.toggle("on", x === b);
  loadAssets();
});
$("#tag-filter").addEventListener("click", () => setTag(""));
$("#d-close").addEventListener("click", () => $("#detail").close());
$("#detail").addEventListener("click", (e) => { if (e.target === e.currentTarget) e.currentTarget.close(); });

refreshStatus();
setInterval(refreshStatus, 3000);
setInterval(renderJobs, 15000); // keep relative times fresh
connectEvents();
