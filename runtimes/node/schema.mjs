// SPDX-License-Identifier: Apache-2.0
// The declared shapes: which words a schema may use here, and whether a value has the shape. A word this Host does not know is refused
// when the plugin is read, because a rule nobody checks is no rule.

// JSON has one kind of number and JavaScript too, but `400` and `400.0` are not the same thing to a plugin that says `integer`.
// `read` remembers which whole numbers were written with a point or an exponent.
const written = new WeakMap();
export function read(text) {
  return JSON.parse(text, function (key, value, context) {
    if (typeof value === "number" && /[.eE]/.test(context.source) && Number.isInteger(value)) {
      if (!written.has(this)) written.set(this, new Set());
      written.get(this).add(key);
    }
    return value;
  });
}

const FORMATS = new Set(["int32", "uint32", "int64", "uint64", "decimal"]);
const WORDS = {
  type: (v) => [v].flat().every((t) => ["string", "boolean", "null", "object", "array", "number", "integer"].includes(t)),
  enum: Array.isArray, const: () => true, format: (v) => FORMATS.has(v),
  required: Array.isArray, minLength: Number.isInteger, maxLength: Number.isInteger, minItems: Number.isInteger, maxItems: Number.isInteger,
  minimum: Number.isFinite, maximum: Number.isFinite, description: () => true, title: () => true,
  properties: (v) => Object.values(v).every((s) => !unknown(s)), items: (v) => !unknown(v),
  additionalProperties: (v) => typeof v === "boolean" || !unknown(v), per_subject: (v) => typeof v === "boolean",
  // no reference is declared (`x-ref` is not known here), so there is none to keep; and nothing here is ever deleted without a plugin asking
  "x-refs": (v) => v === "complete",
  "x-lifecycle": (v) => ["user_content", "shared", "configuration", "preferences", "operational", "credentials", "audit"].includes(v),
};

/** The first word of `schema` this Host cannot keep, or nothing. */
export function unknown(schema) {
  if (schema === null || typeof schema !== "object" || Array.isArray(schema)) return "a schema that is no object";
  return Object.entries(schema).find(([k, v]) => !Object.hasOwn(WORDS, k) || !WORDS[k](v))?.[0];
}

const LIMITS = { int64: [-(2n ** 63n), 2n ** 63n - 1n], uint64: [0n, 2n ** 64n - 1n] };
function formatted(schema, v) {
  const f = schema.format;
  if (f === "int32") return Number.isInteger(v) && v >= -(2 ** 31) && v < 2 ** 31 ? null : "must fit in 32 bits";
  if (f === "uint32") return Number.isInteger(v) && v >= 0 && v < 2 ** 32 ? null : "must fit in 32 bits without a sign";
  if (f === "decimal") return typeof v === "string" && v !== "-0" && /^-?(0|[1-9]\d*)(\.\d*[1-9])?$/.test(v) ? null : "must be an exact decimal in its shortest form";
  if (typeof v !== "string" || !/^(0|-?[1-9]\d*)$/.test(v)) return "must be a whole number written as plain digits in a string";
  const n = BigInt(v), [low, high] = LIMITS[f];
  const min = schema.minimum === undefined ? low : BigInt(schema.minimum), max = schema.maximum === undefined ? high : BigInt(schema.maximum);
  return n >= low && n <= high && n >= min && n <= max ? null : "is outside what it may be";
}
const same = (a, b) => canonical(a) === canonical(b);
/** One text for equal values, whatever the order of their keys. */
export function canonical(v) {
  if (Array.isArray(v)) return `[${v.map(canonical)}]`;
  if (v && typeof v === "object") return `{${Object.keys(v).sort().map((k) => `${JSON.stringify(k)}:${canonical(v[k])}`)}}`;
  return JSON.stringify(v);
}

function is(type, v, holder, key) {
  switch (type) {
    case "null": return v === null;
    case "array": return Array.isArray(v);
    case "object": return v !== null && typeof v === "object" && !Array.isArray(v);
    case "integer": return Number.isInteger(v) && !(holder && written.get(holder)?.has(String(key)));
    default: return typeof v === type;
  }
}

/** Why `v` does not have the shape, as [where, what], or nothing. */
export function wrong(schema, v, at = "input", holder = null, key = "") {
  if (!schema) return null;
  if (schema.type && ![schema.type].flat().some((t) => is(t, v, holder, key))) return [at, `must be ${[schema.type].flat().join(" or ")}`];
  if (schema.enum && !schema.enum.some((e) => same(e, v))) return [at, "is not one of the allowed values"];
  if ("const" in schema && !same(schema.const, v)) return [at, "is not the allowed value"];
  if (schema.format && v !== null) { const w = formatted(schema, v); if (w) return [at, w]; }
  if (is("object", v)) {
    const props = schema.properties ?? {};
    const missing = (schema.required ?? []).find((k) => !Object.hasOwn(v, k));
    if (missing) return [missing, "is required"];
    for (const [k, x] of Object.entries(v)) {
      const known = Object.hasOwn(props, k);
      if (!known && schema.additionalProperties === false) return [k, "is not known"];
      const s = known ? props[k] : schema.additionalProperties;
      const w = s && typeof s === "object" ? wrong(s, x, at === "input" ? k : `${at}.${k}`, v, k) : null;
      if (w) return w;
    }
  } else if (Array.isArray(v)) {
    if (v.length < (schema.minItems ?? 0) || v.length > (schema.maxItems ?? Infinity)) return [at, "has the wrong number of items"];
    for (const [i, x] of v.entries()) { const w = schema.items && wrong(schema.items, x, `${at}[${i}]`, v, i); if (w) return w; }
  } else if (typeof v === "string") {
    const n = [...v].length; // characters, not code units
    if (n < (schema.minLength ?? 0) || n > (schema.maxLength ?? Infinity)) return [at, "has the wrong length"];
  } else if (typeof v === "number") {
    if (v < (schema.minimum ?? -Infinity) || v > (schema.maximum ?? Infinity)) return [at, "is outside what it may be"];
  }
  return null;
}
