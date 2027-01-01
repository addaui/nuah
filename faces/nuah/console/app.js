// SPDX-License-Identifier: Apache-2.0
"use strict";
// The generated console. It knows nothing about any product: it reads /link/describe and builds everything
// from it. Plugins, their settings forms (from each plugin's settings schema), accounts, and a form for each
// Operation all appear on their own.
const $ = (id) => document.getElementById(id);
let D = null, es = null;

function h(tag, props, ...kids) {
  const e = document.createElement(tag);
  for (const [k, v] of Object.entries(props || {})) {
    if (k === "class") e.className = v; else if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
    else if (v != null && v !== false) e.setAttribute(k, v === true ? "" : v);
  }
  for (const kid of kids.flat(Infinity)) if (kid != null && kid !== false) e.append(kid.nodeType ? kid : document.createTextNode(String(kid)));
  return e;
}
const uuid = () => (crypto.randomUUID ? crypto.randomUUID() : String(Date.now()) + Math.random());
const allowed = (op) => D.operations[op] && D.operations[op].allowed !== false;
const scopeOf = (id) => (id.startsWith("@") ? id.slice(1, id.indexOf("/")) : "other");
const nameOf = (id) => (id.startsWith("@") ? id.slice(id.indexOf("/") + 1) : id);

async function call(op, input, extra) {
  const command = D && D.operations[op] && D.operations[op].kind === "command";
  const res = await fetch("/link/call/" + op, { method: "POST", credentials: "same-origin",
    headers: { "Content-Type": "application/json", "X-Nuah-Face": "console", ...(D ? { "X-Nuah-Contract": D.contract } : {}), ...(command ? { "Idempotency-Key": uuid() } : {}), ...extra }, body: JSON.stringify(input) });
  const body = await res.json();
  if (!body.ok) throw body.error;
  return body;
}
const say = (e) => (e && (e.message || e.reason)) || String(e);

// ---- a small dialog: ask(title, fields) resolves with the values, or null when cancelled ----
function ask(title, fields, okLabel) {
  return new Promise((resolve) => {
    const dlg = $("dlg"); $("dlg-title").textContent = title; $("dlg-ok").textContent = okLabel || t("OK");
    const inputs = fields.map((f) => ({ f, input: h("input", { id: "d-" + f.name, type: f.type || "text", value: f.value || "", autocomplete: f.type === "password" ? "new-password" : "off", placeholder: f.placeholder || "" }) }));
    $("dlg-body").replaceChildren(...inputs.map(({ f, input }) => h("div", { class: "field" }, h("label", { for: input.id }, f.label), input, f.help ? h("div", { class: "help" }, f.help) : null)));
    const done = (v) => { dlg.close(); resolve(v); };
    $("dlg-cancel").hidden = false;
    $("dlg-form").onsubmit = (e) => { e.preventDefault(); done(Object.fromEntries(inputs.map(({ f, input }) => [f.name, input.value]))); };
    $("dlg-cancel").onclick = () => done(null);
    dlg.oncancel = () => resolve(null);
    dlg.showModal(); (inputs[0] && inputs[0].input).focus();
  });
}
function review(title, node, okLabel) {
  return new Promise((resolve) => {
    const dlg = $("dlg"); $("dlg-title").textContent = title; $("dlg-ok").textContent = okLabel; $("dlg-cancel").hidden = okLabel === t("Close"); $("dlg-body").replaceChildren(node);
    const done = (v) => { dlg.close(); resolve(v); };
    $("dlg-form").onsubmit = (e) => { e.preventDefault(); done(true); };
    $("dlg-cancel").onclick = () => done(false);
    dlg.oncancel = () => resolve(false);
    dlg.showModal();
  });
}

// ---- tabs ----
let TAB = null;
function tabs() {
  const TABS = [["overview", t("Overview"), true], ["map", t("Map"), allowed("inspect.map")], ["config", t("Plugins and settings"), allowed("console.profile.get")], ["environment", t("Environment"), allowed("console.environment.list")], ["history", t("History"), allowed("console.history")], ["auth", t("Sign-in"), allowed("console.auth.switch")], ["accounts", t("Accounts"), allowed("auth.account.list")], ["places", t("From plugins"), places().length + deeds().length > 0], ["storage", t("Storage"), allowed("storage.datasets")], ["simulate", t("Try a change"), allowed("console.change.simulate")], ["personal", t("Added by you"), allowed("personal.list")], ["inspect", t("Inspection"), allowed("inspect.overview")], ["ops", t("Operations"), true], ["live", t("Live"), true]];
  const list = TABS.filter((t) => t[2]);
  $("tabs").replaceChildren(...list.map(([id, label]) => h("button", { role: "tab", "aria-selected": String(TAB === id), "data-tab": id, id: "t-" + id, "aria-controls": "tab-" + id, tabindex: TAB === id ? "0" : "-1", onclick: () => go(id) }, label)));
  for (const [id] of TABS) { $("tab-" + id).hidden = id !== TAB; $("tab-" + id).setAttribute("aria-labelledby", "t-" + id); }
  return list.map((t) => t[0]);
}
function go(id) {
  TAB = id; try { history.replaceState(null, "", "#" + id); } catch {}
  tabs(); fillTab();
}
function fillTab() {
  const fill = { config, environment: environmentTab, map: mapTab, accounts, auth: authTab, history: historyTab, places: placesTab, personal: personalTab, inspect: inspectTab, storage: storageTab, simulate: simulateTab }[TAB];
  if (fill) fill();
}
// the arrow keys move between tabs, as in any tab list
$("tabs").addEventListener("keydown", (e) => {
  const all = [...$("tabs").children], n = all.indexOf(document.activeElement); if (n < 0) return;
  const next = { ArrowRight: n + (RTL ? -1 : 1), ArrowLeft: n + (RTL ? 1 : -1), Home: 0, End: all.length - 1 }[e.key]; if (next === undefined) return;
  e.preventDefault();
  go(all[(next + all.length) % all.length].dataset.tab);
  const now = $("t-" + TAB); if (now) now.focus();
});

// Take away what was shown: the next person, or nobody, has no business with it.
function wipe() {
  C = null; P = {}; problems = [];
  for (const id of ["config", "bindings", "more", "accounts", "auth", "environment", "history-now", "plans", "revisions", "plugins", "points", "summary", "events", "ops", "pulse", "config-path"]) $(id).replaceChildren();
  $("notice").hidden = $("config-notice").hidden = $("savebar").hidden = true;
  if ($("dlg").open) $("dlg").close();
  forget();
}
async function load() {
  const was = D && D.who && D.who.subject;
  try { D = await (await fetch("/link/describe", { credentials: "same-origin" })).json(); } catch { $("offline").hidden = false; setTimeout(load, 3000); return; }
  $("offline").hidden = true;
  const signedIn = !!D.who;
  if (was !== (D.who && D.who.subject)) wipe();
  skin();
  // An instance whose app has no sign-in lets everyone in as the Owner; the administrator proves it with the admin password. Somebody who signed in sees what their own rights reach.
  const needAdmin = signedIn && D.who.subject === "owner" && !allowed("console.profile.get") && !!(D.operations["auth.sign_in"] && D.operations["auth.sign_in"].allowed !== false);
  $("signin").hidden = signedIn && !needAdmin; $("app").hidden = !signedIn || needAdmin; $("out").hidden = !signedIn;
  $("signin-note").textContent = needAdmin ? t("The app on this instance has no sign-in, so you are the Owner. The console is for the administrator: enter the administrator password.") : "";
  if (needAdmin) { $("err").textContent = ""; stop(); return; }
  $("who").textContent = signedIn ? `${D.who.display} · ${D.profile}` : "";
  if (!signedIn) { $("err").textContent = D.operations["auth.sign_in"] ? "" : t("This core has no sign-in."); stop(); return; }
  overview(); renderOps(); connect();
  const want = location.hash.slice(1);
  TAB = want;
  if (!tabs().includes(want)) { TAB = "overview"; tabs(); }
  fillTab();
  notice();
}

// ---- overview ----
function overview() {
  const active = D.plugins.filter((p) => p.state === "active").length;
  $("summary").replaceChildren(
    ...[[D.profile, t("instance")], [t("{0} of {1}", active, D.plugins.length), t("plugins running")], [Object.keys(D.operations).length, t("operations")], [D.contract, t("contract")]].map(([v, l]) => h("div", { class: "stat" }, h("b", {}, v), h("span", {}, l))));
  const groups = new Map();
  for (const p of D.plugins) { const s = p.scope || scopeOf(p.id); (groups.get(s) || groups.set(s, []).get(s)).push(p); }
  $("plugins").replaceChildren(...[...groups].map(([scope, list]) => h("div", { class: "scope" }, h("h2", {}, h("bdi", {}, "@" + scope), " ", h("span", { class: "chip" }, list.length)),
    list.map((p) => h("div", { class: "plugin" + (p.state === "active" ? " on" : "") }, h("div", { class: "head" }, h("span", { class: "name" }, nameOf(p.id)), p.state === "active" ? h("span", { class: "chip" }, h("bdi", {}, p.kind + " " + p.version)) : h("span", { class: "chip warn" }, t("inactive: {0}", p.reason))),
      p.description ? h("div", { class: "desc", dir: "auto" }, p.description) : null)))));
  const pts = Object.entries(D.extension_points || {});
  $("points").replaceChildren(...(pts.length ? pts.map(([n, p]) => h("div", {}, h("strong", {}, h("bdi", {}, n)), " ", h("bdi", {}, `[${p.policy}]`), " ", h("span", { class: "muted" }, t("filled by: {0}", p.providers.join(", ") || t("nobody"))))) : [h("span", { class: "muted" }, t("none"))]));
  $("events").textContent = Object.keys(D.events || {}).join(", ") || t("none");
}
async function notice() {
  if (!allowed("console.profile.get")) return;
  try { const n = (await call("console.profile.get", {})).output.notice; $("notice").hidden = !n; $("notice").textContent = n || ""; } catch {}
}

// ---- operations explorer ----
const typesOf = (s) => (Array.isArray(s.type) ? s.type : s.type ? [s.type] : []);
function field(name, s, required) {
  const ts = typesOf(s);
  let input, read;
  if (s.enum) { input = h("select", {}, h("option", { value: "" }, t("(not set)")), s.enum.map((v) => h("option", { value: JSON.stringify(v) }, String(v)))); read = () => (input.value ? JSON.parse(input.value) : undefined); }
  else if (ts.length === 1 && ts[0] === "boolean") { input = h("select", {}, h("option", { value: "" }, t("(not set)")), h("option", { value: "true" }, "true"), h("option", { value: "false" }, "false")); read = () => (input.value ? input.value === "true" : undefined); }
  else if (ts.length === 1 && (ts[0] === "integer" || ts[0] === "number")) { input = h("input", { type: "number", step: ts[0] === "integer" ? "1" : "any" }); read = () => (input.value === "" ? undefined : Number(input.value)); }
  else if (ts.length === 1 && ts[0] === "string") { input = h("input", { type: "text" }); read = () => (input.value === "" ? undefined : input.value); }
  else { input = h("textarea", { rows: 2, placeholder: "JSON" }); read = () => (input.value.trim() === "" ? undefined : JSON.parse(input.value)); }
  if (ts.includes("null") && ts.length > 1) input.placeholder = t("text, or null");
  return { el: h("label", { class: required ? "req" : "" }, name, input), read, name };
}
function opCard(name, o) {
  const props = (o.input && o.input.properties) || {}, required = new Set((o.input && o.input.required) || []);
  const fields = Object.entries(props).map(([k, s]) => field(k, s, required.has(k)));
  const out = h("pre", { hidden: true });
  const run = async (btn) => {
    btn.disabled = true; out.hidden = false; out.className = "";
    try {
      const input = {};
      for (const f of fields) { const v = f.read(); if (v !== undefined) input[f.name] = v; }
      const body = await call(name, input, name === "auth.sign_in" ? { "X-Nuah-Session": "cookie" } : {});
      out.textContent = JSON.stringify(body.output, null, 2) + (body.replayed ? "\n" + t("(replayed)") : "");
    } catch (e) { out.className = "error"; out.textContent = (e.category || t("error")) + (e.reason ? " [" + e.reason + "]" : "") + ": " + (e.message || e); }
    btn.disabled = false;
  };
  const btn = h("button", { class: "primary", onclick: () => run(btn) }, o.kind === "query" ? t("Run query") : t("Run command"));
  const reasons = Object.entries(o.reasons || {});
  return h("details", { class: "op", "data-allowed": String(o.allowed !== false), "data-name": name },
    h("summary", {}, h("strong", {}, name), h("span", { class: "kind" }, o.kind), o.allowed === false ? h("span", { class: "kind" }, t("not for you")) : null, h("div", { class: "muted", dir: "auto" }, o.description || "")),
    fields.map((f) => f.el), reasons.length ? h("div", { class: "muted" }, t("can fail with: {0}", reasons.map(([c]) => c).join(", "))) : null,
    h("div", { class: "opbar" }, btn), out);
}
function renderOps() {
  const q = $("find").value.trim().toLowerCase();
  const groups = new Map();
  for (const [name, o] of Object.entries(D.operations).sort()) {
    if (q && !name.includes(q) && !(o.description || "").toLowerCase().includes(q)) continue;
    (groups.get(o.plugin) || groups.set(o.plugin, []).get(o.plugin)).push([name, o]);
  }
  $("ops").replaceChildren(...[...groups].map(([plugin, ops]) => h("div", {}, h("h2", {}, h("bdi", {}, plugin)), ops.map(([n, o]) => opCard(n, o)))));
}

// ---- live ----
function connect() {
  stop();
  es = new EventSource("/pulse");
  es.addEventListener("ready", () => { $("live").dataset.s = "live"; $("offline").hidden = true; });
  es.onerror = () => { $("live").dataset.s = "down"; $("offline").hidden = false; };
  for (const kind of Object.keys(D.events || {})) es.addEventListener(kind, () => { if (heardBySkin.includes(kind)) skin(); });
  es.addEventListener("personal.changed", () => { if (TAB === "personal") personalTab(); });
  es.addEventListener("closed", () => load());
  for (const kind of [...Object.keys(D.events || {}), "reset"]) es.addEventListener(kind, (ev) => {
    const line = new Date().toLocaleTimeString(LANG) + "  " + kind + "  " + (ev.data.length > 160 ? ev.data.slice(0, 160) + "…" : ev.data) + "\n";
    $("pulse").textContent = (line + $("pulse").textContent).slice(0, 6000);
  });
}
function stop() { if (es) { es.close(); es = null; } }
// a page that is left keeps no connection; one that is come back to starts anew
addEventListener("pagehide", stop);
addEventListener("pageshow", (e) => { if (e.persisted) load(); });
$("lang").value = LANG;
$("lang").addEventListener("change", () => { try { localStorage.setItem("nuah.console.lang", $("lang").value); } catch {} location.reload(); });

$("find").addEventListener("input", () => D && D.who && renderOps());
$("out").addEventListener("click", async () => { try { await call("auth.sign_out", {}); } catch {} load(); });
$("form").addEventListener("submit", async (e) => {
  e.preventDefault(); $("err").textContent = "";
  try { await call("auth.sign_in", { username: e.target.username.value, password: e.target.password.value }, { "X-Nuah-Session": "cookie" }); e.target.password.value = ""; await load(); }
  catch (x) { $("err").textContent = x.message || t("Sign-in failed"); }
});

// ---- accounts: shown when the auth plugin offers account management (auth.account.*) ----
async function accounts() {
  if (!allowed("auth.account.list")) return;
  let list = [];
  try { list = (await call("auth.account.list", {})).output.accounts; } catch (e) { $("accounts").textContent = say(e); return; }
  const act = (fn) => async () => { $("acct-err").textContent = ""; try { await fn(); } catch (e) { $("acct-err").textContent = say(e); } accounts(); };
  $("accounts").replaceChildren(h("table", {}, h("tbody", {}, list.map((a) => h("tr", { class: a.disabled ? "off" : "" },
    h("td", {}, h("strong", {}, "@" + a.username), a.display && a.display !== a.username ? " (" + a.display + ")" : ""),
    h("td", {}, (a.roles || []).map((r) => h("span", { class: "chip" }, r)), " "),
    h("td", {}, a.disabled ? h("span", { class: "chip warn" }, t("disabled")) : ""),
    h("td", { class: "actions" },
      h("button", { onclick: act(async () => { const v = await ask(t("Change the username of {0}", "@" + a.username), [{ name: "username", label: t("New username"), value: a.username, help: t("2 to 32 letters, numbers, dots, dashes or underscores.") }], t("Change")); if (v && v.username && v.username !== a.username) await call("auth.account.update", { subject: a.subject, username: v.username }); }) }, t("Username")), " ",
      h("button", { onclick: act(async () => { const v = await ask(t("Roles of {0}", "@" + a.username), [{ name: "roles", label: t("Roles, separated by commas"), value: (a.roles || []).join(", "), help: t("admin may manage accounts and the configuration; member is an ordinary person.") }], t("Save")); if (v) await call("auth.account.update", { subject: a.subject, roles: v.roles.split(",").map((x) => x.trim()).filter(Boolean) }); }) }, t("Roles")), " ",
      h("button", { onclick: act(async () => { const v = await ask(t("New password for {0}", "@" + a.username), [{ name: "password", label: t("Password"), type: "password", help: t("At least 8 characters.") }], t("Set password")); if (v && v.password) await call("auth.account.set_password", { subject: a.subject, password: v.password }); }) }, t("Password")), " ",
      h("button", { onclick: act(async () => { await call("auth.account.update", { subject: a.subject, disabled: !a.disabled }); }) }, a.disabled ? t("Enable") : t("Disable"))))))));
}
$("newacct").addEventListener("click", async () => {
  $("acct-err").textContent = "";
  const v = await ask(t("New account"), [{ name: "username", label: t("Username"), help: t("2 to 32 letters, numbers, dots, dashes or underscores.") }, { name: "password", label: t("Password"), type: "password", help: t("At least 8 characters.") }, { name: "roles", label: t("Roles, separated by commas"), value: "member" }], t("Create"));
  if (!v) return;
  try { await call("auth.account.create", { username: v.username, password: v.password, roles: v.roles.split(",").map((x) => x.trim()).filter(Boolean) }); } catch (e) { $("acct-err").textContent = say(e); }
  accounts();
});

// ---- plugins and settings: the identity file, when the operator let the console change it (capability shell) ----
let C = null;          // what the server sent: the catalog and the stored profile
let P = {};            // per plugin: { enabled, form }
let checkTimer = 0, checkSeq = 0, problems = [];
// The Core works out the class from the Manifest (ADR 0080); a console talking to an older Core has none and shows everything as platform.
const classOf = (p) => (p.class && p.class.class) || "platform";
const entryOf = (id) => (C.profile.plugins || {})[id];

// ---- changes: every one is planned, shown, approved by a person and only then written ----
const RECOVERY = { reversible: t("can be taken back"), conditional: t("can be taken back under conditions"), forward_repair: t("can only be repaired"), restore_required: t("needs a restored copy"), compensatable: t("can be made up for"), irreversible: t("cannot be taken back"), unknown: t("not known"), not_affected: t("not affected") };
const RECOVERY_OF = { configuration: t("Settings"), implementation: t("Program"), schema: t("Stored data format"), information: t("What people made"), external_effects: t("Work done elsewhere") };
function whatItDoes(plan) {
  const i = plan.impact, line = (label, items) => items.length ? h("div", {}, h("strong", {}, label + ": "), items.join(", ")) : null;
  return h("div", { class: "impact" },
    plan.problems.length ? h("div", { class: "err" }, plan.problems.map((p) => h("div", { dir: "auto" }, p.message))) : null,
    plan.why.map((w) => h("div", { class: "muted", dir: "auto" }, w)),
    line(t("Switched on"), i.switched_on), line(t("Switched off"), i.switched_off),
    line(t("May newly"), i.grants.flatMap((g) => g.added.map((a) => nameOf(g.plugin) + ": " + a))), line(t("May no longer"), i.grants.flatMap((g) => g.removed.map((a) => nameOf(g.plugin) + ": " + a))),
    line(t("Stops working"), i.operations_lost), line(t("Filled by"), i.providers.map((p) => p.key + ": " + (p.before || t("no plugin")) + (RTL ? " ← " : " → ") + (p.after || t("no plugin")))),
    plan.simulation ? h("div", {}, h("strong", {}, t("Tried out:"), " "), plan.simulation.passed ? t("everything that was tried held") : t("something that was tried did not hold")) : null,
    line(t("Differs from what was reviewed"), plan.accepts.map((p) => p.message)),
    line(t("Other changes"), i.differences.map((d) => (d.plugin ? nameOf(d.plugin) + " " : d.choice + " ") + d.key + (d.secret ? " " + t("(secret)") : ""))),
    h("div", {}, h("strong", {}, t("Going back:"), " "), i.recovery.filter((r) => r.is !== "not_affected").map((r) => h("div", { class: "muted" }, RECOVERY_OF[r.of] + ": " + RECOVERY[r.is] + ". ", h("bdi", {}, r.why)))),
    line(t("Not known"), i.unknowns), h("div", { class: "muted", dir: "auto" }, plan.activation.availability));
}
// Shows a plan, and on yes approves and applies it. False when it was not written.
async function carryOut(plan, title, node) {
  if (!plan.ready) { await review(t("This cannot be saved"), whatItDoes(plan), t("Close")); return false; }
  if (!(await review(title, h("div", {}, node || null, whatItDoes(plan)), t("Save")))) return false;
  await call("console.change.approve", { plan: plan.plan });
  await call("console.change.apply", { plan: plan.plan });
  return true;
}
const when = (ms) => ms ? new Date(ms).toLocaleString(LANG) : "";
const SOURCE = { plan: t("Changed"), setup: t("Set up"), file: t("The file was edited by hand"), release: t("New version of the program"), recovery: t("Went back") };
async function historyTab() {
  const err = $("history-err"); err.textContent = "";
  let s, past; try { [s, past] = await Promise.all([call("console.status", {}), call("console.history", {})]); s = s.output; past = past.output; } catch (e) { err.textContent = say(e); return; }
  const cardOf = (label, value, note) => h("div", { class: "stat" }, h("span", {}, label), h("b", {}, value), note ? h("span", {}, note) : null);
  $("history-now").replaceChildren(
    cardOf(t("Chosen"), t("Version {0}", s.chosen.revision), s.chosen.edited_by_hand ? t("The file was edited by hand since") : when(s.chosen.at)),
    cardOf(t("Fits together"), s.resolved.problems.length ? t("{0} problems", s.resolved.problems.length) : t("Yes"), s.resolved.problems.map((p) => p.message).join(" ")),
    cardOf(t("Running"), t("Version {0}", s.observed.revision ?? "?"), s.waiting_for_restart ? t("Waiting for a restart") : t("Start {0}", s.observed.generation)));
  const act = async (fn) => { err.textContent = ""; try { if (await fn()) { $("restartbar").hidden = false; $("restartbar").className = "banner ok"; $("restart-msg").textContent = t("Saved. The change takes effect when the instance restarts."); go("config"); return; } } catch (e) { err.textContent = say(e); } };
  $("plans").replaceChildren(...(s.plans.length ? [h("h2", {}, t("Planned, not written"))] : []), ...s.plans.map((p) => h("div", { class: "plugin" }, h("div", { class: "head" }, h("span", { class: "name" }, p.initiator.display || p.initiator.subject), h("span", { class: "chip" }, p.out_of_date.length ? t("out of date") : p.approved ? t("approved") : t("waiting for approval"))), h("div", { class: "desc" }, when(p.at) + (p.out_of_date.length ? ". " + p.out_of_date.join("; ") : "")),
    p.out_of_date.length ? null : h("button", { onclick: () => act(async () => carryOut((await call("console.change.show", { plan: p.plan })).output, t("Save this change?"))) }, t("Look at it")))));
  $("revisions").replaceChildren(...past.revisions.map((r) => h("div", { class: "plugin" }, h("div", { class: "head" }, h("span", { class: "name" }, t("Version {0}", r.revision)), h("span", { class: "chip" }, r.revision === 1 && r.source === "file" ? t("As first found") : SOURCE[r.source] || r.source), r.revision === s.chosen.revision ? h("span", { class: "chip" }, t("chosen now")) : null),
    h("div", { class: "desc" }, when(r.at) + ", " + (r.initiator.display || r.initiator.subject) + (r.approved && r.approved.by.subject !== r.initiator.subject ? t(", approved by {0}", r.approved.by.display || r.approved.by.subject) : "") + (r.why.length ? ". " + r.why.join(". ") : "")),
    r.revision === s.chosen.revision || !allowed("console.change.plan") ? null : h("button", { onclick: () => act(async () => carryOut((await call("console.change.plan", { go_back: r.revision })).output, t("Go back to version {0}?", r.revision))) }, t("Go back to this")),
    r.revision === s.chosen.revision || !allowed("console.compare") ? null : h("button", { onclick: () => differs(r.revision).catch((e) => (err.textContent = say(e))) }, t("What differs from now")))));
}

// ---- sign-in (ADR 0085): how people sign in. Every plugin that fills `auth` is a way, shown as its own Manifest describes it, so a new
// one fits in by itself; what the Console adds about it follows from what the plugin declares. ----
const firstAccount = (p) => !!((((p.settings_schema || {}).properties || {}).accounts || {})["x-first-account"]);
const closeOnly = (p) => p.safe_reach === "this-computer";
/** The ways to sign in: those with accounts first (the ones to recommend), those that are safe only where nobody else can reach them last. */
const signInWays = (plugins) => {
  const rank = (p) => (firstAccount(p) ? 0 : closeOnly(p) ? 2 : 1);
  return plugins.filter((p) => p.fills === "auth").sort((a, b) => rank(a) - rank(b) || a.id.localeCompare(b.id));
};
async function authTab() {
  const box = $("auth"); box.textContent = "";
  let state; try { state = (await call("console.profile.get", {})).output; } catch (e) { box.textContent = say(e); return; }
  const on = (id) => !!(state.profile.plugins && state.profile.plugins[id] && state.profile.plugins[id].enabled);
  const options = signInWays(state.plugins);
  // without accounts everybody is one and the same person, the Owner: what they made goes to the first account
  const wasOpen = options.some((p) => on(p.id) && !firstAccount(p)) && !!D.who && D.who.subject === "owner";
  box.append(h("p", {}, wasOpen ? t("This instance has no sign-in: whoever can reach it is the Owner. Choose how people should sign in.") : t("Choose how people sign in. Everything people made stays theirs.")));
  if (wasOpen) box.append(h("p", { class: "muted" }, t("When you switch to accounts, you make the first administrator now. That account becomes the Owner: all the pages, projects and shares made so far stay theirs.")));
  for (const p of options) {
    // the texts of the ways that come with Nuah have an Arabic; another plugin's stand as it wrote them
    const title = p.name ? t(p.name) : nameOf(p.id);
    const form = firstAccount(p) && !on(p.id) ? h("form", { class: "grid" },
      h("label", {}, t("Username"), h("input", { name: "username", required: true, autocomplete: "username", autocapitalize: "none", spellcheck: false })),
      h("label", {}, t("Your password (8 characters or more)"), h("input", { name: "password", type: "password", required: true, minlength: 8, autocomplete: "new-password" })),
      h("button", { class: "primary", type: "submit" }, t("Switch to: {0}", title))) : (on(p.id) ? null : h("form", {}, h("button", { class: "primary", type: "submit" }, t("Switch to: {0}", title))));
    if (form) form.addEventListener("submit", async (e) => {
      e.preventDefault(); $("auth-err").textContent = "";
      const f = new FormData(form), input = { plugin: p.id };
      if (f.get("username")) { input.username = String(f.get("username")); input.password = String(f.get("password")); }
      try {
        const out = (await call("console.auth.switch", input)).output;
        if (!(await carryOut(out, t("Switch to: {0}", title)))) return;
        $("auth-done").hidden = false;
        $("auth-msg").textContent = out.adopts_owner ? t("Saved. Restart to use it, then sign in as {0}. Everything the Owner made is yours.", "@" + input.username) : t("Saved. Restart to use it.");
      } catch (x) { $("auth-err").textContent = say(x); }
    });
    box.append(h("div", { class: "plugin" + (on(p.id) ? " on" : "") }, h("div", { class: "head" }, h("span", { class: "name", dir: "auto" }, title), on(p.id) ? h("span", { class: "chip" }, t("in use")) : null),
      p.description ? h("div", { class: "desc", dir: "auto" }, t(p.description)) : null,
      firstAccount(p) ? h("div", { class: "desc" }, t("You can add more people, give roles, and share safely. Recommended before sharing anything with the world.")) : null,
      closeOnly(p) ? h("div", { class: "desc" }, t("Fine for one person on a private computer or network. Anyone who can reach the address can read, change and delete everything.")) : null, form));
  }
}
$("auth-restart").addEventListener("click", async () => {
  const btn = $("auth-restart"); btn.disabled = true;
  try { await call("console.restart", {}); } catch (e) { $("auth-msg").textContent = say(e); btn.disabled = false; return; }
  $("auth-msg").textContent = t("Restarting...");
  for (let i = 0; i < 60; i++) {
    await new Promise((r) => setTimeout(r, 500));
    try { if ((await fetch("/healthz", { cache: "no-store" })).ok && i > 1) { location.reload(); return; } } catch {}
  }
  $("auth-msg").textContent = t("The instance did not come back. Check its log. On the machine, the command {0} goes back to the last version that worked.", "recover --yes"); btn.disabled = false;
});

async function config(again) {
  if (!allowed("console.profile.get")) return;
  // what was typed stays while another tab is looked at
  if (C && !again && dirty()) { drawConfig(); return; }
  $("restartbar").hidden = true;
  try { C = (await call("console.profile.get", {})).output; } catch (e) { $("config").textContent = say(e); return; }
  C.saved = structuredClone(C.profile);
  $("config-notice").hidden = !C.notice; $("config-notice").textContent = C.notice || "";
  $("config-path").textContent = t("Saved in {0}. Changes take effect after a restart.", C.path) + (C.load_error ? " " + t("It could not be read: {0}", C.load_error) : "");
  P = {};
  for (const p of C.plugins) { const e = entryOf(p.id); P[p.id] = { enabled: !!(e && e.enabled), form: null, settings: e && e.settings }; }
  problems = C.problems || [];
  drawConfig();
}

function schemaHasFields(p) { return p.settings_schema && p.settings_schema.properties && Object.keys(p.settings_schema.properties).length; }

function draft() {
  const out = structuredClone(C.profile); out.plugins = {};
  for (const p of C.plugins) {
    const st = P[p.id], orig = entryOf(p.id) || {};
    const settings = st.form ? st.form.get() : st.settings;
    const grants = new Set(orig.grants || []);
    // the exact grants, once the plugin they touch is on too; what is optional stays the operator's own choice
    if (st.enabled) for (const a of (p.asks || [])) if (!a.optional && (!a.of || (P[a.of] && P[a.of].enabled))) grants.add(a.grant);
    const e = { enabled: st.enabled };
    if (grants.size) e.grants = [...grants];
    if (settings && Object.keys(settings).length) e.settings = settings;
    if (st.enabled || e.grants || e.settings) out.plugins[p.id] = e;
  }
  for (const [port, id] of Object.entries(out.bindings || {})) if (!P[id] || !P[id].enabled) delete out.bindings[port];
  return out;
}
const same = (a, b) => JSON.stringify(a) === JSON.stringify(b);
function changes() {
  if (!C) return [];
  const d = draft(), list = [];
  for (const p of C.plugins) {
    const was = entryOf(p.id), now = d.plugins[p.id];
    const wasOn = !!(was && was.enabled), nowOn = !!(now && now.enabled);
    if (wasOn !== nowOn) list.push({ id: p.id, what: nowOn ? t("switched on") : t("switched off"), before: was, after: now });
    else if (!same(was && was.settings, now && now.settings)) list.push({ id: p.id, what: t("settings changed"), before: was && was.settings, after: now && now.settings });
  }
  for (const [k, what] of [["bindings", t("which plugin fills a Port")], ["imports", t("which plugin serves another")], ["limits", t("limits")], ["points", t("what happens at extension points")], ["hook_order", t("the order of Hooks")]])
    if (!same(C.saved[k] || {}, d[k] || {})) list.push({ id: "(choices)", what: t("{0}: changed", what), before: C.saved[k], after: d[k] });
  return list;
}
const dirty = () => changes().length > 0;
const formErrors = () => C.plugins.filter((p) => P[p.id].enabled && P[p.id].form && P[p.id].form.error()).map((p) => p.id + ": " + P[p.id].form.error());

function choices() {
  const out = {}, ports = new Set(C.core_ports || []);
  for (const p of C.plugins) for (const d of p.defines || []) if (d.policy === "single") ports.add(d.name);
  for (const port of ports) {
    const who = C.plugins.filter((p) => P[p.id].enabled && (p.fills === port || (p.provides || []).includes(port))).map((p) => p.id);
    if (who.length > 1) out[port] = who;
  }
  return out;
}

// ---- choices that belong to no single plugin ----
const FAIL = { stop: t("Stop the work and say why"), report: t("Go on, and tell who asked"), skip: t("Go on, and only log it") };
function put(k, name, value) {
  const all = { ...(C.profile[k] || {}) };
  if (value == null || (typeof value === "object" && !Object.keys(value).length)) delete all[name]; else all[name] = value;
  if (Object.keys(all).length || C.saved[k]) C.profile[k] = all; else delete C.profile[k];
  touch();
}
function moreChoices(d) {
  const out = [], on = C.plugins.filter((p) => P[p.id].enabled), running = new Set(on.map((p) => p.id));
  const line = (id, text, input, help) => h("div", { class: "field" }, h("label", { for: id }, text), Object.assign(input, { id }), help ? h("div", { class: "help", dir: "auto" }, help) : null);
  const usual = C.limits, l = { ...usual, ...(d.limits || {}), transaction: { ...usual.transaction, ...((d.limits || {}).transaction || {}) } };
  const limit = (group, unit, text, help) => {
    const now = (l[group] || {})[unit];
    const input = h("input", { type: "number", min: "1", step: "1", value: now ?? "", placeholder: t("no end") });
    input.addEventListener("change", () => put("limits", group, { ...((C.profile.limits || {})[group] || {}), [unit]: input.value === "" ? null : Number(input.value) }));
    return line(`limit-${group}-${unit}`, text, input, help);
  };
  const size = h("input", { type: "number", min: "1", step: "1", value: l.output_bytes ?? "", placeholder: String(usual.output_bytes) });
  size.addEventListener("change", () => put("limits", "output_bytes", size.value === "" ? null : Number(size.value)));
  out.push(h("h3", {}, t("The most one call may take")), h("div", { class: "settings" }, limit("transaction", "ms", t("Work inside the instance, in milliseconds")), limit("transaction", "calls", t("Calls made inside it")), limit("outbound", "ms", t("Work that reaches outside, in milliseconds"), t("Empty means no end.")), limit("outbound", "calls", t("Calls made inside that")), line("limit-size", t("Size of an answer, in bytes"), size)));
  const imports = on.flatMap((p) => Object.entries(p.imports || {}).map(([alias, i]) => ({ p, alias, i, fits: i.fits.filter((id) => running.has(id)), now: ((d.imports || {})[p.id] || {})[alias] || [] }))).filter((x) => x.fits.length > 1 || x.now.length);
  if (imports.length) out.push(h("h3", {}, t("Which plugin serves another")), h("div", { class: "settings" }, imports.map(({ p, alias, i, fits, now }) => {
    const all = [...new Set([...now, ...fits])];
    const sel = h("select", {}, h("option", { value: "" }, fits.length > 1 ? t("(choose)") : t("(the only one that fits)")), all.map((id) => h("option", { value: id, selected: now[0] === id }, id + (fits.includes(id) ? "" : " " + t("(not running)")))));
    // what already belongs to the other one stays with it: it is kept behind the new first choice
    sel.addEventListener("change", () => put("imports", p.id, Object.fromEntries(Object.entries({ ...((C.profile.imports || {})[p.id] || {}), [alias]: sel.value ? [sel.value, ...now.filter((x) => x !== sel.value)] : null }).filter(([, v]) => v))));
    return line(`import-${p.id}-${alias}`, t("{0} gets {1} from", nameOf(p.id), alias), sel, t("New work goes there. What already belongs to another stays with it.") + (i.optional ? " " + t("It also works without.") : ""));
  })));
  const points = on.flatMap((p) => (p.defines || []).map((x) => ({ ...x, from: on.filter((q) => (q.provides || []).includes(x.name)).map((q) => q.id), now: (d.points || {})[x.name] || {} }))).filter((x) => (x.may || []).length || x.from.length || (x.now.needs || []).length);
  if (points.length) out.push(h("h3", {}, t("Where plugins ask others")), h("div", { class: "settings" }, points.map((x) => {
    const set = (more) => { const v = { ...((C.profile.points || {})[x.name] || {}), ...more }; for (const k of Object.keys(v)) if (v[k] == null || !v[k].length) delete v[k]; put("points", x.name, v); };
    const modes = [...new Set([...(x.may || []), x.on_failure])], sel = h("select", {}, h("option", { value: "" }, t("As its owner says: {0}", FAIL[x.on_failure])), modes.map((m) => h("option", { value: m, selected: x.now.on_failure === m }, FAIL[m] || m)));
    sel.addEventListener("change", () => set({ on_failure: sel.value || null }));
    const needs = new Set(x.now.needs || []);
    return h("div", {}, line("point-" + x.name, t("{0}: when one that is asked fails", x.name), sel, x.description), [...new Set([...x.from, ...needs])].map((id) => h("label", { class: "inline" }, h("input", { type: "checkbox", checked: needs.has(id), onchange: (e) => { if (e.target.checked) needs.add(id); else needs.delete(id); set({ needs: [...needs] }); } }), " " + t("Must not work without {0}", id))));
  })));
  const order = { ...(d.hook_order || {}) };
  for (const x of problems) if (x.code === "hook_conflict") order[x.details.operation] = [...new Set([...(order[x.details.operation] || []), ...x.plugins])];
  if (Object.keys(order).length) out.push(h("h3", {}, t("Who comes first")), ...Object.entries(order).map(([op, list]) => {
    const move = (n, by) => { const next = [...list]; next.splice(n + by, 0, ...next.splice(n, 1)); put("hook_order", op, next); $("more").replaceChildren(...moreChoices(draft())); const b = document.querySelector(`[data-order="${CSS.escape(op)} ${n + by}"]`); if (b) b.focus(); };
    const chosen = !!(d.hook_order || {})[op];
    return h("div", { class: "settings" }, h("div", {}, h("code", {}, op), chosen ? "" : " " + t("needs an order")), h("ol", {}, list.map((id, n) => h("li", {}, h("bdi", {}, id), " ", n ? h("button", { "data-order": `${op} ${n}`, "aria-label": t("Move {0} up", id), onclick: () => move(n, -1) }, t("Up")) : h("button", { "data-order": `${op} 0`, "aria-label": t("Move {0} down", id), onclick: () => move(0, 1) }, t("Down"))))), chosen ? null : h("button", { onclick: () => { put("hook_order", op, list); drawConfig(); } }, t("Use this order")));
  }));
  return out;
}

function drawConfig() {
  const q = $("config-find").value.trim().toLowerCase(), onlyOn = $("config-active").checked, kind = $("config-class").value;
  // Never rebuild the cards under someone who is typing in one of them.
  const keepFocus = document.activeElement && $("config").contains(document.activeElement) && /^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement.tagName);
  const ch = choices(), d = draft();
  $("bindings").replaceChildren(...(Object.keys(ch).length ? [h("h2", {}, t("Where several plugins could do the job, pick one"))] : []), ...Object.entries(ch).map(([port, who]) => {
    const sel = h("select", { "aria-label": t("Plugin for {0}", port) }, h("option", { value: "" }, t("(choose)")), who.map((id) => h("option", { value: id, ...((d.bindings || {})[port] === id ? { selected: true } : {}) }, id)));
    sel.addEventListener("change", () => { C.profile.bindings = { ...(C.profile.bindings || {}) }; if (sel.value) C.profile.bindings[port] = sel.value; else delete C.profile.bindings[port]; touch(); });
    return h("div", { class: "toolbar" }, h("code", {}, port), sel);
  }));
  if (!$("more").contains(document.activeElement)) $("more").replaceChildren(...moreChoices(d));
  if (!keepFocus) {
    const groups = new Map();
    for (const p of C.plugins) {
      if (q && !(p.id + " " + (p.name || "") + " " + (p.description || "")).toLowerCase().includes(q)) continue;
      if (onlyOn && !P[p.id].enabled) continue;
      const cls = classOf(p);
      if (kind !== "all" && cls !== kind) continue;
      const s = p.scope || scopeOf(p.id), key = cls + "/" + s; (groups.get(key) || groups.set(key, []).get(key)).push(p);
    }
    // The line the operator draws (ADR 0080): platform plugins first, then the features an Owner may also switch from the product.
    const order = (key) => (key.startsWith("platform/") ? 0 : 1);
    const heads = { platform: t("Platform: makes the system run, for the operator"), feature: t("Features: what people see and do, also switchable from the product's settings") };
    let last = "";
    const out = [];
    for (const [key, list] of [...groups].sort((a, b) => order(a[0]) - order(b[0]) || a[0].localeCompare(b[0]))) {
      const cls = key.split("/")[0];
      if (cls !== last) { out.push(h("h2", { class: "class-head" }, heads[cls])); last = cls; }
      out.push(h("div", { class: "scope" }, h("h3", {}, h("bdi", {}, "@" + key.split("/")[1])), list.map(card)));
    }
    $("config").replaceChildren(...out);
  } else for (const el of $("config").querySelectorAll(".plugin")) markCard(el);
  bar();
}
function markCard(el) {
  const id = el.dataset.id, p = C.plugins.find((x) => x.id === id), mine = problems.filter((x) => x.plugins.includes(id));
  const ch = changes().some((c) => c.id === id);
  el.classList.toggle("on", P[id].enabled); el.classList.toggle("changed", ch); el.classList.toggle("bad", mine.length > 0);
  el.querySelector(".msgs").replaceChildren(...mine.map((x) => h("div", { class: "msg", dir: "auto" }, x.message)));
}
function card(p) {
  const st = P[p.id], needs = [
    ...(p.fills ? [t("fills {0}", p.fills)] : []), ...(p.provides || []).map((x) => t("provides {0}", x)), ...(p.defines || []).map((x) => t("defines {0}", x.name)),
    ...[...(p.requires.plugins || []), ...(p.requires.extension_points || [])].map((x) => t("needs {0}", x)), ...(p.asks || []).map((a) => t("may {0}", a.grant)), ...(p.requires.ports || []).map((x) => t("uses {0}", x))];
  const sw = h("input", { type: "checkbox", id: "sw-" + p.id, "aria-label": t("Switch {0} on", p.id) });
  sw.checked = st.enabled;
  sw.addEventListener("change", () => { st.enabled = sw.checked; if (st.enabled && schemaHasFields(p) && !st.form) st.form = SettingsForm.build(p.settings_schema, st.settings, touch); draw(); touch(true); });
  let body = null;
  const draw = () => { body.replaceChildren(); if (st.enabled && (schemaHasFields(p) || st.settings)) { if (!st.form) st.form = SettingsForm.build(p.settings_schema || {}, st.settings, touch); body.append(st.form.el); } };
  body = h("div", {});
  const el = h("div", { class: "plugin", "data-id": p.id },
    h("div", { class: "head" }, h("label", { class: "switch" }, sw, h("i", {})), h("span", { class: "name" }, nameOf(p.id)), h("span", { class: "chip " + classOf(p), title: (p.class && p.class.reasons || []).join("; ") || t("Only adds what people see and do") }, classOf(p) === "platform" ? t("platform") : t("feature")), h("span", { class: "chip" }, p.kind + " " + p.version), p.quality && p.quality !== "reference" ? h("span", { class: "chip" }, p.quality) : null,
      (entryOf(p.id) || {}).enabled && allowed("console.change.preview") ? h("button", { class: "link small", onclick: async () => { try { await review(t("Without {0}", p.id), whatItDoes((await call("console.change.preview", { without: p.id })).output), t("Close")); } catch (e) { await review(t("Without {0}", p.id), h("p", { class: "err" }, say(e)), t("Close")); } } }, t("What if it were off?")) : null),
    p.description ? h("div", { class: "desc", dir: "auto" }, p.description) : null, needs.length ? h("div", { class: "needs" }, needs.join(" · ")) : null,
    h("div", { class: "msgs" }), body);
  draw(); markCard(el);
  return el;
}
function bar() {
  const list = changes(), errs = formErrors(), bad = problems.length || errs.length;
  $("savebar").hidden = !list.length;
  $("save-count").textContent = t("Unsaved changes ({0}): ", list.length) + list.map((c) => c.id === "(choices)" ? c.what : c.id).join(", ");
  $("save-problems").textContent = bad ? "  " + (errs[0] || problems[0].message) : "";
  $("config-save").disabled = !!bad;
}
function touch(redraw) {
  clearTimeout(checkTimer);
  checkTimer = setTimeout(verify, 250);
  if (redraw) drawConfig(); else { bar(); for (const el of $("config").querySelectorAll(".plugin")) markCard(el); }
}
async function verify() {
  const mine = ++checkSeq;
  try {
    const r = (await call("console.profile.check", { profile: draft() })).output;
    if (mine !== checkSeq) return;
    problems = r.problems || [];
  } catch (e) { problems = [{ code: "invalid", plugins: [], message: say(e) }]; }
  drawConfig();
}
$("config-find").addEventListener("input", () => C && drawConfig());
$("config-active").addEventListener("change", () => C && drawConfig());
$("config-class").addEventListener("change", () => C && drawConfig());
$("config-discard").addEventListener("click", () => { if (!dirty() || confirm(t("Throw away the changes you have not saved?"))) config(true); });
$("config-save").addEventListener("click", async () => {
  const list = changes();
  const node = h("div", {}, list.map((c) => h("div", {}, h("strong", {}, c.id), " ", h("span", { class: "muted" }, c.what), h("div", { class: "diff" }, t("before:") + " " + JSON.stringify(c.before ?? null, null, 1) + "\n" + t("after:") + " " + JSON.stringify(c.after ?? null, null, 1)))));
  try {
    const plan = (await call("console.change.plan", { profile: draft(), base: C.base })).output;
    if (!(await carryOut(plan, t("Save these changes?"), node))) return;
    $("restartbar").hidden = false; $("restart-msg").textContent = t("Saved. The change takes effect when the instance restarts."); $("restartbar").className = "banner ok";
    await config(true); $("restartbar").hidden = false;
  } catch (e) { $("restartbar").hidden = false; $("restartbar").className = "banner bad"; $("restart-msg").textContent = t("Not saved: {0}", say(e)); }
});
$("config-restart").addEventListener("click", async () => {
  const msg = $("restart-msg"), btn = $("config-restart");
  btn.disabled = true;
  try { await call("console.restart", {}); } catch (e) { msg.textContent = say(e); btn.disabled = false; return; }
  msg.textContent = t("Restarting...");
  for (let i = 0; i < 60; i++) {
    await new Promise((r) => setTimeout(r, 500));
    try { if ((await fetch("/healthz", { cache: "no-store" })).ok && i > 1) { location.reload(); return; } } catch {}
  }
  $("restartbar").className = "banner bad";
  msg.textContent = t("The instance did not come back. Check its log. On the machine, the command {0} goes back to the last version that worked.", "recover --yes");
  btn.disabled = false;
});
window.addEventListener("beforeunload", (e) => { if (C && dirty()) { e.preventDefault(); e.returnValue = ""; } });
