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
const OTHER = { home: homePage, tools: toolsPage, moves, projects, deletions, changes, conflicts, pile, duplicates, leftovers: leftoversPage, organize: organizePage, recode: recodeQueue, review: reviewPage, diff, apply, index: indexPage, setup: setupPage, agent: agentPage };

let sortingRest = false; // Files and "Sort the rest" are one page: light the one you used
let beforeDiff = "both"; // where Sunburst or Treemap returns to from Diff
function toolbar() {
  const browsing = !(view in OTHER);
  const seg = (items, on, pick) => h("div", { class: "seg" }, ...items.map(([v, t]) =>
    h("button", { class: v === on ? "on" : null, onclick: () => pick(v) }, t)));
  const charts_ = (on, pick) => h("div", { class: "seg" }, ...["sunburst", "treemap", "diff"].map(v => chartButton(v, v === on, () => pick(v))));
  const redraw = async () => { if (view === "diff") { picked = null; return show(); } for (const sd of shownSides()) await drawPane(sd); };
  const depth = h("label", { class: "levels" }, "Levels",
    h("select", { onchange: ev => { levels = Number(ev.target.value); pref("levels", levels); redraw(); } },
      ...[1, 2, 3, 4, 5, 6].map(n => h("option", { value: n, selected: n === levels ? "" : null }, String(n)))));
  const fold = (which, label, title) => h("button", { class: "btn", title, "aria-label": title, onclick: () => collapse(which) }, label);
  const version = busy ? null : h("label", { class: "version" }, "Version",
    h("select", { "aria-label": "Plan or branch you are working in", onchange: async ev => {
      const value = ev.target.value;
      // a new plan starts empty; Manage plans can duplicate one
      if (value.startsWith("+")) await newLine(value, value === "++" ? "" : BRANCHES.current); else await branch("switch", { name: value });
      toolbar();
      show();
    } }, ...branchOptions(BRANCHES.current), ...newOptions()));
  $("toolbar").replaceChildren(...(version ? [version] : []),
    h("div", { class: "right" }, ...(browsing || view === "diff" ? [
      seg([["planned", "Files"], ["both", "Compare"]], view === "diff" ? "both" : view, go),
      // One choice of how to look: the two charts, or the list of what changes.
      charts_(view === "diff" ? "diff" : chart, async v => {
        if (v === "diff") { if (view !== "diff") { beforeDiff = view; await go("diff"); } return; }
        chart = v;
        if (view === "diff") return go(beforeDiff);
        toolbar();
        for (const sd of shownSides()) drawChart(sd, panes[sd].folder);
      }),
      depth] : []), ...(browsing || view === "home" ? [viewButton()] : []), fold("insp", "ⓘ", "Show or hide the inspector ( ] )")));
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
  const now = await call("summary");
  BRANCHES = now.branches;
  toolbar();
  if (now.flags.conflict) offerClashes(`${BRANCHES.current}:${now.flags.conflict}`);
  const flags = now.flags, pending = now.moves, recodeCount = now.recode;
  const nav = (id, label, count, onclick) => item(id, label, view === id, onclick || (() => go(id)), count ? count.toLocaleString() : "");
  const clearing = ["duplicates", "deletions", "leftovers"].includes(view);
  // Built afresh for each section, since one button cannot sit in two places.
  const open_ = (id, sorting) => () => { sortingRest = sorting; go(id); };
  const comparing = view === "both" || view === "diff";
  const planning = all => [
    item("spark", "Connect Agent", view === "agent", () => go("agent"), "", COLORS.verified),
    item("current", "Files", view === "home" && !sortingRest, open_("home", false)),
    item("wrench", "Tools", view === "tools" || (!all && comparing), () => go("tools")),
    ...(all ? [item("both", "Compare", comparing, () => go("both")), nav("conflicts", "Conflicts", flags.conflict)] : []),
    item("changes", "Manage plans", view === "changes", () => go("changes"))];
  const steps = () => [
    item("candidates", "1. Clear out", clearing, () => go("duplicates")),
    item("calendar", "2. File projects", view === "organize", () => go("organize")),
    item("current", "3. Sort the rest", view === "home" && sortingRest, open_("home", true)),
    item("changes", "4. Review", view === "review", () => go("review"))];
  $("nav").replaceChildren(
    phase(1, "index", "Index", indexed ? "Done" : "Not run",
      item("current", "Setup", view === "setup", () => go("setup")),
      nav("index", "Index")),
    phase(2, "steps", "Plan", "", ...planning()),
    phase(3, "apply", "Apply", "",
      item("apply", "Move files", view === "apply", () => go("apply")),
      item("video", "Re-encode", view === "recode", () => go("recode"), String(recodeCount || ""))),
    // hidden until the whale is clicked five times
    ...(pref("alltools") !== "1" ? [] : [
    phase("⋯", "tools", "All tools", "",
      ...planning(true),
      item("file", "Browse original", view === "planned" && !branchOf("planned"), () => go("planned")),
      h("span", { class: "tag" }, "Steps"),
      ...steps(),
      h("span", { class: "tag" }, "Review tools"),
      nav("moves", "Moves", pending),
      item("candidates", "Deletes", view === "deletions", () => go("deletions"), String(flags.candidate || "")),
      nav("duplicates", "Duplicates", flags.duplicate),
      item("project", "Projects", view === "projects", () => go("projects")),
      item("file", "Leftovers", view === "leftovers", () => go("leftovers")),
      item("video", "Re-encode", view === "recode", () => go("recode"), String(recodeCount || "")))]));
  places = now.places;
  const marked = flags.deleted || 0, pile = $("pile");
  pile.title = marked ? `Trash: ${plural(marked, "file")}, ${size(flags.dsize || 0)}` : "Trash";
  pile.setAttribute("aria-label", pile.title);
  pile.replaceChildren(icon("trash"), h("span", {}, "Trash"), h("small", {}, marked ? marked.toLocaleString() : ""));
  if (pileCount >= 0 && marked !== pileCount) { pile.classList.remove("bump"); void pile.offsetWidth; pile.classList.add("bump"); }
  pileCount = marked;
}

let factsAsked = null;
async function show() {
  const mine = ++turn, box = $("view");
  $("tip").style.opacity = 0;
  toolbar();
  if (!YEARS.length && !busy && view !== "index" && view !== "setup" && view !== "agent") {
    // these read many files: the Files and Tools pages do not wait for them
    factsAsked ||= (async () => { YEARS = await call("years"); MEDIA = await call("media_summary"); forgetBars(); })().finally(() => { factsAsked = null; });
    if (view !== "home" && view !== "tools") await factsAsked;
    else factsAsked.catch(() => {});
  }
  const typingIn = document.activeElement?.closest(".filters") && document.activeElement;
  // Compare is one of the tools, so the tabs stay above it
  const tabs = view === "both" || view === "diff" ? toolTabs("compare") : null;
  if (mine !== turn) return;
  if (view in OTHER) {
    const nodes = await OTHER[view]();
    if (mine !== turn) return;
    const top = box.querySelector(".scroll")?.scrollTop || 0;
    // Redrawing the screen you are on swaps the content quietly, with no entrance again.
    const again = box.dataset.view === view;
    box.dataset.view = view;
    const scroll = h("div", { class: "scroll" + (again ? " calm" : "") }, ...nodes);
    box.replaceChildren(...(tabs ? [tabs] : []), scroll);
    scroll.scrollTop = top;
    if (typingIn && box.contains(typingIn)) typingIn.focus();
    return;
  }
  const sides = shownSides();
  box.dataset.view = view;
  box.replaceChildren(...(tabs ? [tabs] : []), h("div", { class: "panes" + (sides.length === 3 ? " two three" : sides.length === 2 ? " two" : "") }, ...sides.map(buildPane)));
  await Promise.all(sides.map(drawPane));
}

// A new index can put files where the plan wants to put others: ask once, for each plan.
async function offerClashes(key) {
  if (sessionStorage.getItem("clashes") === key || $("ask").open) return;
  sessionStorage.setItem("clashes", key);
  try {
    const found = await call("clashes");
    if (!found.skip || $("ask").open) return; // nothing the plan moved: nothing to choose
    const choice = await askClash(found, { title: "collide in this plan", note: "New files may have appeared where the plan puts others.", skip: "Leave in Source", cancel: "Not now" });
    if (choice) await finish(await call("clashes", { action: choice === "skip" ? "source" : choice }));
  } catch (e) { say(e.message, null, true); }
}

async function go(next) {
  if (busy && next !== "index" && next !== "setup" && next !== "agent") return say("Indexing is running");
  // Arriving from elsewhere, the panes you edit in and the original start as themselves.
  // Files opens on the current files; the other panes start on the plan you have open.
  if (next !== "diff" && view !== "diff") {
    panes.current.branch = undefined;
    panes.planned.branch = next === "planned" ? "" : undefined;
  }
  // the Files page keeps its own folder and tool; the Tools page borrows them
  if (view === "tools" && next !== "tools") { home.tool = null; home.scope = home.source || ""; }
  if (next === "tools" && view !== "tools") restart();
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
// The secret switch: five quick clicks on the whale show or hide "All tools".
let whale = [];
document.querySelector(".logo").onclick = async () => {
  const now = Date.now();
  whale = [...whale.filter(t => now - t < 2000), now];
  if (whale.length < 5) return;
  whale = [];
  const show_ = pref("alltools") !== "1";
  pref("alltools", show_ ? "1" : "0");
  if (show_) pref("shut-tools", "");
  await sidebar();
  say(show_ ? "All tools shown" : "All tools hidden");
};
// From the Files windows, Trash goes the same way as Delete there, which also removes folders you made.
dropTarget($("pile"), items => items.every(i => i.from) ? arrange("deleted", "", items) : edit("delete", {}, items));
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
  if (view === "home" && (key === "backspace" || key === "delete") && selected.size) return run(() => { if (["source", "sorted"].includes(items()[0].from)) arrange("deleted"); });
  if (view === "home" && (key === "k" || key === "enter") && !cmd) return;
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
  else { view = "home"; await Promise.all([sidebar(), show()]); } // the menu does not wait for the page
});
