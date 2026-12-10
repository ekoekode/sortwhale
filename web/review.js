"use strict";
// ---------- phase 2: review the suggestions ----------
const projectChips = names => (names || []).slice(0, 3).map(n => h("span", { class: "chip", style: `--c:${COLORS.moved}` }, n));
const chip = (label, color) => h("span", { class: "chip", style: `--c:${color}` }, label);
// A path you can click and retype. Enter or clicking away saves, Esc cancels.
function editable(path, id) {
  const span = h("span", { class: "editable", tabindex: "0", role: "button", title: "Click to edit" }, path);
  const start = ev => {
    ev.preventDefault();
    ev.stopPropagation();
    const input = h("input", { type: "text", class: "inplace", value: path, "aria-label": "New path and name", autocomplete: "off", spellcheck: "false" });
    let done = false;
    const end = async save => {
      if (done) return;
      done = true;
      const next = input.value.trim();
      input.replaceWith(span);
      if (save && next && next !== path) finish(await call("edit", { action: "set_path", ids: [id], path: next }));
    };
    input.onclick = input.ondblclick = input.onmousedown = e => e.stopPropagation();
    input.onkeydown = e => {
      e.stopPropagation();
      if (e.key === "Enter") end(true);
      if (e.key === "Escape") end(false);
    };
    input.onblur = () => end(true);
    span.replaceWith(input);
    input.focus();
    input.setSelectionRange(path.lastIndexOf("/") + 1, path.length);
  };
  span.onclick = start;
  span.ondblclick = ev => ev.stopPropagation();
  span.onkeydown = ev => { if (ev.key === "Enter") start(ev); };
  return span;
}
// Your decision, shown the same way in every list: green yes, red delete, faded no.
const decidedClass = mark => mark === "1" ? " st-del" : mark === "0" ? " st-ok" : "";
const keptChip = mark => mark === "0" ? chip("✓ kept", COLORS.verified) : null;
const reviewTabs = () => h("div", { class: "bar" }, h("div", { class: "seg" }, ...[["moves", "Moves"], ["deletions", "Deletes"], ["duplicates", "Duplicates"], ["leftovers", "Leftovers"], ["projects", "Projects"], ["organize", "File projects"], ["recode", "Re-encode"]]
  .map(([v, t]) => h("button", { class: v === view ? "on" : null, onclick: () => go(v) }, t))),
  h("label", { class: "todo" }, h("input", { type: "checkbox", checked: todoOnly ? "" : null, onchange: ev => {
    todoOnly = ev.target.checked; pref("todo", todoOnly ? "1" : ""); clearSelection(); show();
  } }), "Undecided only"),
  h("select", { "aria-label": "Plan or branch you are editing", onchange: async ev => {
    if (ev.target.value.startsWith("+")) await newLine(ev.target.value); else await branch("switch", { name: ev.target.value });
    show();
  } }, ...branchOptions(BRANCHES.current), ...newOptions()),
  btn("Apply all suggestions", async () => {
    if (!await ask(`Put every suggested move and delete you have not answered into “${BRANCHES.current}”?`, { input: false, ok: "Apply" })) return;
    const out = await call("suggest_all");
    say(out.changes ? `${plural(out.changes, "change")} applied` : "Nothing left to apply", out.change_set);
    refresh();
  }));
let todoOnly = pref("todo") === "1"; // one switch for every Review tab
let reviewUnder = ""; // the folder being looked into, shared by the Review tabs

// Breadcrumbs, then a list of the folders below.
function folderNav({ folders, more_folders }) {
  const dive = path => { reviewUnder = path; projectLimit = 50; clearSelection(); show(); };
  const parts = reviewUnder ? reviewUnder.split("/") : [];
  const into = name => reviewUnder ? `${reviewUnder}/${name}` : name;
  const note = d => d.todo ? `${d.count} · ${d.todo} to review` : String(d.count);
  return h("div", { class: "bar" },
    h("div", { class: "crumbs" }, ...["All folders", ...parts].map((name, i) => h("button", { onclick: () => dive(parts.slice(0, i).join("/")) }, name))),
    folders.length ? h("select", { "aria-label": "Open a folder", onchange: ev => { if (ev.target.value) dive(into(ev.target.value)); } },
      h("option", { value: "" }, `Open a folder (${folders.length + more_folders})`),
      ...folders.map(d => h("option", { value: d.name }, `${d.name} (${note(d)})`))) : null);
}
const redrawReview = () => show().then(sidebar);
const act = async (action, ids) => {
  const out = await editCall({ action, ids });
  if (out) await finish(out);
};
const quiet = run => ev => { ev.stopPropagation(); run(); };

const STATE_COLORS = { deleted: COLORS.deleted, pending: COLORS.candidate, applied: COLORS.candidate, accepted: COLORS.verified, changed: COLORS.moved, rejected: COLORS.private };
async function moves() {
  const f = filters.moves ||= {};
  const out = await call("moves", { q: f.q, state: todoOnly ? "undecided" : f.state, reason: f.reason, sort: f.sort, under: reviewUnder });
  // "Accept all" never overturns what you already rejected, moved or marked delete.
  const open_ = !todoOnly && f.state ? (["pending", "applied", "undecided"].includes(f.state) ? out : { ids: [] })
    : todoOnly ? out : await call("moves", { q: f.q, state: "undecided", reason: f.reason, under: reviewUnder });
  const all = async () => {
    if (await ask(`Accept ${plural(open_.ids.length, "undecided move")}? This can be undone.`, { input: false, ok: "Accept" })) act("accept_move", open_.ids);
  };
  return [reviewTabs(), filterBar("moves", redrawReview, { files: false, placeholder: "Search path or destination",
    more: [["state", [["", "Any state"], ["undecided", "Not reviewed"], ["applied", "In plan, not reviewed"], ["pending", "Not in plan"], ["accepted", "Accepted"], ["changed", "Moved elsewhere"], ["rejected", "Rejected"], ["deleted", "Marked delete"]]],
      ["reason", [["", "All reasons"], ...out.reasons.map(r => [r, r])]]],
    sorts: [["size", "Largest first"], ["name", "Name"], ["dest", "Destination"]] }),
  folderNav(out),
  h("div", { class: "bar" }, h("span", { class: "meta" }, `${plural(out.total, "suggestion")}${out.total > out.rows.length ? `, ${out.rows.length} shown` : ""}`),
    open_.ids.length ? btn(`Accept all ${open_.ids.length.toLocaleString()} undecided`, all, "pri") : null),
  windowed(out.rows.map((r, i) => {
    const el = line(i, h("div", { class: "why" }, icon(r.dir ? "folder" : typeOf(r.path), STATE_COLORS[r.state]),
      h("div", {}, r.path, h("small", {}, "→ ", editable(r.state === "changed" ? r.planned : r.dest, r.id)),
        r.state === "changed" ? h("small", {}, "Suggested was " + r.dest) : null, h("small", {}, `${r.reason} · ${r.dir ? plural(r.count, "file") + " · " : ""}${size(r.size)}`),
        h("div", { class: "chips" }, chip(r.state === "pending" ? "not in plan" : r.state === "applied" ? "suggested, not reviewed" : (r.state === "accepted" ? "✓ " : "") + r.state, STATE_COLORS[r.state]),
          r.conflict ? chip("name clash", COLORS.conflict) : null, ...projectChips(r.projects)))),
      h("div", { class: "bar", style: "margin:0" }, r.state === "accepted" ? null : btn("Accept", quiet(() => act("accept_move", [r.id]))),
        r.state === "rejected" ? null : btn("Reject", quiet(() => act("reject_move", [r.id])))));
    const look = { accepted: "st-ok", changed: "st-ok", deleted: "st-del", rejected: "st-no" }[r.state];
    if (look) el.classList.add(look);
    selectable(el, "m" + r.id, { ids: [r.id], size: r.size });
    return el;
  }), { "data-list": "moves" })];
}

// Every project with its files, so you can move them one by one or all together.
const ROLES = { project: ["project file", "#8fb8a8"], used: ["used", "#4ade80"], outside: ["outside folder", "#2dd4bf"],
  unused: ["unused", "#f6c453"], unknown: ["unknown", "#71717a"], file: ["other file", "#94a3b8"] };
const GROUP_STATUS = { read: "", check: "Not fully read, so some clips are unknown.", scattered: "Media is spread out, so no move is suggested. Your call." };
let projectLimit = 50;
async function projects() {
  const f = filters.projects ||= {};
  const out = await call("projects", { filter: criteria("projects"), sort: f.sort || "unused", under: reviewUnder, review: todoOnly ? "todo" : "", limit: projectLimit });
  let have = out.groups.length;
  // Where the project is and where it should go, with a way to type somewhere else.
  const places = g => {
    const p = g.place;
    if (!p) return null;
    const decided = p.planned !== p.current || g.reviewed;
    const target = decided ? p.planned : p.suggested || p.current;
    return h("div", { class: "dirs" },
      h("div", { class: "dir" }, h("span", { class: "meta" }, "Current"), h("span", {}, p.current)),
      h("div", { class: "dir" }, h("span", { class: "meta" }, decided ? "Planned" : p.suggested ? "Suggested" : "No suggestion"),
        editable(target, p.id)));
  };
  const group = g => {
    const rows = g.files.map(x => {
      const el = h("div", { class: "copy" + (x.delete ? " gone" : "") },
        h("span", { class: "path" }, x.path,
          x.planned !== x.path && !x.delete ? h("small", { class: "meta born" }, "Planned: " + x.planned) : null),
        h("span", { class: "chips" }, chip(...ROLES[x.role]), x.split ? chip("split from project", COLORS.conflict) : null,
          x.delete ? chip("delete", COLORS.deleted) : null),
        h("span", { class: "meta" }, size(x.size)));
      selectable(el, "g" + g.id + "." + x.id, { ids: [x.id], size: x.size });
      return el;
    });
    const some = test => g.files.filter(test).map(x => x.id);
    const choose = test => quiet(() => { selected.clear(); rows.forEach((r, k) => { if (test(g.files[k])) selected.set(r.dataset.key, r.item); }); mark(); });
    const split = some(x => x.split);
    return h("div", { class: "card group" },
      h("div", { class: "ghead" }, icon("project", split.length ? COLORS.conflict : COLORS.candidate), h("h2", {}, g.name),
        chip(g.reviewed ? "reviewed" : "not reviewed", g.reviewed ? COLORS.verified : COLORS.candidate),
        h("span", { class: "meta" }, `${plural(g.count, "file")} · ${size(g.size)}`)),
      places(g),
      h("p", { class: "meta note" }, [g.projects.join(", "), GROUP_STATUS[g.status]].filter(Boolean).join(" · ")),
      h("div", { class: "bar" },
        g.files.some(x => x.suggested && x.suggested !== x.planned) ? btn("Accept project move", quiet(() => act("accept_together", g.ids)), "pri") : null,
        g.reviewed ? null : btn("Mark reviewed", quiet(() => act("reviewed", g.project_ids))),
        split.length ? btn(`Move ${split.length} back`, quiet(() => act("rejoin", split))) : null,
        btn("Select all", choose(() => true)),
        some(x => x.role === "unused").length ? btn("Select unused", choose(x => x.role === "unused")) : null),
      ...rows, g.count > rows.length ? h("p", { class: "meta" }, `${g.count - rows.length} more. Search to narrow.`) : null);
  };
  return [reviewTabs(), filterBar("projects", redrawReview, { placeholder: "Project, clip or folder",
    sorts: [["unused", "Most unused"], ["split", "Split first"], ["size", "Largest"], ["name", "Name"]] }),
  folderNav(out),
  h("p", { class: "meta" }, `${plural(out.total, "project")} · ${out.todo} not reviewed${out.total > out.groups.length ? ` · ${out.groups.length} shown` : ""}`),
  windowed(out.groups.map(group), { "data-list": "projects", page: 25, more: async () => {
    // the next 50 projects, up to 500
    if (out.total <= have || projectLimit >= 500) return [];
    projectLimit += 50;
    const next = await call("projects", { filter: criteria("projects"), sort: f.sort || "unused", under: reviewUnder, review: todoOnly ? "todo" : "", limit: projectLimit });
    const fresh = next.groups.slice(have);
    have = next.groups.length;
    return fresh.map(group);
  } })].filter(Boolean);
}

// Files waiting to be re-encoded: choose the profile for each, or take them out.
let recodeProfile = "";
async function recodeQueue() {
  const ask_ = offset => call("recode_list", { profile: recodeProfile, offset, limit: 100 });
  const first = await ask_(0);
  const names = { high: "High", medium: "Medium", low: "Low" };
  const total = Object.values(first.by).reduce((a, [n]) => a + n, 0), bytes = Object.values(first.by).reduce((a, [, b]) => a + b, 0);
  const detail = r => [r.v_codec, r.height ? `${r.height}p` : null, r.bit_depth ? `${r.bit_depth}-bit` : null, r.a_codec && !r.v_codec ? r.a_codec : null,
    r.bit_rate ? `${Math.round(r.bit_rate / 1000).toLocaleString()} kbps` : null].filter(Boolean).join(" · ");
  const rowOf = (r, i) => {
    const pick = h("select", { "aria-label": "Profile", onclick: ev => ev.stopPropagation(), onchange: async ev => { await act_("recode", r.id, ev.target.value); } },
      ...Object.entries(names).map(([k, t]) => h("option", { value: k, selected: r.profile === k ? "" : null }, t)));
    const el = line(i, h("div", { class: "why" }, icon(typeOf(r.path)),
      h("div", {}, r.path, h("small", {}, "→ ", r.planned), h("small", {}, `${detail(r) || "details not read yet"} · ${size(r.size)}`))),
      h("div", { class: "bar", style: "margin:0" }, pick, btn("Take out", quiet(() => act_("recode", r.id, "")))));
    selectable(el, "r" + r.id, { ids: [r.id], size: r.size });
    return el;
  };
  const act_ = async (action, id, profile) => { await finish(await call("edit", { action, ids: [id], profile })); };
  let shown = first.rows.length;
  const more = async () => {
    if (shown >= first.total) return [];
    const next = await ask_(shown);
    const rows = next.rows.map((r, k) => rowOf(r, shown + k));
    shown += next.rows.length;
    return rows;
  };
  return [reviewTabs(), await spacePanel(), queuePanel(),
    h("div", { class: "bar" }, h("div", { class: "seg" }, ...[["", `All (${total.toLocaleString()})`], ...Object.entries(names).map(([k, t]) => [k, `${t} (${first.by[k][0].toLocaleString()})`])]
      .map(([k, t]) => h("button", { class: recodeProfile === k ? "on" : null, onclick: () => { recodeProfile = k; clearSelection(); show(); } }, t))),
      h("span", { class: "meta" }, total ? `${size(bytes)} waiting. Apply moves them to the re-encode folder first.` : "Nothing marked. Select audio or video in Files and choose Re-encode…")),
    windowed(first.rows.map(rowOf), { "data-list": "recode", more })];
}
