// SPDX-License-Identifier: Apache-2.0
"use strict";
// Which language the Console speaks. Its own texts stand in the code in English and are looked up here; `{0}` is a place for a value.
// What plugins, people and the instance itself say is shown as it came, in its own direction.
const LANG = (() => {
  const known = ["en", "ar"];
  // what was chosen here; what the person chose for themselves (skin.js keeps it); what was chosen at setup; what the browser asks for
  const kept = ["nuah.console.lang", "nuah.console.person-lang", "nuah-lang"].map((k) => { try { return localStorage.getItem(k); } catch { return null; } });
  return [...kept, ...(navigator.languages || []).map((l) => l.split("-")[0])].find((l) => known.includes(l)) || "en";
})();
const RTL = LANG === "ar";
const TEXTS = LANG === "ar" ? window.NUAH_AR : {};
function t(text, ...values) {
  const own = Object.hasOwn(TEXTS, text) ? TEXTS[text] : text;
  // a name or a path from the other direction must not turn the words around it
  return own.replace(/\{(\d)\}/g, (_, n) => (RTL ? "\u2068" + values[n] + "\u2069" : String(values[n])));
}
document.documentElement.lang = LANG;
document.documentElement.dir = RTL ? "rtl" : "ltr";
document.title = t("Nuah console");
if (LANG !== "en") {
  const walk = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  while (walk.nextNode()) { const n = walk.currentNode, s = n.data.trim(); if (s && !n.parentElement.closest("#lang, script")) n.data = n.data.replace(s, () => t(s)); }
  for (const a of ["placeholder", "aria-label", "title"]) for (const e of document.querySelectorAll(`[${a}]`)) e.setAttribute(a, t(e.getAttribute(a)));
}
