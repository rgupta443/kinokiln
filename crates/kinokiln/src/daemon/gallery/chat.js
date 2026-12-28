// The studio's chat. The daemon holds the conversation and does the work; this shows it and
// sends messages. Uses the helpers of app.js, which loads first.
"use strict";

const chat = {
  settings: null, setup: false, models: null, spending: null,
  id: sessionStorage.getItem("kinokiln.chat") || "",
  items: [], partial: "", running: false, usage: null, title: "",
  attached: [], es: null, sending: false,
};

const SERVICES = {
  claude: {
    label: "Claude", company: "Anthropic", billing: "https://platform.claude.com/spending/billing", keys: "https://platform.claude.com/settings/keys", placeholder: "sk-ant-…",
    about: "Uses your own Anthropic API key. Anthropic bills you for what the chat reads and writes; making pictures, clips and sound on this Mac is free.",
  },
  openai: {
    label: "OpenAI", company: "OpenAI", billing: "https://platform.openai.com/settings/organization/billing/overview", keys: "https://platform.openai.com/api-keys", placeholder: "sk-…",
    about: "Uses your own OpenAI API key. OpenAI bills you for what the chat reads and writes; making pictures, clips and sound on this Mac is free.",
  },
  other: {
    label: "Local or other", placeholder: "Only if the service needs one",
    about: "Any service with an OpenAI-compatible address: LM Studio or Ollama on this Mac (free and private), OpenRouter and others. The model must be able to use tools, with a context of 32,000 tokens or more.",
  },
};

const TOOL_NAMES = {
  image_generate: "Making a picture", image_edit: "Editing a picture", image_transform: "Transforming a picture",
  video_generate: "Making a clip", video_lipsync: "Matching lips to a voice", video_motion: "Rendering motion graphics",
  video_assemble: "Putting the film together", video_study: "Studying a video", speech_generate: "Recording a voice", music_generate: "Composing music",
  audio_transcribe: "Listening to the words", engines_pull: "Installing a model", engines_list: "Checking the models",
  presets_list: "Looking through the styles", characters_list: "Looking up characters", character_save: "Saving a character",
  assets_search: "Searching the library", assets_get: "Looking at a file", assets_import: "Adding a file", assets_update: "Updating the library",
  projects_list: "Looking up projects", project_update: "Writing the plan", jobs_wait: "Waiting for a result",
  jobs_list: "Checking the queue", jobs_cancel: "Cancelling a job", status: "Checking the studio",
  web_search: "Looking on the web", read_guide: "Reading a guide", write_scene: "Writing a scene",
};

const IDEAS = [
  "Make a picture of a red fox in a snowy forest at dawn",
  "Make a short clip of waves at sunset",
  "I'd like a one-minute film. Help me find a story",
];

// ---- text ----------------------------------------------------------------------------

// The little Markdown that models write, as DOM nodes: their text is never read as HTML.
function inlineText(text) {
  const out = [];
  const re = /(`[^`\n]+`)|(\*\*[^*\n]+\*\*)|\[([^\]\n]+)\]\((https?:\/\/[^\s)]+)\)|(https?:\/\/[^\s<>)]+[^\s<>).,;:!?])|(?<![\w*])\*([^*\s](?:[^*\n]*[^*\s])?)\*(?![\w*])/g;
  let last = 0;
  for (const m of text.matchAll(re)) {
    out.push(text.slice(last, m.index));
    if (m[1]) out.push(el("code", {}, m[1].slice(1, -1)));
    else if (m[2]) out.push(el("strong", {}, m[2].slice(2, -2)));
    else if (m[6]) out.push(el("em", {}, m[6]));
    else out.push(el("a", { href: m[4] || m[5], target: "_blank", rel: "noopener noreferrer" }, m[3] || m[5]));
    last = m.index + m[0].length;
  }
  out.push(text.slice(last));
  return out;
}

function richText(text) {
  const out = [];
  let list = null, para = null, code = null;
  for (const line of text.split("\n")) {
    if (line.trimStart().startsWith("```")) {
      if (code) code = null; else { code = el("pre"); out.push(code); }
      list = para = null;
      continue;
    }
    if (code) { code.append(`${line}\n`); continue; }
    const item = line.match(/^\s*(?:([-*])|(\d+)[.)])\s+(.*)$/);
    const head = line.match(/^#{1,6}\s+(.*)$/);
    if (item) {
      const tag = item[1] ? "UL" : "OL";
      if (list?.tagName !== tag) { list = el(tag, item[2] ? { start: item[2] } : {}); out.push(list); }
      list.append(el("li", {}, inlineText(item[3])));
      para = null;
    } else if (head) {
      out.push(el("h4", {}, inlineText(head[1])));
      list = para = null;
    } else if (!line.trim()) {
      para = null;
    } else {
      list = null;
      if (para) para.append(el("br"), ...inlineText(line)); else { para = el("p", {}, inlineText(line)); out.push(para); }
    }
  }
  return out;
}

// ---- conversation --------------------------------------------------------------------

const assetThumb = (id) => el("button", { class: "chat-asset", title: "Show details", "aria-label": "Show details", onclick: () => attempt(() => openAsset(id)) },
  el("img", { src: `/previews/${id}`, alt: "", loading: "lazy", onload: () => followChat() }));

function toolRow(item) {
  const live = item.state === "running";
  const jobs = live ? (item.jobs || []).map((id) => state.jobs.get(id)).filter(Boolean) : [];
  const job = jobs.find((j) => ["running", "loading"].includes(j.status)) || jobs.find((j) => j.status === "queued");
  const pct = job?.status === "running" ? Math.round((job.progress || 0) * 100) : null;
  const note = live
    ? job ? (job.status === "queued" ? "waiting its turn" : job.status === "loading" ? "loading the model" : `${pct}%`) : ""
    : { failed: "did not work", stopped: "stopped" }[item.state] || "";
  return el("div", { class: `chat-tool ${item.state}` },
    el("div", { class: "chat-tool-line", title: item.error || undefined },
      el("i", { class: "state", "aria-hidden": "true" }),
      el("span", {}, TOOL_NAMES[item.name] || item.name),
      note ? el("span", { class: "muted" }, note) : ""),
    pct !== null ? el("div", { class: "meter" }, el("i", { style: `width:${pct}%` })) : "",
    item.assets?.length ? el("div", { class: "chat-assets" }, item.assets.map(assetThumb)) : "");
}

function itemNode(item) {
  if (item.kind === "user") return el("div", { class: "chat-user" },
    item.assets?.length ? el("div", { class: "chat-assets" }, item.assets.map(assetThumb)) : "",
    item.text ? el("p", {}, item.text) : "");
  if (item.kind === "assistant") return el("div", { class: "chat-reply" }, richText(item.text));
  if (item.kind === "tool") return toolRow(item);
  return el("p", { class: "chat-notice" }, item.text);
}

// Less than a cent is worth showing as more than nothing.
const usd = (n) => n > 0 && n < 0.01 ? "under $0.01" : `$${n.toFixed(2)}`;
const usdLeft = (sp) => typeof sp?.service?.left === "number" ? sp.service.left : sp?.credit ? sp.credit.left : null;

async function refreshSpending() {
  chat.spending = chat.settings?.ready ? await api("/api/chat/spending").catch(() => null) : null;
  renderChatState();
}

const nearEnd = () => { const b = $("#chat-log"); return b.scrollHeight - b.scrollTop - b.clientHeight < 90; };
let following = true;
const followChat = () => { if (following) { const b = $("#chat-log"); b.scrollTop = b.scrollHeight; } };

function renderChat() {
  const log = $("#chat-items");
  log.replaceChildren(...chat.items.map(itemNode));
  if (!chat.items.length && !chat.id) {
    log.append(el("div", { class: "chat-empty" },
      el("p", {}, "Say what you would like to make. Results appear here and in the library."),
      IDEAS.map((t) => el("button", { onclick: () => { $("#chat-text").value = t; growBox(); $("#chat-text").focus(); } }, t))));
  }
  renderPartial();
  renderChatState();
}

function renderPartial() {
  const last = chat.items.at(-1);
  const waiting = chat.running && !chat.partial && !(last?.kind === "tool" && last.state === "running");
  $("#chat-partial").replaceChildren(...(chat.partial ? richText(chat.partial) : waiting ? [el("span", { class: "thinking", role: "img", "aria-label": "Thinking" }, el("i"), el("i"), el("i"))] : []));
  followChat();
}

// "claude-opus-5-6" as people write it; other services' names are shown as they are.
const modelName = (id) => {
  const m = id.match(/^claude-([a-z]+)-(\d+)(?:-(\d+))?$/);
  return m ? `${m[1][0].toUpperCase()}${m[1].slice(1)} ${m[2]}${m[3] ? `.${m[3]}` : ""}` : id;
};

function renderChatState() {
  const using = chat.settings?.ready ? chat.settings.provider : null;
  $("#chat-title").textContent = chat.setup ? (using ? "AI and key settings" : "Set up the chat") : chat.title || "Chat";
  $("#chat-title").title = chat.title;
  $("#chat-ai").hidden = !using || chat.setup;
  renderPicks();
  $("#chat-stop").hidden = !chat.running;
  $("#chat-send").hidden = chat.running;
  $("#chat-delete").hidden = !chat.id || chat.setup;
  $("#chat-open").classList.toggle("busy", chat.running);
  const u = chat.usage;
  const k = (n) => n < 1000 ? String(n) : n < 1e6 ? `${(n / 1000).toFixed(n < 1e4 ? 1 : 0)}k` : `${(n / 1e6).toFixed(1)}M`;
  const tokens = u?.input ? `${k(u.input)} tokens read${u.cached ? ` (${k(u.cached)} from cache)` : ""}, ${k(u.output)} written` : "";
  const left = usdLeft(chat.spending);
  const exact = typeof chat.spending?.service?.left === "number";
  $("#chat-foot").replaceChildren(
    [u?.cost ? `this chat ${u.cost < 0.01 ? "" : "about "}${usd(u.cost)}` : tokens].filter(Boolean).join(" · "),
    left !== null ? el("span", { class: left < 1 ? "low" : "" }, `${u?.cost || tokens ? " · " : ""}${exact || left < 0.01 ? "" : "about "}${usd(left)} left`) : "");
  $("#chat-foot").title = [tokens, "Show spending, credit and settings"].filter(Boolean).join(". ");
}

function renderAttached() {
  $("#chat-attached").hidden = !chat.attached.length;
  $("#chat-attached").replaceChildren(...chat.attached.map((id) => el("button", {
    class: "chat-asset", title: "Remove", "aria-label": "Remove this attachment",
    onclick: () => { chat.attached = chat.attached.filter((x) => x !== id); renderAttached(); },
  }, el("img", { src: `/previews/${id}`, alt: "" }), el("span", { class: "x", "aria-hidden": "true" }, "✕"))));
}

function followEvents() {
  chat.es?.close();
  chat.es = null;
  if (!chat.id) return;
  const es = chat.es = new EventSource(`/api/chats/${chat.id}/events`);
  // A chat that no longer exists answers 404, and the browser gives up on it.
  es.onerror = () => { if (es === chat.es && es.readyState === EventSource.CLOSED) newChat(); };
  es.onmessage = (msg) => {
    if (es !== chat.es) return;
    const ev = JSON.parse(msg.data);
    following = ev.type === "snapshot" || nearEnd();
    if (ev.type === "snapshot") {
      Object.assign(chat, { items: ev.items, partial: ev.partial, running: ev.chat.running, usage: ev.usage, title: ev.chat.title });
      renderChat();
    } else if (ev.type === "item") {
      const log = $("#chat-items");
      if (ev.item.kind === "assistant") chat.partial = "";
      chat.items[ev.index] = ev.item;
      const node = itemNode(ev.item);
      if (log.children[ev.index]) log.children[ev.index].replaceWith(node); else log.append(node);
      renderPartial();
    } else if (ev.type === "delta") {
      chat.partial += ev.text;
      renderPartial();
    } else if (ev.type === "usage") {
      chat.usage = ev.usage;
      renderChatState();
    } else if (ev.type === "status") {
      chat.running = ev.running;
      if (!ev.running) chat.partial = "";
      if (ev.usage) chat.usage = ev.usage;
      renderPartial();
      renderChatState();
      if (!ev.running) refreshSpending();
    }
  };
}

// Called by app.js when a job changes: progress of what the chat is making.
function chatJobChanged(id) {
  if ($("#chat").hidden) return;
  chat.items.forEach((item, i) => {
    if (item.kind === "tool" && item.state === "running" && item.jobs?.includes(id)) $("#chat-items").children[i]?.replaceWith(toolRow(item));
  });
}

function openChat(id) {
  Object.assign(chat, { id, items: [], partial: "", running: false, usage: null, title: "" });
  if (id) sessionStorage.setItem("kinokiln.chat", id); else sessionStorage.removeItem("kinokiln.chat");
  following = true;
  $("#chat-items").replaceChildren();
  if (!id) renderChat();
  followEvents();
}
const newChat = () => { openChat(""); if (!chat.setup && !$("#chat").hidden) $("#chat-text").focus(); };

async function sendMessage() {
  const text = $("#chat-text").value.trim();
  if ((!text && !chat.attached.length) || chat.sending || chat.running) return;
  chat.sending = true;
  try {
    const body = JSON.stringify({ text, assets: chat.attached });
    if (chat.id) await api(`/api/chats/${chat.id}/messages`, { method: "POST", body });
    else openChat((await api("/api/chats", { method: "POST", body })).chat.id);
    $("#chat-text").value = "";
    chat.attached = [];
    following = true;
    renderAttached();
    growBox();
  } finally {
    chat.sending = false;
  }
}

function growBox() {
  const t = $("#chat-text");
  t.style.height = "auto";
  t.style.height = `${Math.min(t.scrollHeight + 2, 180)}px`;
}

async function showHistory() {
  const box = $("#chat-history");
  if (!box.hidden) { box.hidden = true; return; }
  const { chats } = await api("/api/chats");
  box.replaceChildren(...(chats.length
    ? chats.map((c) => el("li", {}, el("button", { class: `nav-item${c.id === chat.id ? " on" : ""}`, onclick: () => { box.hidden = true; openChat(c.id); } },
        el("span", { class: "nav-label" }, c.title), el("span", { class: "nav-count" }, c.running ? "working" : ago(c.updated_at)))))
    : [el("li", { class: "muted" }, "No earlier chats")]));
  box.hidden = false;
}

// ---- setting up ----------------------------------------------------------------------

// ---- which AI answers ----------------------------------------------------------------

// Connected once, a service can be picked again without its key.
const connected = (id) => Boolean(chat.settings?.accounts?.[id]?.model);

function renderPicks() {
  const id = chat.settings?.ready ? chat.settings.provider : null;
  const name = id ? modelName(chat.settings.accounts[id].model) : "";
  for (const b of document.querySelectorAll(".ai-pick")) {
    b.hidden = !chat.settings;
    b.title = id ? `${SERVICES[id].label} · ${name}. Choose another AI or model` : "Choose the AI that answers";
    b.setAttribute("aria-haspopup", "menu");
    b.replaceChildren(el("span", {}, !id ? "Choose an AI" : b.closest(".ask") ? name : `${SERVICES[id].label} · ${name}`), el("i", { "aria-hidden": "true" }, "▾"));
  }
}

// The models of every connected service, with the one in use marked. Each list fills in as
// its service answers.
async function openPicks(button) {
  const menu = $("#ai-menu");
  chat.settings = await api("/api/chat/settings"); // another window may have changed it
  renderPicks();
  const ids = Object.keys(SERVICES).filter(connected);
  if (!ids.length) return openSetup();
  const lists = Object.fromEntries(ids.map((id) => [id, { models: [{ id: chat.settings.accounts[id].model, name: chat.settings.accounts[id].model }], note: "Loading the others…" }]));
  const place = () => {
    const at = button.getBoundingClientRect();
    menu.style.left = `${Math.max(8, Math.min(at.left, innerWidth - menu.offsetWidth - 8))}px`;
    const above = at.top > innerHeight / 2;
    menu.style.top = above ? "auto" : `${at.bottom + 6}px`;
    menu.style.bottom = above ? `${innerHeight - at.top + 6}px` : "auto";
    menu.style.maxHeight = `${Math.min(440, (above ? at.top : innerHeight - at.bottom) - 18)}px`;
  };
  const draw = () => {
    const had = menu.contains(document.activeElement) ? document.activeElement.dataset.pick : null;
    menu.replaceChildren(
      ...ids.flatMap((id) => [
        el("h3", {}, SERVICES[id].label),
        ...lists[id].models.map((m) => {
          const on = chat.settings.ready && id === chat.settings.provider && m.id === chat.settings.accounts[id].model;
          return el("button", { role: "menuitemradio", "aria-checked": String(on), "data-pick": `${id} ${m.id}`, onclick: () => attempt(() => usePick(id, m.id)) },
            el("span", { class: "tick", "aria-hidden": "true" }, on ? "✓" : ""), el("span", {}, m.name.startsWith("claude-") ? modelName(m.name) : m.name.replace(/^Claude /, "")));
        }),
        lists[id].note ? el("p", { class: "muted" }, lists[id].note) : "",
      ]),
      el("hr"),
      ...Object.keys(SERVICES).filter((id) => !connected(id)).map((id) =>
        el("button", { role: "menuitem", "data-pick": id, onclick: () => attempt(() => openSetup(id)) }, el("span", { class: "tick" }, "+"),
          id === "other" ? "Connect a local or other AI…" : `Add ${id === "claude" ? "a Claude" : "an OpenAI"} key…`)),
      el("button", { role: "menuitem", "data-pick": "settings", onclick: () => attempt(() => openSetup()) }, el("span", { class: "tick" }), "Keys and settings…"));
    if (!menu.matches(":popover-open")) return;
    place();
    if (had) [...menu.querySelectorAll("button")].find((b) => b.dataset.pick === had)?.focus();
  };
  draw();
  menu.showPopover();
  place();
  (menu.querySelector('[aria-checked="true"]') || menu.querySelector("button")).focus();
  await Promise.all(ids.map(async (id) => {
    try {
      const { models } = await api(`/api/chat/models?provider=${id}`);
      if (models.length) lists[id].models = models;
      lists[id].note = "";
    } catch (e) {
      lists[id].note = e.message;
    }
    draw();
  }));
}

async function usePick(id, model) {
  $("#ai-menu").hidePopover();
  const was = chat.settings.provider;
  if (chat.settings.ready && was === id && chat.settings.accounts[id].model === model) return;
  const picks = document.querySelectorAll(".ai-pick");
  for (const b of picks) b.disabled = true;
  try {
    const r = await api("/api/chat/settings", { method: "POST", body: JSON.stringify({ provider: id, model }) });
    chat.settings = r.settings;
    chat.models = r.models;
  } finally {
    for (const b of picks) b.disabled = false;
  }
  const moved = was !== id && chat.id;
  if (moved) openChat(""); // a conversation stays with the service it began with
  if (chat.setup) showSetup(false); else renderChatState();
  refreshSpending();
  const name = `${SERVICES[id].label} · ${modelName(chat.settings.accounts[id].model)}`;
  toast(moved ? `${name} answers in a new chat. The earlier one is under History` : `${name} answers from now on`);
}

async function openSetup(service = chat.settings?.provider || "claude") {
  if ($("#ai-menu").matches(":popover-open")) $("#ai-menu").hidePopover();
  if ($("#chat").hidden) await setChat(true);
  showSetup(true, service);
}

function showSetup(on, service = chat.settings.provider || "claude") {
  chat.setup = on;
  $("#chat-setup").hidden = !on;
  $("#chat-body").hidden = on;
  $("#chat-history").hidden = true;
  if (on) renderSetup(service); else renderChat();
}

function renderSetup(service, error = "") {
  const s = SERVICES[service];
  const a = chat.settings.accounts[service];
  const active = chat.settings.provider === service && a.model;
  const using = chat.settings.ready ? chat.settings.provider : null;
  const verb = active ? "Save" : using ? `Switch to ${s.label === "Local or other" ? "this" : s.label}` : "Connect";
  const key = el("input", { type: "password", id: "setup-key", placeholder: a.has_key ? "Saved. Leave empty to keep it" : s.placeholder, autocomplete: "off", spellcheck: "false" });
  const url = el("input", { type: "url", id: "setup-url", autocomplete: "off", spellcheck: "false" });
  url.value = a.base_url;
  const vision = el("input", { type: "checkbox" });
  vision.checked = a.vision;
  const web = el("input", { type: "checkbox" });
  web.checked = chat.settings.web;
  const model = el("select", { id: "setup-model" });
  const fillModels = (models) => {
    model.replaceChildren(...models.map((m) => el("option", { value: m.id }, m.name)));
    if (!models.some((m) => m.id === a.model)) model.prepend(el("option", { value: a.model }, a.model));
    model.value = a.model;
  };
  if (active) {
    fillModels(chat.models || []);
    if (!chat.models) api("/api/chat/models").then((r) => { chat.models = r.models; fillModels(r.models); }).catch(() => {});
  }
  const problem = el("p", { class: "err", role: "alert" }, error);
  const save = el("button", { class: "primary", type: "submit" }, verb);
  const form = el("form", { class: "setup", onsubmit: async (e) => {
    e.preventDefault();
    save.disabled = true;
    save.textContent = "Checking…";
    const change = { provider: service };
    if (key.value.trim()) change.key = key.value;
    if (active) change.model = model.value;
    if (service === "other") Object.assign(change, { base_url: url.value, vision: vision.checked });
    else change.web = web.checked;
    try {
      const was = chat.settings.provider;
      const r = await api("/api/chat/settings", { method: "POST", body: JSON.stringify(change) });
      chat.settings = r.settings;
      chat.models = r.models;
      if (was && was !== service) openChat(""); // a conversation stays with the service it began with
      // The first time, show which model was chosen before going on.
      if (active) showSetup(false); else renderSetup(service);
    } catch (err) {
      problem.textContent = err.message;
      save.disabled = false;
      save.textContent = verb;
    }
  } },
    el("div", { class: "seg", role: "group", "aria-label": "Service" }, Object.entries(SERVICES).map(([id, x]) =>
      el("button", { type: "button", class: id === service ? "on" : "", "aria-pressed": String(id === service), onclick: () => renderSetup(id) }, x.label, id === using ? el("span", { class: "in-use" }, "in use") : ""))),
    el("p", {}, s.about),
    using && !active ? el("p", { class: "chat-notice" }, `The chat uses ${using === "other" ? "your local or other service" : SERVICES[using].label} until you switch. Switching starts a new chat. Earlier ones stay under History, and go on only with the service they began with.`) : "",
    service === "other" ? el("label", {}, "Address", url) : "",
    el("label", {}, "API key", key),
    s.keys ? el("a", { href: s.keys, target: "_blank", rel: "noopener noreferrer" }, `Get a key from ${service === "claude" ? "Anthropic" : "OpenAI"}`) : "",
    active ? el("label", {}, "Model", model, el("span", { class: "muted" }, "Used for every reply from now on, also in the chat that is open. It does not change which models make your pictures and videos.")) : "",
    service === "other" ? el("label", { class: "check" }, vision, el("span", {}, "This model can look at pictures"))
      : el("label", { class: "check" }, web, el("span", {}, `Search the web when it helps, such as for a film's plan. ${s.company} bills about a cent a search`)),
    el("p", { class: "muted" }, service === "other"
      ? "The key is kept in a file on this Mac that only you can read. What you write, and small previews if the model can look at pictures, go to the address above."
      : `The key is kept in a file on this Mac that only you can read. What you write, and small previews of what is made, go to ${service === "claude" ? "Anthropic" : "OpenAI"} so that it can answer.`),
    problem,
    el("div", { class: "setup-actions" },
      a.has_key ? el("button", { type: "button", class: "danger", onclick: () => attempt(async () => {
        const ok = await confirmWith({
          title: `Remove the ${s.company || "saved"} key?`,
          text: active ? "The chat stops working until you add a key again or connect another service. Your chats, films and pictures stay."
            : "It is deleted from this Mac. The service in use does not change.",
          note: s.company ? `The key itself still works. To cancel it, delete it on ${s.company}'s website.` : "",
          action: "Remove key",
        });
        if (!ok) return;
        chat.settings = await api(`/api/chat/settings/${service}`, { method: "DELETE" });
        chat.models = null;
        renderSetup(service);
      }) }, "Remove key") : "",
      chat.settings.ready ? el("button", { type: "button", onclick: () => showSetup(false) }, active ? "Back to the chat" : "Cancel") : "",
      save));
  const money = active ? el("section", { class: "setup spending" }) : "";
  $("#chat-setup").replaceChildren(...[form, money].filter(Boolean));
  renderChatState();
  if (active) refreshSpending().then(() => renderSpending(money, service));
}

function renderSpending(box, service) {
  const sp = chat.spending;
  const { company, billing } = SERVICES[service];
  const row = (label, value) => el("div", { class: "sys-row" }, el("span", {}, label), el("b", {}, value));
  if (sp?.service) {
    const mine = sp.service.of === "key";
    box.replaceChildren(el("h3", {}, "Spending and credit"),
      row(mine ? "Used with this key" : "Used", usd(sp.service.used || 0)),
      row(mine ? "Left on this key" : "Left", sp.service.left === null ? "No limit set" : usd(sp.service.left)),
      el("p", { class: "muted" }, "OpenRouter's own figures. ", el("a", { href: "https://openrouter.ai/settings/credits", target: "_blank", rel: "noopener noreferrer" }, "Add credit")));
    return;
  }
  // A local model costs nothing, and another service's prices are not known.
  if (!sp || !company) { box.remove(); return; }
  const c = sp.credit;
  const amount = el("input", { id: "setup-credit", inputmode: "decimal", placeholder: "100", autocomplete: "off" });
  const problem = el("p", { class: "err", role: "alert" });
  const set = async (value) => {
    try {
      chat.spending = await api("/api/chat/spending", { method: "POST", body: JSON.stringify({ provider: service, amount: value }) });
      renderSpending(box, service);
      renderChatState();
    } catch (e) { problem.textContent = e.message; }
  };
  box.replaceChildren(
    el("h3", {}, "Spending and credit"),
    row("Used by this chat this month", usd(sp.spent_this_month)),
    row("Used by this chat in all", usd(sp.spent)),
    c ? row(`Left of ${usd(c.amount)} entered on ${new Date(c.set_at * 1000).toLocaleDateString(undefined, { day: "numeric", month: "long" })}`, usd(c.left)) : "",
    el("form", { onsubmit: (e) => {
      e.preventDefault();
      const n = Number(amount.value.trim().replace(/^\$/, "").replaceAll(",", ""));
      if (!amount.value.trim() || !Number.isFinite(n)) { problem.textContent = "Enter an amount in US dollars, such as 100"; return; }
      set(n);
    } },
      el("label", {}, c ? "Credit on your account now, if it has changed (US$)" : "Credit on your account now (US$)",
        el("div", { class: "credit-row" }, amount, el("button", { type: "submit" }, c ? "Update" : "Count down from this"), c ? el("button", { type: "button", onclick: () => set(null) }, "Clear") : ""))),
    problem,
    el("p", { class: "muted" }, `These are estimates from ${company}'s published prices. ${company} does not let apps read your balance, and anything else that uses your account is not counted here${service === "openai" ? ", nor are models whose price Kinokiln does not know" : ""}. `,
      el("a", { href: billing, target: "_blank", rel: "noopener noreferrer" }, `See the exact balance at ${company}`)));
}

async function setChat(open) {
  if (open) setActivity(false);
  $("#chat").hidden = !open;
  $("#chat-open").setAttribute("aria-expanded", String(open));
  document.body.classList.toggle("with-chat", open);
  prefs.chat = open;
  savePrefs();
  if (!open) return;
  chat.settings ??= await api("/api/chat/settings");
  showSetup(!chat.settings.ready);
  if (chat.id && !chat.es) followEvents();
  if (!chat.setup) refreshSpending();
  if (!chat.setup) $("#chat-text").focus();
}

const caretToEnd = (box) => { box.focus(); box.setSelectionRange(box.value.length, box.value.length); };

// Put the start of a request in the chat, with what it is about, for the person to finish.
// Before the chat is set up, it waits there.
async function tellChat(text, assetId = "") {
  if (assetId && !chat.attached.includes(assetId)) chat.attached.push(assetId);
  renderAttached();
  await setChat(true);
  const box = $("#chat-text");
  box.value = box.value.trim() ? `${box.value.trimEnd()}\n${text}` : text;
  growBox();
  if (chat.setup) toast("Your request will be waiting here once the chat is set up");
  else caretToEnd(box);
}

// The usual things to make: each writes the start of the request in the box.
const STARTERS = [
  ["film", "One-minute film", "Make a one-minute film about "],
  ["study", "Learn from a reel", "Study this reel and plan a new film built the same way, with a new story and new characters. The reel (paste its link, or drop its file on this page): "],
  ["image", "Picture", "Make a picture of "],
  ["video", "Video clip", "Make a short clip of "],
  ["person", "Talking person", "Make a clip of a person looking into the camera and saying: "],
  ["motion", "Animated explainer", "Make an animated video that explains "],
  ["mic", "Voice-over", "Read this aloud in a warm, calm voice: "],
  ["audio", "Music", "Make 30 seconds of music: "],
];
function startWith(text) {
  const box = $("#chat").hidden ? $("#ask-text") : $("#chat-text");
  box.value = text;
  if (box.id === "chat-text") growBox();
  caretToEnd(box);
}

// From the box under the library: a new chat, opened beside it. Before the chat is set up,
// what was written waits in it.
async function askFromLibrary() {
  const text = $("#ask-text").value.trim();
  await setChat(true);
  if (!text) return;
  if (chat.id && !chat.attached.length) openChat("");
  $("#chat-text").value = text;
  $("#ask-text").value = "";
  growBox();
  if (!chat.setup) await sendMessage();
}

// Files dropped on the page go into the library and wait in the chat for what to do with them.
async function addFiles(files) {
  const added = [];
  for (const f of files) {
    toast(`Adding ${f.name}…`);
    try {
      added.push((await api(`/api/assets/upload?name=${encodeURIComponent(f.name)}`, { method: "POST", body: f, headers: { "content-type": "application/octet-stream" } })).asset);
    } catch (e) {
      toast(e.message);
    }
  }
  if (!added.length) return;
  if (chat.running) return toast("Added to the library");
  for (const a of added) if (!chat.attached.includes(a.id)) chat.attached.push(a.id);
  // A video dropped with nothing written is most often one to learn from.
  const written = $("#ask-text").value.trim() || $("#chat-text").value.trim();
  const learn = added.length === 1 && added[0].kind === "video" && !written;
  $("#ask-text").value = "";
  $("#chat-text").value = written;
  await tellChat(learn ? "Study this video and plan a new film built the same way, with a new story and new characters, about " : "");
  toast(added.length === 1 ? "Added. Say what to do with it" : `Added ${plural(added.length, "file")}. Say what to do with them`);
}

// ---- wiring --------------------------------------------------------------------------

$("#starters").replaceChildren(...STARTERS.map(([mark, label, text]) =>
  el("button", { onclick: () => startWith(text) }, icon(mark), label)));
for (const b of document.querySelectorAll(".ai-pick")) b.addEventListener("click", () => attempt(() => openPicks(b)));
$("#ai-menu").addEventListener("keydown", (e) => {
  const step = { ArrowDown: 1, ArrowUp: -1 }[e.key];
  if (!step) return;
  e.preventDefault();
  const all = [...$("#ai-menu").querySelectorAll("button")];
  all[(all.indexOf(document.activeElement) + step + all.length) % all.length].focus();
});
$("#chat-open").prepend(icon("chat"));
$("#ask").prepend(icon("chat"));
$("#ask").addEventListener("submit", (e) => { e.preventDefault(); attempt(askFromLibrary); });

let dragging = 0; // entering a child comes before leaving its parent
const holdsFiles = (e) => e.dataTransfer?.types.includes("Files");
const dropping = (on) => { if (!on) dragging = 0; $("#drop").hidden = !on; };
addEventListener("dragenter", (e) => { if (holdsFiles(e)) { dragging++; dropping(true); } });
addEventListener("dragleave", (e) => { if (holdsFiles(e) && --dragging <= 0) dropping(false); });
addEventListener("dragover", (e) => { if (holdsFiles(e)) e.preventDefault(); });
addEventListener("drop", (e) => {
  if (!holdsFiles(e)) return;
  e.preventDefault();
  dropping(false);
  attempt(() => addFiles([...e.dataTransfer.files]));
});
for (const b of document.querySelectorAll(".add-file")) b.addEventListener("click", () => $("#pick-file").click());
$("#pick-file").addEventListener("change", (e) => { const files = [...e.target.files]; e.target.value = ""; attempt(() => addFiles(files)); });

$("#chat-foot").addEventListener("click", () => { if (chat.settings?.ready) showSetup(true); });
$("#chat-delete").append(icon("trash"));
$("#chat-open").addEventListener("click", () => attempt(() => setChat($("#chat").hidden)));
$("#chat-close").addEventListener("click", () => attempt(() => setChat(false)));
$("#chat-new").addEventListener("click", () => { if (chat.settings?.ready) showSetup(false); newChat(); });
$("#chat-past").addEventListener("click", () => attempt(showHistory));
$("#chat-settings").addEventListener("click", () => { if (chat.settings && (chat.settings.ready || !chat.setup)) showSetup(!chat.setup); });
$("#chat-delete").addEventListener("click", () => attempt(async () => {
  const ok = await confirmWith({ title: "Delete this chat?", text: "The conversation is deleted for good. What was made in it stays in the library.", action: "Delete" });
  if (!ok) return;
  await api(`/api/chats/${chat.id}`, { method: "DELETE" });
  newChat();
}));
$("#chat-stop").addEventListener("click", () => attempt(() => api(`/api/chats/${chat.id}/stop`, { method: "POST" })));
$("#chat-form").addEventListener("submit", (e) => { e.preventDefault(); attempt(sendMessage); });
$("#chat-text").addEventListener("input", growBox);
$("#chat-text").addEventListener("keydown", (e) => {
  // Return sends, unless it is choosing a word in an input method.
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); attempt(sendMessage); }
});

if (prefs.chat) attempt(() => setChat(true));
else api("/api/chat/settings").then((s) => { chat.settings = s; renderPicks(); }).catch(() => {});

// ---- start ---------------------------------------------------------------------------

renderNav();
renderHead();
refreshStatus();
setInterval(refreshStatus, 3000);
setInterval(renderJobs, 30000); // keep relative times fresh
connectEvents();
