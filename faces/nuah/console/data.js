// SPDX-License-Identifier: Apache-2.0
"use strict";
// What is stored and who keeps it (the plugin @nuah/storage), and trying a change out before anybody approves it. The Core works out what
// may go and what is still needed, again at the moment of deleting; this page only shows it and asks.

// ---- storage ----
const SORT = { user_content: t("what people made"), shared: t("originals others point at"), configuration: t("configuration"), preferences: t("preferences"), derived: t("can be made again"), cache: t("cache"), operational: t("needed to work"), credentials: t("credentials"), audit: t("a record of what happened"), temporary: t("matters until a time") };
const COVERED = { complete: t("all declared"), not_stated: t("never stated"), rebuilding: t("being worked out") };
const number = (n) => Number(n).toLocaleString(LANG);
const counts = (of) => Object.entries(of || {}).map(([k, n]) => k + ": " + number(n)).join(", ");

function storageTab() {
  const err = $("storage-err");
  // one thing at a time, and then what is true now is read again
  const doing = (work) => async () => { err.textContent = ""; try { if ((await work()) === false) return; } catch (e) { err.textContent = say(e); return; } storageTab(); };
  const agreed = async (title, op) => review(title, effectText(D.operations[op].effects), t("Agree"));
  into($("storage-sets"), async () => {
    const sets = (await call("storage.datasets", {})).output.datasets;
    owners(sets);
    if (!sets.length) return h("p", { class: "muted" }, t("Nothing is stored yet."));
    const deeds = (d) => [
      allowed("storage.hold") && !d.on_hold ? h("button", { onclick: doing(async () => { const v = await ask(t("Why must {0} stay?", d.collection), [{ name: "reason", label: t("Reason") }], t("Keep it")); if (!v || !v.reason.trim()) return false; await call("storage.hold", { collection: d.collection, reason: v.reason.trim() }); }) }, t("Keep from being deleted")) : null,
      allowed("storage.cleanup.plan") && !d.on_hold && d.documents ? h("button", { onclick: doing(() => cleanUp(d)) }, t("Clean up…")) : null,
      allowed("storage.rule") && (d.automatic || ["derived", "cache", "temporary"].includes(d.lifecycle)) ? h("button", { onclick: doing(async () => { if (!d.automatic && !(await agreed(t("Clean by itself"), "storage.rule"))) return false; await call("storage.rule", { collection: d.collection, on: !d.automatic }); }) }, d.automatic ? t("Stop cleaning by itself") : t("Clean by itself")) : null,
      allowed("storage.lifecycle.accept") && d.asks_for ? h("button", { onclick: doing(async () => { if (!(await agreed(SORT[d.asks_for] || d.asks_for, "storage.lifecycle.accept"))) return false; await call("storage.lifecycle.accept", { collection: d.collection }); }) }, t("Agree to what it says now")) : null,
      allowed("storage.transfer.approve") && d.steward === "away" ? h("button", { onclick: doing(async () => { const v = await ask(t("Which plugin should look after it?"), [{ name: "to", label: t("Plugin id"), placeholder: "@scope/name" }], t("Agree")); if (!v || !v.to.trim()) return false; await call("storage.transfer.approve", { from: d.owner, to: v.to.trim() }); }) }, t("Give to another plugin…")) : null,
    ].filter(Boolean);
    return h("table", {}, h("thead", {}, h("tr", {}, [t("Collection"), t("Kept by"), t("Documents"), t("What it is"), t("References"), t("Actions")].map((x) => h("th", { scope: "col" }, x)))),
      h("tbody", {}, sets.map((d) => h("tr", {}, h("th", { scope: "row" }, h("bdi", {}, d.collection)), h("td", {}, h("bdi", {}, d.owner), " ", d.steward === "away" ? h("span", { class: "chip warn" }, t("away")) : null), h("td", {}, number(d.documents)),
        h("td", {}, SORT[d.lifecycle] || t("never said"), " ", d.on_hold ? h("span", { class: "chip warn" }, t("on hold")) : null, d.automatic ? h("span", { class: "chip" }, t("cleaned by itself")) : null, d.keep_days ? h("span", { class: "chip" }, t("kept {0} days", d.keep_days)) : null),
        h("td", {}, COVERED[d.coverage] || d.coverage), h("td", {}, h("div", { class: "deeds" }, deeds(d)))))));
  });
  into($("storage-holds"), async () => {
    const holds = (await call("storage.holds", {})).output.holds;
    return holds.length ? holds.map((x) => h("div", { class: "toolbar" }, h("strong", {}, h("bdi", {}, x.on)), h("span", { dir: "auto" }, x.reason), h("span", { class: "muted" }, t("by {0}, {1}", x.by, when(x.at))), allowed("storage.release") ? h("button", { onclick: doing(() => call("storage.release", { hold: x.hold })) }, t("Let go")) : null)) : h("p", { class: "muted" }, t("Nothing is on hold."));
  });
}
function owners(sets) {
  const pick = $("storage-owner"), was = pick.value, all = [...new Set(sets.map((d) => d.owner))].sort();
  pick.replaceChildren(...all.map((id) => h("option", { value: id }, id)));
  if (all.includes(was)) pick.value = was;
}
function removal() {
  const plugin = $("storage-owner").value; if (!plugin) return;
  into($("storage-gone"), async () => {
    const o = (await call("storage.removal", { plugin })).output;
    const line = (label, text) => text ? h("div", {}, h("strong", {}, label + ": "), h("bdi", {}, text)) : null;
    return h("div", { class: "impact" }, line(t("Stops working"), o.stops.join(", ")), line(t("Loses its data link"), o.loses.join(", ")), line(t("Its data that stays"), o.keeps.map((d) => d.collection + ": " + number(d.documents)).join(", ")),
      line(t("Others point here"), counts(o.points_here)), line(t("It points at others"), counts(o.points_to)), h("p", { class: "muted" }, t("Its data stays until you clean it up. Removing deletes nothing.")));
  });
}
// Always the plan first: what goes, what stays and why, and what nobody knows. False when nothing was deleted.
async function cleanUp(d) {
  const option = (value, text, on) => h("label", { class: "inline" }, h("input", { type: "radio", name: "what", value, checked: on }), " ", text);
  const unsure = h("input", { type: "checkbox" });
  const body = h("div", {}, option("disposable", t("What says itself that it no longer matters"), true), option("unused", t("Originals nothing keeps any more")), d.steward === "away" ? option("all", t("Everything it left behind")) : null, h("label", { class: "inline" }, unsure, " ", t("Go on where it is not known who else needs these")));
  if (!(await review(t("What to clean up in {0}", d.collection), body, t("Work it out")))) return false;
  const what = body.querySelector("input[name=what]:checked").value;
  const plan = (await call("storage.cleanup.plan", { what, ...(what === "all" ? { plugin: d.owner } : { collection: d.collection }), ...(unsure.checked ? { accept_unknown: true } : {}) })).output;
  const n = plan.candidates.length, rest = [counts(plan.stays) ? h("p", {}, t("Stays: {0}", counts(plan.stays))) : null, plan.unknown.length ? h("p", { class: "banner warn", dir: "auto" }, t("Not known: {0}", plan.unknown.join("; "))) : null];
  if (!n) { await review(t("What to clean up in {0}", d.collection), h("div", {}, h("p", {}, t("There is nothing to delete.")), rest), t("Close")); return false; }
  const shown = h("div", {}, h("p", {}, t("This would delete {0} documents, {1} bytes.", number(n), number(plan.bytes)), plan.more ? " " + t("There is more; this is the first part.") : ""), h("ul", { class: "edges scroll" }, plan.candidates.slice(0, 50).map((c) => h("li", {}, h("bdi", {}, c.collection + "/" + c.id)))), rest,
    h("p", { class: "banner bad" }, t("This cannot be taken back. A backup is the only way to get it back.")), h("p", { class: "muted" }, t("The plan holds until {0}.", when(plan.until))));
  if (!(await review(t("Delete these?"), shown, t("Delete for good")))) return false;
  const done = (await call("storage.cleanup.run", { plan: plan.id })).output;
  await review(t("Done."), h("p", {}, t("Deleted {0} documents, {1} bytes.", number(done.deleted), number(done.bytes))), t("Close"));
}
$("storage-look").addEventListener("click", removal);

// ---- trying a change out ----
const IS = { holds: t("holds"), holds_now: t("holds now"), regression: t("broken by the change"), fails: t("does not hold"), not_shown: t("not shown") };
const SEEN = { passed: t("passed"), failed: t("failed"), skipped: t("skipped"), unsupported: t("not offered here"), unavailable: t("could not be tried") };
const WAS = { blocked: t("blocked"), fake: t("a made-up answer"), replay: t("a recorded answer") };
let trying = false;
function simulateTab() {
  const pick = $("simulate-what"), was = pick.value;
  into($("simulate-rule"), async () => {
    if (!C) { C = (await call("console.profile.get", {})).output; C.saved = structuredClone(C.profile); P = {}; for (const p of C.plugins) { const e = entryOf(p.id); P[p.id] = { enabled: !!(e && e.enabled), form: null, settings: e && e.settings }; } }
    const past = allowed("console.history") ? (await call("console.history", {})).output.revisions : [];
    pick.replaceChildren(...(dirty() ? [h("option", { value: "draft" }, t("My unsaved changes"))] : []), ...C.plugins.filter((p) => (entryOf(p.id) || {}).enabled).map((p) => h("option", { value: "without " + p.id }, t("Switch off {0}", p.id))), ...past.slice(1, 20).map((r) => h("option", { value: "back " + r.revision }, t("Go back to version {0}", r.revision))));
    if ([...pick.options].some((o) => o.value === was)) pick.value = was;
    if (dirty() && !was) pick.value = "draft";
    const asks = (C.profile.changes || {}).simulated_with;
    return asks ? h("p", { class: "muted" }, t("This instance accepts only the reviewed cases with this digest: {0}", asks)) : [];
  });
}
async function tryOut() {
  const err = $("simulate-err"), out = $("simulate-out"), cases = $("simulate-cases").value, go = $("simulate-go"); err.textContent = "";
  if (!cases.trim()) { err.textContent = t("Write or choose the cases first."); $("simulate-cases").focus(); return; }
  const [kind, which] = $("simulate-what").value.split(" ");
  const change = kind === "draft" ? { profile: draft(), base: C.base } : kind === "back" ? { go_back: Number(which) } : { without: which };
  if (trying) return;
  trying = go.disabled = true; out.replaceChildren(h("p", { class: "banner", role: "status" }, t("Trying it out. This can take a minute or two…")));
  try { const r = (await call("console.change.simulate", { ...change, cases })).output; if (trying) out.replaceChildren(...outcome(r)); } catch (e) { out.replaceChildren(); err.textContent = say(e); }
  trying = go.disabled = false;
}
function outcome(r) {
  const far = r.outside.with_the_change;
  return [
    h("h2", { tabindex: "-1" }, t("Result")),
    h("p", { class: "banner " + (r.passed ? "ok" : "bad"), role: "status" }, r.passed ? t("Everything that was tried held.") : t("Something did not hold."), " ", t("A simulation is not proof that it will work on the real data.")),
    h("table", {}, h("thead", {}, h("tr", {}, [t("Case"), t("What must hold"), t("As it is"), t("With the change"), t("Result")].map((x) => h("th", { scope: "col" }, x)))),
      h("tbody", {}, r.scenarios.map((s) => h("tr", {}, h("th", { scope: "row" }, h("bdi", {}, s.id)), h("td", { dir: "auto" }, s.promise, s.why ? h("div", { class: "muted", dir: "auto" }, s.why) : null), h("td", {}, SEEN[s.now] || s.now), h("td", {}, SEEN[s.with_the_change] || s.with_the_change), h("td", {}, h("span", { class: "chip " + (["holds", "holds_now"].includes(s.is) ? "good" : "warn") }, IS[s.is] || s.is)))))),
    ...(far.length ? [h("h2", {}, t("What it tried to reach outside")), h("ul", { class: "edges" }, far.map((a) => h("li", {}, t("{0} during {1}", a.method + " " + a.to, a.during), " ", h("span", { class: "chip" }, WAS[a.was] || a.was))))] : []),
    h("h2", {}, t("This says nothing about")), h("ul", { class: "edges" }, r.says_nothing_about.map((g) => h("li", {}, h("bdi", {}, g)))),
    h("p", { class: "muted" }, t("The digest of these cases: {0}", r.cases)),
  ];
}
$("simulate-go").addEventListener("click", tryOut);
$("simulate-file").addEventListener("change", async (e) => { const f = e.target.files[0]; if (f) $("simulate-cases").value = await f.text(); });
$("config-try").addEventListener("click", () => { $("simulate-what").replaceChildren(); go("simulate"); });

load();
