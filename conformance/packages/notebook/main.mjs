// SPDX-License-Identifier: Apache-2.0
// One plugin that uses everything the baseline, storage and transactions give. The same file runs on every Host.
import { refuse } from "nuah";

const LINES = "notebook.lines";
const ZERO = { big: "0", small: "0", price: "0", count: 0, on: false };
const told = (work) => work.then(() => "allowed", (e) => [e.nuah.category, e.nuah.reason].filter(Boolean).join(" "));

export const operations = {
  async "notebook.keep"(tx, line) {
    const { id } = await tx.create(LINES, line);
    await tx.emit("notebook.kept", { type: "subject", subject: tx.subject }, { id });
    return { id };
  },
  async "notebook.line"(tx, { id }) {
    const line = await tx.get(LINES, id);
    if (!line) refuse("not_found", null, "no such line");
    return line.body;
  },
  async "notebook.count"(tx) {
    const { titles } = await tx.import("books", "list", {});
    return { lines: await tx.count(LINES), books: titles.length };
  },
  async "notebook.stuck"(tx) {
    await tx.create(LINES, ZERO);
    for (;;);
  },
  async "notebook.reach"(tx) {
    return { member: await told(tx.import("books", "add", {})), alias: await told(tx.import("shelf", "list", {})) };
  },
};
