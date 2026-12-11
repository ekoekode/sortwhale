"use strict";
// File names are untrusted: they are only ever set as text, never as HTML.
let token = location.hash.slice(1) || sessionStorage.getItem("t") || "";
sessionStorage.setItem("t", token);
history.replaceState(null, "", "/");

const COLORS = { conflict: "#ff4d8d", deleted: "#ff7a6b", duplicate: "#a78bfa", candidate: "#f6c453",
  moved: "#8fb8a8", verified: "#4ade80", private: "#71717a", recode: "#38bdf8", unreviewed: "#d6d6db" };
const still = matchMedia("(prefers-reduced-motion: reduce)").matches;
const $ = id => document.getElementById(id);
let TOP = "sorted"; // the sorted folder, from Settings
let LINK = { template: "", base: "" }; // opens a folder in your file manager, if you set one
const panes = { planned: { path: "", branch: "" }, current: { path: "" }, other: { path: "" } };
const selected = new Map(); // key -> {ids, folder, e, side}
let view = "planned", chart = "sunburst", dragging = null;
let sort = { key: "size", dir: -1 }, focus = "planned", pileCount = -1, turn = 0;
// Per-viewer conveniences only; the page works without them.
const pref = (key, value) => {
  try { if (value === undefined) return localStorage.getItem(key); localStorage.setItem(key, value); } catch (e) { /* ignore */ }
  return null;
};
let levels = Math.min(6, Math.max(1, Number(pref("levels")) || 3));

// A list with a maximum height that scrolls. It shows `page` rows at first and adds the next page
// when you scroll to the end; `more()` can supply rows the server holds (an empty answer ends it).
function windowed(rows, { page = 100, more = null, ...attrs } = {}) {
  const box = h("div", { ...attrs, class: `${attrs.class || ""} windowed`.trim() });
  const end = h("div", { class: "sentinel", "aria-hidden": "true" });
  let shown = 0, busy = false, finished = false;
  const watcher = new IntersectionObserver(entries => { if (entries.some(e => e.isIntersecting)) next(); }, { root: box, rootMargin: "200px" });
  async function next() {
    if (busy || finished) return;
    busy = true;
    let batch = rows.slice(shown, shown + page);
    shown += batch.length;
    if (!batch.length && more) batch = (await more()) || [];
    if (!batch.length) { finished = true; watcher.disconnect(); end.remove(); busy = false; return; }
    end.before(...batch);
    busy = false;
    watcher.unobserve(end); watcher.observe(end); // still in view: ask again
  }
  box.append(...rows.slice(0, page), end);
  shown = Math.min(page, rows.length);
  if (rows.length <= page && !more) { end.remove(); finished = true; } else watcher.observe(end);
  return box;
}

function h(tag, attrs = {}, ...kids) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs)) {
    if (k.startsWith("on")) el[k] = v; else if (v !== false && v != null) el.setAttribute(k, v);
  }
  el.append(...kids.filter(x => x != null));
  return el;
}
// A marked shape's outline is drawn again above everything, so a neighbour never covers part of it,
// and cut to the shape, so it lies inside it.
let rings = 0;
function ringsOn(svg) {
  let layer;
  const watch = new MutationObserver(() => {
    layer?.remove();
    layer = s("g", { class: "rings" });
    for (const el of svg.querySelectorAll(".shape:is(.sel,.on,.lit,.copyat,.selfheld)")) {
      // only the geometry: nothing that looks for chart items may find the copy
      const same = attrs => {
        const made = s(el.tagName, attrs);
        for (const name of ["d", "x", "y", "width", "height", "rx"]) if (el.hasAttribute(name)) made.setAttribute(name, el.getAttribute(name));
        return made;
      };
      const id = `ring${++rings}`, clip = s("clipPath", { id });
      clip.append(same({}));
      const kind = el.classList.contains("selfheld") ? "ring copy dashed" : el.classList.contains("copyat") ? "ring copy" : "ring";
      layer.append(clip, same({ class: kind, "clip-path": `url(#${id})` }));
    }
    svg.append(layer);
    watch.takeRecords(); // our own change
  });
  watch.observe(svg, { subtree: true, childList: true, attributes: true, attributeFilter: ["class", "d", "x", "y", "width", "height"] });
}
const s = (tag, attrs = {}) => {
  const el = document.createElementNS("http://www.w3.org/2000/svg", tag);
  for (const [k, v] of Object.entries(attrs)) el.setAttribute(k, v);
  return el;
};
// Icons: 24px line drawings. Folders and files take the colour of their state.
const ICONS = {
  folder: "M3 7a2 2 0 0 1 2-2h4.5l2 2.5H19a2 2 0 0 1 2 2V17a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2Z",
  open: "M3 17V7a2 2 0 0 1 2-2h4.5l2 2.5H18a2 2 0 0 1 2 2V11M3 18l2.6-6a1.6 1.6 0 0 1 1.5-1H21a1 1 0 0 1 .9 1.4L19.6 18a1.6 1.6 0 0 1-1.5 1H4a1 1 0 0 1-1-1Z",
  file: "M6 3h8l5 5v11a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2ZM14 3v5h5",
  calendar: "M5 5h14a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2ZM3 10h18M8 3v4M16 3v4",
  born: "M5 5h14a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2ZM3 10h18M8 3v4M16 3v4M12 13v5M9.5 15.5h5",
  sliders: "M4 7h9M17 7h3M4 17h3M11 17h9M15 5v4M9 15v4",
  video: "M4 6h11a1 1 0 0 1 1 1v10a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1ZM16 10.5 21 7v10l-5-3.5",
  audio: "M9 18V6l11-2v12M9 18a3 2.5 0 1 1-6 0 3 2.5 0 1 1 6 0ZM20 16a3 2.5 0 1 1-6 0 3 2.5 0 1 1 6 0Z",
  image: "M5 4h14a2 2 0 0 1 2 2v12a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2ZM3 17l5-5 4 4 3-3 6 6M15.5 8.5h.01",
  project: "M12 3 21 8l-9 5-9-5ZM3 12.5l9 5 9-5M3 17l9 5 9-5",
  archive: "M4 4h16v5H4ZM5 9v11h14V9M10 13h4",
  planned: "M12 3a9 9 0 1 0 0 18 9 9 0 1 0 0-18ZM8 12l3 3 5-6",
  current: "M4 5h16v5H4ZM4 14h16v5H4ZM8 7.5h.01M8 16.5h.01",
  both: "M4 4h16v16H4ZM12 4v16",
  candidates: "M12 3l2.2 6.8L21 12l-6.8 2.2L12 21l-2.2-6.8L3 12l6.8-2.2Z",
  changes: "M4 12a8 8 0 1 0 2.6-5.9M4 4v4h4M12 8v4l3 2",
  conflicts: "M12 4 22 20H2ZM12 10v4M12 17h.01",
  apply: "M7 5l12 7-12 7Z",
  index: "M4 12a8 8 0 0 1 14-5.3M20 12a8 8 0 0 1-14 5.3M18 3v4h-4M6 21v-4h4",
  diff: "M5 4v6c0 5 14 3 14 10M19 4v6c0 5-14 3-14 10",
  duplicates: "M9 8h10a1 1 0 0 1 1 1v11a1 1 0 0 1-1 1H9a1 1 0 0 1-1-1V9a1 1 0 0 1 1-1ZM16 8V4a1 1 0 0 0-1-1H5a1 1 0 0 0-1 1v11a1 1 0 0 0 1 1h3",
  moves: "M4 12h15M14 6l6 6-6 6",
  pause: "M8 5v14M16 5v14",
  spark: "M12 3l1.9 5.3L19 10l-5.1 1.7L12 17l-1.9-5.3L5 10l5.1-1.7ZM18 16l.8 2.2L21 19l-2.2.8L18 22l-.8-2.2L15 19l2.2-.8Z",
  clock: "M12 3a9 9 0 1 0 0 18 9 9 0 1 0 0-18ZM12 7v5l3 2",
  play: "M7 5l12 7-12 7Z",
  plus: "M12 5v14M5 12h14",
  pencil: "M4 20l1-4L16.5 4.5a2.1 2.1 0 0 1 3 3L8 19ZM14.5 6.5l3 3",
  branch: "M7 4v16M7 14c6 0 10-2 10-7M17 4.5a2 2 0 1 0 0 4 2 2 0 1 0 0-4Z",
  merge: "M7 4v16M17 20c0-6-5-7-10-9M4 7l3-3 3 3",
  eye: "M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12ZM12 9.5a2.5 2.5 0 1 0 0 5 2.5 2.5 0 1 0 0-5Z",
  check: "M5 12.5l4.5 4.5L19 7.5",
  close: "M6 6l12 12M18 6 6 18",
  wrench: "M14.5 5.5a4 4 0 0 0-5 5L4 16v4h4l5.500-5.500a4 4 0 0 0 5-5L16 12l-4-4Z",
  sunburst: "M12 3a9 9 0 1 0 0 18 9 9 0 1 0 0-18ZM12 8a4 4 0 1 0 0 8 4 4 0 1 0 0-8ZM12 3v5M19.8 16.5 15.5 14M4.2 16.5 8.5 14",
  treemap: "M4 4h16v16H4ZM11 4v16M11 12h9M16 12v8",
  off: "M12 3a9 9 0 1 0 0 18 9 9 0 1 0 0-18ZM5.6 5.6l12.8 12.8",
  bars: "M5 20V11M12 20V4M19 20v-6",
  download: "M12 4v11M7 10.5l5 5 5-5M5 20h14",
  upload: "M12 16V5M7 9.5l5-5 5 5M5 20h14",
  trash: "M4 7h16M9 7V4h6v3M6 7l1 13h10l1-13M10 11v5M14 11v5",
};
const TYPES = {
  video: "mp4 mov mxf avi mkv m4v r3d braw mts", audio: "wav mp3 aif aiff m4a aac flac",
  image: "jpg jpeg png gif tif tiff heic psd cr2 cr3 arw nef dng raw ai svg",
  project: "prproj aep fcpbundle drp logicx ptx", archive: "zip dmg iso pkg rar 7z sparsebundle",
};
const typeOf = name => {
  const ext = name.includes(".") ? name.split(".").pop().toLowerCase() : "";
  return Object.keys(TYPES).find(k => TYPES[k].split(" ").includes(ext)) || "file";
};
function icon(name, color) {
  const svg = s("svg", { class: "ic " + name, viewBox: "0 0 24 24", "aria-hidden": "true" });
  if (color) svg.style.color = color;
  svg.append(s("path", { d: ICONS[name] }));
  return svg;
}
const size = n => { for (const u of ["B", "KB", "MB", "GB"]) { if (n < 999.5) return n.toFixed(0) + " " + u; n /= 1000; } return n.toFixed(1) + " TB"; };
// A chart switch button: just the picture, with its name for the pointer and screen readers.
const CHART_NAMES = { sunburst: "Sunburst", treemap: "Treemap", off: "No chart", diff: "Diff" };
const chartButton = (v, on, onclick) => h("button", { class: "icononly" + (on ? " on" : ""), title: CHART_NAMES[v], "aria-label": CHART_NAMES[v], "aria-pressed": String(on), onclick }, icon(v));
const btn = (label, onclick, cls = "") => h("button", { class: "btn " + cls, onclick }, label);

// One easing loop for everything that is not plain CSS.
function tween(ms, step) {
  if (still) return step(1);
  const start = performance.now();
  const frame = now => {
    const k = Math.min(1, Math.max(0, (now - start) / ms));
    step(1 - Math.pow(1 - k, 4));
    if (k < 1) requestAnimationFrame(frame);
  };
  requestAnimationFrame(frame);
}

let toastTimer;
function say(text, undo, bad) {
  const t = $("toast");
  t.replaceChildren(h("span", {}, text), ...(undo ? [btn("Undo", async () => { t.className = ""; await call("flip", { id: undo }); refresh(); })] : []));
  t.className = bad ? "up bad" : "up";
  clearTimeout(toastTimer);
  toastTimer = setTimeout(() => { t.className = ""; }, 4500);
}

// Only the served-over-the-network setup has a password; one dialog however many requests are waiting.
let signingIn = null;
function login() {
  return signingIn ||= new Promise(done => {
    const d = h("dialog", { class: "login" }), why = h("p", { class: "meta" });
    const field = h("input", { type: "password", autocomplete: "current-password", "aria-label": "Password" });
    d.append(h("h2", {}, "SortWhale"), h("form", { onsubmit: async e => {
      e.preventDefault();
      const r = await fetch("/api/login", { method: "POST", body: JSON.stringify({ password: field.value }) });
      const out = await r.json();
      if (!r.ok) { why.textContent = out.error; return; }
      token = out.token;
      sessionStorage.setItem("t", token);
      d.remove(); signingIn = null; done();
    } }, field, why, h("div", { class: "acts" }, h("button", { class: "btn pri" }, "Sign in"))));
    d.oncancel = e => e.preventDefault();
    document.body.append(d);
    d.showModal();
  });
}

// A card turned into an animated drop-down, folded until opened. Its own heading becomes the button.
function fold(card, open = false) {
  const title = card.querySelector("h2");
  const label = title?.textContent || "More";
  title?.remove();
  const box = h("section", { class: "fold" + (open ? "" : " shut") });
  const head = h("button", { class: "foldhead", type: "button", "aria-expanded": String(open), onclick: () => {
    const now = box.classList.toggle("shut");
    head.setAttribute("aria-expanded", String(!now));
  } }, h("span", {}, label), h("i", {}, "›"));
  box.append(head, h("div", { class: "foldbody" }, h("div", {}, card)));
  return box;
}

// Busy indicators: a thin moving bar when an answer takes a moment, and a note when it takes long.
let waiting = 0, slowTimer = 0, longTimer = 0;
function busy1(on) {
  waiting = Math.max(0, waiting + (on ? 1 : -1));
  const bar = $("busybar") || document.body.appendChild(h("div", { id: "busybar", hidden: true }, h("i")));
  const note = $("slownote") || document.body.appendChild(h("div", { id: "slownote", hidden: true }, h("span", { class: "dots" }, h("i"), h("i"), h("i")), h("b", {}, "The server is busy, still working")));
  clearTimeout(slowTimer); clearTimeout(longTimer);
  if (waiting) {
    slowTimer = setTimeout(() => { bar.hidden = false; }, 400);
    longTimer = setTimeout(() => { note.hidden = false; }, 4000);
  } else { bar.hidden = true; note.hidden = true; }
}

// While the server does its start-up work the page says so, in a small panel that leaves the page usable.
function preparing(info) {
  let card = $("preparing");
  if (!card) {
    card = h("div", { id: "preparing" }, h("b", { class: "ptitle" }), h("div", { class: "pbar" }, h("i")), h("ol", { class: "psteps" }), h("p", { class: "meta pnow" }));
    document.body.append(card);
  }
  const { steps, step, stage, failed } = info;
  card.classList.toggle("failed", !!failed);
  card.querySelector(".ptitle").textContent = failed ? "The index could not be opened" : "Getting your index ready";
  if (steps) {
    card.dataset.steps = JSON.stringify(steps);
    card.querySelector(".pbar i").style.width = `${Math.round(100 * step / steps.length + 100 / steps.length / 2)}%`;
    card.querySelector(".psteps").replaceChildren(...steps.map((t, i) => h("li", { class: i < step ? "done" : i === step ? "now" : "" }, h("i"), t)));
  }
  card.querySelector(".pnow").textContent = stage || "";
}

// Questions that only read: while one is on its way, asking it again shares the answer.
const READS = new Set(["summary", "tool_tree", "index", "list", "moves", "years", "media_summary", "recode_list", "branches", "deletions", "project_dates", "protected", "spare", "keeper_rules", "rules_preview", "like_preview", "only_here", "leftovers", "folder_sets", "duplicates", "conflicts", "folders", "projects", "search", "tags", "info", "history", "changes", "tiers", "pile", "diff", "compare", "sides", "stats", "tool", "tool_media", "tool_moves", "tool_projects", "lit", "copies"]);
const flying = new Map();
function call(route, args = {}) {
  if (!READS.has(route) || args.action) return ask1(route, args); // a branch action changes things
  const key = route + " " + JSON.stringify(args);
  if (!flying.has(key)) flying.set(key, ask1(route, args).finally(() => flying.delete(key)));
  return flying.get(key);
}

// Answers held in memory only (file names are private), each with the version it came from. The
// server is still asked every time, and says "same" when the one held still stands.
const held = new Map();
let heldSize = 0;
function hold(key, version, text) {
  heldSize -= held.get(key)?.text.length || 0;
  held.delete(key);
  held.set(key, { version, text });
  heldSize += text.length;
  for (const [old, was] of held) {
    if (held.size <= 80 && heldSize <= 20e6) break;
    held.delete(old);
    heldSize -= was.text.length;
  }
}

let pageBuild = null;
// Nothing was saved because two files would end up at one path. Resolves to the choice, or null.
function askClash(clash, { note = "Nothing has changed yet.", skip = "Skip these", cancel = "Undo all", title = "would collide" } = {}) {
  const d = $("ask");
  return new Promise(done => {
    const finish = v => { d.close(); done(v); };
    const first = clash.paths[0] || "";
    d.replaceChildren(...[h("h2", {}, `${clash.count.toLocaleString()} file${clash.count === 1 ? "" : "s"} ${title}`),
      h("p", { class: "meta clashat" }, `${first}${clash.count > 1 ? ` and ${(clash.count - 1).toLocaleString()} more` : ""} would share a name. ${note}`),
      clash.rename ? h("ul", { class: "clashlist" }, ...clash.renames.map(([from, to]) => h("li", { title: from }, h("span", {}, from.split("/").pop()), h("b", {}, `→ ${to}`))),
        clash.count > clash.renames.length ? h("li", { class: "meta" }, `${(clash.count - clash.renames.length).toLocaleString()} more, numbered the same way`) : null)
        : clash.skip ? h("p", { class: "meta clashat" }, "Files inside an editing project keep their names, so renaming is not offered.") : null,
      h("div", { class: "acts" }, clash.rename ? h("button", { class: "btn pri", onclick: () => finish("rename") }, "Rename") : null,
        clash.skip ? h("button", { class: "btn", onclick: () => finish("skip") }, skip) : null,
        h("button", { class: "btn", onclick: () => finish(null) }, cancel))].filter(Boolean));
    d.oncancel = () => done(null);
    d.showModal();
  });
}

async function ask1(route, args = {}) {
  let body = JSON.stringify(args);
  const key = route + " " + body;
  let had = held.get(key);
  const send = () => fetch("/api/" + route, { method: "POST", headers: { "X-Token": token, ...(had ? { "X-Have": had.version } : {}) }, body });
  busy1(true);
  try {
    for (;;) {
      let r = await send();
      if (r.status === 401) { held.clear(); heldSize = 0; had = null; await login(); r = await send(); }
      // the server was updated under this tab: its old code would not know the new answers
      const built = r.headers.get("X-Build");
      if (built && pageBuild && built !== pageBuild) { location.reload(); await new Promise(() => {}); }
      pageBuild ||= built;
      const text = r.headers.get("X-Same") && had ? had.text : await r.text();
      const out = JSON.parse(text); // a fresh copy each time: callers change what they get
      if (r.ok && r.headers.get("X-Version")) hold(key, r.headers.get("X-Version"), text);
      if (r.ok && out?.preparing) {
        preparing(out);
        if (out.failed) throw new Error(out.stage);
        await new Promise(go => setTimeout(go, 1500));
        continue;
      }
      if (!r.ok && /^(Starting|Backing up|Opening the index|Updating the tables|Rebuilding the folder tree|Counting files|Reading years|Looking for hardware|Building new lookups|Getting ready)/.test(out?.error || "")) {
        $("preparing") && ($("preparing").querySelector(".pnow").textContent = out.error);
        await new Promise(go => setTimeout(go, 1500));
        continue;
      }
      $("preparing")?.remove();
      if (r.status === 409 && out.clash) {
        const choice = await askClash(out.clash);
        if (!choice) { say("Nothing changed"); throw new Error("Nothing changed"); }
        body = JSON.stringify({ ...args, on_clash: choice });
        continue;
      }
      if (!r.ok) { say(out.error, null, true); throw new Error(out.error); }
      return out;
    }
  } finally { busy1(false); }
}

// Animated replacement for prompt() and confirm().
function ask(title, { input = true, ok = "Apply", value = "", password = false } = {}) {
  const d = $("ask");
  const field = input ? h("input", { type: password ? "password" : "text", autocomplete: password ? "current-password" : "off" }) : null;
  if (field) field.value = value;
  return new Promise(done => {
    const finish = v => { d.close(); done(v); };
    d.replaceChildren(h("h2", {}, title), h("form", { onsubmit: e => { e.preventDefault(); finish(input ? field.value : true); } },
      field, h("div", { class: "acts" }, h("button", { type: "button", class: "btn", onclick: () => finish(null) }, "Cancel"),
        h("button", { class: "btn pri" }, ok))));
    d.oncancel = () => done(null);
    d.showModal();
    field?.focus();
  });
}
