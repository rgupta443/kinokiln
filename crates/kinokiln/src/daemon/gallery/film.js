// A project's film: a player, its versions, and its shots in the order they play. Uses the
// helpers of app.js, which loads first.
"use strict";

const film = {
  project: "", versions: [], n: 0,
  asset: null, shots: [], shot: -1,
  known: new Map(), // the clips the shots are made of, by id
  token: 0,
};

const clock = (s) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`;
const player = () => $("#film-stage video");

// Read the project on screen, if it has a film. A new version is shown when it arrives,
// unless the person is watching.
async function loadFilm() {
  const p = project();
  const token = ++film.token;
  if (!p?.done || state.query) {
    Object.assign(film, { project: "", asset: null });
    $("#film-stage").replaceChildren(); // stops playback
    return renderFilm();
  }
  try {
    const full = (await api(`/api/projects/${p.id}`)).project;
    if (token !== film.token) return;
    const newest = film.versions.at(-1)?.n;
    const same = film.project === p.id;
    const versions = full.history.filter((v) => v.asset_id);
    const onNewest = same && film.n === newest;
    const watching = player() && !player().paused;
    if (!same) { film.asset = null; $("#film-stage").replaceChildren(); }
    Object.assign(film, { project: p.id, versions });
    const keep = same && versions.some((v) => v.n === film.n) && (!onNewest || watching || versions.at(-1).n === newest);
    if (keep) renderFilm(); else await showVersion(versions.at(-1)?.n);
  } catch (e) {
    if (token === film.token) toast(e.message);
  }
}

async function showVersion(n) {
  const v = film.versions.find((x) => x.n === n);
  if (!v) return;
  const token = film.token;
  const asset = await api(`/api/assets/${v.asset_id}`);
  if (token !== film.token) return;
  Object.assign(film, { n, asset, shots: asset.meta?.timeline?.clips || [], shot: -1 });
  const video = el("video", { src: `/files/${asset.id}`, poster: `/thumbs/${asset.id}`, controls: true, playsinline: true, preload: "metadata" });
  if (asset.width) video.style.aspectRatio = `${asset.width} / ${asset.height}`; // its size before it loads
  video.addEventListener("timeupdate", () => markShot(shotAt(video.currentTime)));
  video.addEventListener("play", () => sound.pause());
  $("#film-stage").replaceChildren(video);
  renderFilm();
}

function shotAt(t) {
  let at = -1;
  film.shots.forEach((s, i) => { if (s.start_s <= t + 0.02) at = i; });
  return at;
}

function renderFilm() {
  const on = Boolean(film.project && film.asset && project()?.id === film.project);
  $("#film").hidden = !on;
  if (!on) return;
  const p = project();
  const a = film.asset;
  const newest = film.versions.at(-1).n;
  const shots = film.shots.length > 1 ? film.shots.length : 0; // one clip is not a list of shots
  const pick = el("select", { "aria-label": "Version", onchange: (e) => attempt(() => showVersion(Number(e.target.value))) },
    film.versions.toReversed().map((v) => el("option", { value: v.n }, `Version ${v.n}${v.n === newest ? " (newest)" : ""} · ${fmtDur(v.duration_s)}`)));
  pick.value = film.n;
  $("#film-side").replaceChildren(
    el("p", { class: "muted" }, [fmtDur(a.duration_s), a.width && `${a.width} × ${a.height}`, shots && plural(shots, "shot"), ago(a.created_at)].filter(Boolean).join(" · ")),
    film.versions.length > 1 ? pick : "",
    el("button", { class: "primary", onclick: () => attempt(() => tellChat(`${where()}, `)) }, "Change something"),
    el("a", { href: `/files/${a.id}`, download: fileName({ ...a, title: p.title || p.name }) }, "Download"),
    el("button", { onclick: () => attempt(() => openAsset(a.id)) }, "Details"),
    prefs.finished
      ? el("button", { onclick: () => $("#finished").click() }, shots ? "Show the shots and ingredients" : "Show the ingredients")
      : "");
  renderShots();
}

// The film in words, for the chat or another agent.
const where = () => {
  const p = project();
  const old = film.n !== film.versions.at(-1).n ? `, version ${film.n}` : "";
  return `In the project “${p.title || p.name}” (${p.id}${old})`;
};

function renderShots() {
  const box = $("#film-shots");
  box.hidden = prefs.finished || film.shots.length < 2;
  if (box.hidden) return box.replaceChildren();
  box.replaceChildren(
    el("h3", {}, "Shots, in order"),
    el("div", { class: "shots" }, film.shots.map((s, i) =>
      el("button", { class: "shot", "aria-label": `Shot ${i + 1}, at ${clock(s.start_s)}`, title: `Shot ${i + 1}, at ${clock(s.start_s)}`, onclick: () => goToShot(i) },
        s.asset ? el("img", { src: `/thumbs/${s.asset}`, alt: "", loading: "lazy", onerror: (e) => e.target.remove() }) : "",
        el("span", {}, `${i + 1}`)))),
    el("div", { class: "shot-bar", id: "shot-bar" }));
  const at = film.shot;
  film.shot = -1;
  markShot(Math.max(0, at));
}

function goToShot(i) {
  const v = player();
  if (v) v.currentTime = film.shots[i].start_s + 0.03;
  markShot(i);
}

// Mark the shot on screen and say what can be done with it.
function markShot(i) {
  if (i === film.shot || !film.shots[i]) return;
  film.shot = i;
  const bar = $("#shot-bar");
  if (!bar) return;
  $("#film-shots .shots").childNodes.forEach((b, n) => {
    b.classList.toggle("on", n === i);
    if (n === i) b.setAttribute("aria-current", "true"); else b.removeAttribute("aria-current");
  });
  const s = film.shots[i];
  const span = `${clock(s.start_s)} to ${clock(s.end_s)}`;
  const words = el("p", {}, s.asset ? "" : "A plain colour card");
  bar.replaceChildren(
    el("b", {}, `Shot ${i + 1}`), el("span", { class: "muted" }, `${span} · ${(s.end_s - s.start_s).toFixed(1)} s`),
    el("button", { onclick: () => attempt(() => tellChat(`${where()}, change shot ${i + 1} (${span}): `, s.asset)) }, "Change this shot"),
    el("button", { title: "Copy this shot's place, to paste into your coding agent", onclick: () => attempt(async () => {
      await navigator.clipboard.writeText(`${where()} in Kinokiln, change shot ${i + 1} (${span}${s.asset ? `, ${s.asset}` : ""}): `);
      toast("Copied. Paste it into your agent and say what to change");
    }) }, "Copy for your agent"),
    s.asset ? el("button", { onclick: () => attempt(() => openAsset(s.asset)) }, "Details") : "",
    words);
  if (s.asset) describeShot(s.asset).then((text) => { if (words.isConnected) words.textContent = text; }).catch(() => {});
}

async function describeShot(id) {
  if (!film.known.has(id)) {
    const a = await api(`/api/assets/${id}`);
    film.known.set(id, a.title || a.prompt || "");
  }
  return film.known.get(id);
}
