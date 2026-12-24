// SPDX-License-Identifier: Apache-2.0
"use strict";
// The map: every plugin on a floor, from what fills a Port at the bottom to the screens at the top, and who is tied to whom and why. It is
// drawn from what the running instance says (`inspect.map`), so it knows no product and no plugin by name.
const FLOORS = [
  ["screen", t("Screens"), t("What people see")],
  ["door", t("Doors and services"), t("How people and other programs get in")],
  ["product", t("Features of this product"), t("Made for this product")],
  ["shared", t("Shared features"), t("Any product can use them")],
  ["addon", t("Add-ons"), t("Each one adds a choice to another plugin")],
  ["base", t("Ground"), t("Each one does a basic job for all the others")],
];
const JOB = { db: t("Keeps the data"), auth: t("Says who somebody is"), policy: t("Says who may do what"), clock: t("Tells the time"), ids: t("Makes names for new things"), log: t("Writes down what happens"), trace: t("Follows the work"), metric: t("Counts for monitoring"), net: t("Reaches the internet safely"), secrets: t("Keeps secrets") };
const POWER = { shell: t("Can change the setup"), secrets: t("Sees secrets"), net: t("Reaches the internet"), serve: t("Opens a door"), delegate: t("Works later in somebody's name") };
// what a tie says, read from the one that is tied, and from the other end
const TIE = {
  needs: [t("cannot work without it"), t("cannot work without this")], asks: [t("asks it for something"), t("asks this for something")], adds: [t("adds a choice to it"), t("adds a choice to this")],
  reads: [t("reads its data"), t("reads the data of this")], checks: [t("takes part in its work"), t("takes part in the work of this")], hears: [t("hears its news"), t("hears the news of this")], stands: [t("stands on it"), t("stands on this")],
};
const LEVELS = [["all", t("Whole product")], ["plugins", t("Plugins")], ["one", t("Inside one plugin")]];
const LENSES = [["floor", t("Floor")], ["power", t("Special rights")], ["data", t("Stored data")]];
let M = null, MV = null;
const freshView = () => ({ level: "plugins", lens: "floor", off: false, at: null, gone: null, follow: null, open: new Set() });

const readable = (id) => { const s = nameOf(id).replace(/[-_]+/g, " "); return s ? s[0].toUpperCase() + s.slice(1) : id; };
const scopeIs = (id) => (id.startsWith("@") ? id.slice(1, id.indexOf("/")) : "");
/** Where a plugin stands, from what it does. */
function floorOf(p) {
  if (p.face) return "screen";
  if (p.fills) return "base";
  if (p.brings || (p.provides.length && !p.operations.length && !p.places)) return "addon";
  if (p.capabilities.includes("serve")) return "door";
  return scopeIs(p.id) === "nuah" ? "shared" : "product";
}
async function readMap() {
  const o = (await call("inspect.map", {})).output, nodes = new Map();
  const put = (p, on, waits) => nodes.set(p.id, { ...p, name: p.name && p.name !== p.id ? p.name : readable(p.id), on, waits, floor: floorOf(p) });
  for (const p of o.plugins) put(p, true, false);
  // what could run and does not is known to who may see the choices
  if (allowed("console.profile.get")) {
    const all = (await call("console.profile.get", {})).output, chosen = all.profile.plugins || {};
    for (const p of all.plugins) {
      const wanted = !!(chosen[p.id] && chosen[p.id].enabled), runs = nodes.get(p.id);
      if (runs) runs.waits = !wanted;
      else put({ ...p, capabilities: p.requires.capabilities.filter((c) => !c.includes(":")), brings: p.role === "theme" ? "theme" : null, events: [], collections: [], points: (p.defines || []).map((d) => d.name), places: 0 }, false, wanted);
    }
  }
  return { nodes, links: o.links, unknown: o.unknown };
}
const shownNode = (n) => n && (MV.off || n.on);
const byName = (a, b) => a.name.localeCompare(b.name, LANG);
/** The ties of a plugin, by the plugin at the other end. */
function ties(id, way) {
  const out = new Map(), [mine, other] = way === "uses" ? ["from", "to"] : ["to", "from"];
  for (const l of M.links) if (l[mine] === id && M.nodes.has(l[other])) (out.get(l[other]) || out.set(l[other], []).get(l[other])).push(l);
  return out;
}
/** Small groups of add-ons, by the plugin they add to. */
function groups(list) {
  const out = new Map();
  for (const n of list) {
    const to = M.links.find((l) => l.from === n.id && l.how === "adds"), of = n.brings === "theme" ? t("Themes") : n.brings === "fonts" ? t("Fonts") : to ? t("For {0}", M.nodes.get(to.to).name) : t("Others");
    (out.get(of) || out.set(of, []).get(of)).push(n);
  }
  return [...out].sort((a, b) => b[1].length - a[1].length);
}
function lensOf(n) {
  if (MV.lens === "power") { const has = Object.keys(POWER).filter((p) => n.capabilities.includes(p)); return has.length ? ["warm", POWER[has[0]] + (has.length > 1 ? " " + t("and {0} more", has.length - 1) : "")] : ["calm", t("No special rights")]; }
  if (MV.lens === "data") return n.collections.length ? ["warm", t("Collections: {0}", n.collections.length)] : ["none", t("Stores nothing")];
  return [n.floor, n.floor === "base" ? JOB[n.fills] || n.fills : ""];
}
function mapCard(n) {
  const [tone, text] = lensOf(n);
  return h("button", { class: "map-card" + (n.on ? "" : " off"), "data-plugin": n.id, "data-tone": tone, "aria-pressed": String(MV.at === n.id), onclick: () => pick(n.id) },
    h("span", { dir: "auto" }, n.name), text ? h("small", { dir: "auto" }, text) : null, n.waits ? h("small", {}, n.on ? t("Off after a restart") : t("On after a restart")) : n.on ? null : h("small", {}, t("Off")), h("span", { class: "map-tag", hidden: true }));
}
function drawMap() {
  const said = document.activeElement && document.activeElement.dataset ? document.activeElement.dataset.plugin : null;
  $("map-floors").replaceChildren(...FLOORS.map(([floor, name, text]) => {
    const list = [...M.nodes.values()].filter((n) => n.floor === floor && shownNode(n)).sort(byName);
    if (!list.length) return null;
    let cards;
    if (MV.level === "all") cards = (floor === "addon" ? groups(list) : [["", list]]).map(([of, l]) => h("button", { class: "map-card big", "data-tone": floor, onclick: () => { MV.level = "plugins"; if (of) MV.open.add(of); mapBars(); drawMap(); } },
      h("b", {}, of ? of + ": " + l.length : t("Plugins: {0}", l.length)), h("small", {}, l.slice(0, 4).flatMap((n, i) => [i ? t(", ") : null, h("bdi", {}, n.name)]), l.length > 4 ? " " + t("and {0} more", l.length - 4) : "")));
    else if (floor !== "addon") cards = list.map(mapCard);
    else {
      const sorted = groups(list), big = sorted.filter(([, l]) => l.length > 5);
      cards = [...sorted.filter(([, l]) => l.length <= 5).flatMap(([, l]) => l).map(mapCard), ...big.map(([of, l]) => {
        const box = h("details", { open: MV.open.has(of) || l.some((n) => n.id === MV.at) }, h("summary", {}, of + ": " + l.length), h("div", { class: "map-cards" }, l.map(mapCard)));
        box.addEventListener("toggle", () => { if (box.open) MV.open.add(of); else MV.open.delete(of); drawLines(); });
        return box;
      })];
    }
    return h("section", { class: "map-floor", "data-tone": floor, "aria-label": name }, h("div", {}, h("h3", {}, name), h("p", { class: "muted" }, text)), h("div", { class: "map-cards" }, cards));
  }).filter(Boolean));
  markMap(); drawSide();
  const back = said && cardOf(said); if (back) back.focus({ preventScroll: true });
}
const cardOf = (id) => $("map-floors").querySelector(`[data-plugin="${CSS.escape(id)}"]`);
function markMap() {
  const uses = MV.at ? ties(MV.at, "uses") : new Map(), by = MV.at ? ties(MV.at, "by") : new Map();
  for (const c of $("map-floors").querySelectorAll("[data-plugin]")) {
    const id = c.dataset.plugin, tag = c.querySelector(".map-tag");
    let is = "", text = "";
    if (MV.follow && MV.follow.steps) { const at = MV.follow.steps.flatMap((s, i) => (s.plugin === id ? [i + 1] : [])); is = at.length ? "uses" : "fade"; text = at.join(t(", ")); }
    else if (id === MV.at) is = "at";
    else if (MV.gone) { const stops = MV.gone.stops.includes(id); is = stops ? "stops" : "fade"; text = stops ? "✕ " + t("Stops") : ""; }
    else if (MV.at) { const u = uses.has(id), b = by.has(id); is = u ? "uses" : b ? "by" : "fade"; text = u && b ? "⇄ " + t("Both") : u ? "↓ " + t("Used") : b ? "↑ " + t("Uses it") : ""; }
    c.dataset.is = is; c.setAttribute("aria-pressed", String(id === MV.at)); tag.textContent = text; tag.hidden = !text;
  }
  drawLines();
}
const SVG = "http://www.w3.org/2000/svg";
/** Curved lines from the chosen plugin. They only repeat what the cards and the list say, so nobody has to see them. */
function drawLines() {
  const place = $("map-lines");
  place.replaceChildren();
  const from = MV.at && !MV.gone && !MV.follow && cardOf(MV.at);
  if (!from || MV.level === "all") return;
  const zero = place.getBoundingClientRect(), box = (e) => { const r = e.getBoundingClientRect(); return r.width ? { x: r.left - zero.left + r.width / 2, top: r.top - zero.top, bottom: r.bottom - zero.top } : null; };
  const s = box(from); if (!s) return;
  const svg = document.createElementNS(SVG, "svg"), part = (tag, set) => { const e = document.createElementNS(SVG, tag); for (const [k, v] of Object.entries(set)) e.setAttribute(k, v); svg.append(e); };
  for (const way of ["uses", "by"]) for (const [id, list] of ties(MV.at, way)) {
    const card = cardOf(id), e = card && box(card);
    // everybody stands on the ground: that is said in words, not drawn
    if (!e || list.every((l) => l.how === "stands")) continue;
    const down = e.top > s.bottom - 4, up = e.bottom < s.top + 4, y1 = up ? s.top : s.bottom, y2 = down ? e.top : e.bottom, bend = down ? 40 : up ? -40 : 46;
    part("path", { class: way, d: `M${s.x} ${y1}C${s.x} ${y1 + bend} ${e.x} ${down || up ? y2 - bend : y2 + bend} ${e.x} ${y2}`, ...(list.some((l) => l.needed) ? {} : { "stroke-dasharray": "7 6" }) });
    part("circle", { class: way, cx: e.x, cy: y2, r: 4 });
  }
  place.append(svg);
}
function pick(id) {
  const again = MV.at === id && !MV.gone && !MV.follow && MV.level !== "one";
  Object.assign(MV, { at: again ? null : id, gone: null, follow: null });
  if (MV.at && !shownNode(M.nodes.get(MV.at))) { MV.off = true; mapBars(); }
  if (MV.level === "all") { MV.level = "plugins"; mapBars(); }
  $("map-follow").value = "";
  if (MV.at && !cardOf(MV.at)) drawMap(); else { const box = MV.at && cardOf(MV.at).closest("details"); if (box) box.open = true; markMap(); drawSide(); }
  if (MV.at && matchMedia("(max-width:900px)").matches) { $("map-head").focus({ preventScroll: true }); $("map-about").scrollIntoView({ block: "start" }); }
}
const firstWords = (what) => what.length ? [": ", h("bdi", {}, what.slice(0, 3).join(t(", "))), what.length > 3 ? " " + t("and {0} more", what.length - 3) : ""] : [];
function tieList(found, way) {
  const list = [...found].map(([id, l]) => [M.nodes.get(id), l]).sort((a, b) => byName(a[0], b[0]));
  return h("ul", { class: "map-ties", "data-way": way }, list.map(([n, l]) => h("li", {}, h("button", { onclick: () => { pick(n.id); $("map-head").focus({ preventScroll: true }); } }, h("span", { dir: "auto" }, n.name),
    l.map((x) => h("small", {}, TIE[x.how][way === "uses" ? 0 : 1], ...firstWords(x.how === "needs" ? [] : x.what), x.needed || way !== "uses" || ["checks", "hears"].includes(x.how) ? "" : " " + t("(works without it too)")))))));
}
const head = (text) => { $("map-head").textContent = text; return null; };
function drawSide() {
  const at = $("map-side");
  if (MV.follow) { at.replaceChildren(...followSide()); return; }
  const n = MV.at && M.nodes.get(MV.at);
  if (!n) {
    const on = [...M.nodes.values()].filter((x) => x.on).length;
    at.replaceChildren(...[head(MV.level === "one" ? t("Choose a plugin to look inside") : t("Choose a plugin")), h("p", {}, t("Running: {0}. Not running: {1}.", on, M.nodes.size - on)), h("p", {}, t("The ground is at the bottom. Each floor stands on the ones below.")),
      MV.lens === "floor" ? null : h("p", {}, MV.lens === "power" ? t("A strong colour marks a special right.") : t("A strong colour marks a plugin that stores something.")),
      h("ul", { class: "map-key" }, h("li", { "data-way": "uses" }, "↓ " + t("What it uses")), h("li", { "data-way": "by" }, "↑ " + t("What uses it")), h("li", {}, t("A broken line: it works without it too.")))].filter(Boolean));
    return;
  }
  const floor = FLOORS.find((f) => f[0] === n.floor)[1], out = [head(n.name), h("p", { class: "muted" }, floor, " ", h("bdi", {}, n.id + " " + n.version)), n.description ? h("p", { dir: "auto" }, n.description) : null];
  if (MV.level === "one") out.push(...inside(n));
  else if (MV.gone) out.push(h("h3", {}, t("If it is switched off")), MV.gone.stops.length ? h("p", {}, t("These stop too: {0}", MV.gone.stops.length)) : h("p", {}, t("Nothing else stops.")), h("ul", { class: "map-ties", "data-way": "stops" }, MV.gone.stops.map((id) => h("li", {}, "✕ ", h("bdi", {}, M.nodes.has(id) ? M.nodes.get(id).name : id)))),
    ...MV.gone.problems.map((p) => h("p", { class: "banner bad", dir: "auto" }, p.message)), h("p", { class: "muted" }, t("Its stored data stays. Nothing was changed.")), h("button", { onclick: () => { MV.gone = null; markMap(); drawSide(); $("map-head").focus({ preventScroll: true }); } }, t("Back to the links")));
  else if (n.on) {
    const uses = ties(n.id, "uses"), by = ties(n.id, "by"), ground = new Map(), above = new Map();
    for (const [id, l] of uses) (l.every((x) => x.how === "stands") ? ground : above).set(id, l);
    out.push(...(allowed("console.change.preview") ? ifOff(n.id) : []),
      h("h3", { "data-way": "uses" }, "↓ " + t("Uses: {0}", above.size)), above.size ? tieList(above, "uses") : h("p", { class: "muted" }, t("No other plugin.")),
      ground.size ? h("details", {}, h("summary", {}, t("Stands on the ground: {0}", ground.size)), tieList(ground, "uses")) : null,
      h("h3", { "data-way": "by" }, "↑ " + t("Used by: {0}", by.size)), by.size > 12 ? h("details", {}, h("summary", {}, t("Show them")), tieList(by, "by")) : by.size ? tieList(by, "by") : h("p", { class: "muted" }, t("No other plugin.")));
  } else out.push(h("p", { class: "banner" }, n.waits ? t("It starts after a restart.") : t("It is off. Switch it on under Settings.")));
  const doors = [allowed("console.profile.get") ? [t("Settings"), () => { $("config-find").value = n.id; $("config-class").value = "all"; $("config-active").checked = false; go("config"); if (C) drawConfig(); }] : null,
    n.collections.length && allowed("storage.datasets") ? [t("Stored data"), () => go("storage")] : null, n.on ? [t("Every detail"), () => { go("inspect"); part("plugin:" + n.id); }] : null].filter(Boolean);
  if (doors.length) out.push(h("h3", {}, t("Go to")), h("div", { class: "deeds" }, doors.map(([text, onclick]) => h("button", { onclick }, text))));
  at.replaceChildren(...out.filter(Boolean));
}
function inside(n) {
  const some = (title, list, make = (x) => h("bdi", {}, x)) => list.length ? h("details", { open: list.length < 9 }, h("summary", {}, title + ": " + list.length), h("ul", { class: "edges" }, list.map((x) => h("li", {}, make(x))))) : null;
  const does = (op) => { const o = D.operations[op]; return [h("bdi", {}, op), o && o.description ? h("div", { class: "muted", dir: "auto" }, o.description) : null, o && n.on ? h("button", { class: "link small", onclick: () => follow(op) }, t("Follow it")) : null]; };
  return [n.fills ? h("p", {}, t("Its job: {0}", JOB[n.fills] || n.fills)) : null, some(t("Special rights"), n.capabilities.filter((c) => POWER[c]), (c) => POWER[c]), some(t("What it can do"), n.operations, does), some(t("What it stores"), n.collections), some(t("News it sends"), n.events), some(t("Where others can add to it"), n.points), some(t("Where it adds to others"), n.provides)].filter(Boolean);
}
/** What the instance itself says would happen. Nothing is changed. */
function ifOff(id) {
  const err = h("div", { class: "err", role: "alert", dir: "auto" }), btn = h("button", { onclick: async () => {
    btn.disabled = true; err.textContent = "";
    try {
      const p = (await call("console.change.preview", { without: id })).output;
      if (!MV || MV.at !== id) return;
      MV.gone = { stops: p.impact.switched_off.filter((x) => x !== id), problems: p.problems };
      markMap(); drawSide(); $("map-head").focus({ preventScroll: true });
    } catch (e) { btn.disabled = false; err.textContent = say(e); }
  } }, t("What if it is off?"));
  return [btn, err];
}

// ---- one action, step by step ----
const PART = { before: t("Checks first"), around: t("Goes around the work"), handler: t("Does the work"), after: t("Looks at the result"), listener: t("Hears about it") };
async function follow(op) {
  const mine = { op, steps: null, error: "" };
  Object.assign(MV, { follow: mine, at: null, gone: null, level: "plugins" });
  mapBars(); $("map-follow").value = op; drawMap(); $("map-head").focus({ preventScroll: true });
  try {
    const o = (await call("inspect.influence", { operation: op })).output, filler = (port) => [...M.nodes.values()].find((n) => n.on && n.fills === port), d = D.operations[op] || {};
    if (!MV || MV.follow !== mine) return;
    const steps = [], step = (n, what, more) => n && steps.push({ plugin: n.id || n, what, more });
    if (!d.public) { step(filler("auth"), t("Says who is asking")); step(filler("policy"), t("Says whether they may")); }
    const of = (c) => step(c.plugin, PART[c.stage] || c.stage, [c.may_refuse && c.stage !== "handler" ? t("it can say no") : null, c.event || null].filter(Boolean).join(t(", ")));
    for (const c of o.contributions.filter((c) => c.stage !== "listener")) of(c);
    if (d.kind === "command") step(filler("db"), t("Keeps it"));
    // one step for each plugin that listens, however many of the news it hears
    const heard = new Map();
    for (const c of o.contributions.filter((c) => c.stage === "listener")) (heard.get(c.plugin) || heard.set(c.plugin, []).get(c.plugin)).push(c.event);
    for (const [id, news] of heard) step(id, PART.listener, news.slice(0, 3).join(t(", ")) + (news.length > 3 ? " " + t("and {0} more", news.length - 3) : ""));
    mine.steps = steps;
  } catch (e) { mine.error = say(e); }
  if (MV && MV.follow === mine) { markMap(); drawSide(); }
}
function followSide() {
  const { op, steps, error } = MV.follow, o = D.operations[op] || {};
  return [head(op), o.description ? h("p", { dir: "auto" }, o.description) : null,
    error ? h("div", { class: "banner bad", role: "alert" }, h("span", { dir: "auto" }, error), " ", h("button", { onclick: () => follow(op) }, t("Try again")))
      : !steps ? h("p", { class: "muted", role: "status" }, t("Loading…"))
      : h("ol", { class: "map-steps" }, steps.map((s) => h("li", {}, h("strong", {}, s.what), h("div", { dir: "auto" }, M.nodes.has(s.plugin) ? M.nodes.get(s.plugin).name : s.plugin), s.more ? h("small", { class: "muted" }, s.more) : null))),
    steps ? h("p", { class: "muted" }, t("What a plugin calls while it works is not shown here.")) : null].filter(Boolean);
}

// ---- the choices above the map ----
function mapBars() {
  const bar = (id, list, now, set) => $(id).replaceChildren(...list.map(([v, text]) => h("button", { "aria-pressed": String(v === now), "data-choice": v, onclick: () => { set(v); mapBars(); drawMap(); const b = $(id).querySelector(`[data-choice="${v}"]`); if (b) b.focus({ preventScroll: true }); } }, text)));
  bar("map-level", LEVELS, MV.level, (v) => { MV.level = v; MV.gone = MV.follow = null; if (v === "all") MV.at = null; $("map-follow").value = ""; });
  bar("map-lens", LENSES, MV.lens, (v) => { MV.lens = v; if (MV.level === "all") MV.level = "plugins"; });
  $("map-show-off").checked = MV.off;
}
function mapTab() {
  into($("map-state"), async () => {
    $("map-body").hidden = true;
    M = await readMap(); MV = MV || freshView();
    if (MV.at && !M.nodes.has(MV.at)) MV.at = null;
    if (!M.nodes.size) return h("p", { class: "muted" }, t("There is nothing to show."));
    const acts = [...M.nodes.values()].filter((n) => n.on).sort(byName).map((n) => [n, n.operations.filter((op) => D.operations[op] && D.operations[op].kind !== "query")]).filter(([, ops]) => ops.length);
    $("map-follow").replaceChildren(h("option", { value: "" }, t("Choose an action")), ...acts.map(([n, ops]) => h("optgroup", { label: n.name }, ops.map((op) => h("option", { value: op }, op)))));
    $("map-off-box").hidden = [...M.nodes.values()].every((n) => n.on);
    $("map-body").hidden = false;
    mapBars(); drawMap();
    return [];
  });
}
function clearMap() {
  if (!MV) return;
  const was = MV.at; Object.assign(MV, { at: null, gone: null, follow: null }); $("map-follow").value = ""; mapBars(); drawMap();
  const c = was && cardOf(was); if (c) c.focus({ preventScroll: true });
}
function forgetMap() {
  M = MV = null; asked.delete($("map-state")); $("map-body").hidden = true;
  for (const id of ["map-state", "map-lines", "map-floors", "map-head", "map-side", "map-follow"]) $(id).replaceChildren();
}
$("map-follow").addEventListener("change", (e) => (e.target.value ? follow(e.target.value) : clearMap()));
$("map-show-off").addEventListener("change", (e) => { MV.off = e.target.checked; if (MV.at && !shownNode(M.nodes.get(MV.at))) MV.at = null; drawMap(); });
$("map-clear").addEventListener("click", clearMap);
$("map-again").addEventListener("click", mapTab);
$("tab-map").addEventListener("keydown", (e) => { if (e.key === "Escape" && MV && (MV.at || MV.follow)) { e.preventDefault(); clearMap(); } });
new ResizeObserver(() => M && MV && drawLines()).observe($("map-floors"));
