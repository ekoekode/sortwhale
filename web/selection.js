"use strict";
// ---------- selection and editing ----------
const keyOf = (side, e) => side + "|" + e.path + "|" + e.ids.join();
// A planned folder may be virtual, or merge several real ones: address it by path.
const itemOf = (side, e) => ({ e, side, ...(e.kind === "dir" && kindOf(side) === "planned" ? { ids: [], folder: e.path } : { ids: e.ids }) });

// Finder rules: click picks one, ⌘ adds or removes, ⇧ takes everything in between.
let anchor = null, cursor = null;
let kept = new Map(); // what was picked before the current ⇧ range, so the range does not erase it
function pick(el, ev = {}) {
  const key = el.dataset.key, box = el.closest("[data-list]");
  focus = el.item.side || focus;
  if (ev.shiftKey && box) {
    const all = [...box.querySelectorAll("[data-key]")];
    const from = all.findIndex(x => x.dataset.key === anchor), to = all.indexOf(el);
    selected.clear();
    for (const [k, v] of kept) selected.set(k, v);
    for (const x of all.slice(Math.min(from < 0 ? to : from, to), Math.max(from, to) + 1)) selected.set(x.dataset.key, x.item);
  } else if (ev.metaKey || ev.ctrlKey || ev.shiftKey) {
    if (!selected.delete(key)) selected.set(key, el.item);
    anchor = key;
    kept = new Map(selected);
  } else {
    selected.clear(); selected.set(key, el.item); anchor = key;
    kept = new Map();
  }
  cursor = key;
  mark();
  // a moment later, so a double-click lands on the same row
  setTimeout(() => { if (!dragging) reveal(el); }, 220);
}
// Scroll what you picked out from behind the selection bar, which floats over the bottom.
function reveal(el) {
  const bar = $("actions");
  if (!el.isConnected || el instanceof SVGElement || !bar.classList.contains("up")) return;
  let box = el.parentElement;
  while (box && !(box.scrollHeight > box.clientHeight && /auto|scroll/.test(getComputedStyle(box).overflowY))) box = box.parentElement;
  if (!box) return;
  const row = el.getBoundingClientRect(), seen = box.getBoundingClientRect();
  const barTop = bar.parentElement.getBoundingClientRect().bottom - 10 - bar.offsetHeight;
  const hidden = row.bottom - (Math.min(seen.bottom, barTop) - 8);
  if (hidden > 0) box.scrollBy({ top: hidden, behavior: "smooth" });
}
// Anything selectable: lists, trees and charts share this.
function selectable(el, key, item) {
  el.dataset.key = key;
  el.item = item;
  el.classList.toggle("sel", selected.has(key));
  el.onclick = ev => { ev.stopPropagation(); if (!justDragged) pick(el, ev); };
  el.onmousedown = ev => { if (ev.shiftKey) { ev.preventDefault(); getSelection().removeAllRanges(); } };
  el.ondblclick = () => { const id = fileId(item); if (id) preview(id); };
  el.oncontextmenu = ev => { ev.preventDefault(); if (!selected.has(key)) pick(el); contextMenu(ev.clientX, ev.clientY); };
}
function mark() {
  document.querySelectorAll("[data-key]").forEach(el => el.classList.toggle("sel", selected.has(el.dataset.key)));
  inspect();
  actionBar();
  followScope();
}
function clearSelection() { kept = new Map(); selected.clear(); anchor = cursor = null; closeMenu(); mark(); }

const redoStack = [];
const plural = (n, word) => `${n.toLocaleString()} ${word}${n === 1 ? "" : "s"}`;
async function finish(out) {
  redoStack.length = 0;
  dragging = null;
  selected.clear();
  closeMenu();
  await refresh();
  mark();
  const left = (out.left || 0) + (out.locked || 0);
  say((out.changes ? plural(out.changes, "change") : "Nothing to change") + (left ? ` · ${left.toLocaleString()} left alone (private, kept, protected or in use)` : ""), out.change_set);
}
// Marking something in a protected folder by hand asks first.
async function editCall(args) {
  let out = await call("edit", args);
  if (out.protected) {
    if (!await ask("This is in a protected folder. Mark it for Trash anyway?", { input: false, ok: "Mark it" })) return null;
    out = await call("edit", { ...args, sure: true });
  }
  return out;
}
async function edit(action, extra = {}, items = [...selected.values()]) {
  if (!items.length) return;
  const out = await editCall({
    action, ...extra,
    ids: items.filter(i => !i.folder && !i.pile).flatMap(i => i.ids),
    folders: items.filter(i => i.folder).map(i => i.folder),
    pile: items.filter(i => i.pile).map(i => i.pile),
  });
  if (out) await finish(out);
}
async function undo() {
  const last = (await call("history")).find(c => !c.undone && c.author === "user");
  if (!last) return say("Nothing to undo");
  await call("flip", { id: last.id }); redoStack.push(last.id); await refresh(); mark(); say("Undone");
}
async function redo() {
  const id = redoStack.pop();
  if (!id) return say("Nothing to redo");
  await call("flip", { id }); await refresh(); mark(); say("Redone");
}

// ---------- preview: streamed from the server, read only ----------
const LARGE = 500e6; // above this, ask before streaming an original
const fileId = i => i.e ? i.e.kind !== "dir" && i.ids[0] : !i.pile && !i.folder && i.ids?.[0];

function closePreview() {
  const d = $("preview");
  if (d.open) d.close();
  d.replaceChildren(); // removing the player stops the stream
}
async function download(file) {
  if (!await ask(`Download “${file.name}” (${size(file.size)})?`, { input: false, ok: "Download" })) return;
  h("a", { href: file.url + "&dl=1", download: file.name }).click();
}
async function preview(id) {
  $("tip").style.opacity = 0;
  const file = await call("preview", { id });
  const d = $("preview");
  const stage = h("div", { class: "stage" });
  const note = (message, ...more) => stage.replaceChildren(h("div", { class: "none" }, icon(typeOf(file.name)), h("p", {}, message), ...more));
  const get = () => btn("Download…", () => download(file), "pri");
  const play = () => {
    const failed = () => note("This browser can’t play it.", get());
    const make = {
      image: () => h("img", { src: file.url, alt: file.name, onerror: failed }),
      video: () => h("video", { src: file.url, controls: "", autoplay: "", preload: "metadata", onerror: failed }),
      audio: () => h("audio", { src: file.url, controls: "", autoplay: "", preload: "metadata", onerror: failed }),
      pdf: () => h("iframe", { src: file.url, title: file.name }),
      text: () => h("iframe", { src: file.url, title: file.name }),
    };
    stage.replaceChildren(make[file.kind]());
  };
  if (!file.kind) note("No preview for this type.", get());
  else if (file.size > LARGE) note(`Large original, ${size(file.size)}.`, h("div", { class: "bar" }, btn("Stream", play), get()));
  else play();
  closePreview();
  d.replaceChildren(h("header", {}, h("strong", { title: file.name }, file.name), h("span", { class: "meta" }, size(file.size)),
    btn("Download…", () => download(file)), h("button", { class: "btn", "aria-label": "Close", onclick: closePreview }, "✕")), stage);
  d.oncancel = closePreview;
  d.showModal();
}


// ---------- your file manager, in its own tab ----------
const managerUrl = folder => {
  const path = `${LINK.base}/${folder}${folder ? "/" : ""}`;
  return LINK.template.replaceAll("{path}", encodeURIComponent(path)).replaceAll("{path2}", encodeURIComponent(encodeURIComponent(path)));
};

// Files are where they were indexed, so always open the current location.
async function fileManager(item) {
  if (!LINK.template) return say("Add a file manager link under Setup", null, true);
  const tab = window.open("", "_blank"); // opened now, so it is not blocked as a popup
  if (!tab) return say("Allow pop-ups for this page", null, true);
  tab.opener = null;
  let path = item.pile;
  if (path === undefined && item.ids?.length) {
    const [info] = await call("info", { ids: item.ids.slice(0, 1) });
    path = info.kind === "dir" ? info.path : info.path.split("/").slice(0, -1).join("/");
  }
  if (path === undefined) path = item.e?.path || "";
  tab.location = managerUrl(path);
}

// ---------- popovers, menu and action bar ----------
function closeMenu() { $("menu").className = ""; }
function popup(x, y, nodes) {
  const m = $("menu");
  m.replaceChildren(...nodes);
  m.className = "up";
  m.style.left = Math.max(8, Math.min(x, innerWidth - m.offsetWidth - 8)) + "px";
  m.style.top = Math.max(8, Math.min(y, innerHeight - m.offsetHeight - 8)) + "px";
}
// A one-field popover beside the pointer.
function field(at, label, value, done, options = []) {
  const input = h("input", { value, placeholder: label, "aria-label": label, autocomplete: "off", list: options.length ? "places" : null });
  popup(at.x, at.y, [h("form", { onsubmit: ev => { ev.preventDefault(); if (input.value.trim()) { closeMenu(); done(input.value.trim()); } } },
    h("label", {}, label), input, h("datalist", { id: "places" }, ...options.map(o => h("option", { value: o }))))]);
  input.focus();
  input.select();
}

const items = () => [...selected.values()];
// A folder already includes what is inside it, so do not count that twice.
function sizeOf(list) {
  const where = i => i.pile || i.at || i.e?.path;
  const folders = list.filter(i => i.pile || i.e?.kind === "dir").map(i => (i.side || "") + "|" + where(i) + "/");
  return list.filter(i => !folders.some(f => ((i.side || "") + "|" + where(i)).startsWith(f)))
    .reduce((a, i) => a + (i.e ? i.e.size : i.size || 0), 0);
}
const onPile = () => view === "pile";
const planned = () => shownSides().includes(focus) && kindOf(focus) === "planned" && !readOnly(focus);
const join = (folder, name) => folder ? folder + "/" + name : name;
let places = []; // folders offered by "Move to"

const renameSel = at => field(at, "Rename", items()[0].e.name, v => edit("rename", { rename: v }));
const moveSel = at => field(at, "Move to", "", v => edit("move", { into: v.replace(/^\/+|\/+$/g, "") }), places);
const scoreSel = at => field(at, "Delete confidence 1–10", "", v => edit("score", { text: v }));
// Send audio and video to be re-encoded at High, Medium or Low. Apply first only moves them to the re-encode folder.
const MEDIA_NAME = /\.(mp4|m4v|mov|mkv|webm|avi|mpg|mpeg|mts|m2ts|ts|mxf|wmv|flv|3gp|ogv|mp3|wav|m4a|aac|flac|ogg|opus|aif|aiff|wma|ac3|caf|mka)$/i;
const hasMedia = () => items().some(i => i.e && (i.e.kind === "dir" || MEDIA_NAME.test(i.e.name || "")));
function recodeSel(at) {
  const pick = profile => { closeMenu(); edit("recode", { profile }); };
  popup(at.x, at.y, [h("div", { class: "recodepick" }, h("label", {}, "Re-encode at"),
    ...[["high", "High", "Best quality, larger files"], ["medium", "Medium", "Balanced"], ["low", "Low", "Smallest files"]].map(([k, name, note]) =>
      h("button", { class: "mi", onclick: ev => { ev.stopPropagation(); pick(k); } }, h("span", {}, name), h("kbd", {}, note))),
    h("small", { class: "meta" }, "Applies once the file is sorted. Size and frame rate stay the same."))]);
}
const groupHere = () => panes[focus].path; // new folders appear where you are looking

async function moveGroups(groups) {
  await finish(await call("edit", { action: "move_many", groups: groups.map(([into, list]) => ({
    into, ids: list.filter(i => !i.folder).flatMap(i => i.ids), folders: list.filter(i => i.folder).map(i => i.folder) })) }));
}
const newFolder = at => field(at, "New folder with selection", "New Folder",
  name => moveGroups([[join(groupHere(), name.replaceAll("/", "-")), items()]]));
function sortIntoFolders(mode) {
  const groups = new Map();
  for (const i of items()) {
    if (!i.e || i.e.kind === "dir") continue;
    const into = join(groupHere(), groupName(i.e, mode));
    groups.set(into, [...groups.get(into) || [], i]);
  }
  if (!groups.size) return say("Select some files first");
  moveGroups([...groups]);
}

function actions(at) {
  const one = selected.size === 1 && items()[0].e;
  if (view === "home") return homeActions(at);
  if (onPile()) return [["Keep", () => edit("keep"), "K"]];
  const list = [["Delete", () => edit("delete"), "⌫", "danger"], ["Keep", () => edit("keep"), "K"]];
  if (selected.size === 1 && fileId(items()[0])) list.unshift(["Preview", () => preview(fileId(items()[0])), "Space"]);
  if (view in OTHER) {
    if (["diff", "moves", "projects"].includes(view)) list.push(["Move to…", () => moveSel(at)]);
    if (view === "moves") list.unshift(["Accept", () => edit("accept_move")], ["Reject", () => edit("reject_move")]);
    if (view === "duplicates" && selected.size === 1) list.push(["Keep only this", async () => finish(await call("keep_only", { id: items()[0].ids[0] }))]);
    return list;
  }
  if (hasMedia() && !onPile()) list.push(["Re-encode…", () => recodeSel(at)]);
  if (planned()) list.push(["New folder", () => newFolder(at), "⌘G"]);
  list.push(["Move to…", () => moveSel(at)]);
  if (one) list.push(["Rename", () => renameSel(at), "↩"]);
  return list;
}
function extras(at) {
  const list = [];
  const only = selected.size === 1 && items()[0];
  if (only && !onPile() && only.ids?.length === 1 && (only.dir || only.e?.kind === "dir")) {
    list.push(["Protect folder", () => protect(only.ids[0], true)], ["Stop protecting", () => protect(only.ids[0], false)], null);
  }
  if (planned() && items().some(i => i.e && i.e.kind !== "dir")) {
    for (const [mode, label] of [["type", "type"], ["year", "year"], ["month", "month"]]) list.push([`Sort into folders by ${label}`, () => sortIntoFolders(mode)]);
    list.push(null);
  }
  if (!onPile() && items().some(i => i.ids?.length)) list.push(["Accept suggested move", () => edit("accept_move")],
    ["Reject suggested move", () => edit("reject_move")], null);
  if (!onPile()) list.push(["Verify", () => edit("verify")], ["Unverify", () => edit("unverify")],
    ["Take out of re-encode", () => edit("recode", { profile: "" })], ["Make private", () => edit("private")], ["Not private", () => edit("unprivate")], ["Set score…", () => scoreSel(at)]);
  return list;
}
async function protect(id, on) {
  const out = await call("protect", { id, on });
  await refresh(); mark(); show();
  say(on ? "Protected: bulk actions leave it alone" : "No longer protected", out.change_set);
}
const menuItem = ([label, run, key, cls]) => h("button", { class: "mi " + (cls || ""), disabled: cls === "off" ? "" : null, onclick: ev => { ev.stopPropagation(); closeMenu(); run(); } },
  h("span", {}, label), h("kbd", {}, key || ""));
function contextMenu(x, y) {
  const at = { x, y }, one = selected.size === 1 && items()[0];
  const into = one && one.e?.kind === "dir" && view === "home" ? () => { home[one.from] = one.path; if (one.from === "source") home.scope = one.path; clearSelection(); show(); } : null;
  const open_ = one && one.e?.kind === "dir" ? [["Open", into || (() => open(one.side, one.e.path)), into ? "" : "⌘↓"], null] : [];
  // in Sorted, a new folder goes inside the folder you clicked, or beside the file
  if (view === "home" && one?.from === "sorted") open_.push(["New folder", () => newBucket(at, one.dir ? one.path : one.path.split("/").slice(0, -1).join("/"))]);
  const more = extras(at);
  if (one && (one.ids?.length || one.pile !== undefined || one.side && kindOf(one.side) === "current")) more.push(["Open in file manager", () => fileManager(one), LINK.template ? "" : "Needs Setup", LINK.template ? "" : "off"]);
  popup(x, y, [...open_, ...actions(at), ...(more.length ? [null, ...more] : [])].map(a => a ? menuItem(a) : h("hr")));
}
function actionBar() {
  const bar = $("actions"), n = selected.size;
  bar.classList.toggle("up", n > 0);
  if (!n) return;
  const total = sizeOf(items());
  const above = el => { const r = el.getBoundingClientRect(); return { x: r.left, y: r.top - 90 }; };
  const buttons = actions({ x: 0, y: 0 }).map(([label, , key, cls], k) => {
    const b = h("button", { class: "mi " + (cls || ""), title: key || label }, label);
    b.onclick = ev => { ev.stopPropagation(); actions(above(b))[k][1](); };
    return b;
  });
  const more = h("button", { class: "mi", title: "More", "aria-label": "More actions" }, "•••");
  more.onclick = ev => { ev.stopPropagation(); const r = more.getBoundingClientRect(); contextMenu(r.left, r.top - 400); };
  bar.replaceChildren(h("strong", {}, `${n} selected`), h("span", { class: "meta" }, size(total)), ...buttons,
    more, h("button", { class: "mi", title: "Clear (Esc)", "aria-label": "Clear selection", onclick: clearSelection }, "✕"));
}

let justDragged = false;
function chartDrag(el, side, e, own) { // own: [key, item] for pages that are not file panes
  el.onpointerdown = down => {
    if (down.button !== 0) return;
    let ghost = null, over = null;
    const aim = target => {
      if (over === target) return;
      over?.classList.remove("drop");
      over = target;
      over?.classList.add("drop");
    };
    const move = ev => {
      if (!ghost) {
        if (Math.hypot(ev.clientX - down.clientX, ev.clientY - down.clientY) < 6) return;
        const key = own ? own[0] : keyOf(side, e);
        dragging = selected.has(key) ? [...selected.values()] : [own ? own[1] : itemOf(side, e)];
        ghost = h("div", { class: "ghost" }, `${dragging.length > 1 ? dragging.length + " items" : e.name} · ${size(e.size)}`);
        document.body.append(ghost);
        document.body.classList.add("dragging");
        $("tip").style.opacity = 0;
      }
      ghost.style.transform = `translate(${ev.clientX + 14}px, ${ev.clientY + 10}px)`;
      let t = document.elementFromPoint(ev.clientX, ev.clientY);
      while (t && !t.dropItems) t = t.parentElement;
      aim(t);
    };
    const end = ev => {
      removeEventListener("pointermove", move);
      removeEventListener("pointerup", end);
      removeEventListener("pointercancel", end);
      if (!ghost) return;
      const target = over, items = dragging;
      aim(null);
      ghost.remove();
      document.body.classList.remove("dragging");
      dragging = null;
      justDragged = true;
      setTimeout(() => { justDragged = false; }, 50);
      if (target && ev.type === "pointerup") target.dropItems(items);
    };
    addEventListener("pointermove", move);
    addEventListener("pointerup", end);
    addEventListener("pointercancel", end);
  };
}
function dropTarget(el, drop) {
  el.dropItems = drop;
  // the nearest target takes it: a folder row inside a list must not also drop into the list
  el.ondragover = ev => { if (dragging) { ev.preventDefault(); ev.stopPropagation(); el.classList.add("drop"); } };
  el.ondragleave = () => el.classList.remove("drop");
  el.ondrop = ev => { ev.preventDefault(); ev.stopPropagation(); el.classList.remove("drop"); if (dragging) drop(dragging); };
}
const moveInto = folder => items => edit("move", { into: folder }, items);

// A folder takes the colour of the state covering all of it, or of any conflict or deletion.
function state(e) {
  const f = e.flags;
  if (f.conflict) return "conflict";
  if (f.deleted) return "deleted";
  if (e.recode?.profile || e.recode?.encode?.status === "done") return "recode";
  return ["private", "verified", "duplicate", "candidate", "moved"].find(k => f[k] && f[k] >= e.count) || "unreviewed";
}
const chips = flags => Object.keys(COLORS).filter(k => flags[k]).map(k =>
  h("span", { class: "chip", style: `--c:${COLORS[k]}` }, `${k} ${flags[k]}`));
const kind = e => e.kind === "dir" ? "Folder" : (e.name.includes(".") ? e.name.split(".").pop().toUpperCase() : "File");
const date = t => t ? new Date(t * 1000).toLocaleDateString(undefined, { year: "numeric", month: "short", day: "numeric" }) : "";
const made = x => x.born ? "Created " + date(x.born) : "Created unknown";
const percent = (a, b) => b ? (100 * a / b).toFixed(1) + "%" : "0%";
