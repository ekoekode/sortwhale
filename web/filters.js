"use strict";
// ---------- search, filter and sort, shared by every view ----------
const filters = {}, bars = {}; // by view; a bar is kept so typing is never interrupted
let YEARS = [];
let MEDIA = { total: 0, video: [], audio: [], depths: [] }; // what the media details found, to offer as filters
const TYPE_FILTER = [["", "Any type"], ["video", "Video"], ["audio", "Audio"], ["image", "Images"], ["project", "Projects"], ["archive", "Archives"], ["other", "Other"]];
const SIZE_FILTER = [["", "Any size"], ["1000000", "Over 1 MB"], ["100000000", "Over 100 MB"], ["1000000000", "Over 1 GB"], ["10000000000", "Over 10 GB"]];
const criteria = name => { const f = filters[name] || {}; return { q: f.q || "", type: f.type || "", year: f.year || "", min: f.min || "", codec: f.codec || "", dmin: f.dmin || "", dmax: f.dmax || "", bmin: f.bmin || "", bmax: f.bmax || "", from: f.from || "", to: f.to || "", cfrom: f.cfrom || "", cto: f.cto || "", height: f.height || "" }; };
const filtering = name => Object.values(criteria(name)).some(Boolean);
function filterBar(name, redraw, { sorts = [], more = [], files = true, placeholder = "Search name, folder or project" } = {}) {
  if (bars[name]) return bars[name];
  const f = filters[name] ||= {};
  let typing;
  const set = (k, v) => { f[k] = v; if (k === "category") { delete bars[name]; delete f.sort; } clearSelection(); redraw(); };
  const select = (k, options) => h("select", { "aria-label": options[0][1], onchange: ev => set(k, ev.target.value) },
    ...options.map(([v, t]) => h("option", { value: v, selected: (f[k] || "") === v ? "" : null }, t)));
  const search = h("input", { type: "search", placeholder, "aria-label": placeholder, value: f.q || "",
    oninput: ev => { clearTimeout(typing); typing = setTimeout(() => set("q", ev.target.value.trim()), 250); } });
  // One tidy row: search, the main choice, sort. Everything else folds away behind Filter.
  const [main, ...rest] = more;
  const hidden = [...rest.map(([k, options]) => [k, options]),
    ...(files ? [["type", TYPE_FILTER], ["year", [["", "Any year"], ...YEARS.map(y => [y, y])]], ["min", SIZE_FILTER]] : [])];
  // media details: only offered once some have been read
  const mediaOn = files && MEDIA.total > 0;
  const depths = [8, 10, 12, 16, 24, 32];
  const media = mediaOn ? [["codec", [["", "Any codec"], ...MEDIA.video.map(([c, n]) => [c, `${c} (video, ${n.toLocaleString()})`]), ...MEDIA.audio.map(([c, n]) => [c, `${c} (audio, ${n.toLocaleString()})`])]],
    ["depth", [["", "Any bit depth"], ...depths.map(d => [String(d), `${d}-bit`])]],
    ["height", [["", "Any resolution"], ["720", "720p and up"], ["1080", "1080p and up"], ["1440", "1440p and up"], ["2160", "4K and up"]]]] : [];
  const setDepth = v => { f.dmin = f.dmax = v; clearSelection(); redraw(); };
  const bitrate = n => n >= 1000 ? `${(n / 1000).toFixed(n >= 10000 ? 0 : 1)} Mbps` : `${n} kbps`;
    // Bit rate is a two-handled slider that appears only while its button is pressed; closing it removes the filter.
  const slider = (label, min, max, step, text, kLo, kHi) => {
    const lo = h("input", { type: "range", min, max, step, "aria-label": `${label} from` }), hi = h("input", { type: "range", min, max, step, "aria-label": `${label} to` });
    lo.value = f[kLo] || min; hi.value = f[kHi] || max;
    const out = h("output", {});
    const pair = () => [Math.min(+lo.value, +hi.value), Math.max(+lo.value, +hi.value)];
    const draw = () => { const [a, b] = pair(); out.textContent = `${text(a)} to ${text(b)}`; };
    const commit = () => { const [a, b] = pair(); f[kLo] = a > min ? String(a) : ""; f[kHi] = b < max ? String(b) : ""; clearSelection(); redraw(); };
    for (const el of [lo, hi]) { el.oninput = draw; el.onchange = commit; }
    draw();
    return h("div", { class: "rangebox" }, h("span", { class: "meta" }, label), h("div", { class: "dual" }, lo, hi), out);
  };
  const rangeArea = h("div", { class: "rangearea" });
  const rateOn = () => !!(f.bmin || f.bmax || f["open-rate"]);
  const hasRate = mediaOn && MEDIA.bitrate[1] > MEDIA.bitrate[0];
  const rateBtn = hasRate ? h("button", { class: "iconbtn", title: "Bit rate range", "aria-label": "Bit rate range", "aria-pressed": String(rateOn()), onclick: () => {
    if (rateOn()) { f.bmin = f.bmax = ""; f["open-rate"] = false; clearSelection(); redraw(); } else { f["open-rate"] = true; }
    paint();
  } }, icon("sliders")) : null;
  // Dates open a small popup with a calendar and typing fields. Modified and created each have their own.
  const datePop = (kind, label, art, kFrom, kTo, [lowest, highest]) => {
    const on = () => !!(f[kFrom] || f[kTo]);
    const b = h("button", { class: "iconbtn", title: `${label} date range`, "aria-label": `${label} date range`, "aria-haspopup": "dialog", "aria-pressed": String(on()) }, icon(art));
    const input = k => h("input", { type: "date", value: f[k] || "", min: lowest || null, max: highest || null, "aria-label": `${label} ${k === kFrom ? "from" : "to"}`,
      onchange: ev => { f[k] = ev.target.value; b.setAttribute("aria-pressed", String(on())); clearSelection(); redraw(); } });
    const pop = h("div", { class: "datepop", role: "dialog", "aria-label": `${label} date range`, hidden: "" },
      h("strong", {}, `${label} between`), h("div", { class: "row" }, input(kFrom), h("span", {}, "and"), input(kTo)),
      h("div", { class: "row" }, h("button", { class: "btn", onclick: () => { f[kFrom] = f[kTo] = ""; pop.querySelectorAll("input").forEach(i => { i.value = ""; }); b.setAttribute("aria-pressed", "false"); pop.hidden = true; clearSelection(); redraw(); } }, "Clear"),
        h("button", { class: "btn", onclick: () => { pop.hidden = true; } }, "Done")));
    b.onclick = ev => { ev.stopPropagation(); const open = pop.hidden; document.querySelectorAll(".datepop").forEach(p => { p.hidden = true; }); pop.hidden = !open; };
    pop.onclick = ev => ev.stopPropagation();
    return h("span", { class: "datewrap" }, b, pop);
  };
  document.addEventListener("click", () => document.querySelectorAll(".datepop").forEach(p => { p.hidden = true; }));
  const dateBtns = files ? [
    MEDIA.dates?.[0] ? datePop("m", "Modified", "calendar", "from", "to", MEDIA.dates) : datePop("m", "Modified", "calendar", "from", "to", [null, null]),
    datePop("c", "Created", "born", "cfrom", "cto", MEDIA.created || [null, null])] : [];
  const paint = () => {
    rangeArea.replaceChildren(...(rateOn() && hasRate ? [slider("Bit rate", MEDIA.bitrate[0], MEDIA.bitrate[1], Math.max(1, Math.round((MEDIA.bitrate[1] - MEDIA.bitrate[0]) / 400)), bitrate, "bmin", "bmax")] : []));
    rateBtn?.setAttribute("aria-pressed", String(rateOn()));
  };
  paint();
  const shown = [...hidden, ...media.map(([k]) => [k])];
  const drawer = h("div", { class: "drawer" }, ...hidden.map(([k, options]) => select(k, options)),
    ...media.map(([k, options]) => k === "depth"
      ? h("select", { "aria-label": options[0][1], onchange: ev => setDepth(ev.target.value) }, ...options.map(([v, t]) => h("option", { value: v, selected: (f.dmin || "") === v && (f.dmax || "") === v ? "" : null }, t)))
      : select(k, options)),
    h("span", { class: "icons" }, ...[rateBtn, ...dateBtns].filter(Boolean)), rangeArea,
    mediaOn ? null : files ? h("small", { class: "meta" }, "Codec, bit depth and bit rate filters appear after Index reads media details.") : null);
  const toggle = (hidden.length || files) ? btn("", () => { f.open = !f.open; label(); }, "toggle") : null;
  const label = () => {
    if (!toggle) return;
    const n = [...shown, ["dmin"], ["bmin"], ["bmax"], ["from"], ["to"], ["cfrom"], ["cto"]].filter(([k]) => f[k]).length;
    toggle.textContent = n ? `Filter · ${n}` : "Filter";
    toggle.setAttribute("aria-expanded", String(!!f.open));
    drawer.hidden = !f.open;
  };
  drawer.addEventListener("change", () => label());
  label();
  return bars[name] = h("div", { class: "filters" }, search,
    main ? select(...main) : null, sorts.length ? select("sort", sorts) : null, toggle, drawer);
}
const forgetBars = () => { for (const k of Object.keys(bars)) delete bars[k]; };

// ---------- one search, filter and sort for the Files page and the tools ----------
const sf = {}; // by window or tool, so one never carries into another
const sfOf = key => sf[key] ||= {};
const SF_KEYS = ["q", "type", "year", "min", "codec", "dmin", "dmax", "bmin", "bmax", "from", "to", "cfrom", "cto", "height"];
const sfCriteria = key => Object.fromEntries(SF_KEYS.filter(k => sfOf(key)[k]).map(k => [k, sfOf(key)[k]]));
const sfFiltering = key => Object.keys(sfCriteria(key)).length > 0;
const sfOrder = key => { const f = sfOf(key); return [[f.sort, f.dir || 1], [f.then, f.thendir || 1]].filter(x => x[0]); };
const sfArgs = key => ({ ...(sfFiltering(key) ? { filter: sfCriteria(key) } : {}), ...(sfOrder(key).length ? { order: sfOrder(key) } : {}) });
// filters and sorts that are on; the search box is not counted, it can be seen
const sfCount = (key, extra) => Object.keys(sfCriteria(key)).filter(k => k !== "q" && k !== "dmax").length + sfOrder(key).length + (extra?.on() || 0);
const SF_SORTS = { name: "Name", folder: "Folder", size: "Size", files: "File count", modified: "Modified", created: "Created", rate: "Bit rate" };

let sfWin = null;
const sfClose = () => { sfWin?.remove(); sfWin = null; };
addEventListener("keydown", ev => { if (ev.key === "Escape" && sfWin) sfClose(); });

// `extra` is what only this page offers: { rows(): nodes, on(): how many are set, clear() }
function sfBar(key, redraw, options) {
  const { extra } = options, f = sfOf(key), n = sfCount(key, extra);
  let typing;
  const search = h("input", { type: "search", class: "toolsearch", "data-sf": key, placeholder: "Search", "aria-label": `Search ${options.title}`, value: f.q || "", spellcheck: "false" });
  search.oninput = () => {
    clearTimeout(typing);
    typing = setTimeout(async () => {
      f.q = search.value.trim();
      await redraw();
      const next = document.querySelector(`[data-sf="${key}"]`);
      next?.focus(); next?.setSelectionRange(next.value.length, next.value.length);
    }, 300);
  };
  return h("div", { class: "sfbar" }, search,
    h("button", { class: "btn small" + (n ? " pri" : ""), "aria-haspopup": "dialog", onclick: () => sfOpen(key, redraw, options) }, n ? `Sort & filter · ${n}` : "Sort & filter"),
    n || f.q ? btn("Clear", () => { sf[key] = {}; extra?.clear(); sfClose(); redraw(); }, "small") : null);
}

function sfOpen(key, redraw, options) {
  const { title, sorts, extra } = options;
  sfClose();
  const f = sfOf(key);
  const set = (k, v) => { sfOf(key)[k] = v; clearSelection(); redraw(); };
  const select = (k, choices, value = f[k] || "", change = v => set(k, v)) => h("select", { "aria-label": choices[0][1], onchange: ev => change(ev.target.value) },
    ...choices.map(([v, t]) => h("option", { value: v, selected: String(v) === String(value) ? "" : null }, t)));
  const row = (label, ...nodes) => h("div", { class: "sfrow" }, h("span", {}, label), ...nodes);
  const way = k => {
    const b = h("button", { class: "btn small", "aria-label": "Direction" });
    const say_ = () => { b.textContent = (sfOf(key)[k] || 1) > 0 ? "↑ Up" : "↓ Down"; };
    b.onclick = () => { set(k, -(sfOf(key)[k] || 1)); say_(); };
    say_();
    return b;
  };
  const keys = [["", "None"], ...sorts.map(s => [s, SF_SORTS[s]])];
  const date = k => h("input", { type: "date", value: f[k] || "", "aria-label": k, onchange: ev => set(k, ev.target.value) });
  const rate = k => h("input", { type: "number", min: 0, step: 1, placeholder: "Mbps", "aria-label": k, value: f[k] ? f[k] / 1000 : "",
    onchange: ev => set(k, ev.target.value ? String(Math.round(ev.target.value * 1000)) : "") });
  const media = !MEDIA.total ? [h("p", { class: "meta" }, "Codec and bit rate appear once Index has read media details.")] : [
    row("Codec", select("codec", [["", "Any"], ...[...MEDIA.video, ...MEDIA.audio].map(([c]) => [c, c])])),
    row("Bit depth", select("dmin", [["", "Any"], ...[8, 10, 12, 16, 24, 32].map(d => [String(d), `${d}-bit`])], f.dmin || "", v => { sfOf(key).dmax = v; set("dmin", v); })),
    row("Resolution", select("height", [["", "Any"], ["720", "720p and up"], ["1080", "1080p and up"], ["1440", "1440p and up"], ["2160", "4K and up"]])),
    row("Bit rate", rate("bmin"), rate("bmax"))];
  const head = h("header", {}, h("b", {}, `Sort & filter: ${title}`), h("button", { class: "mi", "aria-label": "Close", onclick: sfClose }, icon("close")));
  sfWin = h("div", { class: "sfwin", role: "dialog", "aria-label": `Sort and filter: ${title}` }, head,
    h("div", { class: "sfbody" },
      h("h3", {}, "Sort"), row("By", select("sort", keys), way("dir")), row("Then", select("then", keys), way("thendir")),
      h("h3", {}, "What"), row("Type", select("type", TYPE_FILTER)), row("Size", select("min", SIZE_FILTER)),
      row("Year", select("year", [["", "Any year"], ...YEARS.map(y => [y, y])])),
      row("Modified", date("from"), date("to")), row("Created", date("cfrom"), date("cto")),
      h("h3", {}, "Media"), ...media,
      ...(extra ? [h("h3", {}, "This tool"), ...extra.rows()] : [])));
  document.body.append(sfWin);
  // where it was last left, kept on screen
  const place = (x, y) => {
    sfWin.style.left = Math.max(4, Math.min(x, innerWidth - sfWin.offsetWidth - 4)) + "px";
    sfWin.style.top = Math.max(4, Math.min(y, innerHeight - sfWin.offsetHeight - 4)) + "px";
  };
  const [x, y] = (pref("sfpos") || "").split(",").map(Number);
  place(x || innerWidth - 340, y || 80);
  head.onpointerdown = ev => {
    if (ev.target.closest("button")) return;
    const dx = ev.clientX - sfWin.offsetLeft, dy = ev.clientY - sfWin.offsetTop;
    head.setPointerCapture(ev.pointerId);
    head.onpointermove = move => place(move.clientX - dx, move.clientY - dy);
    head.onpointerup = () => { head.onpointermove = null; pref("sfpos", `${sfWin.offsetLeft},${sfWin.offsetTop}`); };
  };
}
