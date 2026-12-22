// SPDX-License-Identifier: Apache-2.0
// Data in memory, with transactions. What was committed is never changed in place, so a reader keeps what it began with.
import { canonical } from "./schema.mjs";

export class Refusal extends Error {
  constructor(category, reason, message, key) {
    super(message);
    Object.assign(this, { category, reason: reason ?? null, key: key ?? reason ?? `kernel.${category}` });
  }
}
export const internal = (message) => new Refusal("internal", null, message);

export class Store {
  committed = new Map(); // "collection\nid" -> document
  #line = Promise.resolve();

  read() { return new Transaction(this.committed, false); }
  /** One writer at a time. What `work` wrote is kept only when it ends well. */
  write(work) {
    const mine = this.#line.then(async () => {
      const tx = new Transaction(this.committed, true);
      const out = await work(tx);
      this.committed = tx.documents;
      return out;
    });
    this.#line = mine.catch(() => {});
    return mine;
  }
}

const OPS = {
  eq: (a, b) => canonical(a) === canonical(b), ne: (a, b) => canonical(a) !== canonical(b), in: (a, b) => b.some((x) => OPS.eq(a, x)),
  lt: (a, b) => typeof a === typeof b && a < b, lte: (a, b) => typeof a === typeof b && a <= b,
  gt: (a, b) => typeof a === typeof b && a > b, gte: (a, b) => typeof a === typeof b && a >= b,
  has: (a, b) => Array.isArray(a) && a.some((x) => OPS.eq(x, b)),
};
const at = (body, field) => field.split(".").reduce((v, k) => (v && typeof v === "object" ? v[k] : undefined), body);
const order = (a, b) => (a === b ? 0 : a === undefined ? -1 : b === undefined ? 1 : a < b ? -1 : 1);

class Transaction {
  constructor(base, writes) { this.base = base; this.documents = base; this.writes = writes; }
  /** Undo what `work` wrote when it fails, and let the failure go on. */
  async part(work) {
    const before = this.documents;
    try { return await work(); } catch (e) { this.documents = before; throw e; }
  }
  get(collection, id) {
    const d = this.documents.get(`${collection}\n${id}`);
    return d && !d.deleted ? d : null;
  }
  put(collection, id, owner, body, expect, now) {
    if (!this.writes) throw internal("a Query may not write");
    const old = this.documents.get(`${collection}\n${id}`), live = old && !old.deleted ? old : null;
    if (expect === "absent" && live) throw new Refusal("conflict", "kernel.exists", "it exists already");
    if (typeof expect === "number" && live?.rev !== expect) throw new Refusal("conflict", "kernel.stale_revision", "it was changed since");
    return this.#set({ id, collection, rev: (old?.rev ?? 0) + 1, changed_at: now, deleted: false, owner, body });
  }
  delete(collection, id, now) {
    if (!this.writes) throw internal("a Query may not write");
    const old = this.get(collection, id);
    if (old) this.#set({ ...old, rev: old.rev + 1, changed_at: now, deleted: true, body: {} });
    return Boolean(old);
  }
  #set(d) {
    this.documents = new Map(this.documents).set(`${d.collection}\n${d.id}`, d);
    return d;
  }
  find(collection, where = []) {
    for (const c of where) if (!/^[A-Za-z0-9_.]+$/.test(c.field) || !Object.hasOwn(OPS, c.op)) throw internal(`bad condition on ${c.field}`);
    return [...this.documents.values()].filter((d) => d.collection === collection && !d.deleted
      && where.every((c) => OPS[c.op](at(d.body, c.field) ?? null, c.value)));
  }
  query(collection, { where, order: by, limit, offset }) {
    const all = this.find(collection, where ?? undefined), from = offset ?? 0, most = limit ?? 200;
    all.sort((a, b) => (by ? order(at(a.body, by[0]), at(b.body, by[0])) * (by[1] === "desc" ? -1 : 1) : 0) || order(a.id, b.id));
    return { items: all.slice(from, from + most), next: from + most < all.length ? from + most : null };
  }
}
