// SPDX-License-Identifier: Apache-2.0
// Reads packages and decides whether they may run together. Nothing of a plugin runs for that. What this Host does not understand or does
// not offer is a refusal, with the same codes the Rust Core uses.
import { createHash } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { join, resolve as path } from "node:path";
import { canonical, read, unknown } from "./schema.mjs";
import { Worker } from "./worker.mjs";

export const OFFERS = ["managed_storage@1", "transactions@1"];
const problem = (code, plugins, message) => ({ code, plugins, message });

// What of a Manifest this Host acts on, and what it only passes on. Anything else is refused, never left out.
const KNOWN = ["manifest", "id", "publisher", "version", "name", "description", "runtime", "namespaces", "requires", "data", "permissions", "events", "operations", "contracts", "implements", "imports", "listeners"];
const OP = ["kind", "description", "permission", "signed_in", "public", "input", "output", "reasons", "effects", "limits"];

function odd(m) {
  const extra = (o, known) => Object.keys(o ?? {}).filter((k) => !known.includes(k));
  const out = extra(m, KNOWN);
  out.push(...extra(m.requires, ["plugins", "ports", "capabilities", "guarantees"]).map((k) => `requires.${k}`));
  for (const [n, o] of Object.entries(m.operations ?? {})) {
    out.push(...extra(o, OP).map((k) => `${n}: ${k}`), ...extra(o.limits, ["ms"]).map((k) => `${n}: limits.${k}`));
    if (!["query", "command"].includes(o.kind)) out.push(`${n}: kind ${o.kind}`);
    if (!(o.permission || o.signed_in || o.public)) out.push(`${n}: who may call it`);
    for (const k of ["input", "output"]) { const w = o[k] && unknown(o[k]); if (w) out.push(`${n}: ${k}: ${w}`); }
  }
  for (const [n, s] of Object.entries(m.data?.schema?.collections ?? {})) { const w = unknown(s); if (w) out.push(`${n}: ${w}`); }
  for (const [n, i] of Object.entries(m.imports ?? {})) out.push(...extra(i, ["contract", "version", "operations"]).map((k) => `import ${n}: ${k}`));
  for (const c of m.requires?.capabilities ?? []) if (c !== "emit") out.push(`capability ${c}`);
  return out;
}

function guarantees(m) {
  const out = new Set(m.requires?.guarantees ?? []);
  if (Object.values(m.operations ?? {}).some((o) => o.kind === "command")) out.add("transactions@1");
  if (m.listeners?.length) out.add("durable_delivery@1");
  if (Object.keys(m.data?.schema?.collections ?? {}).length) out.add("managed_storage@1");
  return [...out];
}

/** `^1`, `^1.2` or `^1.2.3`: the same first number and nothing older. */
function fits(range, version) {
  if (!/^\^[1-9]\d*(\.\d+){0,2}$/.test(range)) return false;
  const [a, b] = [range.slice(1), version].map((v) => v.split(".").map(Number));
  return a[0] === b[0] && ((b[1] ?? 0) - (a[1] ?? 0) || (b[2] ?? 0) - (a[2] ?? 0)) >= 0;
}

export function compose({ packages, grants = {}, settings = {}, trust, withhold = [] }) {
  const problems = [], plugins = new Map(), offers = OFFERS.filter((g) => !withhold.includes(g));
  const no = (...p) => problems.push(problem(...p));
  for (const dir of packages) {
    let m, w;
    try {
      m = read(readFileSync(join(dir, "plugin.json"), "utf8"));
      w = read(readFileSync(join(dir, "worker.json"), "utf8"));
    } catch (e) { no("bad_package", [], `${dir}: ${e.message}`); continue; }
    if (m.runtime !== "worker" || w.protocol !== 1 || !Worker.speaks(w.runtime)) { no("bad_package", [m.id], `${m.id} is not written for this Host`); continue; }
    const entry = path(dir, w.entry);
    if (!entry.startsWith(path(dir) + "/") || !existsSync(entry)) { no("bad_package", [m.id], `${m.id}: entry must be a file inside the package`); continue; }
    if (plugins.has(m.id)) no("duplicate_plugin", [m.id], `two plugins are called ${m.id}`);
    plugins.set(m.id, { id: m.id, m, worker: new Worker(m.id, entry, w.runtime), grants: grants[m.id] ?? [], settings: settings[m.id] ?? null, bound: {} });
  }
  const operations = new Map();
  for (const p of plugins.values()) {
    const { id, m } = p;
    const lacking = guarantees(m).filter((g) => !offers.includes(g));
    if (lacking.length) { no("unsupported_guarantee", [id], `${id} needs what this Host does not offer it: ${lacking.join(", ")}`); continue; }
    if (!trust) no("not_isolated", [id], `${id} cannot run: this Host does not isolate, and the operator does not trust it`);
    const strange = odd(m);
    if (strange.length) no("unsupported_declaration", [id], `${id} declares what this Host does not know: ${strange.join("; ")}`);
    for (const [name, o] of Object.entries(m.operations ?? {})) {
      if (!m.namespaces.some((ns) => name.startsWith(`${ns}.`)) || operations.has(name)) no("bad_operation", [id], `${id} may not call an operation ${name}`);
      operations.set(name, { ...o, name, plugin: p });
    }
  }
  const all = [...plugins.values()];
  for (const p of all) {
    const asks = new Set((p.m.requires?.capabilities ?? []));
    for (const [alias, want] of Object.entries(p.m.imports ?? {})) {
      const serving = all.flatMap((q) => (q === p ? [] : (q.m.implements ?? []).filter((i) => i.contract === want.contract && fits(want.version, i.version) && want.operations.every((o) => i.operations[o])).map((i) => ({ q, i }))));
      if (serving.length !== 1) { no(serving.length ? "import_choice" : "import_missing", [p.id], `${p.id} imports ${alias} (${want.contract}), and ${serving.length || "nobody"} can serve it`); continue; }
      const [{ q, i }] = serving;
      p.bound[alias] = Object.fromEntries(want.operations.map((o) => [o, i.operations[o]]));
      for (const o of want.operations) asks.add(`call:${q.id}:${i.operations[o]}`);
    }
    for (const a of asks) if (!p.grants.includes(a)) no("capability_not_granted", [p.id], `${p.id} needs ${a}, which was not granted`);
    for (const g of p.grants) if (!asks.has(g)) no("capability_not_requested", [p.id], `${p.id} was granted ${g}, which it does not ask for`);
  }
  for (const id of Object.keys(grants)) if (!plugins.has(id)) no("unknown_plugin", [id], `there is no ${id}`);
  const contract = createHash("sha256").update(canonical([...operations.values()].map(({ plugin, ...o }) => [plugin.id, o]))).digest("hex").slice(0, 16);
  return { problems, plugins: all, operations, contract, offers };
}
