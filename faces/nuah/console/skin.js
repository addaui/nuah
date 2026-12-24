// SPDX-License-Identifier: Apache-2.0
"use strict";
// The Console has a look of its own. Where a plugin fills `console.look`, the look and language the signed-in person chose are followed
// instead: the plugin says the values, the Console writes the ones it knows. Without one, or when it fails, nothing changes.
const SKIN = ["bg", "surface", "text", "muted", "line", "accent", "accent-ink", "primary", "on-primary", "danger", "warn", "ok", "radius", "font", "size"];
const DEVICE = matchMedia("(prefers-color-scheme: dark)");
let skinned = 0, heardBySkin = [];

function wear(look) {
  const root = document.documentElement, values = (look && look.values) || {};
  for (const k of SKIN) if (typeof values[k] === "string") root.style.setProperty("--" + k, values[k]); else root.style.removeProperty("--" + k);
  root.style.colorScheme = look && ["light", "dark"].includes(look.scheme) ? look.scheme : "";
}
async function skin() {
  const mine = ++skinned, from = D && D.who && (D.browser || []).find((b) => b.point === "console.look");
  let look = null;
  if (from) {
    try {
      const m = (await import(from.url)).default;
      if (/^1\./.test(m.version)) {
        heardBySkin = m.events || [];
        look = await m.look({ describe: D, call: async (op, input) => (await call(op, input)).output, dark: DEVICE.matches, language: LANG });
      }
    } catch (e) { console.warn("console.look:", say(e)); }
  }
  if (mine !== skinned) return;
  wear(look);
  // the next person here is not spoken to in the language of the last
  if (D && D.who && !look) try { localStorage.removeItem("nuah.console.person-lang"); } catch {}
  speak(look && look.language);
}
// The person's own language, unless another was chosen here. The texts are put in once, so the page starts again, and only when that will help.
function speak(language) {
  try {
    if (!language || language === LANG || !["en", "ar"].includes(language) || localStorage.getItem("nuah.console.lang")) return;
    localStorage.setItem("nuah.console.person-lang", language);
    if (localStorage.getItem("nuah.console.person-lang") === language) location.reload();
  } catch {}
}
DEVICE.addEventListener("change", () => skin());
