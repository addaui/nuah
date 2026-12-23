// SPDX-License-Identifier: Apache-2.0
// A second Host for Nuah plugins, written apart from the Rust Core, to show which promises are about Nuah and which about one program
// (doctrine RUNTIME-01, RUNTIME-05; ADR 0266, 0282). It uses Node's own library only.
//
//   node host.mjs --about      what it is and which guarantees it offers
//   node host.mjs              reads one line of JSON {packages, grants, settings, people, trust, withhold}, answers with one line
//                              {"port": n} or {"refused": [...]}, serves the Link on 127.0.0.1, and ends when its input closes
//
// It keeps the baseline, transactions and storage in memory. It has no durable delivery, isolation, Faces or installation, and refuses a
// plugin that needs them.
import { randomUUID } from "node:crypto";
import { createServer } from "node:http";
import { createInterface } from "node:readline";
import { internal, Refusal, Store } from "./data.mjs";
import { compose, OFFERS } from "./plugins.mjs";
import { canonical, read, wrong } from "./schema.mjs";

const ABOUT = {
  name: "nuah on node", version: "0.1.0", guarantees: OFFERS,
  gaps: ["plugins ran as ordinary processes the operator trusts, without isolation", "data was kept in memory and is gone with the process"],
};
const STATUS = { invalid: 400, unauthenticated: 401, denied: 403, not_found: 404, conflict: 409, incompatible: 426, internal: 500, unsupported: 501 };
const DEPTH = 8, LIMIT_MS = 30_000, BODY = 4 << 20;

class Host {
  store = new Store(); events = []; done = new Map();
  constructor(composition, people) { Object.assign(this, composition); this.people = people; }

  async call(op, input, { token, key, contract }) {
    if (contract && contract !== this.contract) throw new Refusal("incompatible", null, "this caller was made for a different contract");
    const o = this.operations.get(op);
    if (!o) throw new Refusal("not_found", null, `operation ${op} not found`);
    const who = token && Object.hasOwn(this.people, token) ? this.people[token] : null;
    if (!who && !o.public) throw new Refusal("unauthenticated", null, "sign in first");
    const call = { who: who ?? { subject: "", roles: [] }, request: randomUUID(), until: Date.now() + LIMIT_MS, depth: 0 };
    if (o.kind === "query") return { output: await this.execute(this.store.read(), o, input, call), replayed: false };
    const mine = key && !o.public ? canonical([call.who.subject, op, key]) : null;
    return this.store.write(async (tx) => {
      if (mine) {
        // the right to call comes first, so a result is not given again to someone who lost it
        this.admit(o, input, call.who);
        const before = this.done.get(mine);
        if (before && before.input !== canonical(input)) throw new Refusal("conflict", "kernel.idempotency_key_reused", "this key was used with different input");
        if (before) return { output: before.output, replayed: true };
      }
      const events = (call.events = []);
      const output = await this.execute(tx, o, input, call);
      if (mine) this.done.set(mine, { input: canonical(input), output });
      this.events.push(...events);
      return { output, replayed: false };
    });
  }

  admit(o, input, who) {
    const bad = wrong(o.input, input);
    if (bad) throw new Refusal("invalid", null, bad.join(": "));
    if (o.public) return;
    if (!who.subject) throw new Refusal("unauthenticated", null, "sign in first");
    const roles = o.permission ? o.plugin.m.permissions?.[o.permission]?.default ?? [] : null;
    if (roles && !who.roles.some((r) => roles.includes(r))) throw new Refusal("denied", null, `not allowed: ${o.permission}`);
  }

  async execute(tx, o, input, call) {
    this.admit(o, input, call.who);
    const until = Math.min(call.until, o.limits?.ms ? Date.now() + o.limits.ms : Infinity);
    const inner = { ...call, until };
    const context = { subject: call.who.subject, now: Date.now(), request: call.request };
    const output = await o.plugin.worker.run(o.name, input, context, Object.keys(o.reasons ?? {}), until, (what, given) => this.ask(tx, o, inner, what, given));
    if (Date.now() > until) throw new Refusal("internal", "kernel.timeout", "the work took longer than it may");
    const bad = wrong(o.output, output, "output");
    if (bad) throw internal(`${o.name} returned the wrong shape: ${bad.join(": ")}`);
    return output;
  }

  async ask(tx, o, call, what, given) {
    const p = o.plugin, collections = p.m.data?.schema?.collections ?? {};
    const reads = o.kind === "query";
    const own = () => { if (!Object.hasOwn(collections, given.collection)) throw internal(`${p.id} may not use ${given.collection}`); return collections[given.collection].per_subject; };
    const writes = () => { if (reads) throw internal("a Query may not write"); return own(); };
    // whose a record is stands beside the body, where the plugin neither sees nor sets it
    const key = (personal, id) => { if (personal && !call.who.subject) throw new Refusal("unauthenticated", null, "sign in first"); return personal ? `${call.who.subject}\n${id}` : id; };
    const shown = (d) => d && { ...d, id: d.id.split("\n").at(-1) };
    switch (what) {
      case "get": return shown(tx.get(given.collection, key(own(), given.id)));
      case "query": case "count": {
        const personal = own(), mine = key(personal, "");
        const all = tx.query(given.collection, { ...given, limit: Infinity, offset: 0 }).items.filter((d) => !personal || d.id.startsWith(mine));
        if (what === "count") return all.length;
        const from = given.offset ?? 0, to = from + (given.limit ?? 200);
        return { items: all.slice(from, to).map(shown), next: to < all.length ? to : null };
      }
      case "create": case "put": {
        const personal = writes(), id = what === "create" ? randomUUID().replaceAll("-", "") : given.id;
        if (id.includes("\n")) throw internal("an id is one line");
        const bad = wrong(collections[given.collection], given.body, "body");
        if (bad) throw internal(`a document of ${given.collection} breaks its schema: ${bad.join(": ")}`);
        return shown(tx.put(given.collection, key(personal, id), p.id, given.body, what === "create" ? "absent" : given.expect, Date.now()));
      }
      case "delete": return tx.delete(given.collection, key(writes(), given.id), Date.now());
      case "emit": {
        if (reads) throw internal("a Query may not emit Events");
        const e = p.m.events?.[given.kind];
        if (!e || !p.grants.includes("emit")) throw new Refusal("denied", null, `${p.id} may not emit ${given.kind}`);
        const bad = wrong(e.data, given.data, "data");
        if (bad) throw internal(`event ${given.kind}: ${bad.join(": ")}`);
        call.events.push(given);
        return null;
      }
      case "import": {
        const at = Object.hasOwn(p.bound, given.alias) ? p.bound[given.alias] : null;
        if (!at) throw new Refusal("unsupported", "kernel.import_unavailable", `${p.id} has nothing connected as ${given.alias}`);
        if (!Object.hasOwn(at, given.member)) throw internal(`${p.id} did not import ${given.member} from ${given.alias}`);
        return this.nested(tx, o, call, at[given.member], given.input);
      }
      case "call": return this.nested(tx, o, call, given.operation, given.input);
      case "settings": return p.settings;
      case "new_id": return randomUUID().replaceAll("-", "");
      case "log": return null;
      default: throw new Refusal("invalid", null, `${what} cannot be asked for here`);
    }
  }

  /** Another Operation for the same person, in the same transaction, if this plugin was granted it. */
  nested(tx, from, call, name, input) {
    const o = this.operations.get(name);
    if (!o || (o.plugin !== from.plugin && !from.plugin.grants.includes(`call:${o.plugin.id}:${name}`))) throw new Refusal("denied", null, `${from.plugin.id} may not call ${name}`);
    if (call.depth >= DEPTH) throw internal("operations call each other too deeply");
    if (from.kind === "query" && o.kind === "command") throw internal("a Query may not call a Command");
    const sent = call.events?.length;
    return tx.part(() => this.execute(tx, o, input, { ...call, depth: call.depth + 1 })).catch((e) => { if (call.events) call.events.length = sent; throw e; });
  }
}

function answer(res, status, body) {
  const text = Buffer.from(JSON.stringify(body));
  res.writeHead(status, { "content-type": "application/json", "cache-control": "no-store", "content-length": text.length }).end(text);
}
const refused = (e) => {
  const known = e instanceof Refusal ? e : internal(String(e?.message));
  const inside = known.category === "internal"; // why this Host failed is not the caller's business
  return [STATUS[known.category], { ok: false, error: { category: known.category, ...(known.reason && !inside && { reason: known.reason }), key: inside ? "kernel.internal" : known.key, message: inside ? "Something went wrong on the server" : known.message } }];
};

function serve(host) {
  return createServer((req, res) => {
    const op = /^\/link\/call\/([a-z0-9._-]+)$/.exec(req.url)?.[1];
    if (req.url === "/link/describe") return answer(res, 200, { envelope: 1, contract: host.contract, guarantees: host.offers, operations: Object.fromEntries([...host.operations].filter(([, o]) => o.public).map(([n, o]) => [n, { kind: o.kind, input: o.input, output: o.output }])) });
    if (!op || req.method !== "POST") return answer(res, 404, { ok: false });
    // a page of another site must not call this Host with somebody's browser
    if (!/^(127\.0\.0\.1|localhost)(:\d+)?$/.test(req.headers.host ?? "") || !req.headers["x-nuah-face"]) return answer(res, 403, { ok: false });
    const parts = []; let size = 0;
    req.on("data", (b) => { size += b.length; if (size <= BODY) parts.push(b); });
    req.on("end", async () => {
      try {
        if (size > BODY) throw new Refusal("invalid", null, "the input is too large");
        let input = {};
        try { if (size) input = read(Buffer.concat(parts).toString("utf8")); } catch (e) { throw new Refusal("invalid", null, `body: is not valid JSON: ${e.message}`); }
        const token = /^Bearer (.+)$/.exec(req.headers.authorization ?? "")?.[1];
        const r = await host.call(op, input, { token, key: req.headers["idempotency-key"], contract: req.headers["x-nuah-contract"] });
        answer(res, 200, { ok: true, ...r });
      } catch (e) { answer(res, ...refused(e)); }
    });
  });
}

if (process.argv[2] === "--about") {
  console.log(JSON.stringify(ABOUT));
} else {
  const input = createInterface({ input: process.stdin });
  const order = JSON.parse(await new Promise((done) => input.once("line", done)));
  const composition = compose(order);
  const stop = (code) => { for (const p of composition.plugins) p.worker.stop(); process.exit(code); };
  input.on("close", () => stop(0));
  const say = (m) => new Promise((done) => process.stdout.write(JSON.stringify(m) + "\n", done));
  if (!composition.problems.length) {
    for (const p of composition.plugins) {
      const declared = Object.keys(p.m.operations ?? {}).map((o) => `operation:${o}`);
      await p.worker.prepare(declared).catch((e) => composition.problems.push({ code: "not_prepared", plugins: [p.id], message: `${p.id} cannot run: ${e.message}` }));
    }
  }
  if (composition.problems.length) { await say({ refused: composition.problems }); stop(1); }
  const server = serve(new Host(composition, order.people ?? {}));
  server.listen(0, "127.0.0.1", () => say({ port: server.address().port }));
}
