"use strict";
// ---------- other tabs ----------
const line = (i, ...kids) => h("div", { class: "line", style: `animation-delay:${Math.min(i, 14) * 30}ms` }, ...kids);
const text = (main, sub) => h("div", {}, main, h("small", {}, sub || ""));

const REASONS = [["", "All reasons"], ["unused", "Unused footage"], ["duplicate", "Duplicates"], ["system", "System files"], ["application", "Applications"], ["cache", "Caches"], ["regen", "Project render and proxy files"], ["installer", "Installers"], ["download", "Downloads"], ["user_file", "User files"], ["junk", "Junk"]];
// One colour per reason, so the list can be read at a glance.
const REASON_COLORS = { unused: "#f6c453", duplicate: "#a78bfa", system: "#c4a484", application: "#d6d6db", cache: "#2dd4bf", regen: "#38bdf8",
  installer: "#fb923c", download: "#a3e635", user_file: "#f472b6", junk: "#94a3b8" };
const reasonName = c => REASONS.find(r => r[0] === c)?.[1] || c;
const reasonChip = c => h("span", { class: "chip", style: `--c:${REASON_COLORS[c] || COLORS.candidate}` }, reasonName(c));
async function deletions() {
  const f = filters.deletions ||= {};
  const out = await call("deletions", { category: f.category, marked: f.marked, min_score: f.min_score, todo: todoOnly, both: todoOnly, under: reviewUnder, sort: f.sort, filter: criteria("deletions") });
  const tags = await call("tags", { ids: out.rows.map(r => r.id) });
  const below = await call("folders", { tab: "deletes", under: reviewUnder, todo: todoOnly, filter: criteria("deletions") });
  const waiting = (await call("confirm_deletes", { dry: true })).changes;
  const decidedDeletes = todoOnly ? out.all - out.total : 0;
  const spare = await call("spare");
  const markSpare = async () => {
    if (await ask(`Mark ${plural(spare.files, "file")} (${size(spare.bytes)}) for Trash? These are renders, proxies, caches, previews and peak files. This can be undone.`, { input: false, ok: "Mark them" })) finish(await call("mark_spare"));
  };
  const confirmAll = async () => {
    if (await ask(`Confirm all ${plural(waiting, "suggested delete")} in this plan, including ones you have not looked at? Move files will then move them to the deleted folder.`, { input: false, ok: "Confirm all" })) finish(await call("confirm_deletes"));
  };
  return [reviewTabs(decidedDeletes), filterBar("deletions", redrawReview, {
    more: [["category", REASONS], ["marked", [["", "Candidates and marked"], ["1", "Marked only"]]], ["min_score", [["", "Any score"], ...[5, 7, 8, 9, 10].map(n => [String(n), `Score ${n}+`])]]],
    sorts: [["size", "Largest first"], ["smallest", "Smallest first"], ["name", "Name"], ["newest", "Newest first"], ["oldest", "Oldest first"], ["created", "Created, newest"], ["created_old", "Created, oldest"], ["score", "Highest score"]] }),
  folderNav(below),
  spare.files ? h("div", { class: "bar" }, btn(`Mark everything that can be made again · ${size(spare.bytes)}`, markSpare, "pri")) : null,
  h("p", { class: "meta" }, `${out.total.toLocaleString()} files${out.total > 500 ? ", first 500 shown" : ""}`),
  waiting ? h("div", { class: "bar" }, h("span", { class: "meta" }, `${plural(waiting, "suggested delete")} not reviewed. Move files is blocked until then.`),
    btn(`Confirm all ${waiting.toLocaleString()}`, confirmAll)) : null,
  windowed(out.rows.map((r, i) => {
    // Unused and personal files matter most, so they set the colour when there are several reasons.
    const first = ["user_file", "unused", ...Object.keys(REASON_COLORS)].find(c => r.categories.includes(c));
    const el = line(i, h("div", { class: "why" }, icon(typeOf(r.path), REASON_COLORS[first] || COLORS.deleted),
      h("div", {}, r.path, h("div", { class: "chips" }, ...r.categories.map(reasonChip), ...projectChips(tags[r.id])),
        h("small", {}, `${made(r)} · Modified ${date(r.mtime)}`),
        r.score ? h("small", {}, `score ${r.score}: ${r.reason || ""}`) : null)),
      h("div", {}, r.delete ? h("span", { class: "chip", style: `--c:${COLORS.deleted}` }, "marked delete") : null,
        keptChip(r.mark), " ", h("span", { class: "meta" }, size(r.size))));
    el.style.cursor = "pointer";
    el.className += decidedClass(r.mark);
    selectable(el, "d" + r.id, { ids: [r.id], size: r.size });
    return el;
  }), { "data-list": "candidates" })];
}

// Plans and their branches. Click one to work in it; the icons on the right act on it.
let reviewing = null; // the branch whose changes are open
const tool = (art, label, onclick, cls = "") => h("button", { class: "tool " + cls, title: label, "aria-label": label, onclick }, icon(art));
async function branchCard() {
  BRANCHES = await call("branches");
  const plans = BRANCHES.branches.filter(b => !b.plan);
  const use = async name => { if (name !== BRANCHES.current) { await branch("switch", { name }); show(); } };
  const remove = async (b, what) => { if (await ask(`Delete ${what}?`, { input: false, ok: "Delete" })) { await branch("delete", { name: b.name }); show(); } };
  const branchOff = async plan => {
    const name = await ask(`New branch of “${plan}”`, { ok: "Create" });
    if (!name) return;
    if (BRANCHES.current !== plan) await branch("switch", { name: plan });
    await branch("create", { name });
    show();
  };
  const row = (b, art, note, ...tools) => {
    const on = b.name === BRANCHES.current;
    return h("div", { class: "planrow" + (on ? " on" : "") + (b.plan ? " sub" : "") },
      h("button", { class: "pick", "aria-pressed": String(on), title: on ? "Working in this one" : `Work in “${b.name}”`, onclick: () => use(b.name) },
        icon(art), h("span", {}, b.name), note, on ? icon("check") : null),
      h("div", { class: "tools" }, ...tools));
  };
  const changesOf = async b => {
    const rows = await call("branch_changes", { name: b.name });
    if (!rows.length) return h("p", { class: "meta planchanges" }, `Same as ${b.plan}`);
    return h("div", { class: "planchanges" }, ...rows.map(r => h("div", { class: "change" },
      h("div", {}, r.path, h("small", { class: "meta" }, `${r.field === "dest" ? "path" : r.field}: ${r.main ?? "—"} → ${r.value ?? "—"}`),
        r.conflict ? chip("conflict", COLORS.conflict) : null),
      h("div", { class: "tools" },
        tool("merge", r.conflict ? `Merge anyway: ${b.plan} differs` : "Merge this change", () => mergeBranch(b.name, [r.id], r.conflict)),
        BRANCHES.current === b.name ? null : tool("close", "Discard this change", async () => { await branch("discard", { name: b.name, ids: [r.id] }); show(); })))));
  };
  const groups = [];
  for (const p of plans) {
    const kids = [];
    for (const b of BRANCHES.branches.filter(x => x.plan === p.name)) {
      const open_ = reviewing === b.name;
      kids.push(row(b, "branch", b.changes ? h("small", { class: "count", title: plural(b.changes, "change") }, b.changes.toLocaleString()) : null,
        b.changes ? tool("merge", `Merge into ${b.plan}`, () => mergeBranch(b.name), "go") : null,
        tool("eye", open_ ? "Hide changes" : "Show changes", () => { reviewing = open_ ? null : b.name; show(); }, open_ ? "on" : ""),
        tool("both", `Compare with ${b.plan}`, () => { diffFrom = b.plan; diffTo = b.name; go("diff"); }),
        tool("pencil", "Rename", () => renameLine(b.name)),
        tool("trash", "Delete", () => remove(b, `branch “${b.name}” and its ${plural(b.changes, "change")}`), "danger")));
      if (open_) kids.push(await changesOf(b));
    }
    groups.push(h("div", { class: "plangroup" },
      row(p, "project", null,
        tool("branch", "New branch", () => branchOff(p.name)),
        tool("duplicates", "Duplicate", () => copyPlan(p.name)),
        tool("pencil", "Rename", () => renameLine(p.name)),
        plans.length > 1 ? tool("trash", "Delete", () => remove(p, `plan “${p.name}” and its branches`), "danger") : null),
      ...kids));
  }
  return h("section", { class: "plans" },
    h("header", {}, h("h2", { title: "A branch holds changes until you merge them into its plan. Claude's changes queue on a “claude” branch." }, "Plans"),
      tool("plus", "New plan", async () => { if (await newLine("++", "")) show(); }, "add")),
    h("div", { class: "planlist" }, ...groups));
}

async function changes() {
  const sets = await call("history");
  const act = async (route, id) => { await call(route, { id }); refresh(); };
  const f = filters.changes ||= {};
  const status = c => c.undone ? "undone" : c.author === "claude" && !c.accepted ? "pending" : "applied";
  const words = (f.q || "").toLowerCase().split(/\s+/).filter(Boolean);
  const listed = sets.filter(c => (!f.who || c.author === f.who) && (!f.status || status(c) === f.status) && words.every(w => c.label.toLowerCase().includes(w)));
  if (f.sort === "oldest") listed.reverse();
  return [await branchCard(), snapshotCard(), filterBar("changes", show, { files: false, placeholder: "Search changes",
    more: [["who", [["", "Anyone"], ["user", "You"], ["claude", "Claude"]]], ["status", [["", "Any status"], ["applied", "Applied"], ["pending", "Waiting for you"], ["undone", "Undone"]]]],
    sorts: [["newest", "Newest first"], ["oldest", "Oldest first"]] }),
  ...(listed.length ? [] : [h("p", { class: "meta" }, sets.length ? "No matches." : "No changes yet.")]),
  logOf(listed, act),
  sets.length === 200 ? h("p", { class: "meta" }, "Newest 200 changes shown.") : null].filter(Boolean);
}

// The history as a log: one line per change, its details opening underneath as a red and green diff.
function logOf(listed, act) {
  const stamp = t => new Date(t * 1000).toLocaleString([], { month: "short", day: "2-digit", hour: "2-digit", minute: "2-digit" });
  const word = (label, cls, onclick) => h("button", { class: "logbtn " + cls, onclick }, label);
  return listed.length ? h("div", { class: "log" }, ...listed.map(c => {
    const diff = h("div", { class: "logdiff", hidden: true });
    const look = word("review", "", async () => {
      if (!diff.hidden) { diff.hidden = true; return; }
      const rows = await call("changes", { id: c.id });
      diff.replaceChildren(...rows.flatMap(x => [h("div", { class: "path" }, `${x.path}  ${x.field}`),
        h("div", { class: "was" }, `- ${x.old ?? "—"}`), h("div", { class: "now" }, `+ ${x.new ?? "—"}`)]));
      diff.hidden = false;
    });
    const waiting = c.author === "claude" && !c.accepted && !c.undone;
    return h("div", {}, h("div", { class: "logline" + (c.undone ? " undone" : "") },
      h("time", {}, stamp(c.created)), h("span", { class: "what", title: c.label }, c.label), h("small", {}, c.author),
      look, waiting ? word("accept", "good", () => act("accept", c.id)) : null,
      word(c.undone ? "redo" : waiting ? "reject" : "undo", c.undone ? "good" : "bad", () => act("flip", c.id))), diff);
  })) : null;
}

// A whole structure out as CSV, and an edited one back in as a new branch.
function snapshotCard() {
  const names = ["Original", ...BRANCHES.branches.map(b => b.name)];
  const pick = h("select", { "aria-label": "What to export" }, ...names.map(n => h("option", { value: n }, n === "Original" ? "Original (files as they are)" : n)));
  pick.value = BRANCHES.current;
  const send = async (url, body) => {
    const r = await fetch(url, { method: "POST", headers: { "X-Token": token }, body });
    if (!r.ok) throw new Error((await r.json()).error);
    return r;
  };
  const save = async () => {
    say("Building the snapshot…");
    try {
      const blob = await (await send("/api/export", JSON.stringify({ plan: pick.value }))).blob();
      const link = h("a", { href: URL.createObjectURL(blob), download: `sortwhale-${pick.value.replace(/[^\p{L}\p{N}]+/gu, "-")}.csv.gz` });
      document.body.append(link); link.click(); link.remove();
      setTimeout(() => URL.revokeObjectURL(link.href), 60000);
    } catch (e) { say(e.message, null, true); }
  };
  const file = h("input", { type: "file", accept: ".csv,.gz", hidden: true });
  file.onchange = async () => {
    const chosen = file.files[0];
    if (!chosen) return;
    const name = await ask("Name the new branch", { ok: "Upload", value: chosen.name.replace(/\.csv(\.gz)?$/, "").replace(/[^\p{L}\p{N} _.()-]+/gu, " ").slice(0, 40) });
    file.value = "";
    if (!name) return;
    say("Uploading…");
    try {
      const out = await (await send(`/api/import?name=${encodeURIComponent(name)}`, chosen)).json();
      say(`${out.branch}: ${plural(out.changes, "change")}${out.stale ? `, ${out.stale} rows no longer match` : ""}${out.locked ? `, ${out.locked} kept as you decided` : ""}`);
      BRANCHES = await call("branches");
      refresh();
    } catch (e) { say(e.message, null, true); }
  };
  const about = "A snapshot is a plan or branch as a spreadsheet (CSV, zipped). Upload an edited one to get a new branch of the open plan.";
  return h("section", { class: "snaps" }, h("h2", { title: about }, "Snapshots"), pick,
    tool("download", "Export this snapshot", save, "add"), tool("upload", "Upload an edited snapshot", () => file.click(), "add"), file);
}

async function conflicts() {
  const groups = await call("conflicts", { filter: criteria("conflicts") });
  if ((filters.conflicts || {}).sort === "size") groups.sort((a, b) => b[0].size - a[0].size);
  return [filterBar("conflicts", show, { sorts: [["name", "Name"], ["size", "Largest first"]] }),
    h("p", { class: "sub bar" }, groups.length ? "These would end up at the same path. Rename or move one." : filtering("conflicts") ? "No matches." : "No conflicts."),
    ...groups.map((g, i) => line(i, text(g[0].planned, g.map(x => x.path).join("  |  "))))];
}

// ---------- delete pile: marked items in their original folders ----------
const opened = new Map(); // folder path -> open or closed, kept across redraws

// Laid out like the Files page: a heading, then one flat table to the edges.
const pileHead = note => h("header", { class: "homehead" }, h("div", {}, h("h2", {}, "Trash"), h("small", { class: "meta" }, note)));
const pileCols = (...names) => h("div", { class: "pilecols" }, ...names.map(n => h("span", {}, n)));

async function pile() {
  const bar = filterBar("pile", show, { sorts: [["size", "Largest first"], ["name", "Name"], ["newest", "Newest first"]] });
  if (filtering("pile")) {
    const out = await call("pile", { filter: criteria("pile"), sort: filters.pile.sort });
    return [pileHead(`${plural(out.total, "match").replace("matchs", "matches")}`), bar, pileCols("Name", "Size", ""),
      windowed(out.rows.map(r => {
        const el = h("div", { class: "copy" }, h("span", { class: "path" }, r.path, h("small", { class: "meta born" }, made(r))), h("span", { class: "meta" }, size(r.size)),
          btn("Keep", async ev => { ev.stopPropagation(); await finish(await call("edit", { action: "keep", ids: [r.id] })); }));
        selectable(el, "p" + r.path, { ids: [r.id], size: r.size });
        return el;
      }), { "data-list": "pile" })];
  }
  const root = await call("pile", { path: "" });
  const restore = async c => {
    const out = await call("edit", { action: "keep", ids: c.dir ? [] : [c.id], pile: c.dir ? [c.path] : [] });
    await refresh();
    say(`${out.changes} item${out.changes === 1 ? "" : "s"} taken out of Trash`, out.change_set);
  };
  const branch = async folder => {
    const nodes = await Promise.all(folder.children.map(async (c, i) => {
      const kids = h("div", { class: "kids" });
      const arrow = h("i", {}, c.dir ? "▸" : "");
      let art = icon(c.dir ? "folder" : typeOf(c.name), c.dir ? "var(--gold)" : "var(--mute)");
      const set = async on => {
        opened.set(c.path, on);
        arrow.classList.toggle("open", on);
        const next = icon(on ? "open" : "folder", "var(--gold)");
        art.replaceWith(next);
        art = next;
        kids.replaceChildren(...(on ? await branch(await call("pile", { path: c.path })) : []));
      };
      const head = h("div", { class: "leaf" + (c.dir ? " dir" : ""), title: c.dir ? c.path : `${c.path}\n${made(c)}`, style: `animation-delay:${Math.min(i, 14) * 25}ms` },
        arrow, h("span", { class: "name" }, art, c.name),
        h("span", { class: "meta size" }, size(c.size)),
        h("span", { class: "meta size" }, c.dir ? c.count.toLocaleString() : ""),
        h("button", { class: "btn", onclick: ev => { ev.stopPropagation(); restore(c); }, ondblclick: ev => ev.stopPropagation() }, "Keep"));
      selectable(head, "p" + c.path, c.dir ? { pile: c.path, size: c.size } : { ids: [c.id], at: c.path, size: c.size });
      if (c.dir) {
        arrow.onclick = ev => { ev.stopPropagation(); set(!opened.get(c.path)); };
        head.ondblclick = () => set(!opened.get(c.path));
        // A short list opens by itself, so a single deep chain needs no clicking.
        if (opened.get(c.path) ?? folder.children.length <= 3) await set(true);
      }
      return h("div", {}, head, kids);
    }));
    if (folder.hidden) nodes.push(h("p", { class: "meta" }, `${folder.hidden.toLocaleString()} more not shown.`));
    return nodes;
  };
  return [pileHead(root.count ? `${root.count.toLocaleString()} file${root.count === 1 ? "" : "s"} · ${size(root.size)} · nothing moved yet` : "Empty"), bar,
    pileCols("Name", "Size", "Files", ""),
    h("div", { class: "tree", "data-list": "pile" }, ...await branch(root))];
}

// ---------- duplicates ----------
const SET_KINDS = { identical: "Identical folders", same: "Same files, arranged differently",
  contained: "Everything in one is also in the other", partial: "Mostly in the other", media: "Same original media, different project" };

// ---------- the same for all like this ----------
let likeOffer = null;
async function offerLike(change) {
  likeOffer = null;
  if (!change) return;
  const found = await call("like_preview", { id: change });
  if (!found.sets) return;
  likeOffer = { change, ...found };
  show();
}
function likeBar() {
  if (!likeOffer) return null;
  const o = likeOffer, pair = o.pairs[0];
  return h("div", { class: "card likebar" },
    h("span", {}, `${plural(o.sets, "more set")} like this, ${size(o.bytes)}` + (pair ? ` (remove from ${pair.from || "top level"}, keep in ${pair.to || "top level"})` : "")),
    btn("Do the same", async () => { const id = o.change; likeOffer = null; finish(await call("like_apply", { id })); }, "pri"),
    btn("No", () => { likeOffer = null; show(); }));
}

// ---------- keeper rules ----------
const RULES = [["protected", "In a protected folder"], ["sorted", "In the sorted folder"], ["folder", "In this folder"], ["avoid", "Not in this folder"],
  ["oldest", "Oldest"], ["newest", "Newest"], ["shortest", "Shortest path"]];
async function openRules() {
  let rules = await call("keeper_rules"), found = null;
  const d = h("dialog", { class: "profiles" });
  const close = () => { d.close(); d.remove(); };
  const changed = () => { found = null; draw(); };
  const move = (i, by) => { const [r] = rules.splice(i, 1); rules.splice(i + by, 0, r); changed(); };
  const preview = async () => {
    try { found = await call("rules_preview", { rules }); await call("rules_save", { rules }); } catch (e) { say(e.message || "Could not preview"); return; }
    draw();
  };
  const draw = () => d.replaceChildren(h("h2", {}, "Keeper rules"),
    h("p", { class: "meta" }, "Tried in order until one copy is left. Only sets with nothing marked are decided, with the usual safety checks."),
    ...rules.map((r, i) => h("div", { class: "bar" },
      h("span", { class: "meta" }, `${i + 1}.`),
      h("select", { "aria-label": `Rule ${i + 1}`, onchange: ev => { r.kind = ev.target.value; changed(); } },
        ...RULES.map(([v, t]) => h("option", { value: v, selected: v === r.kind ? "" : null }, t))),
      r.kind === "folder" || r.kind === "avoid" ? h("input", { type: "text", value: r.folder || "", placeholder: "Folder path", "aria-label": "Folder", spellcheck: "false", onchange: ev => { r.folder = ev.target.value.trim(); found = null; } }) : null,
      i ? btn("↑", () => move(i, -1)) : null, i < rules.length - 1 ? btn("↓", () => move(i, 1)) : null,
      btn("Remove", () => { rules.splice(i, 1); changed(); }),
      found ? h("span", { class: "meta" }, `${plural(found.rules[i].sets, "set")} · ${size(found.rules[i].bytes)}`) : null)),
    h("div", { class: "bar" }, btn("Add rule", () => { rules.push({ kind: "oldest" }); changed(); })),
    found ? h("p", { class: "meta" }, `${plural(found.marks, "item")} would be marked. ${plural(found.open, "set")} no rule settles.`) : null,
    h("div", { class: "acts" }, h("button", { class: "btn", onclick: close }, "Close"),
      found?.marks ? h("button", { class: "btn pri", onclick: async () => { close(); finish(await call("rules_run")); } }, `Mark ${plural(found.marks, "item")}`)
        : h("button", { class: "btn pri", onclick: preview }, "Preview")));
  draw();
  d.oncancel = close;
  document.body.append(d);
  d.showModal();
}

// ---------- filing projects by date ----------
const projectEdits = new Map(); // what you typed, kept until the row is filed
const filingOf = r => ({ id: r.id, date: r.date, name: r.name, ...projectEdits.get(r.id) });
async function fileProjects(list) {
  try {
    const out = await call("file_projects", { rows: list.map(filingOf) });
    list.forEach(r => projectEdits.delete(r.id));
    await finish(out);
  } catch (e) { say(e.message || "Could not file these"); }
}
async function organizePage() {
  const rows = await call("project_dates");
  const done = rows.filter(r => r.filed), skipped = rows.filter(r => !r.filed && r.skipped);
  const open = rows.filter(r => !r.filed && !r.skipped);
  const answer = async (action, ids) => finish(await call("edit", { action, ids }));
  const field = (r, key, type, label) => h("input", { type, value: filingOf(r)[key], "aria-label": label, spellcheck: "false", onclick: ev => ev.stopPropagation(),
    onchange: ev => projectEdits.set(r.id, { ...projectEdits.get(r.id), [key]: ev.target.value }) });
  return [reviewTabs(done.length + skipped.length),
    h("div", { class: "bar" },
      h("span", { class: "meta wrap" }, rows.length ? `${plural(open.length, "project")} to file, ${done.length.toLocaleString()} filed. Dates are the earliest “created” date of each project’s media. Nothing moves until Move files.` : "No editing projects found. Run the project step on the Index page."),
      ),
    windowed(open.map((r, i) => {
      const el = line(i,
      h("div", { class: "filing" },
        h("div", { class: "why" }, icon("project"), h("div", {}, r.path,
          h("small", {}, `${r.source === "none" ? "No date found" : `From ${r.source}`} · ${plural(r.media, "media file")}`,
            r.note ? h("span", { class: "warn" }, ` · ${r.note}`) : null))),
        field(r, "date", "date", "Date"), field(r, "name", "text", "Name"), btn("File", quiet(() => fileProjects([r]))), btn("Skip", quiet(() => answer("stay", [r.id]))),
        r.dest ? h("small", { class: "meta to" }, `→ ${r.dest}`) : null));
      selectable(el, "o" + r.id, { ids: [r.id], size: 0 });
      return el;
    }), { "data-list": "organize" }),
    ...(todoOnly ? [] : [
      done.length ? h("details", { class: "obvious", open: "" }, h("summary", {}, `${plural(done.length, "project")} filed`),
        ...done.map(r => h("div", { class: "meta" }, r.path))) : null,
      skipped.length ? h("details", { class: "obvious", open: "" }, h("summary", {}, `${plural(skipped.length, "project")} skipped`),
        ...skipped.map(r => h("div", { class: "bar" }, h("span", { class: "meta" }, r.path), btn("Decide again", () => answer("unstay", [r.id]))))) : null])];
}

// ---------- leftovers ----------
const LEFTOVER_TABS = [["new", "New since last scan"], ["folders", "Empty folders"], ["files", "Empty files"], ["twins", "“Copy” twins"]];
let leftoverTab = "new";
async function leftoversPage() {
  const out = await call("leftovers", { part: leftoverTab, todo: todoOnly });
  const fresh = leftoverTab === "new";
  const keepAll = async () => finish(await call("mark_leftovers", { part: leftoverTab, keep: true }));
  const summary = fresh
    ? (out.total ? `${plural(out.total, "file")} · ${size(out.bytes)}. You already have ${out.known.toLocaleString()} of them (${size(out.known_bytes)}).` : "Nothing new in the last scan.")
    : out.total ? plural(out.total, "item") + (out.bytes ? ` · ${size(out.bytes)}` : "") : "None.";
  return [reviewTabs(out.hidden || 0),
    h("div", { class: "seg" }, ...LEFTOVER_TABS.map(([v, t]) => h("button", { class: v === leftoverTab ? "on" : null, onclick: () => { leftoverTab = v; clearSelection(); show(); } }, t))),
    h("div", { class: "bar" }, h("span", { class: "meta" }, summary + (out.total > out.rows.length ? ` First ${out.rows.length} shown.` : "")),
      !fresh && out.total ? btn("Keep all", keepAll) : null),
    windowed(out.rows.map((r, i) => {
      const el = line(i, h("div", { class: "why" }, icon(leftoverTab === "folders" ? "folder" : typeOf(r.path)),
        h("div", {}, r.path,
          r.had ? h("small", {}, `You already have this: ${r.had}`) : null,
          r.beside ? h("small", {}, `Same as ${r.beside}`) : null)),
        h("span", { class: "meta" }, r.size ? size(r.size) : ""));
      selectable(el, "u" + r.id, { ids: [r.id], size: r.size, dir: leftoverTab === "folders" });
      return el;
    }), { "data-list": "leftovers" })];
}

// Whole folders and projects that repeat each other, above the single files.
async function folderSets(verify) {
  const order = pref("setorder") || "kind";
  const min = (filters.duplicates || {}).min || "";
  const ask_ = offset => call("folder_sets", { offset, under: reviewUnder, todo: todoOnly, min, sort: order });
  const first = await ask_(0);
  if (!first.total) return null;
  const leaf = p => p.slice(p.lastIndexOf("/") + 1);
  const onlyHere = async (s, row) => {
    const files = await call("only_here", { id: s.id });
    row.parentElement.querySelector(".only")?.remove();
    row.after(h("div", { class: "only" }, ...files.map(f => h("div", { class: "meta" }, `${f.path} · ${size(f.size)}`))));
  };
  const card = s => {
    const media = s.kind === "media", partial = s.kind === "partial";
    const holder = s.members.find(m => m.role === "holder");
    const keep = async m => {
      const other = s.members.find(x => x.id !== m.id);
      if (media && !await ask(`Keep “${m.path}” and mark the other project${s.members.length > 2 ? "s" : ""} for Trash? Their edits and project files are not in this one. This can be undone.`, { input: false, ok: "Keep this one" })) return;
      try { const out = await call("keep_set", { set: s.id, keep: m.id }); await finish(out); await offerLike(out.change_set); } catch (e) { say(e.message || `Could not mark ${other.path}`); }
    };
    const row = m => {
      const el = h("div", { class: "copy" + (m.delete ? " gone st-del" : m.kept ? " st-ok" : "") },
        h("span", { class: "path" }, m.path,
          m.used ? chip("in a project", COLORS.verified) : null,
          m.blocked ? chip(m.blocked, COLORS.conflict) : null,
          m.role === "holder" ? chip(partial ? "holds most of it" : "holds all of it", COLORS.verified) : null,
          m.best && !holder && !m.delete ? chip("suggested keeper", COLORS.candidate) : null,
          h("small", { class: "meta born" }, `${plural(m.files, "file")} · ${size(m.size)}${m.newest ? ` · newest ${new Date(m.newest * 1000).toLocaleDateString()}` : ""}`)),
        m.delete ? chip("delete", COLORS.deleted) : h("span"),
        partial ? (m === holder ? h("span") : btn("What is only here", quiet(() => onlyHere(s, el))))
          : holder ? (m === holder ? h("span") : btn("Throw out", quiet(() => keep(holder))))
          : btn("Keep this one", quiet(() => keep(m))));
      selectable(el, "u" + m.id, { ids: [m.id], size: m.size, dir: true });
      return el;
    };
    // nothing to compare by eye: one line, which opens
    const best = s.members.find(m => m.best);
    const plain = s.kind === "identical" && best && !s.more && !s.members.some(m => m.used || m.blocked || m.protected) &&
      new Set(s.members.map(m => `${leaf(m.path)}|${date(m.newest)}`)).size === 1;
    const decided = s.members.some(m => m.delete);
    const full = h("div", { class: "card group" },
      h("div", { class: "ghead" }, icon("folder", COLORS.duplicate), h("h2", {}, SET_KINDS[s.kind]),
        h("span", { class: "meta" }, partial ? `${s.share}% of the first is in the second` : `${size(s.bytes)} ${media ? "in the others" : "to save"}`),
        s.camera ? chip("same file names", COLORS.candidate) : null,
        media || partial ? null : chip(s.verified ? "Verified identical (full hash)" : "Likely identical (sampled)", s.verified ? COLORS.verified : COLORS.candidate),
        media || partial || s.verified ? null : btn("Verify full hash", quiet(() => verify({ folder: (s.members.find(m => m !== holder) || s.members[0]).path })))),
      ...s.members.map(row),
      s.more ? h("p", { class: "meta" }, `${s.more} more not shown.`) : null);
    if (!plain) return full;
    return h("details", { class: "obvious" }, h("summary", {},
      h("span", { class: "path" }, `Keep ${best.path}, remove ${plural(s.members.length - 1, "copy").replace("copys", "copies")}`),
      h("span", { class: "meta" }, size(s.bytes)),
      decided ? chip("marked", COLORS.deleted) : btn("Do it", ev => { ev.preventDefault(); keep(best); }),
      decided ? null : btn("Keep all", ev => { ev.preventDefault(); call("keep_set_all", { set: s.id }).then(finish); })), full);
  };
  const list = h("div", {}, ...first.sets.map(card));
  let loaded = first.sets.length;
  const more = loaded < first.total ? btn("Show more folders", async () => {
    const page = await ask_(loaded);
    loaded += page.sets.length;
    list.append(...page.sets.map(card));
    if (loaded >= first.total || !page.sets.length) more.remove();
  }) : null;
  return h("section", { class: "dupdir" },
    h("div", { class: "ghead" }, icon("folder", COLORS.duplicate), h("h2", {}, "Folders and projects"),
      h("span", { class: "meta" }, `${plural(first.total, "set")} · ${size(first.bytes)}`),
      h("select", { "aria-label": "Order of folder sets", onchange: ev => { pref("setorder", ev.target.value); show(); } },
        ...[["kind", "By kind"], ["space", "Most space first"]].map(([v, t]) => h("option", { value: v, selected: v === order ? "" : null }, t)))),
    list, more);
}

async function duplicates() {
  const kept_ = filters.duplicates ||= { min: pref("dupmin") || "" };
  pref("dupmin", kept_.min || "");
  // one page of 100 groups now, the next when the end of the list is reached
  const ask_ = offset => call("duplicates", { offset, todo: todoOnly, both: todoOnly && !offset, under: reviewUnder, filter: criteria("duplicates"), sort: (filters.duplicates || {}).sort });
  const first = await ask_(0);
  const { total, extra } = first;
  const decidedSets = todoOnly ? first.all - total : 0;
  const done = async (route, args) => {
    const out = await call(route, args);
    await finish(out);
    await offerLike(out.change_set);
  };
  // Reading whole files runs as a job, with progress and pause on the Index page.
  const verify = async args => {
    const out = await call("verify_hashes", args);
    if (!out.sets) return say("Already verified");
    await watch();
    go("index");
  };
  const tags = {};
  const loadTags = async groups => Object.assign(tags, await call("tags", { ids: groups.flatMap(g => g.files.map(f => f.id)) }));
  await loadTags(first.groups);
  const below = await call("folders", { tab: "duplicates", under: reviewUnder, todo: todoOnly, filter: criteria("duplicates") });
  const group = (g, i) => {
    const first = g.files[0];
    const full = h("div", { class: "card group", style: `animation-delay:${Math.min(i, 14) * 30}ms` },
      h("div", { class: "ghead" }, icon(typeOf(first.name), COLORS.duplicate), h("h2", {}, first.name),
        h("span", { class: "meta" }, `${g.count} copies · ${size(g.size)} each · ${size(g.extra)} extra`),
        g.left ? null : h("span", { class: "chip", style: `--c:${COLORS.conflict}` }, "every copy is marked"),
        g.verified ? h("span", { class: "chip", style: `--c:${COLORS.verified}` }, "Verified identical (full hash)")
          : h("span", { class: "chip", style: `--c:${COLORS.candidate}` }, "Likely identical (sampled)"),
        g.verified ? null : btn("Verify full hash", quiet(() => verify({ id: first.id }))),
        btn("Keep all", quiet(() => done("keep_all", { id: first.id })))),
      ...g.files.map(f => {
        const el = h("div", { class: "copy" + (f.delete ? " gone st-del" : decidedClass(f.mark)) },
          h("span", { class: "path" }, f.path, f.used ? h("span", { class: "chip", style: `--c:${COLORS.verified}` }, "in a project") : null, ...projectChips(tags[f.id]), h("small", { class: "meta born" }, made(f))),
          f.delete ? h("span", { class: "chip", style: `--c:${COLORS.deleted}` }, "delete") : keptChip(f.mark) || h("span"),
          btn("Keep only this", ev => { ev.stopPropagation(); done("keep_only", { id: f.id }); }));
        selectable(el, "u" + f.id, { ids: [f.id], size: g.size });
        return el;
      }),
      g.count > g.files.length ? h("p", { class: "meta" }, `${g.count - g.files.length} more copies not shown.`) : null);
    const plain = g.count === g.files.length && !g.files.some(f => f.used) && new Set(g.files.map(f => `${f.name}|${date(f.born)}`)).size === 1;
    if (!plain) return full;
    const marked = g.files.filter(f => f.delete).length;
    // keep the copy with the shortest path
    const keeper = [...g.files].sort((a, b) => a.path.length - b.path.length)[0];
    return h("details", { class: "obvious" }, h("summary", {},
      h("span", { class: "path" }, `${first.name} · keep ${keeper.path.slice(0, keeper.path.lastIndexOf("/")) || "top level"}, remove ${g.count - 1}`),
      h("span", { class: "meta" }, size(g.extra)),
      marked ? chip("marked", COLORS.deleted) : btn("Do it", ev => { ev.preventDefault(); done("keep_only", { id: keeper.id }); }),
      marked ? null : btn("Keep all", ev => { ev.preventDefault(); done("keep_all", { id: keeper.id }); })), full);
  };
  // Groups sharing a folder arrive next to each other: put one folder heading around them.
  const blocksOf = (groups, base) => {
    const blocks = [];
    for (const [i, g] of groups.entries()) {
      const path = g.folder?.path ?? null, last = blocks[blocks.length - 1];
      if (path !== null && last?.folder?.path === path) last.cards.push([g, group(g, base + i)]);
      else blocks.push({ folder: g.folder, cards: [[g, group(g, base + i)]] });
    }
    return blocks.map(block);
  };
  let loaded = first.groups.length;
  const nextPage = async () => {
    if (loaded >= total) return [];
    const page = await ask_(loaded);
    await loadTags(page.groups);
    const els = blocksOf(page.groups, loaded);
    loaded += page.groups.length;
    return page.groups.length ? els : [];
  };
  const block = ({ folder, cards }) => {
    if (!folder) return cards[0][1];
    const most = folder.dirs[0].files, tied = folder.dirs.filter(d => d.files === most).length;
    const name = path => path || "(top level)";
    const keep = async dir => {
      if (!await ask(`Keep “${name(dir)}” and mark the other copies of its files for Trash? Files a project uses stay. This can be undone.`, { input: false, ok: "Keep this folder" })) return;
      done("keep_folder", { block: folder.path, keep: dir, todo: todoOnly, under: reviewUnder, filter: criteria("duplicates"), sort: (filters.duplicates || {}).sort });
    };
    return h("section", { class: "dupdir" },
      h("div", { class: "ghead" }, icon("folder", COLORS.duplicate), h("h2", {}, name(folder.path)),
        h("span", { class: "meta" }, `${folder.sets} duplicated files · ${size(folder.extra)} extra`),
        folder.path ? btn("Verify full hash", quiet(() => verify({ folder: folder.path }))) : null),
      h("div", { class: "dirs" }, ...folder.dirs.map(d => h("div", { class: "dir" },
        h("span", {}, name(d.path)),
        h("span", { class: "meta" }, plural(d.files, "duplicate") + (d.files === most && tied === 1 ? " · most" : "")),
        btn("Keep this folder", quiet(() => keep(d.path)))))),
      folder.more ? h("p", { class: "meta" }, `${folder.more} more folders not shown.`) : null,
      ...cards.map(c => c[1]));
  };
  return [reviewTabs(decidedSets), h("div", { class: "bar" }, h("h1", {}, "Duplicates"),
    h("span", { class: "meta" }, total ? `${total.toLocaleString()} set${total === 1 ? "" : "s"} · ${size(extra)} in extra copies` : todoOnly ? "Nothing left to decide." : filtering("duplicates") ? "No matches." : "No single files to review.")),
  total ? h("div", { class: "bar" }, h("span", { class: "meta" }, "Likely matches were compared by samples, not every byte."),
    btn("Verify all marked for deletion", async () => {
      if (await ask("Read every byte of the duplicates marked for deletion? On large files this can take hours. You can pause it.", { input: false, ok: "Verify" })) verify({ marked: true });
    })) : null,
  likeBar(),
  h("div", { class: "bar" }, btn("Keeper rules…", openRules)),
  await folderSets(verify),
  total ? h("h2", {}, "Files") : null,
  filterBar("duplicates", show, { sorts: [["extra", "Most space to save"], ["size", "Largest file"], ["copies", "Most copies"], ["name", "Name"]] }),
  folderNav(below),
  windowed(blocksOf(first.groups, 0), { "data-list": "dupes", more: nextPage })].filter(Boolean);
}

// ---------- diff: where the data goes ----------
const FLOW = { move: COLORS.moved, backup: "#2dd4bf", delete: COLORS.deleted, stay: "#71717a" };
let picked = null; // the ribbon or folder the file list is filtered to

// Lay boxes along a row, sized by data but never too thin to click.
function boxes(names, total, width) {
  const gap = 6, room = width - gap * (names.length - 1), min = Math.min(14, room / names.length);
  const sum = names.reduce((a, n) => a + total.get(n), 0) || 1;
  const raw = names.map(n => Math.max(min, room * total.get(n) / sum));
  const scale = room / raw.reduce((a, w) => a + w, 0);
  let x = 0;
  return new Map(names.map((n, i) => { const w = raw[i] * scale, box = { x, w, used: 0 }; x += w + gap; return [n, box]; }));
}

let diffFrom = "", diffTo = ""; // "" means the original files, and the open branch
let diffMore = []; // branches stacked below, each compared with the row above it
function diffPickers() {
  const pickOne = (value, label, first, set) => h("select", { "aria-label": label, onchange: ev => { set(ev.target.value); picked = null; clearSelection(); show(); } },
    ...(first ? [h("option", { value: "", selected: value ? null : "" }, first)] : []), ...branchOptions(value));
  return h("div", { class: "bar" }, pickOne(diffFrom, "Compare from", "Original", v => { diffFrom = v; }),
    h("span", { class: "meta" }, "→"), pickOne(diffTo || BRANCHES.current, "Compare to", null, v => { diffTo = v; }));
}

// The headline numbers: what is there now, what is left afterwards, what goes.
function diffStats(flows) {
  const add = only => flows.filter(f => !only || only.includes(f.kind)).reduce((t, f) => [t[0] + f.size, t[1] + f.count], [0, 0]);
  const all = add(), gone = add(["delete"]), moved = add(["move", "backup"]);
  const stat = (label, [bytes, count], cls, note) => h("div", { class: "diff-stat " + cls },
    h("small", {}, label), h("b", {}, size(bytes)), h("span", {}, note || plural(count, "file")));
  return h("div", { class: "diff-stats" },
    stat("New size", [all[0] - gone[0], all[1] - gone[1]], "big new"),
    stat("Deleted", gone, "big gone", all[0] && gone[1] ? `${plural(gone[1], "file")} · ${Math.round(100 * gone[0] / all[0])}%` : null),
    stat("Current size", all, ""),
    stat("To move", moved, ""));
}

async function branchDiff() {
  const out = await call("compare", { base: diffFrom, name: diffTo || BRANCHES.current });
  const { flows } = await call("diff", { branch: diffTo, depth: 1 });
  return [diffPickers(), diffStats(flows), h("p", { class: "meta" }, out.total ? `${plural(out.total, "file")} differ${out.total === 1 ? "s" : ""}${out.total > out.rows.length ? `, ${out.rows.length} shown` : ""}` : "No differences."),
    windowed(out.rows.map(r => {
      const el = h("div", { class: "hunk" }, h("div", { class: "meta" }, r.path),
        h("div", { class: "minus" }, `${out.current}: ${r.here}`), h("div", { class: "plus" }, `${out.other}: ${r.there}`));
      selectable(el, "c" + r.id, { ids: [r.id], size: r.size });
      return el;
    }), { "data-list": "diff" })];
}

async function diff() {
  for (const name of [diffFrom, diffTo]) if (name && !BRANCHES.branches.some(b => b.name === name)) diffFrom = diffTo = "";
  if (diffFrom) return branchDiff();
  const first = diffTo || BRANCHES.current;
  diffMore = diffMore.filter(n => n !== first && lineOf(n));
  const tiers = diffMore.length ? await call("tiers", { names: [first, ...diffMore], depth: levels, filter: criteria("diff") }) : [];
  const { flows, groups } = await call("diff", { branch: diffTo, depth: levels, pick: picked || {}, filter: criteria("diff") });
  const bar = filterBar("diff", () => { picked = null; show(); }, { sorts: [["size", "Largest first"], ["name", "Name"]] });
  if (!flows.length) return [diffPickers(), bar, h("p", { class: "meta" }, filtering("diff") ? "No matches" : "No files")];
  if ((filters.diff || {}).sort === "name") for (const g of groups) g.files.sort((a, b) => a.from.localeCompare(b.from));
  const sum = side => { const m = new Map(); for (const f of flows) m.set(f[side], (m.get(f[side]) || 0) + f.size); return m; };
  const from = sum("src"), to = sum("dst");
  const rank = n => n === "Delete" ? 3 : n === "Stays" ? 2 : n === "Other" ? 1 : 0; // Delete is always rightmost
  const order = m => [...m.keys()].sort((a, b) => rank(a) - rank(b) || m.get(b) - m.get(a));
  const width = Math.max(500, $("view").clientWidth - 36);
  const top = boxes(order(from), from, width), bottom = boxes(order(to), to, width);
  const svg = s("svg", { class: "flow", viewBox: `0 0 ${width} ${250 + 180 * tiers.length}`, role: "img", "aria-label": "Where data moves" });
  const choose = next => () => { picked = JSON.stringify(picked) === JSON.stringify(next) ? null : next; clearSelection(); show(); };
  const hint = (el, label) => {
    el.onpointermove = ev => { const t = $("tip"); t.textContent = label; t.style.opacity = 1; t.style.transform = `translate(${Math.min(ev.clientX + 14, innerWidth - 330)}px, ${ev.clientY + 16}px)`; };
    el.onpointerleave = () => { $("tip").style.opacity = 0; };
  };
  const matches = f => !picked || Object.entries(picked).every(([k, v]) => f[k] === v);
  for (const f of [...flows].sort((a, b) => top.get(a.src).x - top.get(b.src).x || bottom.get(a.dst).x - bottom.get(b.dst).x)) {
    const a = top.get(f.src), b = bottom.get(f.dst);
    const aw = a.w * f.size / (from.get(f.src) || 1), bw = b.w * f.size / (to.get(f.dst) || 1);
    const x = a.x + a.used, y = b.x + b.used;
    a.used += aw; b.used += bw;
    const path = s("path", { class: "ribbon" + (matches(f) ? "" : " dim"), fill: FLOW[f.kind],
      d: `M${x} 54C${x} 125 ${y} 125 ${y} 196L${y + bw} 196C${y + bw} 125 ${x + aw} 125 ${x + aw} 54Z` });
    path.onclick = choose({ src: f.src, dst: f.dst, kind: f.kind });
    hint(path, `${f.src} → ${f.dst}\n${plural(f.count, "file")} · ${size(f.size)}`);
    svg.append(path);
  }
  const label = name => name; // the whole path, to the depth picked in Levels
  for (const [map, totals, y, side] of [[top, from, 20, "src"], [bottom, to, 196, "dst"]]) {
    for (const [name, box] of map) {
      const kinds = side === "dst" ? flows.find(f => f.dst === name)?.kind : null;
      const rect = s("rect", { class: "node", x: box.x, y, width: box.w, height: 34, rx: 5 });
      if (kinds) rect.style.stroke = FLOW[kinds];
      rect.onclick = choose({ [side]: name });
      hint(rect, `${label(name)}\n${size(totals.get(name))}`);
      svg.append(rect);
      if (box.w > 46) {
        const t = s("text", { x: box.x + 8, y: y + 21 });
        const room = Math.floor((box.w - 12) / 6.6), full = label(name);
        t.textContent = full.length > room ? "…" + full.slice(-(room - 1)) : full;
        svg.append(t);
      }
    }
  }
  // Each added branch hangs below: curves from the row above to where it puts the same files.
  let upper = bottom;
  tiers.forEach((tier, k) => {
    const y0 = 196 + 180 * k, sums = side => { const m = new Map(); for (const f of tier.flows) m.set(f[side], (m.get(f[side]) || 0) + f.size); return m; };
    const down = sums("dst"), lower = boxes(order(down), down, width);
    const known = name => upper.has(name) ? name : "Other";
    const into = new Map();
    for (const f of tier.flows) into.set(known(f.src), (into.get(known(f.src)) || 0) + f.size);
    for (const box of upper.values()) box.used = 0;
    for (const f of [...tier.flows].sort((a, b) => (upper.get(known(a.src))?.x || 0) - (upper.get(known(b.src))?.x || 0) || lower.get(a.dst).x - lower.get(b.dst).x)) {
      const a = upper.get(known(f.src)), b = lower.get(f.dst);
      if (!a) continue;
      const aw = a.w * f.size / (into.get(known(f.src)) || 1), bw = b.w * f.size / (down.get(f.dst) || 1);
      const x = a.x + a.used, y = b.x + b.used;
      a.used += aw; b.used += bw;
      const path = s("path", { class: "ribbon", fill: FLOW[f.kind],
        d: `M${x} ${y0 + 34}C${x} ${y0 + 105} ${y} ${y0 + 105} ${y} ${y0 + 180}L${y + bw} ${y0 + 180}C${y + bw} ${y0 + 105} ${x + aw} ${y0 + 105} ${x + aw} ${y0 + 34}Z` });
      hint(path, `${f.src} → ${f.dst}\n${plural(f.count, "file")} · ${size(f.size)}${f.kind === "stay" ? " · unchanged" : ""}`);
      svg.append(path);
    }
    for (const [name, box] of lower) {
      const rect = s("rect", { class: "node", x: box.x, y: y0 + 180, width: box.w, height: 34, rx: 5 });
      hint(rect, `${label(name)}\n${size(down.get(name))}`);
      svg.append(rect);
      if (box.w > 46) {
        const t = s("text", { x: box.x + 8, y: y0 + 201 });
        const room = Math.floor((box.w - 12) / 6.6), full = label(name);
        t.textContent = full.length > room ? "…" + full.slice(-(room - 1)) : full;
        svg.append(t);
      }
    }
    const cap = s("text", { class: "cap", x: 0, y: y0 + 230 });
    cap.textContent = `${tier.name} · ${plural(tier.total, "file")} differ${tier.total === 1 ? "s" : ""} from ${tier.above}`;
    svg.append(cap);
    upper = lower;
  });
  const free = BRANCHES.branches.filter(b => b.name !== first && !diffMore.includes(b.name));
  const redraw = () => { clearSelection(); show(); };
  const stack = h("div", { class: "bar" },
    diffMore.length < 3 && free.length ? h("select", { "aria-label": "Add a branch below", onchange: ev => { diffMore.push(ev.target.value); redraw(); } },
      h("option", { value: "" }, "+ Add branch below"), ...free.map(b => h("option", { value: b.name }, b.plan ? `⎇ ${b.name}` : b.name))) : null,
    ...diffMore.map(n => btn(`× ${n}`, () => { diffMore = diffMore.filter(x => x !== n); redraw(); })),
    free.length || diffMore.length ? null : btn("+ New branch", async () => { if (await newLine("+")) { diffMore = [BRANCHES.current]; redraw(); } }));
  const extra = tiers.flatMap(tier => {
    const rows = tier.files.map(f => {
      const el = h("div", { class: "hunk" }, h("div", { class: "minus" }, `− ${tier.above}: ${f.from}`), h("div", { class: "plus" }, `+ ${tier.name}: ${f.to}`));
      selectable(el, `t${tier.name}${f.id}`, { ids: [f.id], size: f.size });
      return el;
    });
    return tier.total ? [section(`${tier.above} → ${tier.name}`, rows, tier.files.reduce((a, f) => a + f.size, 0)), ...rows] : [];
  });
  for (const [text_, y] of [["Now", 13], [first, 246]]) { const t = s("text", { class: "cap", x: 0, y }); t.textContent = text_; svg.append(t); }
  const total = groups.reduce((a, g) => a + g.count, 0), shown = groups.reduce((a, g) => a + g.files.length, 0);
  return [diffPickers(), bar, diffStats(flows), svg, stack, ...extra,
    h("div", { class: "bar" }, h("span", { class: "meta" }, plural(total, "file") + (shown < total ? `, ${shown} shown` : "")),
      picked ? btn("Show all", () => { picked = null; clearSelection(); show(); }) : null),
    windowed(groups.flatMap(g => {
      const rows = g.files.map(f => {
        const gone = g.kind === "delete", same = g.kind === "stay";
        const el = h("div", { class: "hunk" },
          same ? null : h("div", { class: "minus" }, "− " + f.from),
          gone ? null : h("div", { class: same ? "" : "plus" }, (same ? "  " : "+ ") + f.to));
        selectable(el, "f" + f.id, { ids: [f.id], at: f.from, size: f.size });
        return el;
      });
      return [section(`${label(g.src)} → ${label(g.dst)}`, rows, g.size), ...rows];
    }), { "data-list": "diff" })];
}

// ---------- phase 1: indexing ----------
let busy = false, indexed = true, polling;
const STAGES = ["Folders", "Duplicates", "Media", "Suggestions", "View"];

const loadNote = load => !load || load.level === "full" ? ""
  : load.level === "paused" ? `Paused: ${load.why}. Resumes by itself when it calms down.` : `Running slower: ${load.why}.`;

function progressCard(state) {
  const job = state.job, st = state.stats;
  // Reading folders has no known end, so a re-index goes by how many items there were last time.
  const [done, total] = job.stage === 1 && job.expected ? [Math.min(job.files, job.expected), job.expected] : [job.done, job.total];
  const share = total ? done / total : 0;
  const left = state.running && done > 0 && total > done && job.step > 2 ? job.step / done * (total - done) : null;
  const act = (route, args) => async () => { await call(route, args); await watch(); show(); };
  const head = state.running ? (state.load?.level === "paused" ? "Auto-paused" : job.label) : st.unfinished ? "Paused part way" : st.finished ? "Indexed" : "Not indexed yet";
  const sub_ = state.running
    ? job.stage === 1 ? `${job.done.toLocaleString()} folders · ${job.files.toLocaleString()} items`
      : job.total ? `${job.done.toLocaleString()} of ${job.total.toLocaleString()}` : ""
    : st.finished ? `${plural(st.files, "file")} · ${size(st.size)} · ${new Date(st.finished * 1000).toLocaleString()}` : "";
  return h("div", { class: "card", id: "progress", role: "status" },
    h("h2", {}, head), h("div", { class: "meta" }, sub_),
    state.running && loadNote(state.load) ? h("div", { class: "meta busy-note" }, loadNote(state.load)) : null,
    !state.running && st.finished && Object.keys(st.projects || {}).length ? h("div", { class: "meta" }, "Projects: " +
      [["read", "read"], ["missing", "with missing media"], ["unreadable", "unreadable"]].filter(([k]) => st.projects[k]).map(([k, t]) => `${st.projects[k]} ${t}`).join(", ")) : null,
    state.running ? h("div", { class: "meter" + (total ? "" : " wait") }, h("i", { style: total ? `width:${100 * share}%` : "" })) : null,
    state.running ? h("div", { class: "meta" }, [total ? `${Math.floor(100 * share)}% of this step` : null,
      `${duration(job.elapsed || 0)} elapsed`,
      left != null ? `about ${duration(left)} left in this step` : total ? "estimating…" : "time left unknown until the folders are counted"].filter(Boolean).join(" · ")) : null,
    state.running ? h("div", { class: "stages" }, ...STAGES.map((n, i) => h("span", { class: i + 1 < job.stage ? "done" : i + 1 === job.stage ? "now" : "" }, n))) : null,
    state.running && job.path ? h("div", { class: "meta path" }, job.path) : null,
    job.error ? h("div", { class: "meta", style: `color:${COLORS.deleted}` }, job.error) : !state.running && job.label && job.label !== "Finished" ? h("div", { class: "meta" }, job.label) : null,
    h("div", { class: "bar", style: "margin:12px 0 0" }, ...(state.running ? [btn("❚❚ Pause", act("index_stop"))] : [
      st.unfinished ? btn("▶ Resume", act("index_start", { mode: "update" }), "pri") : null,
      btn(st.finished ? "↻ Full re-index" : st.unfinished ? "Start over" : "▶ Start", async () => {
        const proof = st.finished || st.unfinished ? await sure("Read every folder and file again, and throw away the duplicate comparisons made so far? Your plans and decisions are kept.", state) : {};
        if (!proof) return;
        if (await tryCall("index_start", { mode: "run", ...proof })) { await watch(); show(); }
      }, st.finished || st.unfinished ? "" : "pri"),
      st.finished && !st.unfinished ? btn("Update", act("index_start", { mode: "update" }), "pri") : null])));
}

// ---------- index phases: one big total, four phases you can open, run and switch off ----------
const PHASES = [
  ["folders", "Folders", "folder", "Read every folder name, size and date"],
  ["duplicates", "Duplicates", "duplicates", "Find copies by comparing parts of files"],
  ["media", "Media", "project", "Codec, bit rate, resolution and bit depth of audio and video"],
  ["suggestions", "Suggestions", "candidates", "Work out what to review and where things could go"],
  ["view", "View", "both", "Build the plan you work in"],
];
const TASKS = {
  scan: ["Read folders", "Folder names, sizes and dates"],
  ends: ["Compare ends", "64 KB at each end of files with the same size"],
  samples: ["Sample inside", "Five 128 KB pieces where the ends match"],
  media: ["Read media details", "Codec, bit rate, resolution and bit depth (needs ffprobe)"],
  projects: ["Read project files", "Premiere and Final Cut projects"],
  candidates: ["Find files to review", "System files, caches, copies, unused footage"],
  slim: ["Mark project render files", "Final Cut renders, proxies and caches, marked to delete"],
  folders: ["Compare whole folders", "Identical folders, contained copies and repeated projects"],
  moves: ["Suggest folders", "Dated events, libraries, backups"],
  build: ["Build the plan", "Plan 1 (Suggested) from the results"],
};
const bigSize = n => {
  let u = 0;
  for (; n >= 999.5 && u < 4; u++) n /= 1000;
  return [n.toFixed(u < 3 ? 0 : n < 10 ? 2 : n < 100 ? 1 : 0), ["B", "KB", "MB", "GB", "TB"][u]];
};
const ibtn = (name, text, onclick, cls = "") => h("button", { class: "btn " + cls, onclick }, icon(name), text);
let rulesOpen = false, openPhase = null, phaseSig = "", pinned = false; // pinned: you picked a phase, so it stays open

// What each task is doing right now, as the page names it.
function taskState(state, t) {
  const job = state.job || {};
  if (state.running) {
    const planned = (job.plan || []).includes(t.id);
    if (t.status === "running") return "running";
    if (planned && !(t.finished >= job.started)) return "waiting";
  }
  return t.enabled === false && t.status === "never" ? "off" : t.status;
}
const STATE_TEXT = { running: "Running", waiting: "Waiting", never: "Not run", done: "Done", outdated: "Outdated", partial: "Stopped part way",
  interrupted: "Interrupted", failed: "Failed", off: "Switched off" };

function phaseOf(state, key) {
  const tasks = (state.running ? state.job.tasks : state.tasks).filter(t => t.phase === key);
  const states = tasks.map(t => taskState(state, t));
  const first = o => o.find(x => states.includes(x));
  const worst = first(["running", "failed", "interrupted", "partial", "outdated", "waiting"]);
  const all = states.every(x => x === "done") ? "done" : states.every(x => x === "never" || x === "off") ? "never" : "mixed";
  const status = worst || (all === "mixed" ? "partial" : all);
  const off = tasks.every(t => t.enabled === false);
  const n = id => tasks.find(t => t.id === id)?.count ?? 0;
  const t = state.running ? state.job.totals : state.stats?.totals;
  const num = v => (v || 0).toLocaleString();
  const line = { folders: () => plural(t ? t.files : n("scan"), "file"), duplicates: () => t ? (t.sets ? `${size(t.freed)} to free` : "No duplicates") : `${num(n("samples"))} compared`,
    media: () => `${num(n("media"))} read`, suggestions: () => `${num(t ? t.review : n("candidates"))} to review`, view: () => "Plan 1 ready" }[key]();
  return { key, tasks, status: off ? "off" : status, off, line: status === "done" && !off ? line : STATE_TEXT[off ? "off" : status] };
}

function switchEl(on, disabled, change) {
  const el = h("span", { class: "sw" + (on ? " on" : ""), role: "switch", "aria-checked": String(on), tabindex: disabled ? "-1" : "0", title: disabled ? "Wait for the job to finish" : on ? "Switch off" : "Switch on",
    onclick: e => { e.stopPropagation(); if (!disabled) change(!on); } }, h("i"));
  el.onkeydown = e => { if (e.key === " " || e.key === "Enter") { e.preventDefault(); el.click(); } };
  return el;
}

// The card's numbers belong to the step that is running: reading folders counts what it finds,
// comparing counts what it has checked and the likely copies, media counts files read.
function stageNumbers(state) {
  if (!openPhase) return null;
  const p = phaseOf(state, openPhase), t = state.running ? state.job.totals : state.stats?.totals;
  if (p.status !== "done" || !t) return null;
  const n = v => (v || 0).toLocaleString();
  const count = id => p.tasks.find(x => x.id === id)?.count ?? 0;
  const big = (bytes, caption, stats) => { const [num, unit] = bigSize(bytes); return { num, unit, caption, stats }; };
  // two figures beside the big one, so the card stays one row; times are on the task rows below
  return {
    folders: () => big(t.size, "indexed", [["file", n(t.files), "files"], t.skipped ? ["conflicts", n(t.skipped), "skipped"] : ["folder", n(t.folders), "folders"]]),
    duplicates: () => big(t.freed, "can be freed", [["duplicates", n(t.extra), "extra copies"], ["folder", n(t.sets), "sets"]]),
    media: () => ({ num: n(count("media")), unit: "", caption: "media files read", stats: [["video", duration(t.seconds), "of audio and video"]] }),
    suggestions: () => big(t.review_bytes, "to review", [["candidates", n(t.review), "files"], ["folder", n(t.folder_sets), "folder matches"]]),
    view: () => null,
  }[openPhase]();
}

function heroNumbers(state) {
  const job = state.job || {}, st = state.stats || {};
  const n = v => (v || 0).toLocaleString();
  const picked = stageNumbers(state);
  if (picked) return picked;
  if (!state.running) {
    const [num, unit] = bigSize(st.size || 0);
    return { num, unit, caption: "in the index", stats: [["file", n(st.files), "files"]] };
  }
  const speed = job.step > 3 && job.done ? `${n(Math.round(job.done / job.step))}/s` : "…";
  if (job.stage === 2) return { num: n(job.done), unit: "", caption: `of ${n(job.total)} files checked`, stats: [
    ["duplicates", n(job.found), "likely copies so far"], ["file", n(Math.max(0, (job.total || 0) - (job.done || 0))), "left to check"], ["index", speed, "files per second"]] };
  if (job.stage === 3) return { num: n(job.done), unit: "", caption: `of ${n(job.total)} media files read`, stats: [
    ["file", n(Math.max(0, (job.total || 0) - (job.done || 0))), "left to read"], ["index", speed, "files per second"]] };
  if (job.stage === 1) {
    const [num, unit] = bigSize(job.bytes || 0);
    const rate = job.elapsed > 5 ? `${bigSize((job.bytes || 0) / job.elapsed).join(" ")}/s` : "…";
    return { num, unit, caption: "indexed so far", stats: [["file", n(job.files), "items found"], ["folder", n(job.folders), "folders"], ["index", rate, "speed"]] };
  }
  // backing up, working out suggestions, building the view: nothing to count
  return { num: job.total ? n(job.done) : "…", unit: "", caption: job.total ? `of ${n(job.total)}` : job.label || "working", stats: [] };
}

function indexHero(state) {
  const job = state.job || {}, st = state.stats || {}, running = state.running;
  // a stop, crash or failure part way: one button carries on from there
  const cut = !running && (state.tasks || []).some(t => ["interrupted", "partial", "failed"].includes(t.status));
  const unfinished = st.unfinished || cut;
  const shown = heroNumbers(state);
  const act = (route, args) => async () => { await call(route, args); await watch(); show(); };
  const stage = running ? `Step ${Math.min(job.stage || 1, 5)} of 5 · ${job.label}` : cut ? "Stopped part way" : st.finished ? `Indexed ${new Date(st.finished * 1000).toLocaleDateString()}` : st.unfinished ? "Paused part way" : "Not indexed yet";
  const buttons = running ? [ibtn("pause", "Pause", act("index_stop"), "pri")] : [
    // carry on with what is not done, without reading finished tasks again
    unfinished ? ibtn("apply", "Resume", cut ? act("index_run", { tasks: state.tasks.filter(t => t.status !== "done" && t.enabled).map(t => t.id) }) : act("index_start", { mode: "update" }), "pri") : null,
    st.finished && !unfinished ? ibtn("apply", "Update", act("index_start", { mode: "update" }), "pri") : null,
    !st.finished && !unfinished ? ibtn("apply", "Start", act("index_start", { mode: "run" }), "pri") : null,
    st.finished || unfinished ? ibtn("index", st.finished ? "Full re-index" : "Start over", async () => {
      const proof = await sure("Read every folder and file again, and throw away the duplicate comparisons made so far? Your plans and decisions are kept.", state);
      if (!proof) return;
      if (await tryCall("index_start", { mode: "run", ...proof })) { await watch(); show(); }
    }) : null];
  const total = job.stage === 1 && job.expected ? job.expected : job.total, done = job.stage === 1 && job.expected ? Math.min(job.files, job.expected) : job.done;
  const share = running && total ? Math.min(1, done / total) : 0;
  const left = running && done > 0 && total > done && job.step > 2 ? job.step / done * (total - done) : null;
  return h("div", { class: "card wide hero", id: "hero", role: "status", "data-stage": String(running ? job.stage : -1) },
    h("div", { class: "eyebrow" }, icon(running ? "index" : cut ? "conflicts" : st.finished ? "planned" : "clock"), h("span", {}, stage),
      running ? h("span", { class: "grow" }) : null, running ? h("span", { class: "meta", id: "hero-time" }, icon("clock"), ` ${duration(job.elapsed || 0)}`) : null),
    h("div", { class: "herorow" },
      h("div", { class: "big" }, h("span", { class: "num", id: "bignum" }, shown.num), h("span", { class: "unit", id: "bigunit" }, shown.unit), h("small", { id: "bigcap" }, shown.caption)),
      h("div", { class: "hstats" },
        ...shown.stats.map(([art, value, label], i) => h("div", { class: "hstat" }, icon(art), h("div", {}, h("b", { id: `hs-${i}` }, value), h("small", {}, label))))),
      h("div", { class: "acts" }, ...buttons.filter(Boolean))),
    running ? h("div", { class: "meter" + (total ? "" : " wait") }, h("i", { id: "hero-meter", style: total ? `width:${100 * share}%` : "" })) : null,
    running ? h("div", { class: "meta", id: "hero-line" }, [total ? `${Math.floor(100 * share)}% of this step` : null,
      left != null ? `about ${duration(left)} left in this step` : total ? "estimating…" : job.stage === 1 ? "time left unknown until the folders are counted" : ""].filter(Boolean).join(" · ")) : null,
    running && state.load && loadNote(state.load) ? h("div", { class: "meta busy-note" }, loadNote(state.load)) : null,
    running && job.path ? h("div", { class: "meta path", id: "hero-path" }, icon("open"), " ", job.path) : null,
    job.error ? h("div", { class: "meta", style: `color:${COLORS.deleted}` }, job.error) : !running && job.label && !["Finished", "Starting"].includes(job.label) ? h("div", { class: "meta" }, job.label) : null);
}

function phaseRow(state) {
  const locked = !!state.running;
  return h("div", { class: "phases", id: "phases" }, ...PHASES.map(([key, name, ic]) => {
    const p = phaseOf(state, key);
    return h("button", { class: `phase ${p.status}${openPhase === key ? " sel" : ""}`, onclick: () => {
      openPhase = key;
      // picking the step that is running goes back to following the work
      pinned = phaseOf(state, key).status !== "running";
      phaseSig = ""; paintIndex(state);
    }, "aria-pressed": String(openPhase === key) },
      h("span", { class: "ptop" }, icon(ic), h("b", {}, name),
        switchEl(!p.off, locked, async on => { await call("index_enable", { phase: key, enabled: on }); phaseSig = ""; await watch(); show(); })),
      h("span", { class: "pline" }, p.status === "running" ? icon("index") : null, p.line));
  }));
}

function phasePanel(state) {
  const [key, name, ic, about] = PHASES.find(p => p[0] === openPhase);
  const p = phaseOf(state, key), job = state.job || {}, busyNow = !!state.running;
  const run = async (args, warning) => {
    const proof = warning ? await sure(warning, state) : {};
    if (!proof) return;
    if (await tryCall("index_run", { ...args, ...proof })) { await watch(); show(); }
  };
  const rows = p.tasks.map(t => {
    const s = taskState(state, t), [label, note] = TASKS[t.id] || [t.id, ""];
    const hash = t.id === "ends" || t.id === "samples";
    const live = s === "running" && job.total ? Math.min(1, job.done / job.total) : null;
    const detail = s === "done" && t.count ? `${t.count.toLocaleString()} · ${duration(t.seconds || 0)}` : s === "failed" ? t.detail : STATE_TEXT[s];
    const action = s === "running" ? ibtn("pause", "Pause", async () => { await call("index_stop"); await watch(); show(); })
      : ibtn("index", s === "done" ? "Re-run" : "Run", () => run({ tasks: [t.id], force: hash && s === "done" },
        hash && s === "done" ? "Read these files again? The comparisons made so far are thrown away, and it can take hours or days on a large archive." : null));
    if (busyNow && s !== "running") action.disabled = true;
    return h("div", { class: `trow ${s}` },
      h("span", { class: "tic" }, icon(s === "done" ? "planned" : s === "failed" || s === "interrupted" ? "conflicts" : s === "running" ? "index" : s === "outdated" ? "changes" : "clock")),
      h("div", {}, h("b", {}, label), h("small", {}, note)),
      live != null ? h("div", { class: "meter" }, h("i", { style: `width:${100 * live}%` })) : h("span"),
      h("span", { class: "tstate" }, detail), action);
  });
  const next = ibtn("apply", "Run phase", () => run({ phase: key }));
  if (busyNow) next.disabled = true;
  return h("div", { class: "card wide panel", id: "phasepanel" },
    h("div", { class: "phead2" }, icon(ic), h("h2", {}, name), h("span", { class: "meta" }, about), h("span", { class: "grow" }), next), ...rows,
    key === "suggestions" ? rulesBox(state) : null);
}

// What counts as a system file, cache, backup, project or library folder. Editable; each change
// marks the task that uses it as outdated. Counts say how much of the index each name matches.
let rulesCache = null, rulesKey = "";
const RULE_GROUPS = [["system", "System files and caches", "folder"], ["backups", "Backups", "changes"],
  ["duplicates", "Copies and unused footage", "file"], ["slim", "Inside Final Cut and Logic projects", "candidates"], ["moves", "Suggested folders", "planned"]];

async function loadRules(state, into) {
  const key = (state.tasks || []).map(t => t.finished).join();
  if (!rulesCache || key !== rulesKey) { rulesCache = await call("index_rules"); rulesKey = key; }
  into.replaceChildren(into.querySelector("summary"), ...rulesNodes(state, rulesCache));
}

function rulesBox(state) {
  const box = h("details", { class: "rules", id: "rulespanel", open: rulesOpen ? "" : null },
    h("summary", {}, icon("changes"), "Rules: what counts as a system file, backup or project"));
  box.ontoggle = () => { rulesOpen = box.open; if (box.open) loadRules(state, box); };
  if (rulesOpen) { if (rulesCache) box.append(...rulesNodes(state, rulesCache)); loadRules(state, box); }
  return box;
}

function rulesNodes(state, data) {
  const locked = !!state.running, counts = data.counts || {};
  const edit = async (id, change) => {
    try { await call("index_rule", { id, ...change }); } catch (e) { say(e.message || "Could not save"); return; }
    rulesCache = null; phaseSig = ""; await watch(); show();
  };
  const chip = (e, v) => {
    const [n, bytes] = counts[e.id]?.[v] || [0, 0];
    const label = v.includes(":") ? v.replace(":", " → ") : v;
    return h("span", { class: "chip rule" + (n ? " hit" : ""), title: n ? `${n.toLocaleString()} found · ${size(bytes)}` : "None found" },
      label, n ? h("em", {}, n.toLocaleString()) : null,
      e.list && !locked ? h("button", { class: "x", "aria-label": `Remove ${v}`, onclick: ev => { ev.stopPropagation(); edit(e.id, { values: e.values.filter(x => x !== v) }); } }, "×") : null);
  };
  const adder = e => {
    const input = h("input", { type: "text", placeholder: e.id === "move_library" ? "name:Folder" : e.id.endsWith("_ext") ? ".ext" : "name", spellcheck: "false", "aria-label": `Add to ${e.label}` });
    const add = () => { const v = input.value.trim().toLowerCase(); if (v && !e.values.includes(v)) edit(e.id, { values: [...e.values, v] }); };
    input.onkeydown = ev => { if (ev.key === "Enter") { ev.preventDefault(); add(); } };
    return h("span", { class: "adder" }, input, h("button", { class: "btn", onclick: add }, "Add"));
  };
  const row = e => {
    const total = Object.values(counts[e.id] || {}).reduce((a, [n]) => a + n, 0);
    return h("div", { class: "rrow" + (e.enabled ? "" : " off") },
      switchEl(e.enabled, locked, on => edit(e.id, { enabled: on })),
      h("div", {}, h("b", {}, e.label), total ? h("small", {}, `${total.toLocaleString()} found`) : null),
      e.list ? h("div", { class: "chips" }, ...e.values.map(v => chip(e, v)), locked ? null : adder(e)) : h("span"));
  };
  const groups = RULE_GROUPS.map(([g, name, ic]) => h("div", { class: "rgroup" },
    h("h3", {}, icon(ic), name), ...data.rules.filter(e => e.group === g).map(row)));
  const types = data.rules.filter(e => e.group === "projects" && e.id !== "type_other");
  const cards = types.map(e => {
    const c = counts[e.id] || {}, unread = (c.unreadable || 0) + (c.missing || 0);
    const readable = !!e.reader;
    return h("div", { class: "ptype" + (e.enabled ? "" : " off") },
      h("div", { class: "pt-top" }, h("b", {}, e.label), switchEl(e.enabled, locked, on => edit(e.id, { enabled: on }))),
      h("div", { class: "pt-n" }, (c.found || 0).toLocaleString(), h("small", {}, c.found === 1 ? "project" : "projects")),
      h("div", { class: "pt-s" }, !e.enabled ? "Not scanned. Its media is never marked unused." : readable ? (c.read ? `${c.read.toLocaleString()} read` : "Reads media lists") + (unread ? ` · ${unread.toLocaleString()} not fully read` : "")
        : "Found, not read yet. Media beside it is kept."),
      h("div", { class: "chips" }, ...e.values.map(v => h("span", { class: "chip" }, v))));
  });
  return [...groups, h("div", { class: "rgroup" }, h("h3", {}, icon("file"), "Projects"),
    h("p", { class: "meta" }, "Switch a type off to stop reading it. Folders that hold a project are still protected."), h("div", { class: "ptypes" }, ...cards))];
}

// A signature of what is drawn; the cards are rebuilt only when it changes.
function indexSig(state) {
  const job = state.job || {};
  const tasks = (state.running ? job.tasks : state.tasks) || [];
  return JSON.stringify([!!state.running, openPhase, tasks.map(t => [t.id, t.status, t.enabled, t.count, t.finished]),
    state.running ? [job.label, job.error, state.load?.level, Math.floor(100 * (job.done || 0) / (job.total || 1)), job.stage] : [state.stats?.finished, job.label, job.error]]);
}

function indexNodes(state) {
  const tasks = state.running ? state.job.tasks : state.tasks;
  const going = state.running && tasks.find(t => t.status === "running");
  if (!state.running) pinned = false;
  if (going && !pinned) openPhase = going.phase; // follow the work
  openPhase ||= (tasks.find(t => t.status !== "done") || tasks[0]).phase;
  phaseSig = indexSig(state);
  return [indexHero(state), phaseRow(state), phasePanel(state)];
}

// Called on every poll: numbers move in place, the cards are replaced only when something changed.
function paintIndex(state) {
  const job = state.job || {};
  const moved = $("hero") && state.running && $("hero").dataset.stage !== String(job.stage); // another step, other numbers
  if (indexSig(state) !== phaseSig || moved) {
    const [hero, row, panel] = indexNodes(state);
    for (const [id, el] of [["hero", hero], ["phases", row], ["phasepanel", panel]]) {
      const old = $(id);
      el.classList.add("calm");
      if (old) old.replaceWith(el);
    }
  } else if (state.running) {
    const shown = heroNumbers(state);
    const put = (id, v) => { const el = $(id); if (el && el.textContent !== v) el.textContent = v; };
    put("bignum", shown.num); put("bigunit", shown.unit); put("bigcap", shown.caption);
    shown.stats.forEach((x, i) => put(`hs-${i}`, x[1]));
    const time = $("hero-time"); if (time) time.lastChild.textContent = ` ${duration(job.elapsed || 0)}`;
    const total = job.stage === 1 && job.expected ? job.expected : job.total, done = job.stage === 1 && job.expected ? Math.min(job.files, job.expected) : job.done;
    const meter = $("hero-meter"); if (meter && total) meter.style.width = `${100 * Math.min(1, done / total)}%`;
    const path = $("hero-path"); if (path) path.lastChild.textContent = job.path || "";
  }
}

const READ_ONLY_USER = [
  "On the file server, create a user just for SortWhale, with a long, unique password. Save it in your password manager.",
  "Give it read-only access to the archive share, and no access to any other share.",
  "Allow only file sharing (SMB or NFS) for it. Deny everything else.",
  "Mount the share on this computer signed in as that user.",
  "Check it: try making a new folder there. It should be refused.",
];
// "?" beside the title drops the read-only user steps.
const userHelp = () => h("details", { class: "help" },
  h("summary", { title: "How to create a read-only user", "aria-label": "How to create a read-only user" }, "?"),
  h("h3", {}, "Create a read-only user"),
  h("ol", { class: "steps" }, ...READ_ONLY_USER.map(t => h("li", {}, t))),
  h("p", { class: "meta", style: "white-space:normal" }, "Use it for indexing and preview. Moving files in phase 3 needs write access, so keep that separate."));

function settingsCard(state) {
  const s_ = state.settings;
  const root = h("input", { type: "text", value: s_.root, placeholder: "/data/archive", disabled: s_.fixed ? "" : null, spellcheck: "false" });
  const dup = h("input", { type: "checkbox", checked: s_.hash ? "" : null });
  const auto = h("input", { type: "checkbox", checked: s_.autopause ? "" : null });
  const fast = h("input", { type: "checkbox", checked: s_.fullspeed ? "" : null });
  const skip = h("input", { type: "text", value: s_.skip.join(", "), placeholder: "Folder names, comma separated" });
  const into = h("input", { type: "text", value: s_.sorted, spellcheck: "false" });
  const bin = h("input", { type: "text", value: s_.deleted, spellcheck: "false" });
  const again = h("input", { type: "text", value: s_.recode || "re-encode", spellcheck: "false" });
  const link = h("input", { type: "text", value: s_.link.template, placeholder: "https://files.example.com/open?path={path}", spellcheck: "false" });
  const base = h("input", { type: "text", value: s_.link.base, placeholder: "/archive", spellcheck: "false" });
  const save = async ev => {
    ev.preventDefault();
    await call("index_settings", { link: link.value, base: base.value, sorted: into.value, deleted: bin.value, recode: again.value, root: root.value, hash: dup.checked, skip: skip.value.split(","), autopause: auto.checked, fullspeed: fast.checked });
    const saved = (await call("index")).settings;
    useFolder(saved.sorted);
    LINK = saved.link;
    say("Settings saved");
    await sidebar();
    show();
  };
  const manager = h("form", { class: "card settings", onsubmit: save }, h("h2", {}, "File manager link"), userHelp(),
    h("label", {}, "Link template", link),
    h("small", {}, "Optional. Opens a folder in your file manager from the right-click menu. {path} is replaced by the folder; {path2} is the same encoded twice."),
    h("label", {}, "Folder as the file manager shows it", base),
    h("div", {}, h("button", { class: "btn" }, "Save")));
  const main = h("form", { class: "card settings", onsubmit: save }, h("h2", {}, "Settings"),
    h("label", {}, "Folder", root), s_.fixed ? h("small", {}, "Fixed for this database.") : null,
    h("label", {}, "Sorted files go to", into), h("label", {}, "Deleted files go to", bin),
    h("label", {}, "Files to re-encode go to", again),
    h("small", {}, "All three are inside the folder above and must be separate."),
    h("label", { class: "check" }, dup, "Find duplicates"),
    h("label", { class: "check" }, auto, "Auto-pause when the server is overloaded"),
    h("small", {}, "Resumes by itself once things are calm. Work still slows down when the server is busy, even with this off."),
    h("label", { class: "check" }, fast, "Full speed"),
    h("small", {}, "Indexing, moving and re-encoding run at normal priority and do not slow down for a busy server. Other things on the server may feel it. Takes effect at the next start or resume."),
    h("label", {}, "Skip", skip), h("small", {}, "System, recycle-bin and snapshot folders are always skipped."),
    h("div", {}, h("button", { class: "btn" }, "Save")));
  return [manager, main];
}

function stepsCard(state) {
  const steps = [
    [!!state.settings.root, "Choose the folder to index below, if it is not already filled in."],
    [!!state.stats.finished, "Open Index and press Start. Later, Update picks up changes."],
    [false, "In phase 2, review Plan 1 (Suggested) and shape your plan."],
    [false, "In phase 3: dry run, snapshot, start."],
  ];
  return h("div", { class: "card" }, h("h2", {}, "How to set up"),
    h("ol", { class: "steps" }, ...steps.map(([done, t]) => h("li", { class: done ? "done" : "" }, t))));
}

// Steps that throw away comparisons ask again: your password, or the word "reindex" on this machine alone.
async function sure(text, state) {
  const typed = await ask(state.secret ? `${text} Enter your password.` : `${text} Type reindex to confirm.`, { ok: "Run", password: !!state.secret });
  if (typed == null) return null;
  return state.secret ? { password: typed } : { confirm: typed };
}
const tryCall = async (route, args) => {
  try { await call(route, args); return true; } catch (e) { say(e.message || "Could not do that", null, true); return false; }
};

// ---------- Connect Agent (MCP) ----------
const copyBox = (label, text) => h("div", { class: "cmd" },
  h("small", {}, label),
  h("div", {}, h("code", {}, text),
    h("button", { class: "btn", onclick: async ev => {
      try { await navigator.clipboard.writeText(text); ev.target.textContent = "Copied"; setTimeout(() => ev.target.textContent = "Copy", 1500); }
      catch { const r = document.createRange(); r.selectNodeContents(ev.target.previousSibling); getSelection().removeAllRanges(); getSelection().addRange(r); }
    } }, "Copy")));

async function agentPage() {
  const agent = await call("agent_status");
  const on = agent.enabled, shown = on && !agent.flag;
  const reload = () => show();
  const guard = async (word, text, route) => {
    const typed = await ask(agent.password ? `${text} Enter your password.` : `${text} Type ${word} to confirm.`, { ok: "Do it", password: agent.password });
    if (typed == null) return;
    if (await tryCall(route, agent.password ? { password: typed } : { confirm: typed })) reload();
  };
  const step = (n, title, ...kids) => h("li", {}, h("i", {}, String(n)), h("div", {}, h("b", {}, title), ...kids));
  const list = (title, cls, ...items) => h("div", { class: cls }, h("h3", {}, title), h("ul", {}, ...items.map(t => h("li", {}, t))));

  const head = h("div", { class: "card agenthead" + (on ? " on" : "") },
    h("div", {}, h("b", {}, on ? "Agent access is on" : "Agent access is off"),
      h("small", {}, on ? "Anyone with the key can read your index." : "No agent can see anything until you create a key.")),
    !on ? btn("Create key", async () => { if (await tryCall("agent_enable", {})) reload(); }, "pri")
      : shown ? h("div", { class: "acts" },
        btn("New key", () => guard("regenerate", "Make a new key? The old one stops working, and you must give the new one to your agent.", "agent_regenerate")),
        btn("Turn off", () => guard("disable", "Turn agent access off? The key is deleted.", "agent_disable"))) : null);

  const can = h("div", { class: "agentcan" },
    list("It can", "yes", "Read every file’s name, size and date", "Suggest changes on a branch you approve"),
    list("It can’t", "no", "Open, preview or download files", "Move, rename or delete anything", "Change your decisions"));

  // the key is part of these commands, so they show it hidden; Copy gives the whole command
  const secret = !on ? "" : agent.flag ? "YOUR_KEY" : (await call("agent_key")).key;
  const url = `${location.origin}/mcp`;
  const hidden = text => text.split(secret).join("•".repeat(12));
  const secretBox = (label, text) => {
    const box = copyBox(label, hidden(text));
    box.querySelector("button").onclick = async ev => {
      try { await navigator.clipboard.writeText(text); ev.target.textContent = "Copied"; setTimeout(() => ev.target.textContent = "Copy", 1500); }
      catch { ev.target.textContent = "Copy failed"; }
    };
    return box;
  };
  const result = h("small", { class: "meta" }, "");
  const test = async () => {
    result.textContent = "Testing…";
    try {
      const r = await fetch("/mcp", { method: "POST", headers: { "content-type": "application/json", authorization: `Bearer ${secret}` },
        body: JSON.stringify({ jsonrpc: "2.0", id: 1, method: "tools/list" }) });
      const j = await r.json().catch(() => ({}));
      result.textContent = r.ok && j.result ? `Works: the key is accepted and ${j.result.tools.length} tools are offered.`
        : r.status == 403 ? "The key was refused." : r.status == 429 ? "Too many wrong tries. Wait five minutes." : `The server answered ${r.status}.`;
    } catch { result.textContent = "Could not reach the server from this page."; }
  };
  const setup = !on ? null : h("div", { class: "card" }, h("h2", {}, "Connect your agent"),
    h("ol", { class: "agentsteps" },
      step(1, "Add SortWhale to Claude Code", secretBox("Run this on any computer that can reach this server. Nothing to install.",
        `claude mcp add --transport http --scope user sortwhale ${url} --header "Authorization: Bearer ${secret}"`),
        agent.flag ? h("small", {}, "The key was set by the server’s start command, so it isn’t shown. Put it in place of YOUR_KEY.") : null),
      step(2, "Test it", h("div", { class: "acts" }, btn("Test connection", test), result)),
      step(3, "Other apps (Claude Desktop, other clients)", secretBox("Add to the client’s MCP settings, or a .mcp.json",
        JSON.stringify({ mcpServers: { sortwhale: { type: "http", url, headers: { Authorization: `Bearer ${secret}` } } } }, null, 1)))),
    h("p", { class: "meta" }, "Then ask it: “Which folders hold the most duplicates?”"));

  const trust = h("details", { class: "card agentmore" }, h("summary", {}, "Certificate warnings"),
    h("p", { class: "meta" }, "A certificate this server made for itself is not known to your agent’s computer. Either trust it there, e.g. save it from this page’s address bar and start Claude with NODE_EXTRA_CA_CERTS=/path/to/cert.pem, or give the server one your computer already trusts (Let’s Encrypt, Tailscale, or a reverse proxy) with --tls-cert and --tls-key."),
    h("p", { class: "meta" }, "Plain http works only on this computer. Anywhere else the key would cross the network unprotected, so use https, or a VPN you trust."));

  const more = h("details", { class: "card agentmore" }, h("summary", {}, "The local program (snapshots and the database copy)"),
    h("p", { class: "meta" }, "Saving a snapshot or the whole database to your computer, and uploading edits as a branch, go through the sortwhale program on your computer, not the address above. The program must be as new as this server."),
    secretBox("Save the key to your Keychain (it asks for the key)", "security add-generic-password -s sortwhale-claude -a claude -w"),
    copyBox("Add the program (replace /path/to). The first connection keeps this server’s certificate", `claude mcp add sortwhale-files -- /path/to/sortwhale mcp ${location.origin}`),
    copyBox("Set your own key: make it on the server", "openssl rand -hex 32 > secrets/claude.key"),
    copyBox("Add to the start command, then restart. The key is then hidden here", "--claude-key-file /secrets/claude.key"));

  return [h("div", { class: "bar" }, h("h1", {}, "Connect Agent"), h("span", { class: "meta" }, "Optional AI help with reviewing")),
    head, can, setup, trust, more].filter(Boolean);
}

// ---------- databases: one index per folder, one active at a time ----------
async function databasesCard(running) {
  const data = await call("db_list");
  const locked = running || data.busy;
  const refresh = async () => location.reload(); // everything on screen belongs to the active one
  const act = (route, args) => async () => {
    try { await call(route, args); } catch (e) { return say(e.message || "Could not do that", null, true); }
    await refresh();
  };
  const remove = async d => {
    // with a password, the web password; on this machine alone, the name typed back
    const text = data.password ? `Delete “${d.name}”? Its index, plans and decisions are removed for good. Your files, and earlier backups of it, are not touched. Enter your password.`
      : `Delete “${d.name}”? Its index, plans and decisions are removed for good. Your files, and earlier backups of it, are not touched. Type its name to confirm.`;
    const typed = await ask(text, { ok: "Delete", password: data.password });
    if (typed == null) return;
    try { await call("db_delete", data.password ? { file: d.file, password: typed } : { file: d.file, confirm: typed }); }
    catch (e) { return say(e.message || "Could not delete", null, true); }
    say(`Deleted ${d.name}`);
    show();
  };
  const folder = h("input", { type: "text", placeholder: "/path/to/folder to index", spellcheck: "false", "aria-label": "Folder for a new database" });
  const create = h("form", { class: "dbnew", onsubmit: async ev => {
    ev.preventDefault();
    if (!folder.value.trim()) return;
    try { const out = await call("db_new", { folder: folder.value.trim() }); if (out.note) say(out.note); }
    catch (e) { return say(e.message || "Could not make it", null, true); }
    await refresh();
  } }, folder, h("button", { class: "btn pri", disabled: locked ? "" : null }, "New database"));
  const row = d => h("div", { class: "dbrow" + (d.active ? " active" : "") },
    icon(d.active ? "planned" : "folder"),
    h("div", {}, h("b", {}, d.name, d.active ? h("span", { class: "chip", style: `--c:${COLORS.verified}` }, "active") : null),
      h("small", {}, d.folder || "No folder yet"),
      h("small", {}, [d.finished ? `Indexed ${new Date(d.finished * 1000).toLocaleDateString()}` : "Not indexed yet", size(d.size)].join(" · "))),
    h("span", { class: "acts" },
      d.active ? null : h("button", { class: "btn", disabled: locked ? "" : null, onclick: act("db_activate", { file: d.file }) }, "Activate"),
      d.active ? null : h("button", { class: "btn danger", disabled: locked ? "" : null, onclick: () => remove(d) }, "Delete")));
  return h("div", { class: "card dbs" }, h("h2", {}, "Databases"),
    h("p", { class: "meta" }, locked ? "Pause or stop indexing to switch, add or delete." : "Each folder has its own index. Switch any time; nothing is lost."),
    create, ...data.databases.map(row));
}

async function protectedCard() {
  const list = await call("protected");
  const input = h("input", { type: "text", placeholder: "Folder path, e.g. Library/Masters", spellcheck: "false", "aria-label": "Folder to protect" });
  const set = async args => {
    try { await call("protect", args); } catch (e) { say(e.message || "Could not save"); return; }
    show();
  };
  const add = () => { const path = input.value.trim().replace(/^\/+|\/+$/g, ""); if (path) set({ path, on: true }); };
  input.onkeydown = ev => { if (ev.key === "Enter") { ev.preventDefault(); add(); } };
  return h("div", { class: "card wide" }, h("h2", {}, "Protected folders"),
    h("p", { class: "meta" }, "Bulk actions and suggestions never mark anything in these, and copies in them are kept. You can also protect a folder from its menu."),
    ...list.map(f => h("div", { class: "bar" }, h("span", {}, f.path), btn("Stop protecting", () => set({ id: f.id, on: false })))),
    h("div", { class: "bar" }, input, btn("Protect", add)));
}

// The hardware video encoder: tested once for this machine, switched off if it fails a file.
async function hardwareCard() {
  const card = h("div", { class: "card wide" });
  const draw = info => {
    const act = (label, action, kind) => btn(label, async ev => {
      ev.target.disabled = true;
      if (action === "test") ev.target.textContent = "Testing…";
      try { draw(await call("recode_hardware", { action })); } catch (e) { say(e.message, null, true); draw(info); }
    }, kind);
    const said = info.hardware ? `On: ${info.name}.` : info.found ? `Off, so video is encoded in software. ${info.off || ""}` : "None found on this server, so video is encoded in software.";
    card.replaceChildren(h("h2", {}, "Hardware encoder"), h("p", { class: "meta" }, said),
      h("div", { class: "bar" }, info.hardware ? act("Turn off", "off") : info.found ? act("Turn on", "on", "pri") : null, act("Test again", "test")));
  };
  draw(await call("recode_hardware"));
  return card;
}

async function setupPage() {
  const state = await call("index");
  const databases = await databasesCard(state.running);
  if (state.running) return [h("h1", {}, "Setup"), databases, h("p", { class: "meta" }, "Settings are locked while indexing."), h("div", { class: "bar" }, btn("Go to Index", () => go("index")))];
  const banner = h("div", { class: "card claudebanner" + (state.claude ? " on" : "") }, icon("spark"),
    h("div", {}, h("b", {}, "Connect Agent"), h("small", {}, state.claude ? "Key set on this server. Finish the Mac steps." : "Let an AI agent help review your index. Takes five minutes.")),
    btn(state.claude ? "Open" : "Set up", () => go("agent"), state.claude ? "" : "pri"));
  return [h("div", { class: "bar" }, h("h1", {}, "Setup")), banner, fold(databases), fold(stepsCard(state)), ...[].concat(settingsCard(state)).map(c => fold(c)),
    await protectedCard(),
    await hardwareCard(),
    h("div", { class: "card wide" }, h("h2", {}, "Re-encode profiles"), h("p", { class: "meta" }, "The ffmpeg settings behind High, Medium and Low."), h("div", { class: "bar" }, btn("Edit profiles…", openProfiles)))];
}

const phased = state => !!(state.running ? state.job?.tasks : state.tasks);

async function indexPage() {
  const state = await call("index", { map: pref("livemap") !== "0" });
  if (state.running) watch();
  if (phased(state) && (state.running || state.settings.root)) {
    const issues = !state.running && state.stats.issue_count ? h("div", { class: "card wide" }, h("h2", {}, `${state.stats.issue_count.toLocaleString()} skipped or unreadable`),
      windowed(state.stats.issues.map(x => kv(x.path || "(folder)", x.detail)))) : null;
    return [h("div", { class: "bar" }, h("h1", {}, "Index"), h("span", { class: "meta" }, "Read only. Nothing on disk changes.")),
      ...indexNodes(state), state.running ? liveMap(state.map) : null, issues].filter(Boolean);
  }
  if (state.running) return [h("h1", {}, "Index"), progressCard({ ...state, stats: state.stats || {} }), liveMap(state.map)].filter(Boolean);
  return [h("div", { class: "bar" }, h("h1", {}, "Index"), h("span", { class: "meta" }, "Read only. Nothing on disk changes.")),
    state.settings.root ? progressCard(state) : h("div", { class: "card" }, h("p", { class: "meta" }, "Choose the folder to index first."), h("div", { class: "bar" }, btn("Go to Setup", () => go("setup"), "pri"))),
    state.stats.issue_count ? h("div", { class: "card" }, h("h2", {}, `${state.stats.issue_count.toLocaleString()} skipped or unreadable`),
      windowed(state.stats.issues.map(x => kv(x.path || "(folder)", x.detail)))) : null].filter(Boolean);
}

// Folder sizes as they are found, so there is something to look at during a long first scan.
function liveMap(rows) {
  if (!rows?.length) return null;
  const folders = new Map(), top = [];
  for (const [path, bytes, files] of rows) {
    const cut = path.indexOf("/");
    const e = { name: path.slice(cut + 1) || "(loose files)", size: bytes, files, children: [] };
    if (cut < 0) { folders.set(path, e); top.push(e); } else folders.get(path.slice(0, cut))?.children.push(e);
  }
  const view = $("view").getBoundingClientRect(), above = ($("phasepanel") || $("progress"))?.getBoundingClientRect().bottom ?? view.top + 420;
  // fill the page down to the bottom edge (the card's title, note and padding take about 110px)
  const width = Math.max(320, $("view").clientWidth - 72), height = Math.max(380, Math.floor(view.bottom - above - 110));
  const svg = s("svg", { class: "livemap", viewBox: `0 0 ${width} ${height}`, role: "img", "aria-label": "Folder sizes found so far" });
  const tile = (e, [x, y, w, ht], deep) => {
    const rect = s("rect", { x: x + 1, y: y + 1, width: Math.max(0, w - 2), height: Math.max(0, ht - 2), rx: 6, class: deep ? "deep" : "" });
    const title = s("title");
    title.textContent = `${e.name}\n${size(e.size)} · ${plural(e.files, "file")}`;
    rect.append(title);
    svg.append(rect);
    if (w > 46 && ht > 20) {
      const text = s("text", { x: x + 7, y: y + 15 }), room = Math.floor((w - 12) / 6.6);
      const full = `${e.name}  ${size(e.size)}`;
      text.textContent = full.length > room ? full.slice(0, room - 1) + "…" : full;
      svg.append(text);
    }
  };
  for (const { e, g } of treemapLayout(top.filter(e => e.size), 0, 0, width, height, [])) {
    tile(e, g, false);
    const kids = e.children.filter(c => c.size);
    if (kids.length && g[2] > 60 && g[3] > 46)
      for (const inner of treemapLayout(kids, g[0] + 4, g[1] + 21, g[2] - 8, g[3] - 25, [])) tile(inner.e, inner.g, true);
  }
  return h("div", { class: "card calm wide", id: "livemap" }, h("h2", {}, "Found so far"),
    h("div", { class: "meta" }, "Sizes grow as folders are read. Hover for details."), svg);
}

function useFolder(name) {
  if (name === TOP) return;
  TOP = name;
  panes.planned.path = "";
}

// Poll while indexing; the rest of the app waits for it.
async function watch() {
  clearTimeout(polling);
  const box = $("indexing").querySelector("input"), label = $("indexing").querySelector("button");
  if (!box.onchange) {
    box.checked = pref("livemap") !== "0";
    box.onchange = () => { pref("livemap", box.checked ? "1" : "0"); watch(); };
  }
  const state = await call("index", { map: box.checked }); // unticked: the server does not send the map
  const was = busy;
  busy = state.running;
  const pill = $("indexing"); // on every screen, so a scan is never mistaken for finished
  pill.hidden = !busy;
  label.onclick = () => go("index");
  if (busy) label.textContent = state.load?.level === "paused" ? "Indexing auto-paused" : `Indexing still active · ${state.job.label}`;
  if (state.settings) { useFolder(state.settings.sorted); LINK = state.settings.link; }
  indexed = !!state.stats?.finished || busy;
  if (busy) {
    if (view === "index") {
      if (phased(state)) paintIndex(state);
      else {
        const next = progressCard({ ...state, stats: {} });
        next.classList.add("calm"); // an update, not an arrival
        $("progress")?.replaceWith(next);
      }
      if (!box.checked) $("livemap")?.remove(); // switched off: no stale picture left behind
      const map = liveMap(state.map);
      if (map) $("livemap") ? $("livemap").replaceWith(map) : ($("phasepanel") || $("progress"))?.after(map);
    }
    if (!document.hidden) polling = setTimeout(watch, 2000); // a hidden tab asks again on return
  } else if (was) {
    YEARS = []; forgetBars();
    await sidebar();
    if (view === "index") await show();
    say(state.job.label, null, !!state.job.error);
  }
  return state;
}

addEventListener("visibilitychange", () => { if (!document.hidden && busy) watch(); });

// ---------- phase 3 ----------
let checked = null, exported = null; // last disk check and export, until the plan changes

// What the move leaves where it is, and why. One click gives them all new names so they go too.
function skippedCard(skipped) {
  if (!skipped?.count) return null;
  const rename = async () => {
    if (!await ask(`Give ${plural(skipped.renamable, "item")} a new name, such as “name (2)”? One undo puts the old names back.`, { input: false, ok: "Rename them" })) return;
    try { await finish(await call("rename_skipped")); checked = null; } catch { /* the reason is on screen */ }
  };
  return h("div", { class: "card" }, h("h2", {}, `${plural(skipped.count, "item")} skipped`),
    h("p", { class: "meta note" }, "These stay where they are; everything else can move."),
    ...skipped.items.map(x => h("div", { class: "skiprow" }, h("div", {}, h("b", {}, x.from), h("small", {}, `→ ${x.to}`)), h("span", {}, x.reason))),
    skipped.count > skipped.items.length ? h("p", { class: "meta" }, `${(skipped.count - skipped.items.length).toLocaleString()} more`) : null,
    skipped.renamable ? h("div", { class: "bar", style: "margin:12px 0 0" }, btn(`Move all ${skipped.renamable.toLocaleString()} with new names`, rename, "pri")) : null);
}

async function apply() {
  const f = filters.apply ||= {};
  BRANCHES = await call("branches");
  // Files only move from a plan, so a branch is offered for merging first.
  if (BRANCHES.current !== BRANCHES.plan) {
    const name = BRANCHES.current, into = BRANCHES.plan;
    const changes = BRANCHES.branches.find(b => b.name === name)?.changes || 0;
    return [h("div", { class: "bar" }, h("h1", {}, "Move files")),
      h("div", { class: "card" }, h("h2", {}, `“${name}” is a branch of “${into}”`),
        h("p", { class: "meta" }, `Files move from a plan only. This branch has ${plural(changes, "change")}.`),
        h("div", { class: "bar" },
          changes ? btn(`Merge into “${into}”`, async () => {
            const clash = (await call("branches", { action: "merge", name })).result?.conflicts;
            const count = Array.isArray(clash) ? clash.length : clash || 0;
            if (count) return say(`${plural(count, "change")} clash with the plan. Sort them out in Manage plans.`);
            await branch("switch", { name: into });
          }, "pri") : null,
          btn(`Go to “${into}” without merging`, () => branch("switch", { name: into }))))];
  }
  const which = h("select", { "aria-label": "Plan to apply", onchange: async ev => {
    checked = exported = null;
    await branch("switch", { name: ev.target.value });
  } }, ...BRANCHES.branches.filter(b => !b.plan).map(b => h("option", { value: b.name, selected: b.name === BRANCHES.plan ? "" : null }, b.name)));
  const waiting = BRANCHES.branches.filter(b => b.plan === BRANCHES.plan && b.changes);
  const plan_ = await call("apply", { q: f.q, kind: f.kind, sort: f.sort });
  const key = JSON.stringify([BRANCHES.plan, plan_.moves, plan_.binned, plan_.recoded, plan_.files, plan_.size]);
  const ok = checked?.key === key;
  const problems = ok && checked.problems.length ? checked.problems : plan_.problems;
  const nothing = !plan_.moves && !plan_.binned && !plan_.recoded;
  const stat_ = (value, label) => h("div", { class: "stat" }, h("strong", {}, value), label);
  const dry = async () => { const out = await call("apply_check"); checked = { key, problems: out.problems }; exported = null; show(); };
  return [h("div", { class: "bar" }, h("h1", {}, "Move files"), which, h("span", { class: "meta" }, "Only renames. Nothing is deleted or overwritten.")),
    waiting.length ? h("p", { class: "meta" }, `Not included until merged: ${waiting.map(b => `${b.name} (${b.changes})`).join(", ")}`) : null,
    runPanel(plan_),
    plan_.recoded ? h("div", { class: "bar" }, h("span", { class: "meta" }, "After the move, run the re-encodes."), btn("Re-encode…", () => go("recode"))) : null,
    h("div", { class: "card" }, h("div", { class: "stats left" }, stat_(plan_.moves.toLocaleString(), "Moves"),
      stat_(plan_.binned.toLocaleString(), "To Trash"), plan_.recoded ? stat_(plan_.recoded.toLocaleString(), "To re-encode") : null, stat_(plan_.files.toLocaleString(), "Files"), stat_(size(plan_.size), "Size")),
    h("div", { class: "bar", style: "margin:14px 0 0" }, btn("Dry run", dry, "pri"),
      h("span", { class: "meta" }, nothing ? "Nothing to move" : problems.length ? `${problems.length} to fix` : ok ? "Disk matches the index" : "Run a dry run first"))),
    problems.length ? h("div", { class: "card" }, h("h2", {}, "Fix first"), ...problems.map(p => h("div", { class: "kv" }, h("span", {}, p)))) : null,
    skippedCard(plan_.skipped),
    plan_.unproven ? h("div", { class: "card" }, h("h2", {}, `${plural(plan_.unproven, "file")} matched by samples only`),
      h("p", { class: "meta note" }, "These are marked for deletion because another copy matches on its ends and samples. A false match is very unlikely, and you can go ahead. Verify reads them in full if you want to be sure."),
      h("div", { class: "bar", style: "margin:12px 0 0" }, btn("Open Duplicates", () => go("duplicates")))) : null,
    plan_.broken ? h("div", { class: "card" }, h("h2", {}, `${plural(plan_.broken, "project link")} would break`),
      h("p", { class: "meta note" }, "The project will ask you to find these files. You can still go ahead."),
      ...plan_.links.slice(0, 20).map(x => kv(x.project, x.clip + (x.deleted ? " (deleted)" : " (moved apart)"))),
      h("div", { class: "bar", style: "margin:12px 0 0" }, btn("Look at projects", () => { (filters.projects ||= {}).sort = "split"; delete bars.projects; go("projects"); }))) : null,
    filterBar("apply", show, { files: false, placeholder: "Search moves", more: [["kind", [["", "All moves"], ["move", "To sorted"], ["trash", "To Trash"]]]], sorts: [["", "By location"], ["name", "Name"], ["size", "Largest first"]] }),
    ...plan_.sample.map(m => h("div", { class: "hunk" }, h("div", { class: "minus" }, "− " + m.from + (m.dir ? "/" : "")), h("div", { class: "plus" }, "+ " + m.to + (m.dir ? "/" : "")))),
    plan_.matching > plan_.sample.length ? h("p", { class: "meta" }, `${(plan_.matching - plan_.sample.length).toLocaleString()} more`) : null].filter(Boolean);
}
