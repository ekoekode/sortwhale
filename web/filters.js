"use strict";
// ---------- search, filter and sort, shared by every view ----------
const filters = {}, bars = {}; // by view; a bar is kept so typing is never interrupted
let YEARS = [];
const TYPE_FILTER = [["", "Any type"], ["video", "Video"], ["audio", "Audio"], ["image", "Images"], ["project", "Projects"], ["archive", "Archives"], ["other", "Other"]];
const SIZE_FILTER = [["", "Any size"], ["1000000", "Over 1 MB"], ["100000000", "Over 100 MB"], ["1000000000", "Over 1 GB"], ["10000000000", "Over 10 GB"]];
const criteria = name => { const f = filters[name] || {}; return { q: f.q || "", type: f.type || "", year: f.year || "", min: f.min || "" }; };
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
  const drawer = h("div", { class: "drawer" }, ...hidden.map(([k, options]) => select(k, options)));
  const toggle = hidden.length ? btn("", () => { f.open = !f.open; label(); }, "toggle") : null;
  const label = () => {
    if (!toggle) return;
    const n = hidden.filter(([k]) => f[k]).length;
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
