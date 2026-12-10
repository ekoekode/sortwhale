"use strict";
// ---------- frame ----------
let BRANCHES = { current: "Plan 1 (Suggested)", plan: "Plan 1 (Suggested)", branches: [{ name: "Plan 1 (Suggested)", plan: null, changes: 0 }] };
async function branch(action, extra = {}) {
  const out = await call("branches", { action, ...extra });
  BRANCHES = out;
  clearSelection();
  redoStack.length = 0;
  await refresh();
  toolbar();
  return out.result;
}
const OTHER = { moves, projects, deletions, changes, conflicts, pile, duplicates, leftovers: leftoversPage, organize: organizePage, recode: recodeQueue, diff, apply, index: indexPage, setup: setupPage, agent: agentPage };

let beforeDiff = "both"; // where Sunburst or Treemap returns to from Diff
function toolbar() {
  const browsing = !(view in OTHER);
  const seg = (items, on, pick) => h("div", { class: "seg" }, ...items.map(([v, t]) =>
    h("button", { class: v === on ? "on" : null, onclick: () => pick(v) }, t)));
  const redraw = async () => { if (view === "diff") { picked = null; return show(); } for (const sd of shownSides()) await drawPane(sd); };
  const depth = h("label", { class: "levels" }, "Levels",
    h("select", { onchange: ev => { levels = Number(ev.target.value); pref("levels", levels); redraw(); } },
      ...[1, 2, 3, 4, 5, 6].map(n => h("option", { value: n, selected: n === levels ? "" : null }, String(n)))));
  const fold = (which, label, title) => h("button", { class: "btn", title, "aria-label": title, onclick: () => collapse(which) }, label);
  $("toolbar").replaceChildren(
    h("div", { class: "right" }, ...(browsing || view === "diff" ? [
      seg([["planned", "Files"], ["both", "Side by side"]], view === "diff" ? "both" : view, go),
      // One choice of how to look: the two charts, or the list of what changes.
      seg([["sunburst", "◔ Sunburst"], ["treemap", "▦ Treemap"], ["diff", "⇄ Diff"]], view === "diff" ? "diff" : chart, async v => {
        if (v === "diff") { if (view !== "diff") { beforeDiff = view; await go("diff"); } return; }
        chart = v;
        if (view === "diff") return go(beforeDiff);
        toolbar();
        for (const sd of shownSides()) drawChart(sd, panes[sd].folder);
      }),
      depth] : []), fold("insp", "ⓘ", "Show or hide the inspector ( ] )")));
}
const appBox = () => document.querySelector(".app");
function collapse(which) {
  const box = appBox();
  const off = box.classList.toggle("no-" + which);
  if (!narrow.matches) pref("no-" + which, off ? "1" : "0");
  setTimeout(() => dispatchEvent(new Event("resize")), 480);
}
// A narrow window starts with the icon rail; ☰ still opens it, without changing your saved choice.
const narrow = matchMedia("(max-width: 900px)");
const fitSide = () => {
  appBox().classList.toggle("no-side", narrow.matches || pref("no-side") === "1");
  appBox().classList.toggle("no-insp", narrow.matches || pref("no-insp") !== "0");
};
narrow.addEventListener("change", fitSide);
fitSide();
// The side panel never opens by itself: only ⓘ or ] shows it.
const shownSides = () => view === "both" ? bothSides : view in OTHER ? [] : [view];

async function sidebar() {
  const item = (art, label, on, onclick, note, tint) => h("button", { class: "nav" + (on ? " on" : ""), title: label, onclick }, h("b", {}, icon(art, tint)), h("span", {}, label), h("small", {}, note || ""));
  // Sections, each a drop-down. In the icon rail every item stays visible.
  const phase = (n, key, title, note, ...kids) => {
    const shut = pref("shut-" + key) === "1";
    const box = h("div", { class: "phase" + (shut ? " shut" : "") });
    const head = h("button", { class: "phead-nav", title, "aria-expanded": String(!shut), onclick: () => {
      const now = box.classList.toggle("shut");
      head.setAttribute("aria-expanded", String(!now));
      pref("shut-" + key, now ? "1" : "");
    } }, h("b", {}, String(n)), h("span", {}, title), h("small", {}, note), h("i", {}, "›"));
    // each run of items between tags is one pill when the sidebar is narrow
    const parts = [];
    let pill = null;
    for (const kid of kids) {
      if (kid.classList.contains("tag")) { parts.push(kid); pill = null; continue; }
      if (!pill) parts.push(pill = h("div", { class: "railpill" }));
      pill.append(kid);
    }
    box.append(head, h("div", { class: "drop-body" }, h("div", {}, ...parts)));
    return box;
  };
  if (busy) {
    // the data is locked while indexing, so only what needs none of it is shown
    $("nav").replaceChildren(
      phase(1, "index", "Index", "Running",
        item("current", "Setup", view === "setup", () => go("setup")),
        item("index", "Index", view === "index", () => go("index"))),
      phase(2, "agents", "Agents", "",
        item("spark", "Connect Agent", view === "agent", () => go("agent"), "", COLORS.verified)));
    return;
  }
  BRANCHES = await call("branches");
  toolbar();
  const root = await call("list", { side: "planned", path: "" });
  const sorted = await call("list", { side: "planned", path: TOP });
  const pending = (await call("moves", { state: "undecided" })).total;
  const recodeCount = (await call("recode_list", { limit: 1 })).total;
  const nav = (id, label, count, onclick) => item(id, label, view === id, onclick || (() => go(id)), count ? count.toLocaleString() : "");
  $("nav").replaceChildren(
    phase(1, "index", "Index", indexed ? "Done" : "Not run",
      item("current", "Setup", view === "setup", () => go("setup")),
      nav("index", "Index")),
    phase(2, "plans", "Plan", "",
      item("current", "Files", view === "planned" && !branchOf("planned"), () => go("planned")),
      h("span", { class: "tag" }, "Plans"),
      item("both", "Side by side", view === "both" || view === "diff", () => go("both")),
      nav("conflicts", "Conflicts", root.flags.conflict),
      item("changes", "Manage plans", view === "changes", () => go("changes")),
      h("span", { class: "tag" }, "Review tools"),
      nav("moves", "Moves", pending),
      item("candidates", "Deletes", view === "deletions", () => go("deletions"), String(root.flags.candidate || "")),
      nav("duplicates", "Duplicates", root.flags.duplicate),
      item("project", "Projects", view === "projects", () => go("projects")),
      item("calendar", "File projects", view === "organize", () => go("organize")),
      item("file", "Leftovers", view === "leftovers", () => go("leftovers")),
      item("video", "Re-encode", view === "recode", () => go("recode"), String(recodeCount || "")),
      h("span", { class: "tag" }, "Agents"),
      item("spark", "Connect Agent", view === "agent", () => go("agent"), "", COLORS.verified)),
    phase(3, "apply", "Apply", "",
      item("apply", "Apply plan", view === "apply", () => go("apply"))));
  places = [...root.children || [], ...sorted?.children || []].filter(c => c.kind === "dir").map(c => c.path);
  const marked = root.flags.deleted || 0, pile = $("pile");
  pile.title = marked ? `Trash: ${plural(marked, "file")}, ${size(root.flags.dsize || 0)}` : "Trash";
  pile.setAttribute("aria-label", pile.title);
  pile.replaceChildren(icon("trash"), h("span", {}, "Trash"), h("small", {}, marked ? marked.toLocaleString() : ""));
  if (pileCount >= 0 && marked !== pileCount) { pile.classList.remove("bump"); void pile.offsetWidth; pile.classList.add("bump"); }
  pileCount = marked;
}

async function show() {
  const mine = ++turn, box = $("view");
  $("tip").style.opacity = 0;
  toolbar();
  if (!YEARS.length && !busy && view !== "index" && view !== "setup" && view !== "agent") { YEARS = await call("years"); MEDIA = await call("media_summary"); forgetBars(); }
  const typingIn = document.activeElement?.closest(".filters") && document.activeElement;
  if (view in OTHER) {
    const nodes = await OTHER[view]();
    if (mine !== turn) return;
    const top = box.querySelector(".scroll")?.scrollTop || 0;
    // Redrawing the screen you are on swaps the content quietly, with no entrance again.
    const again = box.dataset.view === view;
    box.dataset.view = view;
    const scroll = h("div", { class: "scroll" + (again ? " calm" : "") }, ...nodes);
    box.replaceChildren(scroll);
    scroll.scrollTop = top;
    if (typingIn && box.contains(typingIn)) typingIn.focus();
    return;
  }
  const sides = shownSides();
  box.dataset.view = view;
  box.replaceChildren(h("div", { class: "panes" + (sides.length === 3 ? " two three" : sides.length === 2 ? " two" : "") }, ...sides.map(buildPane)));
  await Promise.all(sides.map(drawPane));
}

async function go(next) {
  if (busy && next !== "index" && next !== "setup" && next !== "agent") return say("Indexing is running");
  // Arriving from elsewhere, the panes you edit in and the original start as themselves.
  // Files opens on the current files; the other panes start on the plan you have open.
  if (next !== "diff" && view !== "diff") {
    panes.current.branch = undefined;
    panes.planned.branch = next === "planned" ? "" : undefined;
  }
  view = next;
  focus = next === "current" ? "current" : "planned";
  selected.clear(); anchor = null; closeMenu(); inspect(); actionBar();
  $("view").classList.add("out");
  await new Promise(done => setTimeout(done, still ? 0 : 200));
  await show();
  await sidebar();
  $("view").classList.remove("out");
}

// Update what is on screen without rebuilding it, so changes animate.
async function refresh() {
  await Promise.all([sidebar(), ...(shownSides().length ? shownSides().map(drawPane) : [show()])]);
}

$("pile").onclick = () => go("pile");
$("burger").onclick = () => collapse("side");
dropTarget($("pile"), items => edit("delete", {}, items));
let resizing;
addEventListener("resize", () => { clearTimeout(resizing); resizing = setTimeout(() => { for (const sd of shownSides()) if (panes[sd].folder) drawChart(sd, panes[sd].folder); }, 150); });
// The row the keyboard acts from, or the middle of the screen.
function near() {
  const el = [...document.querySelectorAll("[data-key].sel")].find(x => x instanceof HTMLElement);
  const r = el?.getBoundingClientRect();
  return r ? { x: r.left + 40, y: r.bottom + 4 } : { x: innerWidth / 2 - 130, y: innerHeight / 3 };
}
addEventListener("keydown", e => {
  if ($("ask").open) return;
  if ($("preview").open) {
    if (e.key === " " && e.target.tagName !== "VIDEO" && e.target.tagName !== "AUDIO") { e.preventDefault(); closePreview(); }
    return;
  }
  const cmd = e.metaKey || e.ctrlKey, key = e.key.toLowerCase();
  if (key === "escape") return $("menu").className ? closeMenu() : clearSelection();
  if (/INPUT|SELECT/.test(e.target.tagName)) return;
  const run = f => { e.preventDefault(); f(); };
  const box = document.querySelector("[data-key].sel")?.closest("[data-list]") || document.querySelector("[data-list]");
  const all = box ? [...box.querySelectorAll("[data-key]")] : [];
  const one = selected.size === 1 && items()[0];
  if (cmd && key === "z") return run(e.shiftKey ? redo : undo);
  if (cmd && key === "a") return run(() => { for (const x of all) selected.set(x.dataset.key, x.item); mark(); });
  if (cmd && key === "g") return run(() => { if (selected.size && planned()) newFolder(near()); });
  if (cmd && key === "arrowup") return run(() => { if (!(view in OTHER)) up(focus); });
  if (cmd && key === "arrowdown") return run(() => { if (one?.e?.kind === "dir") open(one.side, one.e.path); });
  if ((key === "arrowdown" || key === "arrowup") && all.length) return run(() => {
    const at = all.findIndex(x => x.dataset.key === cursor);
    const next = all[at < 0 ? 0 : Math.max(0, Math.min(all.length - 1, at + (key === "arrowdown" ? 1 : -1)))];
    const from = anchor;
    pick(next, { shiftKey: e.shiftKey });
    if (e.shiftKey && from) anchor = from;
    next.scrollIntoView({ block: "nearest" });
  });
  if (key === " " && one && fileId(one)) return run(() => preview(fileId(one)));
  if ((key === "backspace" || key === "delete") && selected.size && !onPile()) return run(() => edit("delete"));
  if (key === "k" && !cmd && selected.size) return run(() => edit("keep"));
  if (key === "enter" && e.target.tagName !== "BUTTON" && one?.e && !(view in OTHER)) return run(() => renameSel(near()));
  if (key === "[") collapse("side");
  if (key === "]") collapse("insp");
});
addEventListener("pointerdown", e => { if (!$("menu").contains(e.target)) closeMenu(); }, true);
inspect();
watch().then(async state => {
  if (state.running || !state.stats.finished) { view = state.running || state.settings?.root ? "index" : "setup"; await show(); sidebar(); }
  else { await show(); sidebar(); }
});
