// A film's plan: what will be made, for the person to change and approve, and how far the
// making has come. Uses the helpers of app.js and chat.js.
"use strict";

const plan = {
  project: "", data: null, last: "",
  asking: false, // writing what should change
  editing: false, // an approved plan is opened for changes
  saving: Promise.resolve(), stale: false, shown: new Set(), timer: 0,
};
const FONTS = ["Helvetica Neue", "Avenir Next", "Futura", "Gill Sans", "Optima", "Georgia", "Baskerville", "Didot", "Palatino", "American Typewriter", "Menlo", "Impact", "Marker Felt", "Noteworthy"];
const MADE_AS = { clip: "Video clip", still: "Still picture", graphics: "Motion graphics", library: "From the library" };

const planOf = (p) => p?.plan?.status;
const planBadge = (p) => ({ waiting: "approve", changes: "changing", approved: p.done ? "" : "making" })[planOf(p)] || "";
const planBusy = () => $("#plan").contains(document.activeElement) && /^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement.tagName);
const planSoon = () => { clearTimeout(plan.timer); plan.timer = setTimeout(() => loadPlan().catch(() => {}), 300); };

async function loadPlan() {
  const p = project();
  if (!planOf(p) || state.query) {
    Object.assign(plan, { project: "", data: null, last: "" });
    $("#plan").hidden = true;
    return;
  }
  const full = (await api(`/api/projects/${p.id}`)).project;
  if (project()?.id !== p.id || !full.plan) return;
  const next = JSON.stringify([full.plan, full.versions]);
  if (plan.project === p.id && next === plan.last) return;
  if (plan.project !== p.id) Object.assign(plan, { asking: false, editing: false });
  // Someone is typing: show what is new when they are done.
  else if (planBusy()) { plan.stale = true; return; }
  Object.assign(plan, { project: p.id, data: full.plan, last: next, stale: false });
  renderPlan();
}

// ---- changing it -----------------------------------------------------------------------

const planPatch = (body) => api(`/api/projects/${plan.project}`, { method: "PATCH", body: JSON.stringify(body) });

// Changes go one after another. Each first tests that it changes what is on screen, in
// case an agent changed the plan meanwhile.
function savePlan(ops) {
  const id = plan.project;
  plan.saving = plan.saving.then(async () => {
    try {
      const was = plan.data.status;
      const { project: full } = await planPatch({ plan_patch: ops });
      if (plan.project !== id) return;
      Object.assign(plan, { data: full.plan, last: JSON.stringify([full.plan, full.versions]) });
      $("#plan-sum").textContent = planSummary(full.plan);
      if (was !== full.plan.status || ops.some((o) => o.op !== "test" && /\/(shots|colors)\/[^/]+$/.test(o.path))) setTimeout(() => { if (!planBusy()) renderPlan(); }, 200);
    } catch (e) {
      toast(e.message.includes("patch") ? "The plan changed while you were writing. Here is the newest one" : e.message);
      plan.last = "";
      planSoon();
    }
  });
  return plan.saving;
}

const at = (path) => path.slice(1).split("/").reduce((v, k) => v?.[k], plan.data);

function change(path, value) {
  const old = at(path);
  if (value === (old ?? "")) return;
  const ops = [];
  if (old !== undefined) ops.push({ op: "test", path, value: old });
  if (value === "") ops.push({ op: "remove", path });
  else if (path.startsWith("/look/") && !plan.data.look) ops.push({ op: "add", path: "/look", value: { style: "", [path.slice(6)]: value } });
  else ops.push({ op: old === undefined ? "add" : "replace", path, value });
  savePlan(ops);
}

const grow = (box) => { if (!CSS.supports("field-sizing", "content")) { box.style.height = "auto"; box.style.height = `${box.scrollHeight + 2}px`; } };

function writing(path, label, { hint = "", needed = false, line = false, list } = {}) {
  const box = el(line ? "input" : "textarea", { "aria-label": label, placeholder: hint, rows: line ? null : 1, list, readonly: plan.locked, spellcheck: "true" });
  box.value = at(path) ?? "";
  box.addEventListener("input", () => { if (!line) grow(box); });
  box.addEventListener("change", () => {
    const text = box.value.trim();
    if (needed && !text) { box.value = at(path) ?? ""; toast(`${label} can't be empty`); return; }
    change(path, text);
  });
  return box;
}

// ---- what to do with it ----------------------------------------------------------------

const planName = () => { const p = project(); return `“${p.title || p.name}” (project ${p.id})`; };
const goAhead = () => `I approve the plan for ${planName()}. I may have edited it, so read it again, then make the whole film.`;

// Carry on in the chat that wrote the plan, or in a new one.
async function planToChat(text, fresh = false) {
  await setChat(true);
  if (chat.setup) return toast("Set up the chat first, or ask your own agent");
  const send = (path) => api(path, { method: "POST", body: JSON.stringify({ text, assets: [] }) });
  if (!fresh && plan.data.chat) {
    await send(`/api/chats/${plan.data.chat}/messages`);
    if (chat.id !== plan.data.chat) openChat(plan.data.chat);
  } else openChat((await send("/api/chats")).chat.id);
}

async function approvePlan() {
  document.activeElement?.blur();
  await plan.saving;
  const r = await planPatch({ approve: true, seen: plan.data.written_at }).catch((e) => { plan.last = ""; planSoon(); throw e; });
  Object.assign(plan, { data: r.project.plan, last: "", asking: false, editing: false });
  renderPlan();
  if (plan.data.chat) await planToChat(goAhead());
}

async function askForChanges(text) {
  const r = await planPatch({ ask: text });
  Object.assign(plan, { data: r.project.plan, last: "", asking: false });
  renderPlan();
  if (plan.data.chat) await planToChat(`Change the plan for ${planName()}: ${text}\n\nRead it again first: I may have edited it.`);
}

const copyFor = (text) => el("button", { onclick: () => attempt(async () => {
  await navigator.clipboard.writeText(text);
  toast("Copied. Paste it into your agent");
}) }, "Copy for your agent");

function planSummary(d) {
  const s = Math.round(d.seconds);
  return [plural(d.shots.length, "shot"), s < 60 ? `${s} seconds` : `${clock(s)} minutes`, d.aspect,
    d.minutes && `about ${Math.round(d.minutes)} minutes to make`].filter(Boolean).join(" · ");
}

function steps(d, done) {
  return el("ol", { class: "plan-steps" }, (d.progress || []).map((s) => {
    const ready = done || s.made >= s.of;
    const now = !ready && s.live > 0;
    return el("li", { class: ready ? "ready" : now ? "now" : s.made ? "some" : "" },
      el("i", { class: "state", "aria-hidden": "true" }), el("span", {}, s.name),
      el("span", { class: "muted" }, ready ? "done" : s.of > 1 ? `${s.made} of ${s.of}` : now ? "being made" : "to come"));
  }));
}

function planBar(d, done) {
  const box = el("div", { class: `plan-bar ${d.status}` });
  const say = (title, text) => el("div", { class: "plan-say" }, el("b", {}, title), text ? el("span", {}, text) : "");
  const approve = el("button", { class: "primary", onclick: () => attempt(approvePlan) }, d.chat ? "Approve and make it" : "Approve");
  if (plan.asking) {
    const text = el("textarea", { rows: 2, "aria-label": "What should change", placeholder: "What should change? For example: a warmer ending, and a woman's voice" });
    box.append(el("form", { class: "plan-ask", onsubmit: (e) => { e.preventDefault(); if (text.value.trim()) attempt(() => askForChanges(text.value.trim())); } },
      text, el("button", { class: "primary" }, "Send"),
      el("button", { type: "button", onclick: () => { plan.asking = false; renderPlan(); } }, "Cancel")));
    setTimeout(() => text.focus());
    return box;
  }
  const ask = el("button", { onclick: () => { plan.asking = true; renderPlan(); } }, "Ask for changes");
  if (d.status === "waiting") {
    box.append(say("Waiting for your approval", "Read it, and change any words, colours or fonts right here. Nothing else is made until you approve."), approve, ask);
  } else if (d.status === "changes") {
    box.append(say("You asked for changes", `“${d.asked}”`), d.chat ? "" : copyFor(`Change the plan for ${planName()} in Kinokiln: ${d.asked}`), approve, ask);
  } else if (done && !plan.editing) {
    return "";
  } else {
    const begun = d.progress?.some((s) => s.made || s.live);
    box.append(say(begun ? "Making it" : "Approved", begun ? "" : d.chat ? "The chat goes on from here." : "Tell the agent that wrote it to go on, or have it made here."));
    if (!begun && !d.chat) box.append(copyFor(goAhead()));
    if (!begun) box.append(el("button", { onclick: () => attempt(() => planToChat(goAhead(), !d.chat)) }, d.chat ? "Remind the chat" : "Make it here in the chat"));
    box.append(steps(d, done));
  }
  return box;
}

// ---- the plan --------------------------------------------------------------------------

const picture = (id, blank) => id
  ? el("button", { class: "plan-pic", "aria-label": "Show the sample picture", onclick: () => attempt(() => openAsset(id)) }, el("img", { src: `/previews/${id}`, alt: "", loading: "lazy" }))
  : el("div", { class: "plan-pic none" }, blank);
const part = (title, ...inside) => el("section", { class: "plan-part" }, el("h3", {}, title), ...inside);
const field = (label, box) => el("label", { class: "plan-field" }, el("span", {}, label), box);
const source = (s) => /^https?:\/\//.test(s || "")
  ? el("a", { href: s, target: "_blank", rel: "noopener noreferrer" }, new URL(s).hostname.replace(/^www\./, ""))
  : s ? el("span", { class: "muted" }, s) : "";

function shotRow(s, i) {
  const secs = el("input", { type: "number", min: "0.2", max: "600", step: "0.1", "aria-label": `Seconds of shot ${i + 1}`, readonly: plan.locked });
  secs.value = s.seconds;
  secs.addEventListener("change", () => {
    const n = Number(secs.value);
    if (n >= 0.2 && n <= 600) change(`/shots/${i}/seconds`, n); else secs.value = at(`/shots/${i}/seconds`);
  });
  const has = (k) => s[k] || !plan.locked;
  return el("li", { class: "plan-shot" },
    el("div", { class: "plan-when" }, el("b", {}, String(i + 1)), el("label", {}, secs, "s")),
    el("div", { class: "plan-words" },
      has("says") ? writing(`/shots/${i}/says`, `Words spoken in shot ${i + 1}`, { hint: "Nothing is said" }) : "",
      s.who ? el("span", { class: "muted" }, `said by ${s.who}`) : ""),
    el("div", { class: "plan-seen" },
      writing(`/shots/${i}/picture`, `What is seen in shot ${i + 1}`, { needed: true }),
      has("text") ? el("label", { class: "plan-text" }, el("span", {}, "On screen"), writing(`/shots/${i}/text`, `Text on screen in shot ${i + 1}`, { hint: "no text" })) : "",
      s.made_as ? el("span", { class: "muted" }, MADE_AS[s.made_as]) : ""),
    plan.locked || plan.data.shots.length < 2 ? "" : el("button", { class: "icon", title: "Remove this shot", "aria-label": `Remove shot ${i + 1}`, onclick: () => savePlan([{ op: "test", path: `/shots/${i}`, value: at(`/shots/${i}`) }, { op: "remove", path: `/shots/${i}` }]) }, "✕"));
}

function lookPart(look) {
  const colors = look?.colors || [];
  const swatch = (c, i) => {
    const pick = el("input", { type: "color", "aria-label": `Colour ${i + 1}`, title: c, disabled: plan.locked });
    pick.value = c;
    pick.addEventListener("change", () => change(`/look/colors/${i}`, pick.value));
    return el("span", { class: "swatch" }, pick, plan.locked ? "" : el("button", { class: "icon", "aria-label": `Remove colour ${i + 1}`, title: "Remove", onclick: () => savePlan([{ op: "test", path: `/look/colors/${i}`, value: at(`/look/colors/${i}`) }, { op: "remove", path: `/look/colors/${i}` }]) }, "✕"));
  };
  const add = () => {
    if (!plan.data.look) return savePlan([{ op: "add", path: "/look", value: { style: "", colors: ["#3a5bd9"] } }]);
    return savePlan([plan.data.look.colors ? { op: "add", path: "/look/colors/-", value: "#3a5bd9" } : { op: "add", path: "/look/colors", value: ["#3a5bd9"] }]);
  };
  const font = (key, label) => {
    const box = writing(`/look/${key}`, label, { hint: "Any font on this Mac", line: true, list: "plan-fonts" });
    const show = () => { box.style.fontFamily = box.value ? `"${box.value.replaceAll('"', "")}", sans-serif` : ""; };
    box.addEventListener("input", show);
    show();
    return field(label, box);
  };
  return part("Look", el("div", { class: "plan-look" },
    look?.picture || !plan.locked ? picture(look?.picture, "No sample yet") : "",
    el("div", { class: "plan-fields" },
      field("Style", writing("/look/style", "Style", { hint: "Medium, light and mood" })),
      el("div", { class: "plan-field" }, el("span", {}, "Colours"),
        el("div", { class: "swatches" }, colors.map(swatch), plan.locked ? "" : el("button", { onclick: add }, "Add a colour"))),
      font("title_font", "Title font"), font("font", "Text font"),
      el("datalist", { id: "plan-fonts" }, FONTS.map((f) => el("option", { value: f }))))));
}

function renderPlan() {
  const d = plan.data;
  const box = $("#plan");
  box.hidden = !d;
  if (!d) return;
  const done = Boolean(project()?.done);
  plan.locked = d.status === "approved" && !plan.editing;
  const ref = d.reference;
  const body = [
    part("Idea", writing("/idea", "The idea", { needed: true })),
    ref ? part("Learned from", ref.asset ? el("button", { onclick: () => attempt(() => openAsset(ref.asset)) }, "Watch it") : "", " ", source(ref.source),
      ref.works ? el("div", { class: "plan-two" }, el("div", {}, el("h4", {}, "Why it works"), el("ul", {}, ref.works.map((w) => el("li", {}, w)))),
        ref.takes ? el("div", {}, el("h4", {}, "What this film takes from it"), el("ul", {}, ref.takes.map((w) => el("li", {}, w)))) : "") : "") : "",
    d.characters ? part("Characters", el("div", { class: "plan-cast" }, d.characters.map((c, i) => el("div", { class: "plan-role" },
      picture(c.picture, "No sample yet"), el("b", {}, c.name), writing(`/characters/${i}/about`, `About ${c.name}`, { needed: true }))))) : "",
    d.look || !plan.locked ? lookPart(d.look) : "",
    part("Script, shot by shot",
      el("div", { class: "plan-heads", "aria-hidden": "true" }, el("span"), el("span", {}, "What is said"), el("span", {}, "What is seen")),
      el("ol", { class: "plan-shots" }, d.shots.map(shotRow)),
      plan.locked ? "" : el("button", { onclick: () => savePlan([{ op: "add", path: "/shots/-", value: { seconds: 4, picture: "Describe what is seen" } }]) }, "Add a shot")),
    d.voice || d.music || !plan.locked ? part("Sound", el("div", { class: "plan-fields" },
      field("Voice", writing("/voice", "Voice", { hint: "No voice" })), field("Music", writing("/music", "Music", { hint: "No music" })))) : "",
    d.research ? part("Research", el("ul", { class: "plan-facts" }, d.research.map((f) => el("li", {}, f.fact, " ", source(f.source))))) : "",
    plan.locked ? el("button", { onclick: () => { plan.editing = true; renderPlan(); }, title: "Changing the plan asks for your approval again" }, "Change the plan") : "",
  ];
  const sum = el("span", { class: "muted", id: "plan-sum" }, planSummary(d));
  const open = d.status !== "approved" || plan.editing;
  const fold = el("details", { class: "plan-fold", open }, el("summary", {}, el("h3", {}, "The plan"), sum), ...body);
  box.replaceChildren(...[planBar(d, done), fold].filter(Boolean));
  const size = () => box.querySelectorAll("textarea").forEach(grow);
  fold.addEventListener("toggle", size);
  size();
}

$("#plan").addEventListener("focusout", () => { if (plan.stale) { plan.stale = false; planSoon(); } });

// ---- plans that wait, on the first page --------------------------------------------------

function renderWaiting() {
  const box = $("#waiting");
  const some = !state.tag && !state.query && ["films", "all"].includes(state.view) ? state.projects.filter((p) => planOf(p) === "waiting") : [];
  box.hidden = !some.length;
  box.replaceChildren(...some.map((p) => el("button", { onclick: () => go({ tag: p.tag }) },
    icon("film"), el("span", {}, el("b", {}, p.title || p.name), " has a plan for you to approve"), el("span", { class: "primary" }, "Read the plan"))));
}

// The chat on this page has just written a plan: open it beside the chat, once.
function showNewPlan() {
  const p = state.projects.find((x) => planOf(x) === "waiting" && x.plan.chat && x.plan.chat === chat.id);
  if (!p || !chat.running || plan.shown.has(p.id)) return;
  plan.shown.add(p.id);
  if (state.tag !== p.tag) go({ tag: p.tag });
}
