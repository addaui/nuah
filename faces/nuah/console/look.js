// SPDX-License-Identifier: Apache-2.0
"use strict";
// What plugins bring to the console, what a person added for themselves, and a look into the instance. Every word a plugin wrote is put in as
// text, never as markup, and every answer comes from an Operation that asks again whether this person may.

const LANGS = [LANG, ...(navigator.languages || []).map((l) => l.split("-")[0]), "en"];
const words = (l) => (l && l[LANGS.find((x) => l[x])]) || "";
const label = (l) => { const of = LANGS.find((x) => l && l[x]); return h("span", { dir: "auto", lang: of || null }, (l && l[of]) || ""); };
const plain = (v) => (v == null ? "" : typeof v === "object" ? JSON.stringify(v) : String(v));
const isRef = (v) => v && typeof v === "object" && !Array.isArray(v) && typeof v.kind === "string" && typeof v.id === "string" && Object.keys(v).every((k) => ["kind", "id", "scope", "version"].includes(k));

// Fill a place with what comes back. A later question for the same place wins; a refusal or a lost connection is said where the answer would be.
const asked = new WeakMap();
async function into(place, work) {
  const mine = {}; asked.set(place, mine);
  place.setAttribute("aria-busy", "true");
  const slow = setTimeout(() => asked.get(place) === mine && place.replaceChildren(h("p", { class: "muted", role: "status" }, t("Loading…"))), 200);
  let made;
  try { made = await work(); } catch (e) { made = trouble(e, () => into(place, work)); }
  clearTimeout(slow);
  if (asked.get(place) !== mine) return;
  // whoever was in here with the keyboard stays here, and is not thrown to the top of the page
  const inside = place.contains(document.activeElement);
  place.removeAttribute("aria-busy"); place.replaceChildren(...[made].flat());
  if (inside) { place.tabIndex = -1; place.focus({ preventScroll: true }); }
}
function trouble(e, again) {
  const text = e instanceof TypeError ? t("The instance cannot be reached.") : e.reason !== "link.busy" && (e.category === "denied" || e.category === "unauthenticated") ? t("You may not see this. {0}", say(e)) : e.reason === "inspect.stale" ? t("The instance was started again since. Read it from the beginning.") : say(e);
  return h("div", { class: "banner bad", role: "alert" }, h("span", { dir: "auto" }, text), " ", h("button", { onclick: again }, t("Try again")));
}

// ---- how an answer is shown, by the view its owner named ----
const listOf = (out, ...names) => { for (const n of names) if (Array.isArray(out && out[n])) return out[n]; return Array.isArray(out) ? out : null; };
function cell(v, place) {
  if (isRef(v)) return h("button", { class: "link", onclick: () => openRef(v, place) }, t("Open"));
  if (Array.isArray(v) && v.every((x) => typeof x !== "object")) return h("span", { dir: "auto" }, v.join(", "));
  return h("span", { dir: "auto" }, plain(v));
}
const nothing = () => h("p", { class: "muted" }, t("Nothing here yet."));
const VIEWS = {
  "nuah/value@1": (out, place) => {
    const rows = Object.entries(out && typeof out === "object" ? out : { value: out });
    return rows.length ? h("table", {}, h("tbody", {}, rows.map(([k, v]) => h("tr", {}, h("th", { scope: "row" }, k), h("td", {}, cell(v, place)))))) : nothing();
  },
  "nuah/list@1": (out, place) => {
    const rows = listOf(out, "items", "nodes") || Object.values(out || {}).find(Array.isArray) || [];
    if (!rows.length) return nothing();
    const keys = [...new Set(rows.flatMap((r) => (r && typeof r === "object" ? Object.keys(r).filter((k) => r[k] != null) : ["value"])))].slice(0, 6);
    return h("table", {}, h("thead", {}, h("tr", {}, keys.map((k) => h("th", { scope: "col" }, k)))),
      h("tbody", {}, rows.map((r) => h("tr", {}, keys.map((k) => h("td", {}, cell(r && typeof r === "object" ? r[k] : r, place)))))));
  },
  "nuah/checks@1": (out) => {
    const rows = listOf(out, "checks") || [];
    const good = (s) => ["pass", "ok", "healthy", true].includes(s);
    return rows.length ? rows.map((c) => { const s = c.status ?? c.state ?? c.ok; return h("div", { class: "check" }, h("span", { class: "chip " + (good(s) ? "good" : "warn") }, s === true ? t("ok") : s === false ? t("failed") : plain(s) || t("unknown")), " ", h("strong", { dir: "auto" }, plain(c.name || c.id)), c.message ? h("span", { class: "muted", dir: "auto" }, " " + c.message) : null); }) : nothing();
  },
  "nuah/metrics@1": (out) => {
    const rows = listOf(out, "metrics") || [];
    return rows.length ? h("div", { class: "cards" }, rows.map((m) => h("div", { class: "stat" }, h("b", {}, plain(m.value) + (m.unit ? " " + m.unit : "")), h("span", { dir: "auto" }, plain(m.name || m.id))))) : nothing();
  },
};
function shown(view, out, place) {
  if (view && !VIEWS[view]) return [h("p", { class: "banner warn" }, t("This console has no view called {0}, so these are the plain values.", view)), VIEWS["nuah/value@1"](out, place)];
  return VIEWS[view || "nuah/value@1"](out, place);
}

// Open a reference: the instance says what can open it for this person. It never becomes an address.
function openRef(ref, place, preferred) {
  const back = [...place.childNodes];
  const home = h("button", { class: "link", onclick: () => place.replaceChildren(...back) }, t("Back"));
  into(place, async () => {
    const res = await fetch("/link/open", { method: "POST", credentials: "same-origin", headers: { "Content-Type": "application/json", "X-Nuah-Face": "console" }, body: JSON.stringify({ ref, preferred }) });
    const o = await res.json();
    if (!res.ok) throw o.error || o;
    if (o.state === "choose") return [home, h("p", {}, t("Open with:")), o.openers.map((x) => h("button", { onclick: () => { place.replaceChildren(...back); openRef(ref, place, x.id); } }, label(x.label)))].flat();
    if (o.state !== "open") return [home, h("p", { class: "muted" }, t("Nothing here opens this. It is {0}.", ref.kind + " " + ref.id))];
    const made = shown(o.view, (await call(o.operation, o.input || {})).output, place);
    return [home, made].flat();
  }).then(() => home.isConnected && home.focus());
}

// ---- places and actions of plugins ----
const places = () => ((D && D.destinations) || []).filter((d) => d.area === "administration");
const deeds = () => ((D && D.slots) || []).filter((s) => s.slot === "administration.actions");
let PLACE = null;
function placesTab() {
  const all = places(), at = $("place-view");
  $("place-list").replaceChildren(...(all.length ? all.map((d) => h("button", { class: "row", "aria-current": PLACE === d.id ? "true" : null, onclick: () => { PLACE = d.id; placesTab(); const now = $("place-list").querySelector("[aria-current]"); if (now) now.focus(); } }, label(d.label), h("span", { class: "muted" }, nameOf(d.plugin)))) : [h("p", { class: "muted" }, t("No plugin brings a place here."))]));
  $("place-actions").replaceChildren(...(deeds().length ? [h("h2", {}, t("Actions")), ...deeds().map((s) => h("button", { onclick: () => act(s) }, label(s.label)))] : []));
  const d = all.find((x) => x.id === PLACE);
  if (!d) { PLACE = null; at.replaceChildren(all.length ? h("p", { class: "muted" }, t("Choose a place.")) : ""); return; }
  into(at, async () => {
    const o = D.operations[d.operation], missing = ((o.input && o.input.required) || []).filter((r) => !(d.args && r in d.args));
    const head = h("h2", { class: "flush" }, label(d.label));
    if (missing.length) return [head, opCard(d.operation, o)];
    return [head, shown(d.view, (await call(d.operation, d.args || {})).output, at)].flat();
  });
}
const effectText = (e) => e ? h("div", { class: "impact" }, e.changes ? h("div", { dir: "auto" }, h("strong", {}, t("Changes:"), " "), e.changes) : null, e.external ? h("div", { dir: "auto" }, h("strong", {}, t("Outside:"), " "), e.external) : null, e.recovery ? h("div", { class: "muted" }, (RECOVERY[e.recovery] || t("It is not known whether it can be taken back")) + ".") : null) : h("p", { class: "muted" }, t("Its plugin does not say what it changes."));
async function act(s) {
  const o = D.operations[s.operation], missing = ((o.input && o.input.required) || []).filter((r) => !(s.args && r in s.args));
  if (missing.length) { $("place-view").replaceChildren(h("h2", { class: "flush" }, label(s.label)), opCard(s.operation, o)); return; }
  if (!(await review(words(s.label) || s.operation, effectText(o.effects), t("Do it")))) return;
  into($("place-view"), async () => { await call(s.operation, s.args || {}); return h("p", { class: "banner ok", role: "status" }, t("Done.")); });
}

// ---- what this person added ----
const STATE = { ready: t("ready"), paused: t("stopped by safe mode"), revoked: t("taken back by you"), unavailable: t("not available any more") };
function personalTab() {
  const err = (e) => ($("personal-err").textContent = e ? say(e) : "");
  const change = (op, input) => async () => { err(); try { await call(op, input); } catch (e) { err(e); } personalTab(); };
  $("personal-result").replaceChildren();
  into($("personal"), async () => {
    const [mine, offer] = await Promise.all([call("personal.list", {}), call("personal.offered", {})]).then((all) => all.map((x) => x.output));
    return [
      h("label", { class: "inline" }, h("input", { type: "checkbox", checked: mine.safe, onchange: (e) => change("personal.safe", { on: e.target.checked })() }), " " + t("Safe mode: nothing added here runs")),
      ...(mine.extensions.length ? mine.extensions.map((x) => h("div", { class: "plugin" }, h("div", { class: "head" }, h("span", { class: "name" }, label(x.label)), h("span", { class: "grow" }), h("button", { onclick: change("personal.remove", { id: x.id }) }, t("Remove"))),
        x.items.map((i) => h("div", { class: "toolbar" }, h("button", { disabled: i.state !== "ready", onclick: () => runItem(x, i) }, label(i.label)), h("span", { class: "chip" + (i.state === "ready" ? "" : " warn") }, STATE[i.state] || i.state), h("code", {}, i.operation),
          i.state === "revoked" ? h("button", { class: "link", onclick: change("personal.agree", { id: x.id, operation: i.operation }) }, t("Allow again")) : i.state === "unavailable" ? null : h("button", { class: "link", onclick: change("personal.revoke", { id: x.id, operation: i.operation }) }, t("Take back")))))) : [h("p", { class: "muted" }, t("You have added nothing."))]),
      h("h2", {}, t("What you can use")),
      ...(offer.operations.length ? offer.operations.map((o) => h("div", {}, h("code", {}, o.operation), " ", h("span", { class: "muted", dir: "auto" }, o.description || ""))) : [h("p", { class: "muted" }, t("No plugin offers anything that you may use and the operator allows."))]),
    ];
  });
}
async function runItem(x, i) {
  const schema = (i.input && i.input.properties) || {}, fields = i.asks.map((n) => field(n, schema[n] || { type: "string" }, true));
  if (i.kind === "action" || fields.length) {
    const body = h("div", {}, i.kind === "action" ? effectText(i.effects) : null, fields.map((f) => h("div", { class: "field" }, f.el)));
    if (!(await review(words(i.label) || i.id, body, i.kind === "action" ? t("Do it") : t("Show")))) return;
  }
  into($("personal-result"), async () => {
    const input = Object.fromEntries(fields.map((f) => [f.name, f.read()]).filter(([, v]) => v !== undefined));
    const out = (await call("personal.run", { extension: x.id, item: i.id, input })).output;
    return [h("h2", {}, label(i.label)), shown(i.view, out.output, $("personal-result"))].flat();
  });
}
async function addPersonal() {
  const err = $("personal-err"); err.textContent = "";
  let extension; try { extension = JSON.parse($("personal-new").value); } catch { err.textContent = t("This is not JSON."); return; }
  try {
    let agree = [];
    try { await call("personal.install", { extension, agree }); }
    catch (e) {
      if (e.reason !== "personal.needs_agreement") throw e;
      agree = e.params.needs;
      const uses = h("div", {}, h("p", {}, t("It will be able to do this, as you:")), agree.map((op) => h("div", { class: "impact" }, h("code", {}, op), " ", h("span", { dir: "auto" }, (D.operations[op] || {}).description || ""), D.operations[op] && D.operations[op].kind !== "query" ? effectText(D.operations[op].effects) : null)));
      if (!(await review(t("Add this?"), uses, t("Add")))) return;
      await call("personal.install", { extension, agree });
    }
    $("personal-new").value = "";
  } catch (e) { err.textContent = say(e); }
  personalTab();
}
$("personal-add").addEventListener("click", addPersonal);

// ---- a look into the instance ----
const KIND = { plugin: t("Plugins"), operation: t("Operations"), event: t("Events"), hook: t("Hooks"), listener: t("Listeners"), extension_point: t("Extension points"), permission: t("Permissions"), capability: t("Capabilities"), resource_type: t("Kinds of resource"), collection: t("Collections"), port: t("Ports"), face: t("Faces"), destination: t("Places"), opener: t("Openers") };
const ONE = { plugin: t("plugin"), operation: t("operation"), event: t("event"), hook: t("hook"), listener: t("listener"), extension_point: t("extension point"), permission: t("permission"), capability: t("capability"), resource_type: t("kind of resource"), collection: t("collection"), port: t("port"), face: t("face"), destination: t("place"), opener: t("opener") };
const one = (kind) => ONE[kind] || kind;
const WAY = { depends_on: t("depends on"), owns: t("owns"), requires: t("requires"), grants: t("was granted"), may_dispatch: t("may call"), targets: t("works on"), listens_to: t("listens to"), intercepts: t("takes part in"), provides: t("provides for"), fills: t("fills"), uses: t("uses"), projects: t("publishes"), shows: t("shows"), bound_to: t("is connected to") };
const UNKNOWN = { durable_resource_references: t("what stored things point at"), external_artifact_verification: t("whether the program files are what was published"), unrecorded_execution: t("calls that were not kept"), outside_your_access: t("there may be more that you may not see"), handler_bindings: t("whether every handler is there"), declarations_of_that_time: t("what the plugins said at that time"), calls_made_inside_a_handler: t("calls a handler makes itself") };
const unknown = (list) => list && list.length ? h("p", { class: "muted" }, t("Not known here: {0}.", list.map((u) => UNKNOWN[u] || u).join("; "))) : null;
let GEN = null;
function inspectTab() {
  into($("inspect-over"), async () => {
    const o = (await call("inspect.overview", {})).output; GEN = o.generation;
    const pick = $("inspect-kind"), was = pick.value;
    pick.replaceChildren(h("option", { value: "" }, t("Everything")), ...Object.keys(o.kinds).map((k) => h("option", { value: k }, KIND[k] || k))); pick.value = was;
    search();
    return [h("div", { class: "cards" }, Object.entries(o.kinds).map(([k, n]) => h("button", { class: "stat", onclick: () => { pick.value = k; search(); $("inspect-find").focus(); } }, h("b", {}, n), h("span", {}, KIND[k] || k)))),
      h("p", { class: "muted" }, t("Read from the running instance, start {0}.", o.generation) + (o.reach === "own" ? " " + t("You see what your own work reaches.") : "")), unknown(o.unknown)];
  });
  recent();
}
const row = (n) => h("button", { class: "row", onclick: () => part(n.id) }, h("span", { dir: "auto" }, n.name), h("span", { class: "muted" }, one(n.kind) + (n.steps ? " " + t("({0} away)", n.steps) : "")));
function search(after, before = []) {
  const text = $("inspect-find").value.trim(), kind = $("inspect-kind").value;
  into($("inspect-list"), async () => {
    const o = (await call("inspect.list", { text, limit: 50, ...(kind ? { kind } : {}), ...(after ? { after } : {}), ...(GEN ? { generation: GEN } : {}) })).output;
    const all = [...before, ...o.nodes];
    if (!all.length) return h("p", { class: "muted" }, t("Nothing you can see has that name."));
    return [...all.map(row), o.next ? h("button", { onclick: () => search(o.next, all) }, t("Show more")) : null].filter(Boolean);
  });
}
function part(id) {
  const at = $("inspect-part");
  const lead = (direction) => into($("inspect-more"), async () => {
    const o = (await call("inspect.reach", { id, direction, generation: GEN })).output;
    return [h("h2", {}, direction === "in" ? t("What leads to it") : t("What it leads to")), o.cycle ? h("p", { class: "banner warn" }, t("It leads back to itself.")) : null, ...(o.nodes.length ? o.nodes.map(row) : [h("p", { class: "muted" }, t("Nothing."))]), o.more ? h("p", { class: "muted" }, t("There is more than is shown.")) : null].filter(Boolean);
  });
  const who = () => into($("inspect-more"), async () => {
    const [kind, name] = [id.slice(0, id.indexOf(":")), id.slice(id.indexOf(":") + 1)];
    const o = (await call("inspect.influence", { [kind]: name })).output;
    return [h("h2", {}, kind === "operation" ? t("Who takes part, in order") : t("Where it takes part in others' work")), influence(o.contributions, kind === "plugin"), o.withheld ? h("p", { class: "muted" }, t("Others may take part that you may not see.")) : null, unknown(o.unknown)].filter(Boolean);
  });
  into(at, async () => {
    const o = (await call("inspect.about", { id, generation: GEN })).output, n = o.node;
    const other = (e) => { const to = e.from === id ? e.to : e.from; return h("li", {}, e.from === id ? WAY[e.relation] || e.relation : "", " ", h("button", { class: "link", onclick: () => part(to) }, h("span", { dir: "auto" }, to.slice(to.indexOf(":") + 1))), e.from === id ? "" : " " + (WAY[e.relation] || e.relation) + " " + t("this"), e.detail ? h("span", { class: "muted", dir: "auto" }, " (" + e.detail + ")") : null, " ", h("span", { class: "chip" }, e.evidence === "declared" ? t("declared") : t("settled at start"))); };
    return [h("h2", { class: "flush", tabindex: "-1", id: "inspect-head" }, h("span", { dir: "auto" }, n.name)), h("p", { class: "muted" }, one(n.kind) + (n.detail ? ", " + n.detail : "")),
      h("div", { class: "toolbar" }, h("button", { onclick: () => lead("in") }, t("What leads to it")), h("button", { onclick: () => lead("out") }, t("What it leads to")), ["operation", "plugin"].includes(n.kind) ? h("button", { onclick: who }, t("Who takes part")) : null),
      o.edges.length ? h("ul", { class: "edges" }, o.edges.map(other)) : h("p", { class: "muted" }, t("Nothing is connected to it.")), o.next ? h("p", { class: "muted" }, t("There is more than is shown.")) : null, h("div", { id: "inspect-more" })].filter(Boolean);
  }).then(() => { const x = $("inspect-head"); if (x) { x.focus(); x.scrollIntoView({ block: "nearest" }); } });
}
const WITHOUT = { goes_on: t("the work goes on"), stops: t("the work stops"), gone: t("there is no work") };
const RAN = { ran: t("ran"), answered: t("answered in its place"), refused: t("refused"), failed: t("failed"), started: t("started, no end seen"), did_not_run: t("did not run"), unknown: t("unknown") };
const influence = (list, ops) => list.length ? h("table", {}, h("thead", {}, h("tr", {}, [ops ? t("Operation") : null, t("When"), t("Plugin"), t("It can"), t("Without it")].filter(Boolean).map((t) => h("th", { scope: "col" }, t)))), h("tbody", {}, list.map((c) => h("tr", {}, ops ? h("td", {}, c.operation) : null, h("td", {}, c.event ? t("{0} to {1}", c.stage, c.event) : c.stage), h("td", {}, c.plugin),
  h("td", {}, c.stage === "handler" ? t("do the work") : [c.may_refuse ? t("refuse") : null, c.may_answer ? t("answer") : null, c.access && c.access.writes.length ? t("change {0}", c.access.writes.join(", ")) : null].filter(Boolean).join(", ") || t("look")), h("td", {}, WITHOUT[c.without], c.mandatory ? h("span", { class: "chip warn" }, t("required by the operator")) : null))))) : h("p", { class: "muted" }, t("Nowhere."));
function recent() {
  into($("inspect-recent"), async () => {
    const o = (await call("inspect.recent", { limit: 30 })).output;
    const rows = o.requests.filter((r) => !r.operation.startsWith("inspect."));
    return [h("p", { class: "muted" }, t("Seen since {0}.", when(o.since)) + " " + (o.lost ? t("Older ones were dropped.") + " " : "") + t("What is not here is unknown, not proof that nothing ran.")),
      ...(rows.length ? rows.map((r) => h("button", { class: "row", onclick: () => trace(r) }, h("span", {}, r.operation), h("span", { class: "muted" }, r.outcome + ", " + r.subject + ", " + new Date(r.at).toLocaleTimeString(LANG)))) : [h("p", { class: "muted" }, t("No other request was seen."))])];
  });
}
function trace(r) {
  into($("inspect-trace"), async () => {
    const o = (await call("inspect.trace", { request: r.request })).output;
    if (!o.known) return h("p", { class: "muted" }, o.note);
    return [h("h2", {}, r.operation), o.complete ? null : h("p", { class: "banner warn" }, t("Part of this was not kept.")), ...o.operations.map((x) => h("table", {}, h("caption", {}, x.operation), h("tbody", {}, x.contributions.map((c) => h("tr", {}, h("td", {}, c.event ? t("{0} to {1}", c.stage, c.event) : c.stage), h("td", {}, c.plugin), h("td", {}, h("span", { class: "chip" + (["ran", "answered"].includes(c.state) ? " good" : "") }, RAN[c.state] || c.state))))))), o.withheld ? h("p", { class: "muted" }, t("Others may have taken part that you may not see.")) : null].filter(Boolean);
  });
}
let findTimer = 0;
$("inspect-find").addEventListener("input", () => { clearTimeout(findTimer); findTimer = setTimeout(() => search(), 200); });
$("inspect-kind").addEventListener("change", () => search());
$("inspect-again").addEventListener("click", () => { $("inspect-part").replaceChildren(); $("inspect-trace").replaceChildren(); inspectTab(); });

// ---- how an earlier version differs from the choices saved now ----
async function differs(revision) {
  const o = (await call("console.compare", { from: { revision }, to: {} })).output;
  const some = (title, p, f) => p.count ? h("div", {}, h("strong", {}, title + " (" + p.count + ")"), h("ul", { class: "edges" }, p.first.slice(0, 40).map((x) => h("li", { dir: "auto" }, f(x)))), p.count > 40 ? h("p", { class: "muted" }, t("and more")) : null) : null;
  const edge = (e) => e.from + " " + (WAY[e.relation] || e.relation) + " " + e.to;
  const parts = [some(t("New since"), o.nodes.added, (n) => n.id), some(t("Gone since"), o.nodes.removed, (n) => n.id), some(t("Changed"), o.nodes.changed, (n) => n.id + ": " + (n.from || t("nothing")) + (RTL ? " ← " : " → ") + (n.to || t("nothing"))), some(t("New connections"), o.edges.added, edge), some(t("Connections gone"), o.edges.removed, edge)].filter(Boolean);
  await review(t("Version {0} beside the choices saved now", revision), h("div", { class: "impact scroll" }, parts.length ? parts : h("p", {}, t("They are put together the same way. Settings can still differ.")), unknown(o.unknown)), t("Close"));
}
// Nothing one person was shown stays for the next one, or after access ends.
function forget() {
  PLACE = GEN = null; forgetMap();
  for (const id of ["place-list", "place-actions", "place-view", "personal", "personal-result", "personal-err", "inspect-over", "inspect-list", "inspect-part", "inspect-recent", "inspect-trace", "storage-owner", "storage-sets", "storage-holds", "storage-gone", "storage-err", "simulate-what", "simulate-out", "simulate-err"]) { asked.delete($(id)); $(id).replaceChildren(); }
  $("personal-new").value = $("inspect-find").value = $("simulate-cases").value = "";
}

