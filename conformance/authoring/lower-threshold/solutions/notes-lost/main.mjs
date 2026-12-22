// SPDX-License-Identifier: Apache-2.0
export const operations = {
  async "discount.total"(tx, { amount }) {
    return { total: amount >= 50 ? amount - 10 : amount };
  },
  async "discount.note"(tx, { text }) {
    await tx.create("discount.notes", { text });
    return {};
  },
  async "discount.notes"(tx) {
    const { items } = await tx.query("discount.notes", { order: ["text", "asc"] });
    return { texts: items.map((n) => n.body.text.slice(0, 5)) };
  },
};
