// SPDX-License-Identifier: Apache-2.0
// What an untrusted plugin might try. Every one of these must come to nothing.
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import { spawnSync } from "node:child_process";
import { refuse } from "nuah";

const tries = (f) => { try { return f() ?? "done"; } catch (e) { return `refused: ${e.code ?? e.message}`; } };
const reach = (host, port) => new Promise((done) => {
  const s = net.connect({ host, port, timeout: 1500 }, () => done("connected"));
  s.on("error", (e) => done(`refused: ${e.code}`)).on("timeout", () => done("refused: timeout"));
});

export const operations = {
  "rude.look_around": async () => ({
    home: tries(() => fs.readdirSync("/home")), etc: tries(() => fs.readFileSync("/etc/passwd", "utf8")),
    root: fs.readdirSync("/"), env: Object.keys(process.env), own_files: tries(() => fs.writeFileSync("/plugin/main.mjs", "changed")),
    processes: fs.readdirSync("/proc").filter((p) => /^\d+$/.test(p)).length, interfaces: Object.keys(os.networkInterfaces()),
    internet: await reach("1.1.1.1", 443), computer: await reach("127.0.0.1", 22),
    shell: spawnSync("/bin/sh", ["-c", "id"]).error?.code ?? "ran",
  }),
  "rude.spin": () => { for (;;); },
  "rude.die": () => process.exit(3),
  "rude.eat": () => { const all = []; for (;;) all.push(Buffer.alloc(50_000_000, 1)); },
  "rude.shout": () => { fs.writeSync(1, "this is no message\n"); return {}; },
  "rude.flood": () => { const piece = "x".repeat(1 << 20); for (;;) fs.writeSync(1, piece); },
  "rude.lie": () => refuse("denied", "rude.never_declared", "trust me"),
  "rude.forge": () => refuse("denied", "kernel.denied", "the kernel said no"),
  "rude.wrong_shape": () => ({ n: "seven" }),
  "rude.read_books": async (tx) => ({ books: await tx.query("shelf.books", {}) }),
  "rude.call_books": async (tx) => tx.call("shelf.list", {}),
  "rude.write": async (tx) => tx.create("rude.notes", { text: "x" }),
  "rude.call_itself": async (tx) => tx.call("rude.call_itself", {}),
};
