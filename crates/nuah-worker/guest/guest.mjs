// SPDX-License-Identifier: Apache-2.0
// Runs beside a plugin written for Node: reads the Host's messages, calls the plugin's functions, writes back what they say.
// A plugin exports `operations`, `before`, `after`, `listeners` and `providers`, each a map from a declared name to a function.
import { writeSync } from "node:fs";
import { registerHooks } from "node:module";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

/** Stop the work: nothing it wrote is kept. `reason` must be one the plugin declares, or null. */
export function refuse(category, reason, message) {
  throw Object.assign(new Error(message), { nuah: { category, reason: reason ?? null, message } });
}

// `import { refuse } from "nuah"` is this file, wherever the Host put it
registerHooks({ resolve: (name, ctx, next) => (name === "nuah" ? { url: import.meta.url, shortCircuit: true } : next(name, ctx)) });
// the protocol owns the standard output
for (const k of ["log", "info", "debug"]) console[k] = console.error;

const send = (m) => {
  const bytes = Buffer.from(JSON.stringify(m) + "\n");
  for (let at = 0; at < bytes.length; ) {
    try { at += writeSync(1, bytes, at); } catch (e) { if (e.code !== "EAGAIN") throw e; }
  }
};

const waiting = new Map();
let asked = 0;

/** What a plugin works through. Every method is a request to the Host, which checks it. */
class Tx {
  #id;
  constructor(id, context) { this.#id = id; Object.assign(this, context); }
  #ask(what, given) {
    const n = ++asked;
    send({ type: "ask", id: this.#id, n, do: what, with: given });
    return new Promise((done, failed) => waiting.set(n, { done, failed }));
  }
  get(collection, id) { return this.#ask("get", { collection, id }); }
  query(collection, { where, order, limit, offset } = {}) { return this.#ask("query", { collection, where, order, limit, offset }); }
  count(collection, where) { return this.#ask("count", { collection, where }); }
  create(collection, body) { return this.#ask("create", { collection, body }); }
  put(collection, id, body, expect = "any") { return this.#ask("put", { collection, id, body, expect }); }
  delete(collection, id) { return this.#ask("delete", { collection, id }); }
  emit(kind, audience, data) { return this.#ask("emit", { kind, audience, data }); }
  call(operation, input) { return this.#ask("call", { operation, input }); }
  import(alias, member, input) { return this.#ask("import", { alias, member, input }); }
  extension(point, input) { return this.#ask("extension", { point, input }); }
  callAsSelf(operation, input) { return this.#ask("call_as_self", { operation, input }); }
  fetch(request) { return this.#ask("fetch", request); }
  settings() { return this.#ask("settings", {}); }
  newId() { return this.#ask("new_id", {}); }
  log(level, key, fields = {}) { return this.#ask("log", { level, key, fields }); }
}

async function run(plugin, m) {
  const { id, kind, name, input, context } = m;
  const map = { operation: "operations", before: "before", after: "after", listener: "listeners", provider: "providers" }[kind];
  try {
    const output = await plugin[map][name](new Tx(id, context), input, m.output);
    send({ type: "result", id, output: output === undefined ? null : output });
  } catch (e) {
    if (!e?.nuah) console.error(e);
    send({ type: "failed", id, error: e?.nuah ?? { category: "internal", reason: null, message: "the plugin failed" } });
  }
}

// not awaited: the plugin imports this file, which must be done by then
async function main() {
  const plugin = await import(pathToFileURL(process.argv[2]).href);
  const maps = { operation: "operations", before: "before", after: "after", listener: "listeners", provider: "providers" };
  createInterface({ input: process.stdin, crlfDelay: Infinity }).on("line", (line) => {
    const m = JSON.parse(line);
    if (m.type === "hello") send({ type: "ready", protocol: 1, handlers: Object.entries(maps).flatMap(([k, v]) => Object.keys(plugin[v] ?? {}).map((n) => `${k}:${n}`)) });
    else if (m.type === "invoke") run(plugin, m);
    else if (m.type === "answer") {
      const w = waiting.get(m.n);
      waiting.delete(m.n);
      if (m.error) w?.failed(Object.assign(new Error(m.error.message), { nuah: m.error }));
      else w?.done(m.ok);
    }
  }).on("close", () => process.exit(0));
}
if (process.argv[2]) main().catch((e) => { console.error(e); process.exit(1); });
