// SPDX-License-Identifier: Apache-2.0
const FROM = 100;
const OFF = 10;
const off = (amount) => (amount < FROM ? 0 : OFF);
const total = async (_, { amount }) => ({ total: amount - off(amount) });
const note = async (tx, input) => {
  await tx.create("discount.notes", { text: input.text });
  return {};
};
const notes = async (tx) => {
  const found = await tx.query("discount.notes", { order: ["text", "asc"] });
  const texts = [];
  for (const { body } of found.items) texts.push(body.text);
  return { texts };
};
export const operations = { "discount.total": total, "discount.note": note, "discount.notes": notes };
