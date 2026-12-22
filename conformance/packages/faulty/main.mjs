// SPDX-License-Identifier: Apache-2.0
// Fails in every way a handler can. None of it reaches the computer, so a Host without isolation may run it too.
import { refuse } from "nuah";

export const operations = {
  "faulty.die": () => process.exit(3),
  "faulty.spin": () => { for (;;); },
  "faulty.wrong_shape": () => ({ n: "seven" }),
  "faulty.lie": () => refuse("denied", "faulty.never_declared", "trust me"),
  "faulty.stubborn": async (tx) => {
    try { await tx.call("shelf.list", {}); } catch (e) { return { told: e.nuah.category }; }
    return { told: "allowed" };
  },
  "faulty.fine": () => ({ ok: true }),
};
