"use strict";
// ---------- inspector ----------
const card = (...kids) => h("div", { class: "card" }, ...kids);
const kv = (k, v) => h("div", { class: "kv" }, h("span", {}, k), h("span", { title: v }, v)); // full text on hover

async function inspect() {
  const box = $("inspector"), list = [...selected.values()], mine = inspect.turn = (inspect.turn || 0) + 1;
  if (!list.length) {
    box.replaceChildren(card(h("span", { class: "tag" }, "Key"), h("div", { class: "chips" }, ...Object.entries(COLORS).map(([k, c]) => h("span", { class: "chip", style: `--c:${c}` }, k)))));
    return;
  }
  const one = list.length === 1 && list[0].e;
  const total = sizeOf(list);
  const nodes = [card(h("h2", { title: one ? one.name : "" }, one ? one.name : `${list.length} items`), h("div", { class: "big" }, size(total)),
    one ? h("div", { class: "meta", title: one.path }, one.path) : null,
    one ? h("div", { class: "chips" }, ...chips(one.flags)) : null)];
  if (one && one.children?.length) nodes.push(card(h("span", { class: "tag" }, "Largest"),
    ...one.children.slice(0, 5).map(c => kv(c.name, size(c.size)))));
  if (list.length === 1 && list[0].ids?.length && one?.kind !== "dir") {
    const [info] = await call("info", { ids: list[0].ids.slice(0, 1) });
    if (mine !== inspect.turn) return;
    nodes.push(card(kv("Now", info.path), kv("Planned", info.planned),
      info.suggested && info.suggested !== info.planned ? kv("Suggested", info.suggested) : null,
      info.projects.length ? kv("Projects", info.projects.join(", ")) : null,
      kv("Created", date(info.born) || "unknown"), kv("Modified", date(info.mtime)),
      info.categories.length ? kv("Flags", info.categories.join(", ")) : null,
      info.score ? kv("Score", info.score) : null, info.reason ? kv("Why", info.reason) : null,
      info.locked ? kv("Claude", "locked") : null));
  }
  box.replaceChildren(...nodes);
}

// ---------- charts ----------
function treemapLayout(items, x, y, w, ht, out) {
  if (!items.length) return out;
  if (items.length === 1) { out.push({ e: items[0], g: [x, y, w, ht] }); return out; }
  const total = items.reduce((a, e) => a + e.size, 0);
  let sum = 0, i = 0;
  while (i < items.length - 1 && sum + items[i].size / 2 < total / 2) sum += items[i++].size;
  if (!i) sum = items[i++].size;
  const part = sum / total, a = items.slice(0, i), b = items.slice(i);
  if (w > ht) { treemapLayout(a, x, y, w * part, ht, out); treemapLayout(b, x + w * part, y, w * (1 - part), ht, out); }
  else { treemapLayout(a, x, y, w, ht * part, out); treemapLayout(b, x, y + ht * part, w, ht * (1 - part), out); }
  return out;
}
// Nested tiles: a folder keeps a title strip and shows what is inside it.
function nested(items, x, y, w, ht, depth, out) {
  for (const { e, g } of treemapLayout(items, x, y, w, ht, [])) {
    out.push({ e, g, depth });
    const kids = (e.children || []).filter(c => c.size).slice(0, 60);
    if (depth < levels - 1 && kids.length && g[2] > 50 && g[3] > 46) nested(kids, g[0] + 4, g[1] + 21, g[2] - 8, g[3] - 25, depth + 1, out);
  }
  return out;
}
function sunburstLayout(folder) {
  const out = [], inner = 62, thick = 108 / levels; // rings share the same outer radius
  // Wedges too thin to see or click are gathered into one, with whatever the server did not list.
  const ring = (items, of, from, span, depth) => {
    const r0 = inner + depth * thick, r1 = r0 + thick - 2, thinnest = 2.5 / r1;
    const angle = e => Math.min(span * e.size / of.size, Math.PI * 1.9999);
    const shown = items.filter(e => angle(e) >= thinnest), small = items.filter(e => angle(e) < thinnest);
    if (small.length === 1) shown.push(small.pop());
    const sum = (list, key) => list.reduce((a, e) => a + e[key], 0);
    const unlisted = Math.max(0, of.size - sum(items, "size"));
    const rest = sum(small, "size") + unlisted;
    if (rest > 0) {
      const count = sum(small, "count") + (unlisted ? Math.max(0, (of.count || 0) - sum(items, "count")) : 0);
      shown.push({ small: true, name: count ? `${count.toLocaleString()} files in small items` : "small items", kind: "dir",
        path: `${of.path || ""}\u0000small`, of: depth ? of.path : null, ids: [], size: rest, count, flags: {} });
    }
    let a = from;
    for (const e of shown) {
      const da = angle(e);
      out.push({ e, g: [a, a + da, r0, r1], depth });
      if (depth < levels - 1 && e.children && da > .03) ring(e.children.filter(c => c.size), e, a, da, depth + 1);
      a += da;
    }
  };
  if (folder.size) ring(folder.children.filter(c => c.size), folder, -Math.PI / 2, Math.PI * 2, 0);
  return out;
}
function arc([a, b, r0, r1]) {
  const p = (r, t) => `${300 + r * Math.cos(t)} ${170 + r * Math.sin(t)}`;
  const big = b - a > Math.PI ? 1 : 0;
  return `M${p(r1, a)} A${r1} ${r1} 0 ${big} 1 ${p(r1, b)} L${p(r0, b)} A${r0} ${r0} 0 ${big} 0 ${p(r0, a)}Z`;
}
function tipFor(el, e, folder) {
  const tip = $("tip");
  el.onpointermove = ev => {
    tip.textContent = `${e.name}\n${size(e.size)} · ${percent(e.size, folder.size)} of ${folder.name || "archive"}\n${e.count} file${e.count === 1 ? "" : "s"}`;
    tip.style.opacity = 1;
    tip.style.transform = `translate(${Math.min(ev.clientX + 14, innerWidth - 330)}px, ${ev.clientY + 16}px)`;
  };
  el.onpointerleave = () => { tip.style.opacity = 0; };
}
const up = side => { const path = panes[side].path; if (path) open(side, path.split("/").slice(0, -1).join("/")); };

// Shapes are kept by key so that they glide from where they were to where they belong.
// The charts only: in a plan, files marked for deletion are gathered in _deleted, or left out when
// the pane's box is unticked. The original files are shown as they are.
const showsDeleted = side => pref("showdel-" + side) !== "0";
function withDeleted(folder, show) {
  const gone = [];
  const strip = e => {
    const lost = e.flags.dsize || (e.kind !== "dir" && e.flags.deleted ? e.size : 0);
    if (e.flags.deleted && lost >= e.size) { gone.push(e); return null; }
    const size = e.size - lost;
    return size > 0 || !lost ? { ...e, size, children: e.children?.map(strip).filter(Boolean) } : null;
  };
  const children = folder.children.map(strip).filter(Boolean);
  const total = folder.flags.dsize || 0;
  if (show && total) {
    const fake = (e, i) => ({ ...e, virtual: true, path: `\u0000${i}|${e.path}`, ids: [], children: undefined });
    const inside = gone.sort((a, b) => b.size - a.size).slice(0, 60).map(fake);
    const rest = total - inside.reduce((a, e) => a + e.size, 0);
    if (rest > 0) inside.push({ virtual: true, name: "more deleted files", kind: "dir", path: "\u0000rest", ids: [], size: rest, count: 0, flags: { deleted: 1 } });
    children.push({ virtual: true, name: "_deleted", kind: "dir", path: "\u0000_deleted", ids: [], size: total,
      count: folder.flags.deleted || 0, flags: { deleted: 1 }, children: inside });
  }
  return { ...folder, children, size: children.reduce((a, e) => a + e.size, 0) };
}
function drawChart(side, whole) {
  const folder = kindOf(side) === "planned" ? withDeleted(whole, showsDeleted(side)) : whole;
  const p = panes[side], flat = chart === "treemap";
  if (p.drawn !== chart) {
    p.svg.replaceChildren(); p.shapes = new Map(); p.drawn = chart;
    p.layer = s("g"); p.svg.append(p.layer);
    if (!flat) {
      const hub = s("circle", { class: "hub", cx: 300, cy: 170, r: 56 });
      hub.onclick = () => up(side);
      const arrow = s("text", { class: "up", x: 300, y: 178, "text-anchor": "middle" }); arrow.textContent = "↑";
      p.svg.append(hub, arrow);
    }
  }
  const width = flat ? p.svg.clientWidth - 28 || 600 : 600, height = flat ? p.svg.clientHeight - 20 || 340 : 340;
  p.svg.setAttribute("viewBox", `0 0 ${width} ${height}`);
  const layout = flat ? nested(folder.children.filter(c => c.size).slice(0, 100), 0, 0, width, height, 0, []) : sunburstLayout(folder);
  const paint = (it, g) => {
    if (flat) {
      for (const [k, v] of [["x", g[0]], ["y", g[1]], ["width", Math.max(0, g[2])], ["height", Math.max(0, g[3])]]) it.el.setAttribute(k, v);
      it.label.setAttribute("x", g[0] + 26); it.label.setAttribute("y", g[1] + 15);
      it.mark.setAttribute("transform", `translate(${g[0] + 6} ${g[1] + 3}) scale(.667)`);
    } else it.el.setAttribute("d", arc(g));
    it.g = g;
  };
  const next = new Map();
  for (const { e, g, depth } of layout) {
    const key = keyOf(side, e);
    let it = p.shapes.get(key);
    if (!it) {
      it = { el: s(flat ? "rect" : "path", { class: "shape" }), label: s("text"), mark: s("path", { class: "mark" }) };
      if (flat) it.el.setAttribute("rx", 7);
      it.el.dataset.key = key;
      it.g = flat ? (p.from || [g[0] + g[2] / 2, g[1] + g[3] / 2, 0, 0]) : p.shapes.size ? [g[0], g[1], g[2], g[2]] : [-Math.PI / 2, -Math.PI / 2, g[2], g[3]];
      paint(it, it.g);
    }
    p.layer.append(it.el, it.mark, it.label); // parents first, so children sit on top
    // Folders are containers, so they sit back; files carry the space and stay bright.
    const folderTile = e.kind === "dir";
    it.el.style.fill = e.small ? "#55555f" : folderTile ? `color-mix(in srgb, ${COLORS[state(e)]} ${Math.min(52, 34 + depth * 6)}%, #161618)` : COLORS[state(e)];
    // an outline wider than the wedge would hide its colour
    it.el.classList.toggle("thin", !flat && (g[1] - g[0]) * g[3] < 5);
    it.mark.classList.toggle("light", folderTile);
    it.label.classList.toggle("light", folderTile);
    const roomy = flat && g[2] > 24 && g[3] > 20;
    it.mark.setAttribute("d", roomy ? ICONS[e.kind === "dir" ? "folder" : typeOf(e.name)] : "");
    it.label.textContent = roomy && g[2] > 52 ? e.name.slice(0, Math.floor((g[2] - 30) / 7)) : "";
    if (e.virtual) { it.el.onclick = () => { $("tip").style.opacity = 0; go("pile"); }; it.el.oncontextmenu = it.el.onpointerdown = null; delete it.el.dataset.key; }
    else if (e.small) {
      it.el.onclick = e.of ? () => { $("tip").style.opacity = 0; open(side, e.of); } : null;
      it.el.oncontextmenu = it.el.onpointerdown = null;
      delete it.el.dataset.key;
    }
    else if (readOnly(side)) { it.el.onclick = it.el.oncontextmenu = it.el.onpointerdown = null; delete it.el.dataset.key; }
    else { selectable(it.el, key, itemOf(side, e)); chartDrag(it.el, side, e); }
    it.el.ondblclick = e.virtual || e.small ? null : () => { $("tip").style.opacity = 0; if (e.kind === "dir") open(side, e.path, flat ? it.g : null); else preview(e.ids[0]); };
    tipFor(it.el, e, folder);
    next.set(key, it);
    const from = it.g.slice(), run = it.run = (it.run || 0) + 1;
    tween(650, k => { if (it.run === run) paint(it, from.map((v, i) => v + (g[i] - v) * k)); });
  }
  for (const [key, it] of p.shapes) if (!next.has(key)) {
    it.el.style.opacity = 0; it.el.style.pointerEvents = "none"; it.label.textContent = ""; it.mark.setAttribute("d", "");
    setTimeout(() => { it.el.remove(); it.label.remove(); it.mark.remove(); }, 320);
  }
  p.shapes = next;
  p.from = null;
}

// ---------- file table ----------
function row(side, e, largest) {
  const key = keyOf(side, e), color = COLORS[state(e)];
  const el = h("div", { class: "row cols", draggable: "true", tabindex: "-1", role: "option" });
  if (!readOnly(side)) selectable(el, key, itemOf(side, e));
  else el.draggable = false;
  el.ondblclick = () => e.kind === "dir" ? open(side, e.path) : preview(e.ids[0]);
  el.ondragstart = ev => {
    if (!selected.has(key)) pick(el);
    ev.dataTransfer.setData("text/plain", e.name);
    dragging = [...selected.values()];
  };
  el.ondragend = () => { dragging = null; };
  if (kindOf(side) === "planned" && e.kind === "dir" && !readOnly(side)) dropTarget(el, moveInto(e.path));
  el.append(h("span", { class: "name" }, icon(e.kind === "dir" ? "folder" : typeOf(e.name), color), e.label || e.name, ...projectChips(e.projects), ...recodeChips(e)),
    h("span", { class: "meta" }, size(e.size)), h("span", { class: "meta" }, e.kind === "dir" ? String(e.count) : kind(e)),
    h("span", { class: "meta" }, date(e.mtime)), h("span", { class: "meta" }, date(e.born) || "—"),
    h("span", { class: "share", style: `background:${color};width:${100 * e.size / (largest || 1)}%` }));
  return el;
}

const TYPE_NAMES = { video: "Video", audio: "Audio", image: "Images", project: "Projects", archive: "Archives", file: "Other" };
let grouping = pref("group") || "";
function groupName(e, mode) {
  if (mode === "type") return e.kind === "dir" ? "Folders" : TYPE_NAMES[typeOf(e.name)];
  if (!e.mtime) return "Undated";
  const d = new Date(e.mtime * 1000);
  return mode === "year" ? String(d.getFullYear()) : `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}`;
}
// A section header selects its whole group.
function section(name, rows, total) {
  const head = h("button", { class: "section" }, h("span", {}, name), h("small", {}, `${rows.length} · ${size(total)}`));
  head.onclick = ev => {
    ev.stopPropagation();
    if (!ev.metaKey && !ev.ctrlKey && !ev.shiftKey) selected.clear();
    for (const r of rows) selected.set(r.dataset.key, r.item);
    mark();
  };
  return head;
}

// Rows slide from their old position; new ones rise in one after another.
function drawList(side) {
  const p = panes[side], list = p.list, folder = p.table;
  const needle = filtering("pane-" + side);
  const natural = sort.key === "name" ? 1 : -1;
  const entries = sort.dir === natural ? folder.children : folder.children.slice().reverse();
  const largest = Math.max(0, ...entries.map(e => e.size));
  const before = new Map([...list.children].map(el => [el.dataset.key, el.getBoundingClientRect().top]));
  let rows = entries.map(e => row(side, e, largest));
  if (grouping) {
    const groups = new Map();
    entries.forEach((e, i) => {
      const name = groupName(e, grouping);
      if (!groups.has(name)) groups.set(name, { rows: [], total: 0 });
      groups.get(name).rows.push(rows[i]); groups.get(name).total += e.size;
    });
    rows = [...groups].sort(([a], [b]) => a.localeCompare(b)).flatMap(([name, g]) => [section(name, g.rows, g.total), ...g.rows]);
  }
  if (folder.hidden) rows.push(h("p", { class: "meta" }, `${folder.hidden.toLocaleString()} more. Search to narrow.`));
  if (!rows.length) rows.push(h("p", { class: "meta" }, needle ? "No matches" : "Empty"));
  list.replaceChildren(...rows);
  if (still) return;
  rows.forEach((el, i) => {
    const was = el.dataset.key && before.get(el.dataset.key);
    if (was === undefined) el.animate([{ opacity: 0, transform: "translateY(16px) scale(.98)" }, { opacity: 1, transform: "none" }],
      { duration: 450, delay: Math.min(i, 12) * 30, easing: "cubic-bezier(.2,.8,.2,1)", fill: "backwards" });
    else if (was) {
      const dy = was - el.getBoundingClientRect().top;
      if (dy) el.animate([{ transform: `translateY(${dy}px)` }, { transform: "none" }], { duration: 450, easing: "cubic-bezier(.2,.8,.2,1)" });
    }
  });
}

// ---------- panes ----------
// Every pane picks what it shows: the original files or a branch. "" is the original.
let bothSides = ["current", "planned"];
const SLOTS = ["current", "planned", "other"];
function branchOf(side) {
  const picked_ = panes[side].branch;
  if (picked_ === "" || picked_ && BRANCHES.branches.some(b => b.name === picked_)) return side === "planned" && picked_ ? BRANCHES.current : picked_;
  if (side === "current") return "";
  return side === "other" && BRANCHES.branches.find(b => b.name !== BRANCHES.current)?.name || BRANCHES.current;
}
const kindOf = side => branchOf(side) ? "planned" : "current";
// Another branch can be looked at but not edited: edits always go to the open one.
const readOnly = side => { const b = branchOf(side); return !!b && b !== BRANCHES.current; };
const branchOptions = value => BRANCHES.branches.map(b => h("option", { value: b.name, selected: b.name === value ? "" : null },
  b.plan ? `\u2003⎇ ${b.name}` + (b.changes ? ` (${b.changes})` : "") : b.name));
const lineOf = name => BRANCHES.branches.find(b => b.name === name);
const newOptions = () => [h("option", { value: "+" }, "+ New branch…"), h("option", { value: "++" }, "+ New plan…")];
// A branch starts from the plan you are in; a plan copies what the pane shows (Original starts fresh).
async function newLine(value, source = BRANCHES.current) {
  const plan = value === "++";
  const name = await ask(plan ? source ? `Name the new plan (copies ${source})` : "Name the new plan" : `Name the new branch of ${BRANCHES.plan}`, { ok: "Create" });
  if (!name) return null;
  await branch(plan ? "plan" : "create", { name, source });
  return BRANCHES.current;
}
async function renameLine(name) {
  const to = await ask(`Rename “${name}”`, { ok: "Rename", value: name });
  if (to && to !== name) { await branch("rename", { name, to }); show(); }
}
async function copyPlan(name) {
  const to = await ask(`Name the copy of “${name}”`, { ok: "Duplicate", value: `${name} copy`.slice(0, 40) });
  if (to) { await branch("plan", { name: to, source: name }); show(); }
}
async function mergeBranch(name, ids, take) {
  const out = await branch("merge", { name, ids, take });
  say(`${plural(out.changes, "change")} merged into ${out.plan}${out.conflicts ? `, ${plural(out.conflicts, "conflict")} left on ${name}` : ""}`, out.change_set);
  return out;
}
function paneHeading(side) {
  const shown = branchOf(side), info = lineOf(shown);
  const pick = h("select", { "aria-label": "Plan or branch in this pane", onchange: async ev => {
    let value = ev.target.value;
    if (value.startsWith("+")) { value = await newLine(value, shown); if (value === null) return show(); }
    // The planned pane is the one you edit, so picking a branch there opens it.
    else if (side === "planned" && value && value !== BRANCHES.current) await branch("switch", { name: value });
    panes[side].branch = side === "planned" && value ? undefined : value;
    clearSelection(); show();
  } }, h("option", { value: "", selected: shown ? null : "" }, "Original"), ...branchOptions(shown), ...newOptions());
  const small = (label, title, onclick) => h("button", { class: "btn", title, "aria-label": title, onclick }, label);
  const count = view === "both" ? bothSides.length : 1;
  // A pill that is lit while the pane shows its _deleted block.
  const deleted = shown ? h("button", { class: "pill", "aria-pressed": String(showsDeleted(side)), title: "Show files marked for deletion in the chart", onclick: ev => {
    const on = !showsDeleted(side);
    pref("showdel-" + side, on ? "1" : "0");
    ev.currentTarget.setAttribute("aria-pressed", String(on));
    drawChart(side, panes[side].folder);
  } }, icon("trash"), "Show Deleted") : null;
  return h("div", { class: "bar pick" }, pick,
    info?.plan && info.changes ? h("button", { class: "btn pri", onclick: async () => {
      const out = await mergeBranch(shown);
      panes[side].branch = side === "planned" ? undefined : out.plan;
      show();
    } }, `Merge into ${info.plan}`) : null,
    count < SLOTS.length ? small("+", "Add a second pane beside this one", () => {
      if (view !== "both") { bothSides = ["current", "planned"]; return go("both"); }
      const free = SLOTS.find(x => !bothSides.includes(x));
      bothSides = SLOTS.filter(x => x === free || bothSides.includes(x));
      clearSelection(); show();
    }) : null,
    count > 1 ? small("×", "Close this pane", () => { bothSides = bothSides.filter(x => x !== side); focus = bothSides[0]; clearSelection(); show(); }) : null,
    readOnly(side) ? h("span", { class: "meta" }, "view only") : null,
    deleted);
}
const STATS = [["size", "Size", "duplicate"], ["count", "Files", "moved"], ["moved", "To move", "verified"],
  ["candidate", "Candidates", "candidate"], ["deleted", "Marked", "deleted"]];

function countTo(el, value, format) {
  const from = el.value || 0;
  el.value = value;
  tween(800, k => { el.textContent = format(from + (value - from) * k); });
}

// What is already known of a folder, so it can be shown before the server answers.
const seenAs = (side, path) => JSON.stringify([kindOf(side), branchOf(side) || null, path, levels]);
function known(side, path) {
  const p = panes[side];
  const within = e => e.path === path && e.kind === "dir" ? e
    : (e.children || []).reduce((found, c) => found || (c.kind === "dir" && (path === c.path || path.startsWith(c.path + "/")) ? within(c) : null), null);
  return p.seen?.get(seenAs(side, path)) || (p.folder && within(p.folder));
}
// Move to the folder at once; the rings further out arrive with the server's answer.
function ahead(side, path) {
  const p = panes[side], have = known(side, path);
  p.chartBox.classList.add("waiting");
  p.list.classList.add("waiting");
  heading(side, have || { path, name: path.split("/").pop(), flags: {} });
  if (have) { p.folder = have; p.size = have.size; }
  drawChart(side, have?.children ? have : { path, name: "", size: 0, flags: {}, children: [] });
}
function heading(side, folder) {
  const p = panes[side];
  p.title.textContent = folder.name || (kindOf(side) === "current" ? "Current archive" : "Planned archive");
  const parts = folder.path ? folder.path.split("/") : [];
  p.up.disabled = !parts.length;
  p.crumbs.replaceChildren(...["root", ...parts].map((name, i) => {
    const path = parts.slice(0, i).join("/");
    const b = h("button", { onclick: () => open(side, path) }, name);
    if (kindOf(side) === "planned" && !readOnly(side)) dropTarget(b, moveInto(path));
    return b;
  }));
  STATS.forEach(([key], i) => countTo(p.stats[i], key in folder ? folder[key] : folder.flags[key] || 0,
    key === "size" ? size : n => Math.round(n).toLocaleString()));
}
async function drawPane(side) {
  const p = panes[side];
  const run = p.run = (p.run || 0) + 1;
  const from = { side: kindOf(side), branch: branchOf(side) || null };
  const done = () => { p.chartBox.classList.remove("waiting"); p.list.classList.remove("waiting"); };
  const [folder, table] = await Promise.all([
    call("list", { ...from, path: p.path, depth: levels }),
    filtering("pane-" + side) ? call("search", { ...from, path: p.path, filter: criteria("pane-" + side), sort: sort.key })
      : call("list", { ...from, path: p.path, depth: 2, sort: sort.key })])
    .catch(error => { if (run === p.run) done(); throw error; });
  if (run !== p.run || !p.list.isConnected) return;
  done();
  p.path = folder.path; p.folder = folder; p.table = table; p.size = folder.size;
  (p.seen ||= new Map()).set(seenAs(side, folder.path), folder);
  if (p.seen.size > 40) p.seen.delete(p.seen.keys().next().value);
  heading(side, folder);
  drawChart(side, folder);
  drawList(side);
}

function buildPane(side) {
  const p = panes[side];
  p.svg = s("svg"); p.shapes = new Map(); p.drawn = null;
  ringsOn(p.svg);
  p.title = h("h1"); p.crumbs = h("div", { class: "crumbs" }); p.list = h("div", { class: "list", "data-list": side, role: "listbox", "aria-multiselectable": "true" });
  p.list.onclick = ev => { if (ev.target === p.list) clearSelection(); };
  // dropping on the empty part of a plan's list moves into the folder it is showing
  if (kindOf(side) === "planned" && !readOnly(side)) dropTarget(p.list, items => moveInto(p.path)(items));
  p.stats = STATS.map(() => h("strong"));
  const stats = view === "both" ? [0] : [0, 1, 2, 3, 4];
  const chartBox = p.chartBox = h("div", { class: "chart" }); chartBox.append(p.svg);
  const column = (key, label) => h("button", { class: sort.key === key ? "on" : null, onclick: () => {
    sort = { key, dir: sort.key === key ? -sort.dir : key === "name" ? 1 : -1 };
    show();
  } }, label + (sort.key === key ? (sort.dir > 0 ? " ↑" : " ↓") : ""));
  return h("section", { class: "pane" },
    h("div", { class: "phead" }, paneHeading(side), h("div", {}, p.title, h("div", { class: "trail" }, p.up = h("button", { class: "upbtn", title: "Up one folder (⌘↑)", "aria-label": "Up one folder", onclick: () => up(side) }, "‹ Up"), p.crumbs)),
      h("div", { class: "stats" }, ...stats.map(i => h("div", { class: "stat", style: `--c:${COLORS[STATS[i][2]]}` }, p.stats[i], STATS[i][1])))),
    chartBox, h("div", { class: "tools" }, filterBar("pane-" + side, () => drawPane(side), { placeholder: "Search" }),
      h("select", { "aria-label": "Group by", onchange: ev => { grouping = ev.target.value; pref("group", grouping); for (const sd of shownSides()) drawList(sd); document.querySelectorAll(".tools>select").forEach(x => { x.value = grouping; }); } },
        ...[["", "No groups"], ["type", "By type"], ["year", "By year"], ["month", "By month"]].map(([v, t]) => h("option", { value: v, selected: v === grouping ? "" : null }, t)))),
    h("div", { class: "cols head" }, column("name", "Name"), column("size", "Size"), column("count", "Files"), column("mtime", "Modified"), column("born", "Created")),
    p.list);
}

function open(side, path, from) {
  const p = panes[side];
  p.path = path;
  p.from = from;
  focus = side;
  clearSelection();
  ahead(side, path);
  drawPane(side);
}
