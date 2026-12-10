"use strict";
// ---------- the Tools page: one job at a time, a two-tone map of folders on the left ----------
const TOOL_TABS = [["duplicates", "Duplicates", COLORS.duplicate], ["clean", "Clean up", COLORS.deleted],
  ["organize", "Organize", COLORS.moved], ["media", "Media", COLORS.recode], ["compare", "Compare", COLORS.unreviewed]];
// where the map is, the folder picked on it, and how the share is measured
const toolsAt = { at: "", picked: null, tree: null, everything: false };
// past this, listing every duplicate takes long enough to ask first
const MANY = 20000;

function toolTabs(on, total) {
  return h("div", { class: "toolstabs", role: "tablist" }, ...TOOL_TABS.map(([key, label, colour]) => {
    const built = key === "duplicates" || key === "compare";
    return h("button", { class: key === on ? "on" : null, style: `--c:${colour}`, role: "tab", "aria-selected": String(key === on),
      disabled: built ? null : "", title: built ? null : "Not built yet", onclick: () => key !== on && go(key === "compare" ? "both" : "tools") },
      h("i", {}), h("span", {}, label), key === "duplicates" && total != null ? h("b", {}, size(total)) : null);
  }));
}
const duplicatedTotal = async () => (await call("tool_tree", { tool: "duplicates", at: "", depth: 1 })).hitsize;

const byFiles = () => pref("toolsby") !== "space";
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
        fill.style.fill = COLORS.duplicate;
        svg.append(fill);
      }
      if (flat && g[2] > 52 && g[3] > 20) {
        const label = s("text", { x: g[0] + 6, y: g[1] + 15 });
        label.textContent = e.name.slice(0, Math.floor((g[2] - 10) / 7));
        svg.append(label);
      }
      tipFor(shape, e, tree);
      shape.onpointermove = (move => ev => { move(ev); $("tip").textContent = `${e.name}\nDuplicated: ${shareSaid(e)}`; })(shape.onpointermove);
      if (e.small) continue;
      shape.dataset.folder = e.path;
      shape.classList.toggle("on", toolsAt.picked === e.path);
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
  setTimeout(draw); // once it is on the page, so a treemap knows its width
  return box;
}

function folderRow(e) {
  const el = h("button", { class: "toolsrow" + (e.hit ? "" : " none") + (toolsAt.picked === e.path ? " on" : ""), "data-folder": e.path, title: e.path },
    h("span", { class: "name" }, icon("folder"), h("span", {}, e.name)),
    h("span", { class: "splitbar" }, h("i", { style: `width:${Math.min(100, shareOf(e) * 100)}%` })),
    h("span", { class: "meta" }, shareSaid(e)));
  el.onclick = () => chooseFolder(e);
  el.ondblclick = () => openFolder(e.path);
  return el;
}

async function toolsLeft(tree) {
  const kind = pref("toolschart") === "treemap" ? "treemap" : "sunburst", only = pref("toolsonly") === "1";
  const keep = (key, value) => { pref(key, value); show(); };
  const parts = tree.path.split("/").filter(Boolean);
  const weigh = e => byFiles() ? e.hit : e.hitsize;
  const rows = tree.children.filter(e => !only || e.hit).sort((a, b) => weigh(b) - weigh(a));
  return h("section", { class: "toolsleft", style: `--c:${COLORS.duplicate}` },
    h("div", { class: "homebar" },
      h("div", { class: "seg" }, ...[["files", "Files"], ["space", "Space"]].map(([v, t]) =>
        h("button", { class: (v === "files") === byFiles() ? "on" : null, onclick: () => keep("toolsby", v) }, t))),
      h("span", { class: "key" }, h("i", {}), "Duplicated"),
      h("div", { class: "seg" }, ...["sunburst", "treemap"].map(v => chartButton(v, v === kind, () => keep("toolschart", v))))),
    toolsChart(tree, kind),
    h("div", { class: "homebar" },
      h("div", { class: "crumbs" }, h("button", { onclick: () => openFolder("") }, "All folders"),
        ...parts.map((p, i) => h("button", { onclick: () => openFolder(parts.slice(0, i + 1).join("/")) }, p))),
      h("label", { class: "todo" }, h("input", { type: "checkbox", checked: only ? "" : null, onchange: ev => keep("toolsonly", ev.target.checked ? "1" : "0") }), "Only duplicated")),
    h("div", { class: "toolsrows" }, ...rows.map(folderRow),
      rows.length ? null : h("p", { class: "meta" }, tree.children.length ? "Nothing duplicated here." : "No folders inside this one.")));
}

// The right side: the same decisions as the Files page tool, headed by the folder they are about.
function toolsSide(bar, list) {
  const scope = findFolder(toolsAt.tree, home.scope) || toolsAt.tree;
  const acts = h("div", { class: "acts" }, ...bar.querySelectorAll(".toolbar_ button"));
  return h("section", { class: "homepane toolpane" },
    h("header", { class: "homehead" }, h("div", { class: "headrow" },
      h("div", {}, h("h2", {}, scope.name || "All folders"), h("small", { class: "meta" }, `Duplicated: ${plural(scope.hit, "file")} · ${size(scope.hitsize)}`)), acts)),
    bar, list);
}

async function toolsDecisions() {
  const scope = findFolder(toolsAt.tree, home.scope) || toolsAt.tree;
  if (!home.scope && scope.hit > MANY && !toolsAt.everything) {
    return toolsSide(h("div", {}), h("div", { class: "homelist" },
      h("p", { class: "meta" }, "Pick a folder on the left to see its duplicates."),
      btn("List every folder's duplicates", () => { toolsAt.everything = true; redrawTool(); }, "small")));
  }
  return toolWindow(null);
}

async function toolsPage() {
  const ask_ = () => call("tool_tree", { tool: "duplicates", at: toolsAt.at, depth: levels });
  let tree;
  try { tree = await ask_(); } catch (e) {
    if (!toolsAt.at) throw e;
    Object.assign(toolsAt, { at: "", picked: null }); // the folder is gone
    tree = await ask_();
  }
  if (toolsAt.picked && !findFolder(tree, toolsAt.picked)) toolsAt.picked = null;
  toolsAt.tree = tree;
  home.tool = "duplicates";
  home.scope = toolsAt.picked ?? toolsAt.at;
  const total = toolsAt.at ? await duplicatedTotal() : tree.hitsize;
  return [toolTabs("duplicates", total), h("div", { class: "toolspage" }, await toolsLeft(tree), await toolsDecisions())];
}
