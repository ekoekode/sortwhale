"use strict";
// ---------- the Tools page: one job at a time, a two-tone map of folders on the left ----------
// Each tab: its colour, the word for what the map colours in, and the lists on its right side.
const TOOL_TABS = [
  { key: "duplicates", label: "Duplicates", colour: COLORS.duplicate, word: "Duplicated", lists: [["duplicates", "Duplicates"]] },
  { key: "clean", label: "Clean up", colour: COLORS.deleted, word: "Removable", lists: [["junk", "Junk files"], ["leftovers", "Leftovers"]] },
  { key: "projects", label: "Projects", colour: COLORS.verified, word: "To file", lists: [["projects", "File by date"], ["regen", "Project cleanup"]] },
  { key: "organize", label: "Organize", colour: COLORS.moved, word: "To move", lists: [["moves", "Suggested moves"]] },
  { key: "media", label: "Media", colour: COLORS.recode, word: "Media", lists: [["media", "Media"]], by: "space" },
  { key: "compare", label: "Compare", colour: COLORS.unreviewed },
];
// the tab open, where its map is, the folder picked on it, and which of its lists is shown
const toolsAt = { tool: "duplicates", at: "", picked: null, tree: null, everything: false, list: {} };
// past this, listing everything takes long enough to ask first
const MANY = 20000;
const tab = () => TOOL_TABS.find(t => t.key === toolsAt.tool);
const listShown = () => toolsAt.list[toolsAt.tool] || tab().lists[0][0];

function openTool(key) {
  if (key === "compare") return go("both");
  Object.assign(toolsAt, { tool: key, picked: null, everything: false });
  restart();
  sfClose();
  litPicks.clear();
  mediaPicked.clear();
  view === "tools" ? show() : go("tools");
}

function toolTabs(on, total) {
  return h("div", { class: "toolstabs", role: "tablist" }, ...TOOL_TABS.map(({ key, label, colour }) =>
    h("button", { class: key === on ? "on" : null, style: `--c:${colour}`, role: "tab", "aria-selected": String(key === on),
      onclick: () => key !== on && openTool(key) },
      h("i", {}), h("span", {}, label), key === on && total != null ? h("b", {}, size(total)) : null)));
}

const byFiles = () => (pref("toolsby_" + toolsAt.tool) || tab().by) !== "space";
const shareOf = e => byFiles() ? (e.count ? e.hit / e.count : 0) : (e.size ? e.hitsize / e.size : 0);
const shareSaid = e => byFiles() ? `${e.hit.toLocaleString()} of ${e.count.toLocaleString()}` : `${size(e.hitsize)} of ${size(e.size)}`;
const findFolder = (node, path) => {
  if (node.path === path) return node;
  for (const child of node.children) {
    const found = findFolder(child, path);
    if (found) return found;
  }
  return null;
};

// Picking narrows the right side; picking it again goes back to the folder the map shows.
function chooseFolder(e) {
  toolsAt.picked = toolsAt.picked === e.path ? null : e.path;
  toolsAt.everything = false;
  for (const el of document.querySelectorAll(".toolsleft [data-folder]")) el.classList.toggle("on", el.dataset.folder === toolsAt.picked);
  home.scope = toolsAt.picked ?? toolsAt.at;
  restart();
  redrawTool();
}
function openFolder(path) {
  Object.assign(toolsAt, { at: path, picked: null, everything: false });
  $("tip").style.opacity = 0;
  restart();
  show();
}
const upFolder = () => { if (toolsAt.at) openFolder(toolsAt.at.split("/").slice(0, -1).join("/")); };

function toolsChart(tree, kind) {
  const svg = s("svg"), box = h("div", { class: "chart toolschart" }, svg);
  ringsOn(svg);
  const flat = kind === "treemap";
  const draw = () => {
    const width = flat ? svg.clientWidth || 500 : 600, height = flat ? svg.clientHeight || 240 : 340;
    svg.setAttribute("viewBox", `0 0 ${width} ${height}`);
    const layout = flat ? nested(tree.children.filter(c => c.size), 0, 0, width, height, 0, []) : sunburstLayout(tree);
    // what the "small items" wedge holds is what its folder has beyond the folders drawn
    const drawn = new Set(layout.filter(x => !x.e.small).map(x => x.e.path));
    for (const { e } of layout) {
      if (!e.small) continue;
      const parent = e.of ? findFolder(tree, e.of) : tree, shown = parent.children.filter(c => drawn.has(c.path));
      for (const key of ["count", "hit", "hitsize"]) e[key] = Math.max(0, parent[key] - shown.reduce((a, c) => a + c[key], 0));
    }
    for (const { e, g, depth } of layout) {
      const share = Math.min(1, shareOf(e));
      const shape = flat ? s("rect", { class: "shape", rx: 5, x: g[0], y: g[1], width: Math.max(0, g[2]), height: Math.max(0, g[3]) })
        : s("path", { class: "shape", d: arc(g) });
      shape.style.fill = depth % 2 ? "#4a4a52" : "#55555f";
      svg.append(shape);
      // a treemap box with boxes inside lets them carry the colour
      const holds = flat && depth < levels - 1 && e.children?.length && g[2] > 50 && g[3] > 46;
      if (share > 0 && !holds) {
        const fill = flat ? s("rect", { class: "fill", rx: 3, x: g[0], y: g[1] + g[3] * (1 - share), width: Math.max(0, g[2]), height: Math.max(0, g[3] * share) })
          : s("path", { class: "fill", d: arc([g[0], g[1], g[2], g[2] + (g[3] - g[2]) * share]) });
        fill.style.fill = tab().colour;
        svg.append(fill);
      }
      if (flat && g[2] > 52 && g[3] > 20) {
        const label = s("text", { x: g[0] + 6, y: g[1] + 15 });
        label.textContent = e.name.slice(0, Math.floor((g[2] - 10) / 7));
        svg.append(label);
      }
      tipFor(shape, e, tree);
      shape.onpointermove = (move => ev => { move(ev); $("tip").textContent = `${e.name}\n${tab().word}: ${shareSaid(e)}`; })(shape.onpointermove);
      if (e.small) continue;
      shape.dataset.folder = e.path;
      shape.classList.toggle("on", toolsAt.picked === e.path);
      shape.classList.toggle("lit", isLit("source", e.path));
      shape.onclick = () => chooseFolder(e);
      shape.ondblclick = () => openFolder(e.path);
    }
    if (!flat) {
      const hub = s("circle", { class: "hub", cx: 300, cy: 170, r: 56 });
      hub.onclick = upFolder;
      const arrow = s("text", { class: "up", x: 300, y: 178, "text-anchor": "middle" }); arrow.textContent = toolsAt.at ? "↑" : "";
      svg.append(hub, arrow);
    }
  };
  setTimeout(() => { draw(); paintCopies([box]); }); // once it is on the page, so a treemap knows its width
  return box;
}

function folderRow(e) {
  const el = h("button", { class: "toolsrow" + (e.hit ? "" : " none") + (toolsAt.picked === e.path ? " on" : ""), "data-folder": e.path, title: e.path },
    h("span", { class: "name" }, icon("folder"), h("span", {}, e.name)),
    h("span", { class: "splitbar" }, h("i", { style: `width:${Math.min(100, shareOf(e) * 100)}%` })),
    h("span", { class: "meta" }, byFiles() ? e.hit.toLocaleString() : size(e.hitsize)),
    h("span", { class: "meta" }, byFiles() ? e.count.toLocaleString() : size(e.size)));
  el.onclick = () => chooseFolder(e);
  el.ondblclick = () => openFolder(e.path);
  return el;
}

// The folder list's columns: click a label to sort by it, again to turn it round.
const total = e => byFiles() ? e.count : e.size;
const flagged = e => byFiles() ? e.hit : e.hitsize;
const SORTS = {
  name: (a, b) => a.name.localeCompare(b.name, undefined, { numeric: true }),
  hit: (a, b) => flagged(b) - flagged(a),
  total: (a, b) => total(b) - total(a),
};
function sortedBy() {
  const [key, turned] = (pref("toolssort_" + toolsAt.tool) || "hit").split(" ");
  return [SORTS[key] ? key : "hit", turned === "turned"];
}
function folderHead() {
  const [by, turned] = sortedBy();
  const head = (key, label) => h("button", { class: key === by ? "on" : null, title: `Sort by ${label.toLowerCase()}`,
    onclick: () => { pref("toolssort_" + toolsAt.tool, key === by && !turned ? key + " turned" : key); show(); } },
    label, key === by ? h("i", {}, (key === "name") !== turned ? " ↑" : " ↓") : null);
  return h("div", { class: "toolshead" }, head("name", "Name"),
    h("span", {}, columnGrip(0), head("hit", tab().word)),
    h("span", {}, columnGrip(1), head("total", byFiles() ? "Files" : "Size")));
}

// The two number columns can be dragged; the name takes what is left and never drops below its minimum.
const COLUMNS_AT = [116, 68];
const columnsNow = () => (pref("toolscols") || "").split(",").map(Number).filter(w => w > 0).length === 2 ? pref("toolscols").split(",").map(Number) : [...COLUMNS_AT];
const columnsStyle = ([a, b]) => `--col1:${a}px;--col2:${b}px`;
function columnGrip(which) {
  const grip = h("i", { class: "grip", title: "Drag to resize, double-click to reset" });
  const set = widths => { grip.closest(".toolsleft").style.cssText += ";" + columnsStyle(widths); };
  grip.onpointerdown = ev => {
    ev.preventDefault();
    const cells = [...grip.closest(".toolshead").children].slice(1).map(c => c.getBoundingClientRect().width), from = ev.clientX;
    let widths = cells;
    grip.setPointerCapture(ev.pointerId);
    grip.onpointermove = move => {
      const by = move.clientX - from, fit = w => Math.round(Math.min(320, Math.max(60, w)));
      // the first grip trades with the name; the second moves the line between the two numbers
      widths = which === 0 ? [fit(cells[0] - by), fit(cells[1])] : [fit(cells[0] + by), fit(cells[1] - by)];
      set(widths);
    };
    grip.onpointerup = () => { grip.onpointermove = grip.onpointerup = null; pref("toolscols", widths.map(Math.round).join(",")); };
  };
  grip.ondblclick = () => { pref("toolscols", ""); set(COLUMNS_AT); };
  return grip;
}

async function toolsLeft(tree) {
  const kind = pref("toolschart") === "treemap" ? "treemap" : "sunburst", only = pref("toolsonly") === "1";
  const keep = (key, value) => { pref(key, value); show(); };
  const parts = tree.path.split("/").filter(Boolean);
  const [by, turned] = sortedBy();
  const rows = tree.children.filter(e => !only || e.hit).sort((a, b) => (turned ? -1 : 1) * SORTS[by](a, b));
  return h("section", { class: "toolsleft", style: `--c:${tab().colour};${columnsStyle(columnsNow())}` },
    h("div", { class: "homebar" },
      h("div", { class: "seg" }, ...[["files", "Files"], ["space", "Space"]].map(([v, t]) =>
        h("button", { class: (v === "files") === byFiles() ? "on" : null, onclick: () => keep("toolsby_" + toolsAt.tool, v) }, t))),
      h("span", { class: "key" }, h("i", {}), tab().word),
      h("div", { class: "seg" }, ...["sunburst", "treemap"].map(v => chartButton(v, v === kind, () => keep("toolschart", v))))),
    toolsChart(tree, kind),
    h("div", { class: "homebar" },
      h("div", { class: "crumbs" }, h("button", { onclick: () => openFolder("") }, "All folders"),
        ...parts.map((p, i) => h("button", { onclick: () => openFolder(parts.slice(0, i + 1).join("/")) }, p))),
      h("label", { class: "todo" }, h("input", { type: "checkbox", checked: only ? "" : null, onchange: ev => keep("toolsonly", ev.target.checked ? "1" : "0") }), "Hide folders with none")),
    h("div", { class: "toolsrows" }, rows.length ? folderHead() : null, ...rows.map(folderRow),
      rows.length ? null : h("p", { class: "meta" }, tree.children.length ? "Nothing for this tool here." : "No folders inside this one.")));
}

// The right side: the same decisions as the Files page tool, headed by the folder they are about.
function toolsSide(bar, list) {
  const scope = findFolder(toolsAt.tree, home.scope) || toolsAt.tree;
  const acts = h("div", { class: "acts" }, ...bar.querySelectorAll(".toolbar_ select, .toolbar_ button"));
  const lists = tab().lists.length < 2 ? null : h("div", { class: "homebar" }, h("div", { class: "seg" }, ...tab().lists.map(([key, label]) =>
    h("button", { class: key === listShown() ? "on" : null, onclick: () => {
      toolsAt.list[toolsAt.tool] = home.tool = key;
      restart();
      sfClose();
      litPicks.clear();
      show();
    } }, label))));
  return h("section", { class: "homepane toolpane" },
    h("header", { class: "homehead" }, h("div", { class: "headrow" },
      h("div", {}, h("h2", {}, scope.name || "All folders"), h("small", { class: "meta" }, `${tab().word}: ${plural(scope.hit, "file")} · ${size(scope.hitsize)}`)), acts)),
    lists, bar, list);
}

async function toolsDecisions() {
  const scope = findFolder(toolsAt.tree, home.scope) || toolsAt.tree;
  if (!home.scope && scope.hit > MANY && !toolsAt.everything) {
    return toolsSide(h("div", {}), h("div", { class: "homelist" },
      h("p", { class: "meta" }, "Pick a folder on the left to see what is in it."),
      btn("List everything anyway", () => { toolsAt.everything = true; redrawTool(); }, "small")));
  }
  return toolWindow(null);
}

async function toolsPage() {
  const shared = () => { const f = sfArgs(`tool:${listShown()}`).filter; return f ? { filter: f } : {}; };
  const ask_ = () => call("tool_tree", { tool: toolsAt.tool, at: toolsAt.at, depth: levels, ...shared() });
  let tree;
  try { tree = await ask_(); } catch (e) {
    if (!toolsAt.at) throw e;
    Object.assign(toolsAt, { at: "", picked: null }); // the folder is gone
    tree = await ask_();
  }
  if (toolsAt.picked && !findFolder(tree, toolsAt.picked)) toolsAt.picked = null;
  toolsAt.tree = tree;
  home.tool = listShown();
  home.scope = toolsAt.picked ?? toolsAt.at;
  const [total, left, right] = await Promise.all([
    toolsAt.at ? call("tool_tree", { tool: toolsAt.tool, at: "", depth: 1, ...shared() }).then(all => all.hitsize) : tree.hitsize,
    toolsLeft(tree), toolsDecisions(),
  ]);
  setTimeout(() => relight()); // after the page is in place
  return [toolTabs(toolsAt.tool, total), h("div", { class: "toolspage" }, left, right)];
}
