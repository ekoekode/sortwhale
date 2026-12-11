// ---------- the Files page of a plan: Source, and Sorted / Deleted / Re-encode ----------
const TABS = [["sorted", "Sorted"], ["recode", "To encode"], ["deleted", "Deleted"], ["stats", "Stats"]];
const home = { tab: "sorted", source: "", sorted: "", deleted: "", recode: "", sortedRoot: "sorted", tool: null, scope: "" };

const picked_home = () => items().filter(i => i.from);
async function arrange(to, into, list = picked_home(), skip = false) {
  if (!list.length) return;
  const args = { to, into: into || "", skip_stays: skip, items: list.map(i => ({ from: i.from, path: i.path, ...(sfFiltering(`files:${i.from}`) ? { filter: sfCriteria(`files:${i.from}`) } : {}) })) };
  try {
    let out = await call("arrange", args);
    if (out.protected) {
      if (!await ask("This is in a protected folder. Delete it anyway?", { input: false, ok: "Delete" })) return;
      out = await call("arrange", { ...args, sure: true });
    }
    await finish(out);
    if (out.removed && !out.changes) say(`${plural(out.removed, "folder")} removed`);
  } catch (e) { say(e.message || "Could not move that", null, true); }
}

// What the selection bar offers on this page.
function homeActions(at) {
  const list = picked_home(), from = list[0]?.from;
  const one = list.length === 1 && list[0];
  const out = [];
  if (one && !one.dir) out.push(["Preview", () => preview(one.ids[0]), "Space"]);
  // already sorted or deleted, shown greyed in Source: the one thing to do is bring it back
  if (from === "source" && list.every(i => i.went)) {
    out.push(["Back to Source", async () => { try { await finish(await call("put_back", { paths: list.map(i => i.path) })); } catch (e) { say(e.message, null, true); } }]);
    return out;
  }
  const media = list.every(i => !i.dir && MEDIA_NAME.test(i.e.name));
  if (from === "source") out.push(["To Sorted", () => arrange("sorted", home.sorted || home.sortedRoot)]);
  if (from === "source" && list.some(i => !i.stays)) out.push(["Leave here", () => arrange("stay")]);
  if (from === "source" && list.some(i => i.stays)) out.push(["Decide again", () => arrange("open")]);
  if (from === "source" || from === "sorted") out.push(["Delete", () => arrange("deleted"), "⌫", "danger"]);
  if ((from === "source" || from === "sorted") && media) out.push(["Re-encode…", () => recodeSel(at)]);
  if ((from === "source" || from === "sorted") && list.some(i => i.marked)) out.push(["Don't re-encode", () => edit("recode", { profile: "" }, list.filter(i => i.marked && !i.dir))]);
  if (from === "sorted" && one) out.push(["Rename", () => isBucket(one) ? renameBucket(at, one) : renameSel(at), "↩"]);
  if (from !== "source") out.push(["Back to Source", () => arrange("source")]);
  return out;
}

const inSorted = path => path.slice(home.sortedRoot.length + 1); // "" for the sorted folder itself
const isBucket = i => i.dir && home.buckets.includes(inSorted(i.path));
// A bucket is a name kept for dropping onto, so renaming it renames what is in it too.
const renameBucket = (at, one) => field(at, "Rename", one.e.name, async v => {
  try {
    if (v.includes("/")) throw new Error("Use a plain folder name");
    const old = inSorted(one.path);
    const renamed = () => call("buckets", { old, name: [...old.split("/").slice(0, -1), v].join("/") });
    if (!one.files) { await renamed(); clearSelection(); show(); }
    else if (await edit("rename", { rename: v.trim() })) { await renamed(); show(); }
  } catch (e) { say(e.message || "Could not rename that", null, true); }
});
const newBucket = (spot, at) => field({ x: spot.clientX ?? spot.x, y: spot.clientY ?? spot.y }, "New folder", "", async v => {
  try {
    if (v.includes("/")) throw new Error("Use a plain folder name");
    await call("buckets", { name: [inSorted(at), v].filter(Boolean).join("/") });
    show();
  } catch (e) { say(e.message || "Could not add that", null, true); }
});

const homeKey = (from, path) => `home|${from}|${path}`;
// What a row or a chart shape stands for when picked or dragged.
function homeItem(from, r) {
  return {
    from, path: r.path, dir: r.dir, marked: r.marked, stays: r.stays, went: r.went, files: r.files, at: `${from}:${r.path}`,
    // a sorted folder is a planned folder, so renaming it works on its path
    ids: r.dir ? [] : [r.id], ...(r.dir && from === "sorted" ? { folder: r.path } : {}),
    e: { name: r.name, path: r.path, size: r.size, kind: r.dir ? "dir" : "file", ids: r.dir ? [] : [r.id], flags: {} },
  };
}

function homeRow(from, r) {
  const key = homeKey(from, r.path);
  const el = h("div", { class: "homerow" + (r.ghost ? " phantom" : "") + (r.went ? " went" : ""), draggable: "true", role: "option" });
  const item = homeItem(from, r);
  selectable(el, key, item);
  el.ondblclick = () => {
    if (!r.dir) return preview(r.id);
    home[from] = r.path; if (from === "source" && !litPicks.size) home.scope = r.path; clearSelection(); show();
  };
  el.ondragstart = ev => {
    if (!selected.has(key)) pick(el);
    ev.dataTransfer.setData("text/plain", r.name);
    dragging = picked_home();
  };
  el.ondragend = () => { dragging = null; };
  if (from === "sorted" && r.dir) dropTarget(el, list => arrange("sorted", r.path, list.filter(i => i.path !== r.path)));
  const badge = r.marked ? h("span", { class: "chip", style: `--c:${COLORS.recode}` }, r.dir ? `${r.marked} to re-encode` : `re-encode ${r.profile}`) : null;
  const staying = r.stays ? h("span", { class: "chip", style: `--c:${COLORS.verified}` }, "leave here") : null;
  const went = r.went ? h("span", { class: "chip", style: `--c:${r.went === "deleted" ? COLORS.deleted : COLORS.moved}` }, r.went) : null;
  el.classList.toggle("lit", isLit(from, r.path));
  el.append(h("span", { class: "name" }, icon(r.dir ? "folder" : typeOf(r.name)), h("span", {}, r.name), badge, staying, went),
    h("span", { class: "meta", title: r.unknown ? "Not measured yet: this is the size now" : null }, (r.unknown ? "≤ " : r.ghost && from === "sorted" ? "~ " : "") + size(r.size)),
    h("span", { class: "meta" }, r.dir ? r.files.toLocaleString() : ""));
  return el;
}

// The chart above a window's list: sunburst, treemap or off, each window choosing for itself.
// Two big windows draw a chart unless told not to; smaller ones list names unless asked for one.
const chartKey = from => layout()[0] === "2col" ? `homechart-${from === "source" ? "source" : "right"}` : `homechart-small-${from}`;
const chartPref = from => pref(chartKey(from)) || (layout()[0] === "2col" ? "sunburst" : "off");
function homeChart(from, tree, openAt, up) {
  const kind_ = chartPref(from), svg = s("svg"), box = h("div", { class: "chart homechart" }, svg);
  ringsOn(svg);
  const colour = from === "sorted" ? "moved" : from === "deleted" ? "deleted" : from === "recode" ? "recode" : "";
  // the chart code colours by flags, so say what this window means
  const dress = e => ({ ...e, flags: colour ? { [colour]: e.count } : {}, recode: e.marked === e.count ? { profile: "marked" } : null,
    children: e.children.length ? e.children.map(dress) : undefined });
  const folder = { ...dress(tree), children: tree.children.map(dress) };
  const draw = () => {
    const flat = kind_ === "treemap";
    const width = flat ? svg.clientWidth || 500 : 600, height = flat ? svg.clientHeight || 220 : 340;
    svg.setAttribute("viewBox", `0 0 ${width} ${height}`);
    const layout = flat ? nested(folder.children.filter(c => c.size), 0, 0, width, height, 0, []) : sunburstLayout(folder);
    for (const { e, g, depth } of layout) {
      const shape = flat ? s("rect", { class: "shape", rx: 6, x: g[0], y: g[1], width: Math.max(0, g[2]), height: Math.max(0, g[3]) }) : s("path", { class: "shape", d: arc(g) });
      const tone = COLORS[state(e)];
      shape.style.fill = e.small ? "#55555f" : e.kind === "dir" ? `color-mix(in srgb, ${tone} ${Math.min(52, 34 + depth * 6)}%, #161618)` : tone;
      if (e.went) shape.style.opacity = .3;
      svg.append(shape);
      if (flat && g[2] > 52 && g[3] > 20) {
        const label = s("text", { x: g[0] + 6, y: g[1] + 15, class: e.kind === "dir" ? "light" : "" });
        label.textContent = e.name.slice(0, Math.floor((g[2] - 10) / 7));
        label.style.pointerEvents = "none";
        svg.append(label);
      }
      tipFor(shape, e, folder);
      if (e.small) continue;
      const key = homeKey(from, e.path), item = homeItem(from, { ...e, dir: e.kind === "dir", id: e.ids[0] });
      selectable(shape, key, item);
      chartDrag(shape, null, e, [key, item]);
      shape.classList.toggle("lit", isLit(from, e.path));
      shape.ondblclick = () => { $("tip").style.opacity = 0; if (e.kind === "dir") openAt(e.path); else preview(e.ids[0]); };
    }
    if (!flat) {
      const hub = s("circle", { class: "hub", cx: 300, cy: 170, r: 56 });
      hub.onclick = up;
      const arrow = s("text", { class: "up", x: 300, y: 178, "text-anchor": "middle" }); arrow.textContent = "↑";
      svg.append(hub, arrow);
    }
  };
  setTimeout(() => { draw(); paintCopies([box]); }); // once it is on the page, so a treemap knows its width
  return box;
}


// One window: where you are, then what is there.
function homeWindow(from, data, title, note, empty) {
  const root = from === "sorted" || from === "recode" ? data.sorted : "";
  const parts = data.at.slice(root.length).split("/").filter(Boolean);
  const go_ = path => { home[from] = path; if (from === "source" && !litPicks.size) home.scope = path; clearSelection(); show(); };
  let rows = data.rows;
  if (from === "sorted") {
    // kept folders directly in the one shown, listed even while empty
    const have = new Set(rows.map(r => r.name)), here = data.at.slice(data.sorted.length + 1);
    const empty_ = data.buckets.filter(b => b.split("/").slice(0, -1).join("/") === here).map(b => b.split("/").pop()).filter(n => !have.has(n));
    rows = [...rows, ...empty_.map(n => ({ name: n, path: `${data.at}/${n}`, dir: true, files: 0, size: 0, marked: 0 }))];
  }
  // a column header sets the same sort as the window does
  const key_ = `files:${from}`, order = sfOf(key_);
  const column = (key, label) => h("button", { class: order.sort === key ? "on" : null, onclick: () => {
    Object.assign(order, { sort: key, dir: order.sort === key ? -(order.dir || 1) : key === "name" ? 1 : -1, then: "" });
    show();
  } }, label + (order.sort === key ? ((order.dir || 1) > 0 ? " ↑" : " ↓") : ""));
  // folders kept while empty have nothing to match
  if (sfFiltering(key_)) rows = rows.filter(r => r.files);
  const list = h("div", { class: "homelist", "data-list": `home-${from}`, role: "listbox", "aria-multiselectable": "true" }, ...rows.map(r => homeRow(from, r)));
  list.onclick = ev => { if (ev.target === list) clearSelection(); };
  if (!rows.length) list.append(h("p", { class: "meta" }, empty));
  if (data.more) list.append(h("p", { class: "meta" }, `${data.more.toLocaleString()} more, open a folder to narrow down`));
  if (from === "sorted") dropTarget(list, items_ => arrange("sorted", data.at, items_));
  // right-click on the empty space of Sorted: a new folder here
  const blank = ev => {
    if (ev.target.closest("[data-key]")) return;
    ev.preventDefault(); clearSelection();
    popup(ev.clientX, ev.clientY, [menuItem(["New folder", () => newBucket({ x: ev.clientX, y: ev.clientY }, data.at)])]);
  };
  if (from === "sorted") list.oncontextmenu = blank;
  // Source takes things back; it cannot be rearranged, so what is already there stays put
  if (from === "source") dropTarget(list, items_ => arrange("source", "", items_.filter(i => i.from !== "source")));
  if (from === "deleted") dropTarget(list, items_ => arrange("deleted", "", items_.filter(i => i.from !== "deleted")));
  // everything at the top of what is shown, in one click: the charts have no other way to pick it
  const all = !rows.length ? null : btn("Select all", ev => {
    ev.stopPropagation();
    const here = [...list.querySelectorAll("[data-key]")];
    if (here.every(x => selected.has(x.dataset.key))) return clearSelection();
    clearSelection();
    for (const x of here) selected.set(x.dataset.key, x.item);
    mark();
  }, "small");
  const kind_ = chartPref(from);
  const choose = h("div", { class: "seg" }, ...["sunburst", "treemap", "off"].map(v =>
    chartButton(v, v === kind_, () => { pref(chartKey(from), v); show(); })));
  let chart_ = null;
  if (kind_ !== "off") {
    chart_ = homeChart(from, data.tree, go_, () => { if (data.at !== root) go_(data.at.split("/").slice(0, -1).join("/")); });
    // dropping on the chart is dropping into the folder it shows
    if (from === "sorted") dropTarget(chart_, items_ => arrange("sorted", data.at, items_));
    if (from === "sorted") chart_.oncontextmenu = blank;
    if (from === "source") dropTarget(chart_, items_ => arrange("source", "", items_.filter(i => i.from !== "source")));
    if (from === "deleted") dropTarget(chart_, items_ => arrange("deleted", "", items_.filter(i => i.from !== "deleted")));
  }
  // Both cards are built to the same measures, so two charts put their dividers level. With the chart
  // off, the list takes the whole card and there is no divider.
  const hide = from !== "source" ? null : h("label", { class: "todo", title: data.hidden ? `${data.hidden.toLocaleString()} hidden` : null },
    h("input", { type: "checkbox", checked: todoOnly ? "" : null, onchange: ev => {
      todoOnly = ev.target.checked; pref("todo", todoOnly ? "1" : "0"); clearSelection(); show();
    } }), todoOnly && data.hidden ? `Hide decided (${data.hidden.toLocaleString()})` : "Hide decided");
  return h("section", { class: "homepane" + (chart_ ? "" : " nochart") },
    h("header", { class: "homehead" },
      h("div", { class: "headrow" }, h("div", {}, h("h2", {}, title), h("small", { class: "meta" }, note)),
        h("span", { class: "applypair" }, data.rows.some(r => r.unknown) ? btn("Measure", () => go("recode")) : null, choose))), chart_,
    h("div", { class: "homebar" }, h("div", { class: "crumbs" }, h("button", { onclick: () => go_(root) }, from === "sorted" || from === "recode" ? data.sorted : "All folders"),
      ...parts.map((p, i) => h("button", { onclick: () => go_([root, ...parts.slice(0, i + 1)].filter(Boolean).join("/")) }, p))), all, hide,
      from === "sorted" ? btn("+ Folder", ev => newBucket(ev, data.at), "small") : null),
    sfBar(key_, show, { title: VIEWS.find(v => v[0] === from)[1], sorts: ["name", "size", "files", "modified", "created"] }),
    h("div", { class: "homecols head" }, column("name", "Name"), column("size", "Size"), column("files", "Files")),
    list);
}

// How many windows there are and where they sit; each window picks what it shows.
const LAYOUTS = [["2col", "2 columns", 2], ["3col", "3 columns", 3], ["2top", "2 above, 1 below", 3],
  ["1top", "1 above, 2 below", 3], ["grid", "2 × 2", 4], ["4col", "4 columns", 4]];
const layout = () => LAYOUTS.find(l => l[0] === pref("layout")) || LAYOUTS[0];
const VIEWS = [["source", "Source"], ["sorted", "Sorted"], ["recode", "To encode"], ["deleted", "Deleted"], ["stats", "Stats"]];
const isTool = key => key.startsWith("tool:");
const paneKeys = () => {
  const known = key => VIEWS.some(v => v[0] === key) || TOOLS.some(t => `tool:${t[0]}` === key);
  const saved = (pref("panes") || "").split(",").filter(known);
  // whatever was not saved is filled with what is not showing yet
  for (const [key] of VIEWS) if (saved.length < 4 && !saved.includes(key)) saved.push(key);
  return saved.slice(0, 4);
};
// Nothing is shown twice, and one tool at a time: the window that had it takes what this one showed.
function setPane(slot, key) {
  const keys = paneKeys();
  const other = keys.findIndex((k, i) => i !== slot && (k === key || (isTool(k) && isTool(key))));
  if (other >= 0) keys[other] = keys[slot];
  keys[slot] = key;
  pref("panes", keys.join(","));
  if (isTool(key)) { restart(); mediaPicked.clear(); litPicks.clear(); sfClose(); }
  clearSelection();
  show();
}
// A window's title: choose what it shows.
function panePicker(slot, key) {
  const taken = paneKeys().slice(0, layout()[2]).some((k, i) => i !== slot && isTool(k));
  const options = list => list.map(([v, t]) => h("option", { value: v, selected: v === key ? "" : null, disabled: taken && isTool(v) ? "" : null }, t));
  return h("span", { class: "panetitle" }, h("select", { class: "panepick", "aria-label": "What this window shows", onchange: ev => setPane(slot, ev.target.value) },
    ...options(VIEWS), h("optgroup", { label: taken ? "Tools (one is already open)" : "Tools" }, ...options(TOOLS.map(([k, t]) => [`tool:${k}`, t])))));
}

const EMPTY = { source: "Everything is sorted or deleted here.", sorted: "Drag folders and files here.",
  deleted: "Nothing marked for deletion.", recode: "Nothing sorted is waiting to be re-encoded." };

async function homePage() {
  const [shape, , count] = layout(), keys = paneKeys().slice(0, count);
  const load = (side, depth) => call("sides", { side, at: home[side], depth: depth ?? (chartPref(side) === "off" ? 0 : levels), hide: todoOnly, ...sfArgs(`files:${side}`) });
  const sides = Object.fromEntries(await Promise.all(keys.filter(key => EMPTY[key]).map(async key => [key, await load(key)])));
  const any = sides.sorted || Object.values(sides)[0] || await load("sorted", 0);
  home.sortedRoot = any.sorted;
  home.buckets = any.buckets;
  for (const [key, data] of Object.entries(sides)) home[key] = data.at;
  home.tool = keys.find(isTool)?.slice(5) || null;
  const stats = t => `${plural(t.files, "file")} · ${size(t.size)}`;
  const windows = [];
  const numbers = keys.includes("stats") ? call("stats") : null;
  numbers?.catch(() => {}); // reported where it is awaited
  for (const [slot, key] of keys.entries()) {
    const el = isTool(key) ? await toolWindow(slot)
      : key === "stats" ? statsWindow(await numbers, panePicker(slot, key))
      : homeWindow(key, sides[key], panePicker(slot, key), key === "source" ? "Not sorted yet" : stats(sides[key].totals[key]), EMPTY[key]);
    el.style.gridArea = "abcd"[slot];
    windows.push(el);
  }
  if (!home.tool) litPicks.clear();
  await relight(windows);
  return [h("div", { class: `home l-${shape}` }, ...windows)];
}

// ---------- Stats: the open version in numbers ----------
function statsWindow(n, title) {
  const share = part => n.total.size ? part / n.total.size * 100 : 0;
  const pct = part => { const v = share(part); return v && v < 1 ? "<1%" : `${Math.round(v)}%`; };
  const parts = [["Sorted", n.sorted.size, "var(--v-keep)", plural(n.sorted.files, "file")],
    ["Saved by re-encoding", n.saved.size, "var(--v-save)", plural(n.saved.files, "file")],
    ["Deleted", n.deleted.size, "var(--v-gone)", plural(n.deleted.files, "file")],
    ["Not sorted", n.unsorted.size, "var(--v-rest)", plural(n.unsorted.files, "file")]];
  const freed = n.saved.size + n.deleted.size;
  const section = (title, ...kids) => h("section", {}, h("h3", {}, title), ...kids);
  const body = h("div", { class: "statsbody" },
    h("div", { class: "hero" }, h("small", {}, "Estimated size"), h("strong", {}, size(n.after)),
      h("span", {}, freed ? `${size(freed)} smaller than ${size(n.total.size)}` : `Nothing freed yet from ${size(n.total.size)}`)),
    h("div", { class: "tiles" }, ...[["Deleted", n.deleted.size, plural(n.deleted.files, "file"), "var(--v-gone)"],
      ["Re-encode", n.saved.size, `saved · ${n.marked.files.toLocaleString()} marked`, "var(--v-save)"],
      ["To sort", n.unsorted.size, plural(n.unsorted.files, "file"), "var(--v-rest)"]].map(([label, value, note, colour]) =>
      h("div", {}, h("small", {}, h("i", { style: `background:${colour}` }), label), h("strong", {}, size(value)), h("span", {}, note)))),
    section("Where it all goes",
      h("div", { class: "stack", role: "img", "aria-label": parts.map(p => `${p[0]} ${size(p[1])}`).join(", ") },
        ...parts.filter(p => p[1]).map(([label, value, colour]) => h("i", { style: `flex:${value} 1 0;background:${colour}`, title: `${label}: ${size(value)} (${pct(value)})` }))),
      h("div", { class: "legend_" }, ...parts.map(([label, value, colour, note]) => h("div", { title: note },
        h("i", { style: `background:${colour}` }), h("span", {}, label), h("b", {}, size(value)), h("small", {}, pct(value)))))),
    n.unmeasured.files ? h("div", { class: "statnote" }, h("span", {}, `${plural(n.unmeasured.files, "marked file")} (${size(n.unmeasured.size)}) not measured, so no saving is counted.`),
      btn("Measure", () => go("recode"))) : null,
    n.later.files ? h("p", { class: "statnote" }, `${plural(n.later.files, "marked file")} not sorted yet${n.later.size ? ` could save ${size(n.later.size)} more` : ""}.`) : null,
    freed ? h("p", { class: "statnote" }, "Space comes back once you empty the deleted folder.") : null);
  return h("section", { class: "homepane stats_" }, h("header", { class: "homehead" }, h("div", {}, h("h2", {}, title), h("small", { class: "meta" }, `in “${BRANCHES.current}”`))), body);
}

// ---------- what is highlighted in the tool, shown in every window ----------
const litPicks = new Set(); // paths of the index, picked in the open tool
let litAt = {}; // where those are now, by window
let litAnchor = null;
const isLit = (side, path) => (litAt[side] || []).some(t => t === path || t.startsWith(path + "/"));
function paintLit(roots = [document]) {
  for (const root of roots) {
    for (const el of root.querySelectorAll("[data-key^='home|']")) el.classList.toggle("lit", isLit(el.item.from, el.item.path));
    for (const el of root.querySelectorAll("[data-lit]")) el.classList.toggle("picked", litPicks.has(el.dataset.lit));
    for (const el of root.querySelectorAll(".toolsleft [data-folder]")) el.classList.toggle("lit", isLit("source", el.dataset.folder));
  }
}
let litAsked = 0;
async function relight(roots) {
  const mine = ++litAsked;
  const wanted = home.tool === "duplicates" && (litPicks.size === 1 ? [...litPicks][0] : home.scope);
  const [found, copies] = await Promise.all([litPicks.size ? call("lit", { paths: [...litPicks] }) : {}, wanted ? call("copies", { under: wanted }) : null]);
  if (mine !== litAsked) return;
  litAt = found;
  copiesOf = copies?.files ? copies : null;
  paintLit(roots);
  paintCopies(roots);
  copiesNote(roots);
}

// ---------- duplicates: where the picked folder's copies are ----------
let copiesOf = null;
// rows carry the words; a chart shape only the outline
function copyTag(el, text) {
  // the folder tree is narrow, so its tag leaves the word out ("1 · 7")
  const said = el.classList.contains("toolsrow") ? text.replace(/ cop(y|ies)$/, "") : text;
  el.querySelector(".name")?.append(h("b", { class: "copytag", title: text }, said));
}
// In each window, the deepest row or shape shown that holds a copy; the five holding most, numbered.
function paintCopies(roots = [document]) {
  for (const root of roots) {
    const all = [...root.querySelectorAll("[data-key^='home|'], .toolsleft [data-folder]")];
    const panes = new Map();
    for (const el of all) {
      el.classList.remove("copyat", "selfheld");
      el.querySelector(".copytag")?.remove();
      const pane = el.closest(".toolsleft, .homepane") || root;
      const kind = el.namespaceURI.includes("svg") ? "chart" : "list";
      const key = panes.get(pane) || panes.set(pane, { chart: [], list: [] }).get(pane);
      key[kind].push({ el, side: el.dataset.folder !== undefined ? "original" /* the Tools tree lists every folder */ : el.item.from, path: el.dataset.folder ?? el.item.path });
    }
    if (!copiesOf) continue;
    for (const { chart, list } of panes.values()) {
      for (const shown of [chart, list]) {
        const hits = new Map();
        for (const copy of copiesOf.at[shown[0]?.side] || []) {
          let best = null;
          for (const t of shown) if ((copy === t.path || copy.startsWith(t.path + "/")) && (!best || t.path.length > best.path.length)) best = t;
          // the picked folder, and what is in it, is not "elsewhere"
          if (best && best.path !== copiesOf.under && !best.path.startsWith(copiesOf.under + "/")) hits.set(best, (hits.get(best) || 0) + 1);
        }
        [...hits].sort((a, b) => b[1] - a[1]).slice(0, 5).forEach(([t, n], i) => {
          t.el.classList.add("copyat");
          copyTag(t.el, `${i + 1} · ${n.toLocaleString()} ${n === 1 ? "copy" : "copies"}`);
        });
        if (!copiesOf.elsewhere) for (const t of shown) if (t.path === copiesOf.under) {
          t.el.classList.add("selfheld");
          copyTag(t.el, "copies all inside");
        }
      }
    }
  }
}
// The same in words, above the tool's list.
function copiesNote(roots = [document]) {
  for (const root of roots) {
    const pane = root.matches?.(".toolpane") ? root : root.querySelector(".toolpane");
    if (!pane) continue;
    pane.querySelector(".copiesnote")?.remove();
    const c = copiesOf, list = pane.querySelector(".homelist");
    if (!c || !list) continue;
    const folder = c.under.split("/").pop();
    list.before(h("div", { class: "copiesnote" + (c.elsewhere ? "" : " selfheld") },
      h("b", {}, c.elsewhere ? `${c.elsewhere.toLocaleString()} of ${plural(c.files, "duplicated file")} in ${folder} also ${c.elsewhere === 1 ? "exists" : "exist"} elsewhere`
        : `${folder} only repeats itself: every copy is inside it`),
      ...c.top.map((t, i) => h("div", { class: "copyline", title: t.path }, h("i", {}, String(i + 1)), h("span", {}, t.path || "Top folder"),
        h("small", {}, `${plural(t.files, "file")} · ${size(t.bytes)}`))),
      c.more ? h("small", { class: "meta" }, `and ${plural(c.more, "more folder")}`) : null));
  }
}
function unlight() { if (litPicks.size) { litPicks.clear(); relight(); } }
// Every row of every tool: click picks it, ⌘ adds, ⇧ takes the range, click again lets go.
function pickable(el, path) {
  el.dataset.lit = path;
  el.classList.toggle("picked", litPicks.has(path));
  el.onclick = ev => {
    if (ev.target.closest("button,input,select,label,a")) return;
    const all = [...el.closest(".homelist").querySelectorAll("[data-lit]")].map(x => x.dataset.lit);
    if (ev.shiftKey && all.includes(litAnchor)) {
      const a = all.indexOf(litAnchor), b = all.indexOf(path);
      all.slice(Math.min(a, b), Math.max(a, b) + 1).forEach(p => litPicks.add(p));
    } else if (ev.metaKey || ev.ctrlKey) {
      if (!litPicks.delete(path)) litPicks.add(path);
      litAnchor = path;
    } else {
      const again = litPicks.size === 1 && litPicks.has(path);
      litPicks.clear();
      if (!again) litPicks.add(path);
      litAnchor = path;
    }
    relight();
  };
  el.onmousedown = ev => { if (ev.shiftKey) ev.preventDefault(); };
  return el;
}
addEventListener("keydown", ev => { if (ev.key === "Escape" && !sfWin) unlight(); });

// ---------- Tools: one clean-up job on the right, for the folder picked in Source ----------
const TOOLS = [["duplicates", "Duplicates"], ["junk", "Junk files"], ["regen", "Project cleanup"], ["leftovers", "Leftovers"],
  ["media", "Media"], ["projects", "Projects"], ["moves", "Suggested moves"]];
let projectInto = "", projectRename = true, junkKind = "";
const projectOff = new Set(); // projects you unticked
// How the open tool's list is narrowed: search, filters and order, decided ones too, and which page.
const list_ = { all: false, offset: 0 };
const toolKey = () => `tool:${home.tool}`;
const narrow_ = () => ({ all: list_.all, offset: list_.offset, ...sfArgs(toolKey()) });
const restart = () => { list_.offset = 0; };
const filtered_ = () => sfFiltering(toolKey());
// on the Tools page the map counts only what matches, so it is drawn again too
const refilter = () => { restart(); return view === "tools" ? show() : redrawTool(); };
const TOOL_SORTS = { media: ["name", "folder", "size", "modified", "created", "rate"], projects: ["name", "folder"] };

// The shared bar, above every tool's list. `more` is what only that tool offers.
function narrowBar(more) {
  const check = () => h("label", { class: "todo", title: "Show what is already decided, crossed out" },
    h("input", { type: "checkbox", checked: list_.all ? "" : null, onchange: ev => { list_.all = ev.target.checked; refilter(); } }), "Show decided items");
  const extra = { rows: () => [...(more?.rows() || []), check()], on: () => (more?.on() || 0) + (list_.all ? 1 : 0), clear: () => { more?.clear(); list_.all = false; restart(); } };
  return sfBar(toolKey(), refilter, { title: TOOLS.find(t => t[0] === home.tool)[1], sorts: TOOL_SORTS[home.tool] || ["name", "folder", "size", "modified", "created"], extra });
}

// "101–200 of 3,214" with arrows, under a list that has more than one page.
function pager(out) {
  if (!out.total || out.total <= out.page) return null;
  const turn = to => { list_.offset = to; redrawTool(); };
  const arrow = (label, to, off) => h("button", { class: "btn small", disabled: off ? "" : null, "aria-label": label, onclick: () => turn(to) }, label === "Next" ? "›" : "‹");
  return h("div", { class: "pager" }, arrow("Previous", out.offset - out.page, !out.offset),
    h("span", { class: "meta" }, `${(out.offset + 1).toLocaleString()}–${Math.min(out.offset + out.page, out.total).toLocaleString()} of ${out.total.toLocaleString()}`),
    arrow("Next", out.offset + out.page, out.offset + out.page >= out.total));
}

// The folder under a name: click it to look at that folder only.
function whereOf(path) {
  const dir = path.split("/").slice(0, -1).join("/");
  return dir ? h("button", { class: "wherein", title: `Only ${dir}`, onclick: () => { home.scope = dir; restart(); redrawTool(); } }, dir) : h("small", {}, "top level");
}
const nothing = (out, empty) => h("p", { class: "meta" }, out.hidden ? `All decided. “Show decided items” in Sort & filter lists ${out.hidden.toLocaleString()}.` : filtered_() ? "No matches." : empty);

// How tight the file tables are. Remembered; compact unless you choose otherwise.
const SPACINGS = [["compact", "Compact"], ["medium", "Medium"], ["roomy", "Roomy"]];
const spacing = () => SPACINGS.some(x => x[0] === pref("spacing")) ? pref("spacing") : "compact";
document.documentElement.dataset.spacing = spacing();
function viewButton() {
  const el = h("button", { class: "btn", "aria-haspopup": "menu" }, "View ▾");
  el.onclick = ev => {
    ev.stopPropagation();
    const r = el.getBoundingClientRect();
    const layouts = view !== "home" ? [] : [h("div", { class: "toolhead" }, "Layout"),
      ...LAYOUTS.map(([key, label]) => menuItem([(key === layout()[0] ? "✓ " : "\u2003 ") + label, () => { pref("layout", key); clearSelection(); show(); }]))];
    popup(r.right - 200, r.bottom + 6, [...layouts, h("div", { class: "toolhead" }, "Line spacing"),
      ...SPACINGS.map(([key, label]) => menuItem([(key === spacing() ? "✓ " : "\u2003 ") + label, () => {
        pref("spacing", key);
        document.documentElement.dataset.spacing = key;
      }]))]);
  };
  return el;
}

// A folder highlighted in Source becomes what the open tool looks at.
function followScope() {
  if (view !== "home" || !home.tool || litPicks.size) return;
  const dirs = items().filter(i => i.from === "source" && i.dir), dir = dirs[0];
  if (dirs.length !== 1 || dir.path === home.scope) return;
  home.scope = dir.path;
  restart();
  redrawTool();
}
let toolDraw = 0;
async function redrawTool() {
  const old = document.querySelector(".home > .toolpane, .toolspage > .toolpane");
  if (!old) return;
  const mine = ++toolDraw, next = await (view === "tools" ? toolsDecisions() : toolWindow(Number(old.dataset.slot)));
  next.style.gridArea = old.style.gridArea;
  if (mine === toolDraw && old.isConnected) { old.replaceWith(next); relight(); }
}

const toolDone = async (route, args) => {
  try { await finish(await call(route, args)); } catch (e) { say(e.message || "Could not do that", null, true); }
};

async function toolWindow(slot) {
  const key = home.tool, under = home.scope;
  const head = note => h("header", { class: "homehead" }, h("div", { class: "headrow" },
    h("div", {}, h("h2", {}, view === "home" ? panePicker(slot, `tool:${key}`) : null), h("small", { class: "meta" }, note,
      under ? h("button", { class: "wherein all", onclick: () => { home.scope = ""; restart(); redrawTool(); } }, "All folders") : null))));
  const where = under ? `in ${under}` : "in all folders";
  const panel = { projects: projectTool, media: mediaTool, moves: movesTool }[key];
  const [bar, list] = panel ? await panel(under) : await listTool(key, under);
  const listed = new Set([...list.querySelectorAll("[data-lit]")].map(x => x.dataset.lit));
  for (const p of litPicks) if (!listed.has(p)) litPicks.delete(p);
  if (view === "tools") return toolsSide(bar, list);
  return h("section", { class: "homepane toolpane", "data-slot": slot }, head(where), bar, list);
}

async function listTool(tool, under) {
  const kind = tool === "junk" ? junkKind : "";
  // with a filter on, whole folder sets are left out: only matching files are listed and acted on
  const loose = tool === "duplicates" && !filtered_();
  const out = await call("tool", { tool, under, kind, loose, ...narrow_() });
  // repeated folders sit above the first page; a decided set is hidden like any other answer
  const askSets = offset => call("folder_sets", { offset, under, todo: !list_.all, min: 0, sort: "space" });
  const sets = loose && !list_.offset ? await askSets(0) : { total: 0, sets: [] };
  const open_ = s => list_.all || !s.members.some(m => m.delete);
  const shownSets = sets.sets.filter(open_);
  const all = async keep => {
    if (!keep && !await ask(`Remove everything listed here? One copy of each file always stays, and nothing is deleted until Move files.`, { input: false, ok: "Remove all" })) return;
    let skipped = 0;
    // folders first, so the files left over are judged by what the folders leave behind
    const every = [...sets.sets];
    while (loose && every.length < sets.total) {
      const more = (await askSets(every.length)).sets;
      if (!more.length) break;
      every.push(...more);
    }
    // one request, so one Undo puts it all back
    const chosen = [];
    for (const set of every.filter(open_)) {
      const best = set.members.find(m => m.role === "holder") || set.members.find(m => m.best);
      if (keep) chosen.push([set.id]);
      // projects that differ, and part matches, are yours to judge one by one
      else if (!best || set.kind === "media" || set.kind === "partial" || set.members.some(m => m.delete || m.kept)) skipped++;
      else chosen.push([set.id, best.id]);
    }
    const out = await toolDone("tool_apply", { tool, under, kind, loose, keep, sets: chosen, ...narrow_() });
    skipped += out?.sets_left || 0;
    if (skipped) say(`${plural(skipped, "folder set")} left for you to decide`);
  };
  const something = out.total || shownSets.length;
  const bar = h("div", { class: "homebar toolbar_" },
    h("span", { class: "meta" }, !something ? "Nothing found"
      : [shownSets.length ? plural(sets.total, "folder set") : null, out.total ? `${plural(out.total, loose ? "file" : "item")} · ${size(out.bytes)}` : null].filter(Boolean).join(", ")),
    something ? btn(filtered_() ? `Keep ${out.total.toLocaleString()} matching` : "Keep all", () => all(true), "small") : null,
    something ? btn(filtered_() ? `Remove ${out.total.toLocaleString()} matching` : "Remove all", () => all(false), "small danger") : null);
  const choose = (r, keep) => h("button", { class: "mi" + (r.state === (keep ? "keep" : "remove") ? " on" : ""), title: keep ? "Keep" : "Remove",
    "aria-label": `${keep ? "Keep" : "Remove"} ${r.path}`, "aria-pressed": String(r.state === (keep ? "keep" : "remove")),
    onclick: () => toolDone("tool_apply", { id: r.id, keep }) }, icon(keep ? "check" : "trash"));
  const note = r => tool === "junk" ? r.note.split(",").filter(Boolean).map(reasonName).join(", ") : r.note;
  const reasons = tool !== "junk" ? null : {
    rows: () => [h("label", { class: "sfrow" }, h("span", {}, "Reason"), h("select", { onchange: ev => { junkKind = ev.target.value; refilter(); } },
      ...[["", "All"], ["*", "All with duplicates"], ...[...new Set([...out.types, ...(junkKind.length > 1 ? [junkKind] : [])])].map(t => [t, reasonName(t)])]
        .map(([v, t]) => h("option", { value: v, selected: v === junkKind ? "" : null }, t))))],
    on: () => junkKind ? 1 : 0, clear: () => { junkKind = ""; } };
  const folders = shownSets.map(setCard);
  const list = h("div", { class: "homelist" },
    folders.length ? h("h3", { class: "toolhead" }, "Folders") : null, ...folders,
    sets.total > sets.sets.length ? h("p", { class: "meta" }, `${sets.total - sets.sets.length} more folder sets after these.`) : null,
    loose && out.total && folders.length ? h("h3", { class: "toolhead" }, "Other files") : null,
    ...out.rows.map(r => pickable(h("div", { class: "toolrow " + r.state },
    h("div", { title: r.path }, h("b", {}, r.path.split("/").pop()), whereOf(r.path),
      r.note ? h("small", { title: note(r) }, note(r)) : null),
    h("span", { class: "meta" }, r.size ? size(r.size) : ""), choose(r, true), choose(r, false)), r.path)),
    something ? null : nothing(out, "Nothing found in this folder."),
    pager(out));
  return [h("div", {}, narrowBar(reasons), bar), list];
}

async function projectTool(under) {
  const out = await call("tool_projects", { under, ...sfArgs(toolKey()) });
  const { buckets } = await call("sides", { side: "sorted", at: "", depth: 0, hide: false });
  if (!projectInto) projectInto = "Projects";
  const found = out.rows;
  const open = found.filter(r => !r.sorted && !r.skipped), done = found.filter(r => r.sorted || r.skipped);
  const chosen = () => open.filter(r => !projectOff.has(r.id));
  const go_ = h("button", { class: "btn small pri" });
  const count = () => { const n = chosen().length; go_.textContent = n === open.length ? "Move all" : `Move ${n}`; go_.disabled = !n; };
  go_.onclick = async () => {
    const list = chosen();
    try {
      const done_ = await call("file_projects", { into: `${out.sorted}/${projectInto}`, rename: projectRename, rows: list.map(filingOf) });
      list.forEach(r => projectEdits.delete(r.id));
      await finish(done_);
    } catch (e) { say(e.message || "Could not move these", null, true); }
  };
  count();
  const bar = h("div", { class: "projectbar" },
    h("label", { class: "into" }, "Move to", h("button", { class: "pickfolder", title: "Browse folders",
      onclick: () => pickFolder(out.sorted, [...new Set(["Projects", projectInto, ...buckets, ...out.folders])]) }, icon("folder"), h("span", {}, `${out.sorted}/${projectInto}`), h("b", {}, "Browse…"))),
    h("label", { class: "todo" }, h("input", { type: "checkbox", checked: projectRename ? "" : null, onchange: ev => { projectRename = ev.target.checked; redrawTool(); } }), "Rename with date"),
    open.length ? go_ : null);
  const dest = r => {
    const f = filingOf(r);
    if (!projectRename) return `${out.sorted}/${projectInto}/${r.was.split("/").pop()}`;
    return f.date ? `${out.sorted}/${projectInto}/${f.date.slice(0, 4)}/${f.date}${f.name ? "_" + f.name.trim().replace(/ /g, "-") : ""}` : "No date found: pick one";
  };
  const row = r => {
    const to = h("small", { class: "to" }, `→ ${dest(r)}`);
    return pickable(h("div", { class: "toolrow project" },
      h("input", { type: "checkbox", "aria-label": `Move ${r.was}`, checked: projectOff.has(r.id) ? null : "",
        onchange: ev => { ev.target.checked ? projectOff.delete(r.id) : projectOff.add(r.id); count(); } }),
      h("div", { title: r.was }, h("b", {}, r.was.split("/").pop()), whereOf(r.was), to,
        r.note ? h("small", { class: "warn" }, r.note) : null),
      projectRename ? h("input", { type: "date", value: filingOf(r).date, "aria-label": `Date for ${r.was}`,
        onchange: ev => { projectEdits.set(r.id, { ...projectEdits.get(r.id), date: ev.target.value }); to.textContent = `→ ${dest(r)}`; } }) : null), r.was);
  };
  const settled = r => pickable(h("div", { class: "toolrow remove" }, h("div", { title: r.was }, h("b", {}, r.was.split("/").pop()), whereOf(r.was),
    h("small", {}, r.sorted ? `→ ${r.path}` : "skipped"))), r.was);
  const list = h("div", { class: "homelist" }, ...open.map(row), ...(list_.all ? done.map(settled) : []),
    open.length || (list_.all && done.length) ? null : nothing({ hidden: done.length }, "No editing projects in this folder."));
  return [h("div", {}, narrowBar(null), bar), list];
}

// A tree of the folders in Sorted, over a blurred page: open them, pick one, or add one.
function pickFolder(sorted, all) {
  const known = new Set();
  const add = f => f.split("/").forEach((_, i, p) => known.add(p.slice(0, i + 1).join("/")));
  all.forEach(add);
  let at = projectInto;
  const open_ = new Set();
  const openTo = f => f.split("/").forEach((_, i, p) => { if (i) open_.add(p.slice(0, i).join("/")); });
  openTo(at);
  const d = h("dialog", { class: "treebox" }), tree = h("div", { class: "tree", role: "tree" });
  const close = () => { d.close(); d.remove(); };
  const choose = h("button", { class: "btn pri", onclick: () => { projectInto = at; close(); redrawTool(); } }, "Choose");
  const name = h("input", { placeholder: "New folder", "aria-label": "New folder name", autocomplete: "off" });
  const create = async ev => {
    ev.preventDefault();
    const v = name.value.trim();
    if (!v) return name.focus();
    try {
      if (v.includes("/")) throw new Error("Use a plain folder name");
      const path = [at, v].filter(Boolean).join("/");
      await call("buckets", { name: path });
      add(path); openTo(path); at = path; name.value = ""; draw();
    } catch (e) { say(e.message || "Could not add that", null, true); }
  };
  const level = (parent, depth) => [...known].filter(f => f.split("/").slice(0, -1).join("/") === parent)
    .sort((a, b) => a.localeCompare(b)).flatMap(f => {
      const kids = [...known].some(k => k.startsWith(f + "/")), shown = open_.has(f);
      const toggle = () => { shown ? open_.delete(f) : open_.add(f); };
      return [h("button", { class: "treerow" + (f === at ? " on" : ""), role: "treeitem", "aria-selected": String(f === at), "aria-expanded": kids ? String(shown) : null,
        style: `padding-left:${8 + depth * 18}px`, onclick: () => { if (f === at) toggle(); else { at = f; open_.add(f); } draw(); } },
        h("i", { onclick: ev => { ev.stopPropagation(); toggle(); draw(); } }, kids ? (shown ? "▾" : "▸") : ""), icon("folder"), h("span", {}, f.split("/").pop())),
        ...(shown ? level(f, depth + 1) : [])];
    });
  const draw = () => {
    tree.replaceChildren(h("button", { class: "treerow" + (at ? "" : " on"), onclick: () => { at = ""; draw(); } }, h("i", {}, ""), icon("folder"), h("span", {}, sorted)), ...level("", 1));
    choose.disabled = !at; // projects cannot go loose into the sorted folder itself
    tree.querySelector(".on")?.scrollIntoView({ block: "nearest" });
  };
  d.append(h("h2", {}, "Move projects to"), tree,
    h("form", { class: "treenew", onsubmit: create }, name, h("button", { class: "btn", type: "submit" }, "+ Folder")),
    h("div", { class: "acts" }, h("button", { class: "btn", onclick: close }, "Cancel"), choose));
  d.oncancel = close;
  d.onclick = ev => { if (ev.target === d) close(); };
  document.body.append(d);
  d.showModal();
  draw();
}

// Folders that repeat each other: keep one of them, or all.
function setCard(set) {
  const holder = set.members.find(m => m.role === "holder");
  const keep = async m => {
    if (set.kind === "media" && !await ask(`Keep “${m.path}” and remove the other project? Its edits are not in this one. This can be undone.`, { input: false, ok: "Keep this one" })) return;
    toolDone("keep_set", { set: set.id, keep: m.id });
  };
  return h("div", { class: "setcard" },
    h("div", { class: "sethead" }, h("b", {}, SET_KINDS[set.kind]), h("span", { class: "meta" }, set.kind === "partial" ? `${set.share}% shared` : size(set.bytes)),
      btn("Keep all", () => toolDone("keep_set_all", { set: set.id }), "small")),
    ...set.members.map(m => {
      // inside another folder: only the inner one can go
      const can = set.kind === "partial" ? false : holder ? m === holder : true;
      return pickable(h("div", { class: "toolrow " + (m.delete ? "remove" : m.kept ? "keep" : "") },
        icon("folder"),
        h("div", { title: m.path }, h("b", {}, m.path.split("/").pop()), h("small", {}, m.path.split("/").slice(0, -1).join("/") || "top level"),
          h("small", {}, `${plural(m.files, "file")} · ${size(m.size)}${m.best && !holder ? " · suggested keeper" : ""}${m.role === "holder" ? set.kind === "partial" ? " · holds most of it" : " · holds all of it" : ""}`)),
        can && !m.delete ? btn(holder ? "Remove other" : "Keep this", () => keep(m), "small") : m.delete ? h("span", { class: "meta" }, "removed") : null), m.path);
    }));
}

// Audio and video, narrowed by size, bit rate, age or codec; send some or all to be re-encoded.
const mediaWant = { show: "", older: 0, sort: "size" };
let mediaProfile = "medium";
const mediaPicked = new Set();
async function mediaTool(under) {
  const want = { ...mediaWant, under, ...narrow_() };
  const out = await call("tool_media", want);
  const mine = {
    rows: () => [["show", "Show", [["", "Video and audio"], ["video", "Video"], ["audio", "Audio"]]],
      ["older", "Older than", [[0, "Any age"], [1, "1 year"], [2, "2 years"], [5, "5 years"], [10, "10 years"]]]].map(([key, label, options]) =>
      h("label", { class: "sfrow" }, h("span", {}, label), h("select", { onchange: ev => {
        mediaWant[key] = typeof mediaWant[key] === "number" ? Number(ev.target.value) : ev.target.value;
        mediaPicked.clear(); refilter();
      } }, ...options.map(([v, t]) => h("option", { value: v, selected: String(v) === String(mediaWant[key]) ? "" : null }, t))))),
    on: () => (mediaWant.show ? 1 : 0) + (mediaWant.older ? 1 : 0), clear: () => { mediaWant.show = ""; mediaWant.older = 0; mediaPicked.clear(); } };
  const go_ = h("button", { class: "btn small pri" });
  const count = () => { go_.textContent = mediaPicked.size ? `Re-encode ${mediaPicked.size}` : filtered_() ? `Re-encode ${out.total.toLocaleString()} matching` : "Re-encode all"; };
  go_.onclick = () => toolDone("tool_recode", { ...want, profile: mediaProfile, ids: [...mediaPicked] }).then(() => mediaPicked.clear());
  count();
  const bar = h("div", {}, narrowBar(mine), h("div", { class: "homebar toolbar_" },
    h("span", { class: "meta" }, out.total ? `${plural(out.total, "file")} · ${size(out.bytes)}` : "Nothing matches"),
    h("select", { "aria-label": "Quality", onchange: ev => { mediaProfile = ev.target.value; } },
      ...[["high", "High"], ["medium", "Medium"], ["low", "Low"]].map(([v, t]) => h("option", { value: v, selected: v === mediaProfile ? "" : null }, t))),
    out.total ? go_ : null));
  const facts = r => [r.codec, r.height ? `${r.height}p` : null, r.rate ? `${(r.rate / 1e6).toFixed(r.rate < 1e7 ? 1 : 0)} Mbps` : null,
    r.when ? new Date(r.when * 1000).getFullYear() : null].filter(Boolean).join(" · ");
  const list = h("div", { class: "homelist" }, ...out.rows.map(r => pickable(h("div", { class: "toolrow" + (r.decided ? " remove" : "") },
    h("input", { type: "checkbox", "aria-label": `Pick ${r.path}`, disabled: r.raw ? "" : null, checked: mediaPicked.has(r.id) ? "" : null,
      onchange: ev => { ev.target.checked ? mediaPicked.add(r.id) : mediaPicked.delete(r.id); count(); } }),
    h("div", { title: r.path }, h("b", {}, r.path.split("/").pop()), whereOf(r.path),
      h("small", {}, r.raw ? "camera raw: cannot be re-encoded" : facts(r))),
    r.profile ? h("button", { class: "chip", style: `--c:${COLORS.recode}`, title: "Don't re-encode", onclick: () => toolDone("tool_recode", { ...want, profile: "", ids: [r.id] }) }, `${r.profile} ✕`) : null,
    h("span", { class: "meta" }, size(r.size)),
    h("button", { class: "mi" + (r.remove ? " on" : ""), title: r.remove ? "Keep" : "Remove", "aria-label": `${r.remove ? "Keep" : "Remove"} ${r.path}`,
      onclick: () => toolDone("tool_apply", { id: r.id, keep: r.remove }) }, icon("trash"))), r.path)),
    out.rows.length ? null : nothing(out, "Nothing matches."), pager(out));
  return [bar, list];
}

// Where the index thinks things could go.
async function movesTool(under) {
  const out = await call("tool_moves", { under, ...narrow_() });
  const answer = (action, ids) => toolDone("edit", { action, ids });
  const bar = h("div", { class: "homebar toolbar_" },
    h("span", { class: "meta" }, out.open.length ? `${plural(out.open.length, "suggestion")} to answer` : "Nothing to answer"),
    out.open.length ? btn("Leave all", () => answer("reject_move", out.open), "small") : null,
    out.open.length ? btn("Add all to Sorted", () => answer("accept_move", out.open), "small pri") : null);
  const choice = (r, yes) => h("button", { class: "mi" + (r.state === (yes ? "keep" : "remove") ? " on" : ""), title: yes ? "Add to Sorted" : "Leave where it is",
    "aria-label": `${yes ? "Add to Sorted" : "Leave where it is"}: ${r.path}`, onclick: () => answer(yes ? "accept_move" : "reject_move", [r.id]) }, icon(yes ? "check" : "close"));
  const list = h("div", { class: "homelist" }, ...out.rows.map(r => pickable(h("div", { class: "toolrow moverow " + r.state },
    h("div", { title: r.path }, h("b", {}, r.path.split("/").pop()), whereOf(r.path),
      h("small", { class: "to" }, `→ ${r.to}`), r.note ? h("small", {}, r.note) : null),
    h("span", { class: "meta" }, r.size ? size(r.size) : ""), choice(r, true), choice(r, false)), r.path)),
    out.rows.length ? null : nothing(out, "The index has no suggestions for this folder."), pager(out));
  return [h("div", {}, narrowBar(null), bar), list];
}
