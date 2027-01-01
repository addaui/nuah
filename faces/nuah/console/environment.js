// SPDX-License-Identifier: Apache-2.0
"use strict";

async function environmentTab() {
  if (!allowed("console.environment.list")) return;
  const box = $("environment");
  const subject = D.who?.subject;
  const current = () => TAB === "environment" && D?.who?.subject === subject;
  const status = h("div", { role: "status", class: "muted" }, t("Reading environment…"));
  box.replaceChildren(status);
  let entries, profile;
  try {
    const [listing, saved] = await Promise.all([
      call("console.environment.list", {}),
      allowed("console.profile.get") ? call("console.profile.get", {}).catch(() => null) : null,
    ]);
    entries = listing.output.items;
    profile = saved?.output?.profile;
  } catch (error) {
    if (current()) status.textContent = say(error);
    return;
  }
  if (!current()) return;
  box.replaceChildren(h("h2", {}, t("Environment")));
  if (!entries.length) {
    box.append(h("p", { class: "muted" }, t("No active plugins have declared environment settings.")));
    return;
  }
  async function update(entry, clear) {
    const accepted = clear
      ? await review(t("Clear saved credential"), h("p", {}, entry.variable), t("Clear"))
      : await ask(t("Save credential"), [{ name: "value", label: entry.variable, type: "password" }], t("Save"));
    if (!accepted || !current()) return;
    const input = { plugin: entry.plugin, key: entry.key };
    if (!clear && !accepted.value) return;
    if (!clear) input.value = accepted.value;
    if (!clear) accepted.value = "";
    $("dlg-body").replaceChildren();
    try {
      await call("console.environment.save", input);
      if (current()) await environmentTab();
    } catch (error) {
      if (current()) status.textContent = say(error);
    }
  }
  status.textContent = "";
  box.append(status, h("table", {}, h("thead", {}, h("tr", {},
    ["Variable", "Plugin", "Status", "Actions"].map((title) => h("th", { scope: "col" }, t(title))))),
  h("tbody", {}, entries.map((entry) => {
    const setting = profile?.plugins?.[entry.plugin]?.settings?.[entry.key];
    const source = entry.source === "vault" ? "Saved credential" : entry.source === "missing" ? "Missing" :
      setting?.$env ? "Host environment" : setting?.$file ? "Host file" : "Profile settings";
    const buttons = entry.writable && allowed("console.environment.save") ? [
      h("button", { type: "button", onclick: () => void update(entry, false) },
        t(entry.source === "vault" ? "Replace" : "Set credential")),
      entry.source === "vault" && h("button", { type: "button", onclick: () => void update(entry, true) }, t("Clear")),
    ] : [];
    return h("tr", {},
      h("td", {}, h("code", {}, entry.variable), h("div", { class: "muted" }, entry.label)),
      h("td", {}, entry.plugin_name),
      h("td", {}, t(source), h("div", { class: "muted" }, t(entry.required ? "Required" : "Optional"))),
      h("td", {}, buttons));
  }))));
}
