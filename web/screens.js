"use strict";
// ---------- other tabs ----------
const line = (i, ...kids) => h("div", { class: "line", style: `animation-delay:${Math.min(i, 14) * 30}ms` }, ...kids);
const text = (main, sub) => h("div", {}, main, h("small", {}, sub || ""));

const REASONS = [["", "All reasons"], ["unused", "Unused footage"], ["duplicate", "Duplicates"], ["system", "System files"], ["application", "Applications"], ["cache", "Caches"], ["installer", "Installers"], ["download", "Downloads"], ["user_file", "User files"], ["junk", "Junk"]];
// One colour per reason, so the list can be read at a glance.
const REASON_COLORS = { unused: "#f6c453", duplicate: "#a78bfa", system: "#c4a484", application: "#d6d6db", cache: "#2dd4bf",
  installer: "#fb923c", download: "#a3e635", user_file: "#f472b6", junk: "#94a3b8" };
const reasonName = c => REASONS.find(r => r[0] === c)?.[1] || c;
const reasonChip = c => h("span", { class: "chip", style: `--c:${REASON_COLORS[c] || COLORS.candidate}` }, reasonName(c));
async function deletions() {
  const f = filters.deletions ||= {};
  const out = await call("deletions", { category: f.category, marked: f.marked, min_score: f.min_score, todo: todoOnly, under: reviewUnder, sort: f.sort, filter: criteria("deletions") });
  const tags = await call("tags", { ids: out.rows.map(r => r.id) });
  const below = await call("folders", { tab: "deletes", under: reviewUnder, todo: todoOnly, filter: criteria("deletions") });
  const waiting = (await call("confirm_deletes", { dry: true })).changes;
  const confirmAll = async () => {
    if (await ask(`Confirm all ${plural(waiting, "suggested delete")} in this plan, including ones you have not looked at? Apply will move them to the deleted folder.`, { input: false, ok: "Confirm all" })) finish(await call("confirm_deletes"));
  };
  return [reviewTabs(), filterBar("deletions", redrawReview, {
    more: [["category", REASONS], ["marked", [["", "Candidates and marked"], ["1", "Marked only"]]], ["min_score", [["", "Any score"], ...[5, 7, 8, 9, 10].map(n => [String(n), `Score ${n}+`])]]],
    sorts: [["size", "Largest first"], ["smallest", "Smallest first"], ["name", "Name"], ["newest", "Newest first"], ["oldest", "Oldest first"], ["created", "Created, newest"], ["created_old", "Created, oldest"], ["score", "Highest score"]] }),
  folderNav(below),
  h("p", { class: "meta" }, `${out.total.toLocaleString()} files${out.total > 500 ? ", first 500 shown" : ""}`),
  waiting ? h("div", { class: "bar" }, h("span", { class: "meta" }, `${plural(waiting, "suggested delete")} not reviewed. Apply is blocked until then.`),
    btn(`Confirm all ${waiting.toLocaleString()}`, confirmAll)) : null,
  h("div", { "data-list": "candidates" }, ...out.rows.map((r, i) => {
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
  }))];
}

// Plans and their branches: look at what a branch holds, then merge or throw away.
async function branchCard() {
  BRANCHES = await call("branches");
  const detail = h("div");
  const review = async b => {
    const rows = await call("branch_changes", { name: b.name });
    detail.replaceChildren(h("p", { class: "meta" }, rows.length ? `${b.name}: ${plural(rows.length, "change")} against ${b.plan}` : `${b.name} matches ${b.plan}.`),
      ...rows.map((r, i) => line(i, h("div", {}, r.path, h("small", {}, `${r.field === "dest" ? "path" : r.field}: ${r.main ?? "—"} → ${r.value ?? "—"}`),
        r.conflict ? h("div", { class: "chips" }, chip(`conflict: ${b.plan} differs`, COLORS.conflict)) : null),
      h("div", { class: "bar", style: "margin:0" },
        btn(r.conflict ? "Merge anyway" : "Merge", () => mergeBranch(b.name, [r.id], r.conflict)),
        BRANCHES.current === b.name ? null : btn("Discard", async () => { await branch("discard", { name: b.name, ids: [r.id] }); })))));
  };
  const open = b => b.name === BRANCHES.current ? h("span", { class: "meta" }, "editing") : btn("Edit", async () => { await branch("switch", { name: b.name }); show(); });
  const drop = (b, what) => btn("Delete", async () => { if (await ask(`Delete ${what}?`, { input: false, ok: "Delete" })) { await branch("delete", { name: b.name }); show(); } });
  return h("div", { class: "card" }, h("h2", {}, "Plans and branches"),
    h("p", { class: "meta note" }, "A branch holds changes until you merge them into its plan. Claude's changes queue on a “claude” branch."),
    ...BRANCHES.branches.map(b => b.plan
      ? h("div", { class: "dir sub" }, h("span", {}, "⎇ " + b.name), h("span", { class: "meta" }, plural(b.changes, "change")),
        b.changes ? btn(`Merge into ${b.plan}`, () => mergeBranch(b.name), "pri") : null, open(b),
        btn("Review", () => review(b)),
        btn("Compare", () => { diffFrom = b.plan; diffTo = b.name; go("diff"); }),
        btn("Rename", () => renameLine(b.name)),
        drop(b, `branch “${b.name}” and its ${plural(b.changes, "change")}`))
      : h("div", { class: "dir" }, h("strong", {}, b.name), open(b),
        btn("Rename", () => renameLine(b.name)), btn("Duplicate", () => copyPlan(b.name)),
        BRANCHES.branches.filter(x => !x.plan).length > 1 ? drop(b, `plan “${b.name}” and its branches`) : null)),
    h("div", { class: "bar" }, btn("+ New branch", async () => { if (await newLine("+")) show(); }),
      btn("+ New plan", async () => { if (await newLine("++")) show(); })),
    detail);
}

async function changes() {
  const sets = await call("history");
  const detail = h("div");
  const act = async (route, id) => { await call(route, { id }); refresh(); };
  const f = filters.changes ||= {};
  const status = c => c.undone ? "undone" : c.author === "claude" && !c.accepted ? "pending" : "applied";
  const words = (f.q || "").toLowerCase().split(/\s+/).filter(Boolean);
  const listed = sets.filter(c => (!f.who || c.author === f.who) && (!f.status || status(c) === f.status) && words.every(w => c.label.toLowerCase().includes(w)));
  if (f.sort === "oldest") listed.reverse();
  return [await branchCard(), filterBar("changes", show, { files: false, placeholder: "Search changes",
    more: [["who", [["", "Anyone"], ["user", "You"], ["claude", "Claude"]]], ["status", [["", "Any status"], ["applied", "Applied"], ["pending", "Waiting for you"], ["undone", "Undone"]]]],
    sorts: [["newest", "Newest first"], ["oldest", "Oldest first"]] }),
  ...(listed.length ? [] : [h("p", { class: "meta" }, sets.length ? "No matches." : "No changes yet.")]),
  ...listed.map((c, i) => line(i, text(`${c.label}${c.undone ? " (undone)" : c.accepted ? " (accepted)" : ""}`, `${c.author} · ${new Date(c.created * 1000).toLocaleString()}`),
    h("div", { class: "bar", style: "margin:0" },
      btn("Review", async () => detail.replaceChildren(...(await call("changes", { id: c.id })).map((x, j) =>
        line(j, text(x.path, `${x.field}: ${x.old ?? "—"} → ${x.new ?? "—"}`))))),
      c.author === "claude" && !c.accepted && !c.undone ? btn("Accept", () => act("accept", c.id), "pri") : null,
      btn(c.undone ? "Redo" : c.author === "claude" && !c.accepted ? "Reject" : "Undo", () => act("flip", c.id))))),
  detail];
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

async function pile() {
  const bar = filterBar("pile", show, { sorts: [["size", "Largest first"], ["name", "Name"], ["newest", "Newest first"]] });
  if (filtering("pile")) {
    const out = await call("pile", { filter: criteria("pile"), sort: filters.pile.sort });
    return [h("div", { class: "bar" }, h("h1", {}, "Trash"), h("span", { class: "meta" }, `${plural(out.total, "match").replace("matchs", "matches")}`)), bar,
      h("div", { "data-list": "pile" }, ...out.rows.map(r => {
        const el = h("div", { class: "copy" }, h("span", { class: "path" }, r.path, h("small", { class: "meta born" }, made(r))), h("span", { class: "meta" }, size(r.size)),
          btn("Keep", async ev => { ev.stopPropagation(); await finish(await call("edit", { action: "keep", ids: [r.id] })); }));
        selectable(el, "p" + r.path, { ids: [r.id], size: r.size });
        return el;
      }))];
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
      const head = h("div", { class: "leaf" + (c.dir ? " dir" : ""), style: `animation-delay:${Math.min(i, 14) * 25}ms` },
        arrow, h("span", { class: "name" }, art, c.name),
        h("span", { class: "meta" }, c.dir ? `${c.count} file${c.count === 1 ? "" : "s"}` : made(c)),
        h("span", { class: "meta size" }, size(c.size)),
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
  return [h("div", { class: "bar" }, h("h1", {}, "Trash"),
    h("span", { class: "meta" }, root.count ? `${root.count.toLocaleString()} file${root.count === 1 ? "" : "s"} · ${size(root.size)} · nothing moved yet` : "Empty")), bar,
  h("div", { class: "tree", "data-list": "pile" }, ...await branch(root))];
}

// ---------- duplicates ----------
let dupes = 100; // groups on screen

async function duplicates() {
  const pages = await Promise.all(Array.from({ length: dupes / 100 }, (_, i) => call("duplicates", { offset: i * 100, todo: todoOnly, under: reviewUnder, filter: criteria("duplicates"), sort: (filters.duplicates || {}).sort })));
  const { total, extra } = pages[0];
  const done = async (route, args) => finish(await call(route, args));
  // Reading whole files runs as a job, with progress and pause on the Index page.
  const verify = async args => {
    const out = await call("verify_hashes", args);
    if (!out.sets) return say("Already verified");
    await watch();
    go("index");
  };
  const tags = await call("tags", { ids: pages.flatMap(p => p.groups).flatMap(g => g.files.map(f => f.id)) });
  const below = await call("folders", { tab: "duplicates", under: reviewUnder, todo: todoOnly, filter: criteria("duplicates") });
  const group = (g, i) => {
    const first = g.files[0];
    return h("div", { class: "card group", style: `animation-delay:${Math.min(i, 14) * 30}ms` },
      h("div", { class: "ghead" }, icon(typeOf(first.name), COLORS.duplicate), h("h2", {}, first.name),
        h("span", { class: "meta" }, `${g.count} copies · ${size(g.size)} each · ${size(g.extra)} extra`),
        g.left ? null : h("span", { class: "chip", style: `--c:${COLORS.conflict}` }, "every copy is marked"),
        g.verified ? h("span", { class: "chip", style: `--c:${COLORS.verified}` }, "Verified identical (full hash)")
          : h("span", { class: "chip", style: `--c:${COLORS.candidate}` }, "Likely identical (sampled)"),
        g.verified ? null : btn("Verify full hash", quiet(() => verify({ id: first.id })))),
      ...g.files.map(f => {
        const el = h("div", { class: "copy" + (f.delete ? " gone st-del" : decidedClass(f.mark)) },
          h("span", { class: "path" }, f.path, f.used ? h("span", { class: "chip", style: `--c:${COLORS.verified}` }, "in a project") : null, ...projectChips(tags[f.id]), h("small", { class: "meta born" }, made(f))),
          f.delete ? h("span", { class: "chip", style: `--c:${COLORS.deleted}` }, "delete") : keptChip(f.mark) || h("span"),
          btn("Keep only this", ev => { ev.stopPropagation(); done("keep_only", { id: f.id }); }));
        selectable(el, "u" + f.id, { ids: [f.id], size: g.size });
        return el;
      }),
      g.count > g.files.length ? h("p", { class: "meta" }, `${g.count - g.files.length} more copies not shown.`) : null);
  };
  // Groups sharing a folder arrive next to each other: put one folder heading around them.
  const blocks = [];
  for (const [i, g] of pages.flatMap(p => p.groups).entries()) {
    const path = g.folder?.path ?? null, last = blocks[blocks.length - 1];
    if (path !== null && last?.folder?.path === path) last.cards.push([g, group(g, i)]);
    else blocks.push({ folder: g.folder, cards: [[g, group(g, i)]] });
  }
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
  return [reviewTabs(), h("div", { class: "bar" }, h("h1", {}, "Duplicates"),
    h("span", { class: "meta" }, total ? `${total.toLocaleString()} set${total === 1 ? "" : "s"} · ${size(extra)} in extra copies` : todoOnly ? "Nothing left to decide." : filtering("duplicates") ? "No matches." : "No identical files found.")),
  total ? h("div", { class: "bar" }, h("span", { class: "meta" }, "Likely matches were compared by samples, not every byte."),
    btn("Verify all marked for deletion", async () => {
      if (await ask("Read every byte of the duplicates marked for deletion? On large files this can take hours. You can pause it.", { input: false, ok: "Verify" })) verify({ marked: true });
    })) : null,
  filterBar("duplicates", show, { sorts: [["extra", "Most space to save"], ["size", "Largest file"], ["copies", "Most copies"], ["name", "Name"]] }),
  folderNav(below),
  h("div", { "data-list": "dupes" }, ...blocks.map(block)),
  total > dupes ? btn("Show more", () => { dupes += 100; show(); }) : null].filter(Boolean);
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
    h("div", { "data-list": "diff" }, ...out.rows.map(r => {
      const el = h("div", { class: "hunk" }, h("div", { class: "meta" }, r.path),
        h("div", { class: "minus" }, `${out.current}: ${r.here}`), h("div", { class: "plus" }, `${out.other}: ${r.there}`));
      selectable(el, "c" + r.id, { ids: [r.id], size: r.size });
      return el;
    }))];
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
    h("div", { "data-list": "diff" }, ...groups.flatMap(g => {
      const rows = g.files.map(f => {
        const gone = g.kind === "delete", same = g.kind === "stay";
        const el = h("div", { class: "hunk" },
          same ? null : h("div", { class: "minus" }, "− " + f.from),
          gone ? null : h("div", { class: same ? "" : "plus" }, (same ? "  " : "+ ") + f.to));
        selectable(el, "f" + f.id, { ids: [f.id], at: f.from, size: f.size });
        return el;
      });
      return [section(`${label(g.src)} → ${label(g.dst)}`, rows, g.size), ...rows];
    }))];
}

// ---------- phase 1: indexing ----------
let busy = false, indexed = true, polling;
const STAGES = ["Folders", "Duplicates", "Suggestions", "View"];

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
        if (st.finished && !await ask("Run a full index again? Every possible duplicate is re-read. Your decisions are kept.", { input: false, ok: "Run" })) return;
        await act("index_start", { mode: "run" })();
      }, st.finished || st.unfinished ? "" : "pri"),
      st.finished && !st.unfinished ? btn("Update", act("index_start", { mode: "update" }), "pri") : null])));
}

function settingsCard(state) {
  const s_ = state.settings;
  const root = h("input", { type: "text", value: s_.root, placeholder: "/data/archive", disabled: s_.fixed ? "" : null, spellcheck: "false" });
  const dup = h("input", { type: "checkbox", checked: s_.hash ? "" : null });
  const auto = h("input", { type: "checkbox", checked: s_.autopause ? "" : null });
  const skip = h("input", { type: "text", value: s_.skip.join(", "), placeholder: "Folder names, comma separated" });
  const into = h("input", { type: "text", value: s_.sorted, spellcheck: "false" });
  const bin = h("input", { type: "text", value: s_.deleted, spellcheck: "false" });
  const save = async ev => {
    ev.preventDefault();
    await call("index_settings", { sorted: into.value, deleted: bin.value, root: root.value, hash: dup.checked, skip: skip.value.split(","), autopause: auto.checked });
    const saved = (await call("index")).settings;
    useFolder(saved.sorted);
    say("Settings saved");
    await sidebar();
    show();
  };
  const main = h("form", { class: "card settings", onsubmit: save }, h("h2", {}, "Settings"),
    h("label", {}, "Folder", root), s_.fixed ? h("small", {}, "Fixed for this database.") : null,
    h("label", {}, "Sorted files go to", into), h("label", {}, "Deleted files go to", bin),
    h("small", {}, "Both are inside the folder above."),
    h("label", { class: "check" }, dup, "Find duplicates"),
    h("label", { class: "check" }, auto, "Auto-pause when the server is overloaded"),
    h("small", {}, "Resumes by itself once things are calm. Work still slows down when the server is busy, even with this off."),
    h("label", {}, "Skip", skip), h("small", {}, "System, recycle-bin and snapshot folders are always skipped."),
    h("div", {}, h("button", { class: "btn" }, "Save")));
  return [main];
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

async function setupPage() {
  const state = await call("index");
  if (state.running) return [h("h1", {}, "Setup"), h("p", { class: "meta" }, "Settings are locked while indexing."), h("div", { class: "bar" }, btn("Go to Index", () => go("index")))];
  return [h("div", { class: "bar" }, h("h1", {}, "Setup")), stepsCard(state), ...settingsCard(state)];
}

async function indexPage() {
  const state = await call("index", { map: pref("livemap") !== "0" });
  if (state.running) {
    watch();
    return [h("h1", {}, "Index"), progressCard({ ...state, stats: state.stats || {} }), liveMap(state.map)].filter(Boolean);
  }
  return [h("div", { class: "bar" }, h("h1", {}, "Index"), h("span", { class: "meta" }, "Read only. Nothing on disk changes.")),
    state.settings.root ? progressCard(state) : h("div", { class: "card" }, h("p", { class: "meta" }, "Choose the folder to index first."), h("div", { class: "bar" }, btn("Go to Setup", () => go("setup"), "pri"))),
    state.stats.issue_count ? h("div", { class: "card" }, h("h2", {}, `${state.stats.issue_count.toLocaleString()} skipped or unreadable`),
      ...state.stats.issues.map(x => kv(x.path || "(folder)", x.detail))) : null].filter(Boolean);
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
  const width = Math.max(320, $("view").clientWidth - 72), height = 380;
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
  return h("div", { class: "card calm", id: "livemap" }, h("h2", {}, "Found so far"),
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
  if (state.settings) { useFolder(state.settings.sorted); }
  indexed = !!state.stats?.finished || busy;
  if (busy) {
    if (view === "index") {
      const next = progressCard({ ...state, stats: {} });
      next.classList.add("calm"); // an update, not an arrival
      $("progress")?.replaceWith(next);
      if (!box.checked) $("livemap")?.remove(); // switched off: no stale picture left behind
      const map = liveMap(state.map);
      if (map) $("livemap") ? $("livemap").replaceWith(map) : $("progress")?.after(map);
    }
    polling = setTimeout(watch, 700);
  } else if (was) {
    YEARS = []; forgetBars();
    await sidebar();
    if (view === "index") await show();
    say(state.job.label, null, !!state.job.error);
  }
  return state;
}

// ---------- phase 3 ----------
let checked = null, exported = null; // last disk check and export, until the plan changes

async function apply() {
  const f = filters.apply ||= {};
  BRANCHES = await call("branches");
  // Scripts come from a plan, never a branch, so this screen opens the branch's plan.
  if (BRANCHES.current !== BRANCHES.plan) BRANCHES = await call("branches", { action: "switch", name: BRANCHES.plan });
  const which = h("select", { "aria-label": "Plan to apply", onchange: async ev => {
    checked = exported = null;
    await branch("switch", { name: ev.target.value });
  } }, ...BRANCHES.branches.filter(b => !b.plan).map(b => h("option", { value: b.name, selected: b.name === BRANCHES.plan ? "" : null }, b.name)));
  const waiting = BRANCHES.branches.filter(b => b.plan === BRANCHES.plan && b.changes);
  const plan_ = await call("apply", { q: f.q, kind: f.kind, sort: f.sort });
  const key = JSON.stringify([BRANCHES.plan, plan_.moves, plan_.binned, plan_.files, plan_.size]);
  const ok = checked?.key === key;
  const problems = ok && checked.problems.length ? checked.problems : plan_.problems;
  const nothing = !plan_.moves && !plan_.binned;
  const stat_ = (value, label) => h("div", { class: "stat" }, h("strong", {}, value), label);
  const dry = async () => { const out = await call("apply_check"); checked = { key, problems: out.problems }; exported = null; show(); };
  return [h("div", { class: "bar" }, h("h1", {}, "Apply"), which, h("span", { class: "meta" }, "Only renames. Nothing is deleted or overwritten.")),
    waiting.length ? h("p", { class: "meta" }, `Not included until merged: ${waiting.map(b => `${b.name} (${b.changes})`).join(", ")}`) : null,
    runPanel(plan_),
    h("div", { class: "card" }, h("div", { class: "stats left" }, stat_(plan_.moves.toLocaleString(), "Moves"),
      stat_(plan_.binned.toLocaleString(), "To Trash"), stat_(plan_.files.toLocaleString(), "Files"), stat_(size(plan_.size), "Size")),
    h("div", { class: "bar", style: "margin:14px 0 0" }, btn("Dry run", dry, "pri"),
      h("span", { class: "meta" }, nothing ? "Nothing to move" : problems.length ? `${problems.length} to fix` : ok ? "Disk matches the index" : "Run a dry run first"))),
    problems.length ? h("div", { class: "card" }, h("h2", {}, "Fix first"), ...problems.map(p => h("div", { class: "kv" }, h("span", {}, p)))) : null,
    plan_.broken ? h("div", { class: "card" }, h("h2", {}, `${plural(plan_.broken, "project link")} would break`),
      h("p", { class: "meta note" }, "The project will ask you to find these files. You can still go ahead."),
      ...plan_.links.slice(0, 20).map(x => kv(x.project, x.clip + (x.deleted ? " (deleted)" : " (moved apart)"))),
      h("div", { class: "bar", style: "margin:12px 0 0" }, btn("Look at projects", () => { (filters.projects ||= {}).sort = "split"; delete bars.projects; go("projects"); }))) : null,
    filterBar("apply", show, { files: false, placeholder: "Search moves", more: [["kind", [["", "All moves"], ["move", "To sorted"], ["trash", "To Trash"]]]], sorts: [["", "By location"], ["name", "Name"], ["size", "Largest first"]] }),
    ...plan_.sample.map(m => h("div", { class: "hunk" }, h("div", { class: "minus" }, "− " + m.from + (m.dir ? "/" : "")), h("div", { class: "plus" }, "+ " + m.to + (m.dir ? "/" : "")))),
    plan_.matching > plan_.sample.length ? h("p", { class: "meta" }, `${(plan_.matching - plan_.sample.length).toLocaleString()} more`) : null].filter(Boolean);
}
