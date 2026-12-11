"use strict";
// ---------- re-encoding: profiles, testing them on short samples, and the queue ----------
const PROFILE_NAMES = { high: "High", medium: "Medium", low: "Low" };

// Profiles open in a window of their own. A blank box means "use the built-in", shown in grey.
async function openProfiles() {
  const data = await call("recode_profiles");
  const boxes = {};
  const field = (profile, kind) => {
    const saved = data.saved[profile]?.[kind] || {}, built = data.defaults[profile][kind];
    const text = h("textarea", { rows: "3", spellcheck: "false", placeholder: built.args, "aria-label": `${PROFILE_NAMES[profile]} ${kind} arguments`, class: "profile" });
    text.value = saved.args || "";
    const ext = h("input", { type: "text", placeholder: built.ext, value: saved.ext || "", size: "6", "aria-label": "File extension", spellcheck: "false" });
    boxes[`${profile}.${kind}`] = [text, ext];
    return h("div", { class: "pbox" }, h("div", { class: "phead" }, h("b", {}, `${PROFILE_NAMES[profile]} · ${kind}`), h("span", { class: "meta" }, "extension"), ext,
      btn("Use defaults", () => { text.value = ""; ext.value = ""; })), text);
  };
  const save = async () => {
    const profiles = {};
    for (const [key, [text, ext]] of Object.entries(boxes)) {
      const [profile, kind] = key.split(".");
      (profiles[profile] ||= {})[kind] = { args: text.value.trim(), ext: ext.value.trim() };
    }
    try { await call("recode_profiles_save", { profiles }); say("Profiles saved"); } catch (e) { say(e.message, null, true); }
  };
  const d = h("dialog", { class: "retest profiles" });
  const close = () => { d.close(); d.remove(); };
  d.oncancel = () => d.remove();
  d.append(h("div", { class: "bar" }, h("h2", {}, "Re-encode profiles"), h("span", { class: "grow" }), btn("Test…", () => { close(); openTest(); }), btn("Close", close)),
    h("p", { class: "meta" }, `Built-in video profiles use ${data.encoder.name}${data.encoder.hardware ? ", found on this server" : ": no hardware encoder was found"}. If a hardware encode fails, the file is encoded in software and the hardware is switched off until you turn it back on in Setup.`),
    h("p", { class: "meta" }, "Each profile is ffmpeg's arguments on one line. {in} and {out} stand for the files, and {out} comes last. Leave a box blank to use the built-in, shown in grey. Video profiles apply to files with a picture, audio profiles to the rest. Nothing runs through a shell."),
    ...(data.tools.ffmpeg ? [] : [h("p", { class: "meta", style: `color:${COLORS.deleted}` }, "ffmpeg was not found, so testing and encoding are off.")]),
    ...Object.keys(PROFILE_NAMES).flatMap(p => [field(p, "video"), field(p, "audio")]),
    h("div", { class: "acts" }, btn("Save profiles", save, "pri")));
  document.body.append(d);
  d.showModal();
}

// Space: a short line, then one small card per profile.
async function spacePanel() {
  const s = await call("recode_space");
  // one rounded figure with a ~, not a range
  const pct = r => { const m = Math.round(100 * (1 - (r[0] + r[1]) / 2)); return m >= 0 ? `~${m}% smaller` : `~${-m}% bigger`; };
  const range = e => `~${size(Math.round((e[0] + e[1]) / 2))}`;
  const f = s.finished, marked = s.marked_bytes;
  // equal boxes; a line too long for its box slides back and forth so all of it can be read
  const slide = t => h("span", { class: "slide" }, h("span", {}, t));
  const cards = Object.keys(PROFILE_NAMES).map(p => {
    const d = s.profiles[p];
    return h("div", { class: "mini", title: d.estimate ? `Estimated from ${d.basis === "finished" ? "finished encodes" : "sample tests"}` : "Run a sample test for an estimate" },
      h("b", {}, PROFILE_NAMES[p]), slide(`${d.files.toLocaleString()} files · ${size(d.bytes)}`),
      slide(d.estimate ? `→ ${range(d.estimate)} (${pct(d.ratio)})` : d.files ? "no estimate yet" : "—"));
  });
  const stat = (value, label, c) => h("div", { class: "stat", style: `--c:${COLORS[c]}` }, h("strong", {}, value), label);
  const note = f.files ? `${size(f.originals_still_kept)} of originals are still kept, so disk use is up by ${size(f.new)} until you remove them.`
    : marked ? "Estimated from sample tests or finished encodes." : "Nothing marked yet.";
  const card = h("div", { class: "card spacecard" },
    h("div", { class: "stats left bigstats" }, stat(size(marked), "Marked", "duplicate"), stat(marked ? range(s.estimate) : "—", "Estimated after", "moved"),
      stat(size(Math.max(0, f.saved_if_originals_removed)), "Saved so far", "verified")),
    h("p", { class: "meta" }, note), h("div", { class: "minis" }, ...cards));
  requestAnimationFrame(function fit() {
    if (!card.isConnected) return requestAnimationFrame(fit);
    for (const el of card.querySelectorAll(".slide")) {
      const over = el.firstChild.scrollWidth - el.clientWidth;
      if (over > 2) { el.style.setProperty("--over", `-${over + 8}px`); el.classList.add("moves"); }
    }
  });
  return card;
}

// One sample set: the original piece and High, Medium and Low, side by side with shared controls.
function testPlayers(tests) {
  const byFile = new Map();
  for (const r of tests.rows) byFile.set(r.node, [...byFile.get(r.node) || [], r]);
  const cards = [...byFile.values()].map(rows => {
    const players = [];
    let listening = "original";
    const cell = r => {
      const label = r.profile === "original" ? "Original" : PROFILE_NAMES[r.profile];
      if (r.status !== "done") return h("div", { class: "tcell" }, h("b", {}, label), h("small", { class: "meta", style: r.status === "failed" ? `color:${COLORS.deleted}` : "" }, r.status === "failed" ? r.error : "…"));
      const isVideo = /^(h264|hevc|vp9|av1|vp8|mpeg4|prores|mpeg2video)$/.test(r.codec || "") || r.height;
      const media = h(isVideo ? "video" : "audio", { src: r.watch, controls: "", preload: "metadata", playsinline: "" });
      media.muted = r.profile !== listening;
      players.push([r.profile, media]);
      const saved = r.saved != null && r.profile !== "original" ? `${Math.round(100 * r.saved)}% smaller` : "";
      return h("div", { class: "tcell" }, h("b", {}, label), media,
        h("small", { class: "meta" }, [size(r.out_size || 0), r.codec, r.width ? `${r.width}×${r.height}` : null, r.bit_rate ? `${Math.round(r.bit_rate / 1000)} kbps` : null].filter(Boolean).join(" · ")),
        h("small", { class: "meta" }, r.profile === "original" ? "" : [saved, `took ${r.seconds.toFixed(1)} s`].filter(Boolean).join(" · ")),
        r.converted_for_watching ? h("small", { class: "meta" }, "Watching a small H.264 copy; the size is the real file's.") : null);
    };
    const all = (fn) => players.forEach(([, m]) => fn(m));
    const seek = h("input", { type: "range", min: "0", max: "100", value: "0", "aria-label": "Seek all", oninput: ev => all(m => { if (m.duration) m.currentTime = m.duration * ev.target.value / 100; }) });
    const listen = h("select", { "aria-label": "Listen to", onchange: ev => { listening = ev.target.value; players.forEach(([p, m]) => { m.muted = p !== listening; }); } },
      ...["original", "high", "medium", "low"].map(p => h("option", { value: p }, `Listen: ${p === "original" ? "Original" : PROFILE_NAMES[p]}`)));
    const playAll = btn("▶ Play all", () => { const anyPaused = players.some(([, m]) => m.paused); all(m => anyPaused ? m.play() : m.pause()); });
    players.forEach(([p, m]) => { if (p === "original") m.ontimeupdate = () => { if (m.duration) seek.value = 100 * m.currentTime / m.duration; }; });
    return h("div", { class: "card" }, h("h2", {}, rows[0].file), h("div", { class: "bar" }, playAll, seek, listen), h("div", { class: "tgrid" }, ...rows.map(cell)));
  });
  return cards;
}

// Pick up to three files for a test: your selection, else a big, a middle and a small one from the queue.
async function chooseSamples() {
  const ids = [...selected.values()].flatMap(i => i.ids || []).slice(0, 3);
  if (ids.length) return ids;
  const q = await call("recode_list", { limit: 500 });
  if (!q.rows.length) return [];
  const rows = q.rows, pick = [rows[0], rows[Math.floor(rows.length / 2)], rows[rows.length - 1]];
  return [...new Set(pick.map(r => r.id))];
}

// The sample test opens as a card over a blurred page.
function openTest() {
  const d = h("dialog", { class: "retest" });
  const box = h("div", {}), status = h("div", { class: "meta" });
  let timer = null;
  const draw = async () => {
    const out = await call("recode_test_status");
    const running = out.state.running;
    status.textContent = running ? `${out.state.current || "starting"}: ${Math.round(100 * (out.state.progress || 0))}% (${out.state.done || 0} of ${out.state.total || "?"})`
      : out.state.error ? `Failed: ${out.state.error}` : "";
    box.replaceChildren(...testPlayers(out.tests));
    clearTimeout(timer);
    if (running && d.isConnected) timer = setTimeout(draw, 900);
  };
  const start = async () => {
    const ids = await chooseSamples();
    if (!ids.length) return say("Select audio or video, or mark some for re-encoding first", null, true);
    try { await call("recode_test", { ids }); } catch (e) { return say(e.message, null, true); }
    draw();
  };
  const close = () => { clearTimeout(timer); d.close(); d.remove(); };
  d.oncancel = () => { clearTimeout(timer); d.remove(); };
  d.append(h("div", { class: "bar" }, h("h2", {}, "Test the profiles"), h("span", { class: "grow" }), btn("Close", close)),
    h("p", { class: "meta" }, "15 s from the middle of up to three files (your selection, else the queue) at High, Medium and Low, beside the original."),
    h("div", { class: "bar" }, btn("Run test", start, "pri"), btn("Stop", async () => { await call("recode_run", { action: "stop" }); draw(); }),
      btn("Clear", async () => { await call("recode_test_clear"); draw(); }), status), box);
  document.body.append(d);
  d.showModal();
  draw().catch(() => {});
}

// Stage B: encode what Apply moved into the re-encode folder. One compact row.
function queuePanel() {
  const body = h("div", { class: "queuebar" }); let timer = null;
  const draw = async () => {
    const out = await call("recode_queue"), s = out.state, c = out.queue.counts, n = k => c[k][0];
    const run = a => async () => { try { await call("recode_run", { action: a }); } catch (e) { say(e.message, null, true); } draw(); };
    const parts = [["waiting", "waiting"], ["done", "done"], ["failed", "failed"], ["missing", "missing"]].filter(([k]) => n(k) || k === "waiting")
      .map(([k, t]) => `${n(k).toLocaleString()} ${t}`).join(" · ");
    const note = !out.tools.ffmpeg ? "ffmpeg not found." : !out.tools.moves ? "Needs --allow-moves." : "";
    body.replaceChildren(...[
      h("span", { class: "meta" }, s.running ? `${s.throttle ? `Held, ${s.throttle.toLowerCase()}: ` : s.paused ? "Paused: " : "Encoding: "}${s.current} ${Math.round(100 * (s.progress || 0))}% · ${(s.done || 0) + 1}/${s.total}` : s.error ? s.error : parts),
      note ? h("span", { class: "meta" }, note) : null,
      h("span", { class: "grow" }),
      s.running ? (s.paused ? btn("Resume", run("resume"), "pri") : btn("Pause", run("pause"))) : btn("Start encoding", run("start"), "pri"),
      s.running ? btn("Stop", run("stop")) : null,
      !s.running && n("failed") + n("missing") ? btn("Retry failed", run("retry")) : null,
      btn("Profiles…", openProfiles),
      btn("Test profiles…", openTest)].filter(Boolean));
    clearTimeout(timer);
    if (s.running) timer = setTimeout(() => { if (body.isConnected) draw(); }, 1000);
  };
  draw().catch(() => {});
  return body;
}

// On file rows (Files and Side by side): what the media is, the profile marked, and the encode.
function recodeChips(e) {
  const r = e.recode;
  if (!r) return [];
  const chip = (text, title, cls = "") => h("span", { class: "rchip " + cls, title }, text);
  const m = r.media, out = [];
  if (m) {
    const res = m.height ? `${m.height}p` : "";
    const rate = m.bit_rate ? (m.bit_rate >= 1e6 ? `${(m.bit_rate / 1e6).toFixed(1)} Mbps` : `${Math.round(m.bit_rate / 1000)} kbps`) : "";
    out.push(chip([m.v_codec || m.a_codec, res, m.bit_depth > 8 ? `${m.bit_depth}-bit` : "", rate].filter(Boolean).join(" · "), "Codec, size, bit depth and bit rate"));
  }
  const en = r.encode;
  if (en && en.status === "done" && en.out_size != null) {
    const saved = en.in_size ? Math.round(100 * (1 - en.out_size / en.in_size)) : null;
    out.push(chip(`${PROFILE_NAMES[en.profile] || "Re-encoded"}: ${size(en.in_size)} → ${size(en.out_size)}${saved != null ? ` (−${saved}%)` : ""}`, en.out || "", "done"));
  } else if (en && en.status === "failed") out.push(chip("Re-encode failed", en.error || "", "bad"));
  else if (en && en.status === "running") out.push(chip("Encoding…", "", "run"));
  else if (r.profile) out.push(chip(`Re-encode: ${PROFILE_NAMES[r.profile] || r.profile}`, "Marked for re-encoding", "mark"));
  return [h("span", { class: "rchips" }, ...out)];
}
