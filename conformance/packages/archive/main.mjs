// SPDX-License-Identifier: Apache-2.0
// A provider of the next contract, which a caller of the first one cannot use. It must be refused before the start and not at a call.
export const operations = { "archive.list": () => ({ books: [{ title: "Emma" }] }) };
