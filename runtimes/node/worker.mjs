// SPDX-License-Identifier: Apache-2.0
// Talks to a plugin in a process of its own, over the plugin protocol. The process is an ordinary one: it can do what this program can.
// That is why this Host does not offer isolation and starts only plugins the operator trusts.
import { spawn } from "node:child_process";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";
import { internal, Refusal } from "./data.mjs";
import { read } from "./schema.mjs";

const guest = (f) => fileURLToPath(new URL(`../../crates/nuah-worker/guest/${f}`, import.meta.url));
const RUNTIMES = { node: [process.execPath, guest("guest.mjs")], python: ["python3", "-s", "-B", guest("guest.py")] };
const LONGEST = 16 << 20;

class Process {
  constructor(entry, runtime) {
    const [program, ...args] = RUNTIMES[runtime];
    // nothing of this program's environment goes along
    this.child = spawn(program, [...args, entry], { env: { PATH: process.env.PATH }, stdio: ["pipe", "pipe", "ignore"] });
    this.waiting = null; this.lines = []; this.gone = null;
    this.child.on("error", (e) => this.#end(e.message)).on("exit", () => this.#end("it ended"));
    this.child.stdin.on("error", () => {});
    let size = 0;
    this.child.stdout.on("data", (b) => { const cut = b.lastIndexOf(10); size = cut < 0 ? size + b.length : b.length - cut; if (size > LONGEST) this.stop("a message is too long"); });
    createInterface({ input: this.child.stdout, crlfDelay: Infinity }).on("line", (l) => {
      if (this.waiting) { const w = this.waiting; this.waiting = null; w.done(l); } else this.lines.push(l);
    });
  }
  #end(why) { this.gone ??= why; const w = this.waiting; this.waiting = null; w?.failed(internal(why)); }
  stop(why = "it was stopped") { this.child.kill("SIGKILL"); this.#end(why); }
  send(m) { this.child.stdin.write(JSON.stringify(m) + "\n"); }
  async receive() {
    const line = this.lines.length ? this.lines.shift() : this.gone ? null
      : await new Promise((done, failed) => { this.waiting = { done, failed }; });
    if (line === null) throw internal(this.gone);
    try { return read(line); } catch { throw internal("it wrote something that is no message"); }
  }
}

export class Worker {
  #idle = []; #all = new Set(); #calls = 0;
  constructor(id, entry, runtime) { Object.assign(this, { id, entry, runtime }); }
  static speaks(runtime) { return Object.hasOwn(RUNTIMES, runtime); }

  async #start() {
    const p = new Process(this.entry, this.runtime);
    this.#all.add(p);
    const late = setTimeout(() => p.stop("it did not get ready in time"), 10_000);
    try {
      p.send({ type: "hello", protocol: 1, plugin: this.id });
      const m = await p.receive();
      if (m.type !== "ready" || m.protocol !== 1) throw internal("it does not speak protocol 1");
      p.handlers = m.handlers;
      return p;
    } catch (e) { this.#drop(p); throw e; } finally { clearTimeout(late); }
  }
  #drop(p) { p.stop(); this.#all.delete(p); }
  /** Make sure its code has exactly the handlers it declares. */
  async prepare(declared) {
    const p = await this.#start();
    this.#idle.push(p);
    const odd = [...new Set([...declared, ...p.handlers])].filter((h) => !(declared.includes(h) && p.handlers.includes(h)));
    if (odd.length) throw internal(`what it declares and what its code has differ: ${odd.join(", ")}`);
  }
  stop() { for (const p of [...this.#all]) this.#drop(p); }

  /** One call. `ask(what, given)` answers what the handler asks for; `reasons` are those it declared. */
  async run(name, input, context, reasons, until, ask) {
    const p = this.#idle.pop() ?? (await this.#start());
    const id = this.#calls++, told = [];
    let late = false, well = false;
    const timer = setTimeout(() => { late = true; p.stop("the time was up"); }, Math.max(0, until - Date.now()));
    try {
      p.send({ type: "invoke", id, kind: "operation", name, input, context });
      for (;;) {
        const m = await p.receive();
        if (m.id !== id) throw internal("it answered a call it was not given");
        if (m.type === "ask") {
          try { p.send({ type: "answer", n: m.n, ok: (await ask(m.do, m.with)) ?? null }); } catch (e) {
            const seen = { category: e.category ?? "internal", reason: e.reason ?? null, message: (e.category ?? "internal") === "internal" ? "the Host failed" : e.message };
            told.push([JSON.stringify(seen), e]);
            p.send({ type: "answer", n: m.n, error: seen });
          }
        } else if (m.type === "result") { well = true; return m.output; }
        else if (m.type === "failed") { well = true; throw believed(m.error, reasons, told); }
        else throw internal("it wrote a message nobody knows");
      }
    } catch (e) {
      throw late ? new Refusal("internal", "kernel.timeout", "the work took longer than it may") : e;
    } finally {
      clearTimeout(timer);
      if (well) this.#idle.push(p); else this.#drop(p);
    }
  }
}

/** It may pass on what this Host told it, or refuse for a reason it declared; it cannot speak for others. */
function believed(e, reasons, told) {
  const passed = told.findLast(([seen]) => seen === JSON.stringify({ category: e?.category, reason: e?.reason ?? null, message: e?.message }));
  if (passed) return passed[1];
  const message = String(e?.message ?? "").slice(0, 500);
  if (!["invalid", "not_found", "denied", "conflict", "unsupported"].includes(e?.category)) return internal(message);
  if (e.reason === null || e.reason === undefined) return new Refusal(e.category, null, message, `plugin.${e.category}`);
  return reasons.includes(e.reason) ? new Refusal(e.category, e.reason, message) : internal("it refused for a reason it does not declare");
}
