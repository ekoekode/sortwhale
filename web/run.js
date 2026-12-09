"use strict";
// ---------- running the plan ----------
// Folders light up as their contents arrive. The panel updates in place so the lighting animates.
let runView = pref("runview") || "sunburst", runTimer = null;

const runTint = (done, total) => !done ? "#34343a" : done >= total ? "#4ade80"
  : `color-mix(in srgb, #f6c453 ${Math.round(35 + 65 * done / total)}%, #34343a)`;
const duration = secs => secs < 60 ? `${Math.max(1, Math.round(secs))} s`
  : secs < 3600 ? `${Math.round(secs / 60)} min` : `${Math.floor(secs / 3600)} h ${Math.round(secs % 3600 / 60)} min`;

// The panel is kept between redraws of the screen: a fresh one is empty until its data arrives,
// which looked like the page reloading.
let runKept = null;
function runPanel(plan_) {
  if (runKept && $("view").dataset.view === "apply") { runKept.update(plan_); return runKept.card; }
  const status = h("div", { class: "meta", role: "status" }), counts = h("div", { class: "meta" });
  const fill = h("i"), bar = h("div", { class: "runbar", role: "progressbar", "aria-valuemin": "0", "aria-valuemax": "100" }, fill);
  const controls = h("div", { class: "bar" }), problems = h("div"), stage = h("div", { class: "runchart" });
  const shapes = new Map();
  let drawn = "", last = null, offered = "", wait = 1000;

  const act = async (action, extra = {}) => paint(await call("run", { action, depth: levels, ...extra }));
  const start = async () => {
    const warning = (plan_.broken ? `${plural(plan_.broken, "project link")} will break. ` : "")
      + (plan_.unproven ? `${plural(plan_.unproven, "file")} marked for deletion matched another only by samples, not read in full (Verify on Duplicates does that). ` : "");
    if (await ask(`${warning}Files will be renamed now. Have you just taken a snapshot or backup?`, { input: false, ok: "Yes, start" }))
      act("start", { snapshot: true, links_ok: plan_.broken });
  };
  const undo = async () => { if (await ask("Move everything from this run back?", { input: false, ok: "Undo run" })) act("undo"); };

  function draw(data) {
    // Rebuild only when the shape of the picture changes, not when more of it lights up.
    const key = JSON.stringify([runView, levels, data.total, data.tree.size, data.run?.id]);
    if (key !== drawn) {
      drawn = key; shapes.clear();
      const wide = Math.max(500, stage.clientWidth || 900);
      const svg = s("svg", { viewBox: runView === "sunburst" ? "0 0 600 340" : `0 0 ${wide} 340`, role: "img", "aria-label": "Progress by folder" });
      const hint = (el, text) => {
        el.onpointermove = ev => { const t = $("tip"); t.textContent = text(); t.style.opacity = 1; t.style.transform = `translate(${Math.min(ev.clientX + 14, innerWidth - 330)}px, ${ev.clientY + 16}px)`; };
        el.onpointerleave = () => { $("tip").style.opacity = 0; };
      };
      const add = (id, el, label) => { shapes.set(id, el); hint(el, () => `${label}\n${el.progress}`); svg.append(el); };
      if (runView === "diff") {
        const sum = side => { const m = new Map(); for (const f of data.flows) m.set(f[side], (m.get(f[side]) || 0) + f.size); return m; };
        const from = sum("src"), to = sum("dst");
        const bins = new Set(data.flows.filter(f => f.trash).map(f => f.dst)); // the deleted pile stays on the right
        const order = m => [...m.keys()].sort((a, b) => bins.has(a) - bins.has(b) || m.get(b) - m.get(a));
        const top = boxes(order(from), from, wide), bottom = boxes(order(to), to, wide);
        for (const f of data.flows) {
          const a = top.get(f.src), b = bottom.get(f.dst);
          const aw = a.w * f.size / from.get(f.src), bw = b.w * f.size / to.get(f.dst);
          const x = a.x + a.used, y = b.x + b.used;
          a.used += aw; b.used += bw;
          add(f.src + "\n" + f.dst, s("path", { class: "lamp flowing", d: `M${x} 40C${x} 170 ${y} 170 ${y} 300L${y + bw} 300C${y + bw} 170 ${x + aw} 170 ${x + aw} 40Z` }), `${f.src} → ${f.dst}`);
        }
        for (const [map, y, textY] of [[top, 12, 30], [bottom, 300, 318]]) for (const [name, box] of map) {
          svg.append(s("rect", { class: "node", x: box.x, y, width: box.w, height: 28, rx: 5 }));
          const t = s("text", { x: box.x + 6, y: textY, class: "runlabel" });
          const prefix = TOP + "/";
          t.textContent = box.w > 60 ? (name.startsWith(prefix) ? name.slice(prefix.length) : name).slice(0, Math.floor(box.w / 7)) : "";
          svg.append(t);
        }
      } else {
        const flat = runView === "treemap";
        const layout = flat ? nested(data.tree.children, 0, 0, wide, 340, 0, []) : sunburstLayout(data.tree);
        for (const { e, g } of layout) {
          const el = flat ? s("rect", { class: "lamp", x: g[0], y: g[1], width: Math.max(0, g[2]), height: Math.max(0, g[3]), rx: 6 })
            : s("path", { class: "lamp", d: arc(g) });
          add(e.path, el, e.path);
          if (flat && g[2] > 60 && g[3] > 18) {
            const t = s("text", { x: g[0] + 6, y: g[1] + 14, class: "runlabel" });
            t.textContent = e.name.slice(0, Math.floor(g[2] / 7));
            svg.append(t);
          }
        }
      }
      stage.replaceChildren(svg);
    }
    const light = (id, done, total) => {
      const el = shapes.get(id);
      if (!el) return;
      el.style.fill = runTint(done, total);
      el.progress = `${done.toLocaleString()} of ${total.toLocaleString()} files`;
    };
    const walk = node => { for (const c of node.children) { light(c.path, c.done, c.total); walk(c); } };
    if (runView === "diff") for (const f of data.flows) light(f.src + "\n" + f.dst, f.done, f.total); else walk(data.tree);
  }

  function paint(data) {
    last = data;
    const run = data.run, state = data.busy ? (run.state === "verifying" ? "verifying" : "running") : run?.state || "ready";
    const back = run?.mode === "undo";
    const [done, total] = state === "verifying" && data.checked ? data.checked : [data.done, data.total];
    const part = total ? done / total : 0;
    fill.style.width = `${part * 100}%`;
    bar.setAttribute("aria-valuenow", String(Math.round(part * 100)));
    bar.className = "runbar " + (data.load?.level === "paused" ? "paused" : state);
    counts.textContent = `${Math.floor(part * 100)}% · ${done.toLocaleString()} of ${total.toLocaleString()} ${state === "verifying" ? "checked" : back ? "moved back" : "moves"}`
      + ` · ${data.files_done.toLocaleString()} of ${data.files.toLocaleString()} files in place`
      + (state === "running" && data.load?.level !== "paused" ? ` · ${data.eta == null ? "estimating…" : `about ${duration(data.eta)} left`}` : run?.seconds ? ` · ${duration(run.seconds)} spent` : "");
    status.textContent = !data.allowed ? `Moving is switched off on this server. Dry run ${plan_.scripts === false ? "still works" : "and scripts still work"}.`
      : data.reindexed && !data.busy ? `${run.plan}: unfinished, and the folder was indexed again. Undo it, or start a new run.`
      : data.stale && !data.busy ? `${run.plan}: ${run.message}. Update the index before another run.`
      : !run ? "Ready. Take a snapshot or backup, then start."
      : state === "running" && loadNote(data.load) ? `${run.plan}: ${loadNote(data.load)}` : `${run.plan}: ${state === "running" ? (back ? "Undoing…" : "Moving…") : state === "verifying" ? "Verifying…" : run.message}`;
    const button = (label, on, show_, cls) => { if (!show_) return null; return btn(label, on, cls); };
    const open_ = ["paused", "stopped", "failed"].includes(state);
    const buttons = [
      button("▶ Start", start, data.allowed && (state === "ready" || state === "done" || data.reindexed) && !data.stale && data.total > 0, "pri"),
      button("▶ Resume", () => act("resume"), data.allowed && open_ && !data.reindexed, "pri"),
      button("❚❚ Pause", () => act("pause"), state === "running"),
      button("■ Stop", () => act("stop"), state === "running" || state === "paused"),
      button("✓ Verify", () => act("verify"), !!run && !data.busy && !data.reindexed),
      button("↺ Undo run", undo, data.allowed && !!run && !data.busy && data.files_done > 0),
      h("div", { class: "seg" }, ...[["sunburst", "◔ Sunburst"], ["treemap", "▦ Treemap"], ["diff", "⇄ Diff"]].map(([v, t]) =>
        h("button", { class: v === runView ? "on" : null, onclick: () => { runView = v; pref("runview", v); paint(last); } }, t))),
    ].filter(Boolean);
    // Replace the buttons only when the choice changes, or each update would flash them.
    const offer = buttons.map(b => b.textContent).join() + runView + plan_.broken;
    if (offer !== offered) { offered = offer; controls.replaceChildren(...buttons); }
    problems.replaceChildren(...data.problems.slice(0, 30).map(p => h("div", { class: "kv" }, h("span", {}, p))));
    draw(data);
    clearTimeout(runTimer);
    // Ask less often when answering is slow, so watching never competes much with moving.
    if (data.busy) runTimer = setTimeout(async () => {
      if (view !== "apply" || !stage.isConnected) return;
      const asked = performance.now();
      try {
        const next = await call("run", { depth: levels });
        wait = Math.min(60000, Math.max(1000, (performance.now() - asked) * 20));
        paint(next);
      } catch (e) {
        wait = Math.min(60000, wait * 2);
        paint(last);
      }
    }, wait);
  }

  const card_ = h("div", { class: "card run" }, controls, bar, counts, status, problems, stage);
  const load = () => call("run", { depth: levels }).then(data => requestAnimationFrame(() => paint(data)));
  runKept = { card: card_, update: next => { plan_ = next; load(); } };
  load();
  return card_;
}
