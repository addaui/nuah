// SPDX-License-Identifier: Apache-2.0
// Keeps each person's own books. The Host decides whose they are; this file never asks.
import { refuse } from "nuah";

export const operations = {
  async "shelf.add"(tx, { title, pages, then_fail }) {
    const book = await tx.create("shelf.books", { title, pages });
    await tx.emit("shelf.added", { type: "subject", subject: tx.subject }, { id: book.id });
    if (then_fail) refuse("conflict", "shelf.asked_to_fail", "failed as asked");
    return { id: book.id, title };
  },
  async "shelf.try"(tx) {
    try {
      await tx.call("shelf.add", { title: "Half", pages: 1, then_fail: true });
    } catch (e) {
      return { caught: e.nuah.reason };
    }
    return { caught: "" };
  },
  async "shelf.remove"(tx, { id }) {
    return { removed: await tx.delete("shelf.books", id) };
  },
  async "shelf.list"(tx) {
    const { items } = await tx.query("shelf.books", { order: ["title", "asc"] });
    return { titles: items.map((b) => b.body.title) };
  },
  async "shelf.get"(tx, { id }) {
    const book = await tx.get("shelf.books", id);
    if (!book) refuse("not_found", null, "no such book");
    return { title: book.body.title, pages: book.body.pages };
  },
};
