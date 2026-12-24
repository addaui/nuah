// SPDX-License-Identifier: Apache-2.0
//! A small JSON-Schema subset. The contract is checked by the kernel before any plugin code runs,
//! so every handler can trust the shape of its input.
//!
//! Supported: type (string or list), enum, required, properties, additionalProperties (false, or a
//! schema for the other keys), minLength, maxLength, minimum, maximum, items, minItems, maxItems,
//! minProperties, maxProperties, const, `oneOf` with a `discriminator` (tagged alternatives), and the formats of [`FORMATS`]. A rule outside this list is refused when the declaration is read ([`unsupported`]): a rule that is
//! written down and never checked is worse than none.
//!
//! The portable value model (doctrine RUNTIME-04, ADR 0265), the same for every language, transport and database:
//! - An omitted field, `null`, `false` and `0` are four different things. A field is required only when `required` names it, and takes
//!   `null` only when its `type` says so. A `default` is a note for whoever fills a form: the kernel never fills it in.
//! - Whole numbers of 32 bits are JSON numbers (`int32`, `uint32`). `7.0` is not a whole number. Numbers of 64 bits (`int64`, `uint64`) and
//!   exact `decimal`s are strings in one canonical form, because a JSON number loses digits above 2^53 in many languages.
//! - `number` is a finite binary64. `bytes` is standard padded base64.
//! - A string is Unicode; its length counts code points, and two strings are equal only when every code point is. Nothing is normalized.
//! - `x-resource` on a string says it names a resource of that type. It gives no right to read it.

use crate::error::{Error, Result};
use serde_json::Value;

pub fn validate(schema: &Value, value: &Value) -> Result<()> {
    check(schema, value, "", false)
}

pub(crate) fn validate_settings(
    schema: &Value,
    value: &Value,
    defer_references: bool,
) -> Result<()> {
    check(schema, value, "", defer_references)
}

fn join(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_string()
    } else {
        format!("{path}.{key}")
    }
}

fn type_matches(t: &str, v: &Value) -> bool {
    match t {
        "string" => v.is_string(),
        "boolean" => v.is_boolean(),
        "null" => v.is_null(),
        "object" => v.is_object(),
        "array" => v.is_array(),
        "number" => v.is_number(),
        // 7.0 is a float even though it is whole; handlers read integers with as_i64.
        "integer" => v.as_i64().is_some() || v.as_u64().is_some(),
        _ => true,
    }
}

fn check(schema: &Value, v: &Value, path: &str, defer_references: bool) -> Result<()> {
    if defer_references && crate::setup::is_ref(v) {
        return Ok(());
    }
    let Some(obj) = schema.as_object() else {
        return Ok(());
    };
    let name = if path.is_empty() { "input" } else { path };
    if let Some(t) = obj.get("type") {
        let types: Vec<&str> = match t {
            Value::String(s) => vec![s.as_str()],
            Value::Array(a) => a.iter().filter_map(|x| x.as_str()).collect(),
            _ => vec![],
        };
        if !types.is_empty() && !types.iter().any(|t| type_matches(t, v)) {
            return Err(Error::invalid(
                name,
                &format!("expected {}", types.join(" or ")),
            ));
        }
    }
    if let Some(options) = obj.get("enum").and_then(|e| e.as_array()) {
        if !options.contains(v) {
            let names: Vec<String> = options.iter().map(|o| o.to_string()).collect();
            return Err(Error::invalid(
                name,
                &format!("must be one of {}", names.join(", ")),
            ));
        }
    }
    if obj.get("const").is_some_and(|c| c != v) {
        return Err(Error::invalid(name, &format!("must be {}", obj["const"])));
    }
    if let Some(f) = obj.get("format").and_then(|f| f.as_str()) {
        if !v.is_null() {
            check_format(f, obj, v).map_err(|why| Error::invalid(name, &why))?;
        }
    }
    if let Some(all) = obj.get("oneOf").and_then(|a| a.as_array()) {
        if !v.is_null() {
            let tag = obj
                .get("discriminator")
                .and_then(|d| d["propertyName"].as_str())
                .unwrap_or("");
            let chosen = all
                .iter()
                .find(|a| v.get(tag).is_some() && a["properties"][tag].get("const") == v.get(tag));
            let Some(chosen) = chosen else {
                let known: Vec<String> = all
                    .iter()
                    .map(|a| a["properties"][tag]["const"].to_string())
                    .collect();
                return Err(Error::invalid(
                    &join(path, tag),
                    &format!("must be one of {}", known.join(", ")),
                ));
            };
            check(chosen, v, path, defer_references)?;
        }
    }
    match v {
        Value::Object(map) => {
            if let Some(req) = obj.get("required").and_then(|r| r.as_array()) {
                for key in req.iter().filter_map(|k| k.as_str()) {
                    if !map.contains_key(key) {
                        return Err(Error::invalid(&join(path, key), "is required"));
                    }
                }
            }
            let count = map.len() as u64;
            if let Some(min) = obj.get("minProperties").and_then(|m| m.as_u64()) {
                if count < min {
                    return Err(Error::invalid(
                        name,
                        &format!("needs at least {min} entries"),
                    ));
                }
            }
            if let Some(max) = obj.get("maxProperties").and_then(|m| m.as_u64()) {
                if count > max {
                    return Err(Error::invalid(
                        name,
                        &format!("allows at most {max} entries"),
                    ));
                }
            }
            let props = obj.get("properties").and_then(|p| p.as_object());
            if obj.get("additionalProperties") == Some(&Value::Bool(false)) {
                if let Some(p) = props {
                    for key in map.keys() {
                        if !p.contains_key(key) {
                            return Err(Error::invalid(&join(path, key), "is not allowed"));
                        }
                    }
                }
            }
            if let Some(extra @ Value::Object(_)) = obj.get("additionalProperties") {
                for (key, child) in map {
                    if !props.is_some_and(|p| p.contains_key(key)) {
                        check(extra, child, &join(path, key), defer_references)?;
                    }
                }
            }
            if let Some(p) = props {
                for (key, sub) in p {
                    if let Some(child) = map.get(key) {
                        check(sub, child, &join(path, key), defer_references)?;
                    }
                }
            }
        }
        Value::String(s) => {
            let len = s.chars().count() as u64;
            if let Some(min) = obj.get("minLength").and_then(|m| m.as_u64()) {
                if len < min {
                    return Err(Error::invalid(
                        name,
                        &format!("must be at least {min} characters"),
                    ));
                }
            }
            if let Some(max) = obj.get("maxLength").and_then(|m| m.as_u64()) {
                if len > max {
                    return Err(Error::invalid(
                        name,
                        &format!("must be at most {max} characters"),
                    ));
                }
            }
        }
        Value::Number(n) => {
            if let Some(min) = obj.get("minimum").and_then(|m| m.as_number()) {
                if compare(n, min).is_lt() {
                    return Err(Error::invalid(name, &format!("must be at least {min}")));
                }
            }
            if let Some(max) = obj.get("maximum").and_then(|m| m.as_number()) {
                if compare(n, max).is_gt() {
                    return Err(Error::invalid(name, &format!("must be at most {max}")));
                }
            }
        }
        Value::Array(items) => {
            if let Some(min) = obj.get("minItems").and_then(|m| m.as_u64()) {
                if (items.len() as u64) < min {
                    return Err(Error::invalid(name, &format!("needs at least {min} items")));
                }
            }
            if let Some(max) = obj.get("maxItems").and_then(|m| m.as_u64()) {
                if (items.len() as u64) > max {
                    return Err(Error::invalid(name, &format!("allows at most {max} items")));
                }
            }
            if let Some(sub) = obj.get("items") {
                for (i, item) in items.iter().enumerate() {
                    check(sub, item, &format!("{name}[{i}]"), defer_references)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Two numbers in order: whole numbers exactly, others as binary64.
fn compare(a: &serde_json::Number, b: &serde_json::Number) -> std::cmp::Ordering {
    match (a.as_i128(), b.as_i128()) {
        (Some(a), Some(b)) => a.cmp(&b),
        _ => a
            .as_f64()
            .partial_cmp(&b.as_f64())
            .unwrap_or(std::cmp::Ordering::Equal),
    }
}

/// The formats the kernel checks, each with the `type` it goes with. Dates, money and the like are built from these outside the kernel.
pub const FORMATS: [(&str, &str); 6] = [
    ("int32", "integer"),
    ("uint32", "integer"),
    ("int64", "string"),
    ("uint64", "string"),
    ("decimal", "string"),
    ("bytes", "string"),
];

fn check_format(
    format: &str,
    schema: &serde_json::Map<String, Value>,
    v: &Value,
) -> std::result::Result<(), String> {
    let text = v.as_str().unwrap_or("");
    let whole = |n: Option<i128>, what: &str| match n {
        // the canonical form is the one the number prints as: no plus sign, no leading zero, no `-0`
        Some(n) if n.to_string() == text => {
            let limit = |k: &str| {
                schema
                    .get(k)
                    .and_then(|l| l.as_number())
                    .and_then(|l| l.as_i128())
            };
            if limit("minimum").is_some_and(|min| n < min) {
                return Err(format!("must be at least {}", schema["minimum"]));
            }
            if limit("maximum").is_some_and(|max| n > max) {
                return Err(format!("must be at most {}", schema["maximum"]));
            }
            Ok(())
        }
        _ => Err(format!(
            "must be {what} written as plain digits in a string"
        )),
    };
    match format {
        "int32" if v.as_i64().is_some_and(|n| i32::try_from(n).is_ok()) => Ok(()),
        "int32" => Err("must fit in 32 bits".into()),
        "uint32" if v.as_u64().is_some_and(|n| u32::try_from(n).is_ok()) => Ok(()),
        "uint32" => Err("must fit in 32 bits without a sign".into()),
        "int64" => whole(
            text.parse::<i64>().ok().map(i128::from),
            "a 64-bit whole number",
        ),
        "uint64" => whole(
            text.parse::<u64>().ok().map(i128::from),
            "a 64-bit whole number without a sign",
        ),
        "decimal" if canonical_decimal(text) => Ok(()),
        "decimal" => Err(
            "must be an exact decimal in its shortest form, such as \"12.5\", \"0\" or \"-3\""
                .into(),
        ),
        "bytes" if canonical_base64(text) => Ok(()),
        "bytes" => Err("must be padded base64".into()),
        _ => Ok(()),
    }
}

/// `-12.5`, `0`, `100`; not `+1`, `01`, `1.50`, `.5`, `1.`, `-0` or `1e3`. Zeros after the point carry no value, so they are left out: a
/// text is equal to another exactly when the numbers are.
fn canonical_decimal(s: &str) -> bool {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let abs = s.strip_prefix('-').unwrap_or(s);
    let (whole, part) = match abs.split_once('.') {
        Some((w, p)) => (w, Some(p)),
        None => (abs, None),
    };
    digits(whole)
        && (whole == "0" || !whole.starts_with('0'))
        && part.is_none_or(|p| digits(p) && !p.ends_with('0'))
        && s != "-0"
}

fn canonical_base64(s: &str) -> bool {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let data = s.trim_end_matches('=');
    let pad = s.len() - data.len();
    let last = data
        .bytes()
        .last()
        .and_then(|b| ALPHABET.iter().position(|a| *a == b))
        .unwrap_or(0);
    s.len() % 4 == 0
        && pad <= 2
        && data.bytes().all(|b| ALPHABET.contains(&b))
        // the bits the padding leaves over are zero, so one value has one text
        && match pad {
            1 => last % 4 == 0,
            2 => last % 16 == 0,
            _ => true,
        }
}

const TYPES: [&str; 7] = [
    "string", "boolean", "null", "object", "array", "number", "integer",
];
/// Words that only describe a value; nothing is checked for them. Names starting with `x-` are Nuah's own notes.
const NOTES: [&str; 8] = [
    "title",
    "description",
    "default",
    "examples",
    "deprecated",
    "readOnly",
    "writeOnly",
    "$comment",
];

/// Every rule in `schema` this checker would not enforce, each with the path it stands at.
pub fn unsupported(schema: &Value) -> Vec<String> {
    let mut out = vec![];
    collect(schema, "", &mut out);
    out
}

fn collect(schema: &Value, path: &str, out: &mut Vec<String>) {
    let at = |k: &str| join(path, k);
    let obj = match schema {
        Value::Null => return,
        Value::Object(o) => o,
        _ => {
            return out.push(format!(
                "{} is not a schema",
                if path.is_empty() { "input" } else { path }
            ))
        }
    };
    for (k, v) in obj {
        let ok = match k.as_str() {
            "type" => {
                let known = |t: &Value| t.as_str().is_some_and(|t| TYPES.contains(&t));
                match v {
                    Value::Array(a) => !a.is_empty() && a.iter().all(known),
                    one => known(one),
                }
            }
            "enum" => v.is_array(),
            "const" => true,
            "format" => v.as_str().is_some_and(|f| {
                FORMATS
                    .iter()
                    .any(|(name, on)| *name == f && types_of(obj).contains(on))
            }),
            // alternatives are told apart by one field with a fixed value in each, never by trying them all
            "oneOf" => {
                let tag = obj
                    .get("discriminator")
                    .and_then(|d| d["propertyName"].as_str())
                    .unwrap_or("");
                let all = v.as_array().map(Vec::as_slice).unwrap_or_default();
                let mut seen = vec![];
                for a in all {
                    collect(a, path, out);
                    let value = a["properties"][tag].get("const");
                    let required = a["required"]
                        .as_array()
                        .is_some_and(|r| r.iter().any(|k| k == tag));
                    if let Some(value) = value.filter(|v| required && !seen.contains(v)) {
                        seen.push(value);
                    }
                }
                !all.is_empty() && seen.len() == all.len()
            }
            "discriminator" => obj.contains_key("oneOf"),
            "required" => v.as_array().is_some_and(|a| a.iter().all(Value::is_string)),
            "minLength" | "maxLength" | "minItems" | "maxItems" | "minProperties"
            | "maxProperties" => v.is_u64(),
            "minimum" | "maximum" => v.is_number(),
            "properties" => {
                if let Some(p) = v.as_object() {
                    for (name, sub) in p {
                        collect(sub, &at(name), out);
                    }
                }
                v.is_object()
            }
            "additionalProperties" => {
                if v.is_object() {
                    collect(v, &at("*"), out);
                }
                v.is_object() || v.is_boolean()
            }
            "items" => {
                if v.is_object() {
                    collect(v, &at("[]"), out);
                }
                v.is_object()
            }
            note => note.starts_with("x-") || NOTES.contains(&note),
        };
        if !ok {
            out.push(at(k));
        }
    }
}

fn types_of(obj: &serde_json::Map<String, Value>) -> Vec<&str> {
    match obj.get("type") {
        Some(Value::String(t)) => vec![t],
        Some(Value::Array(a)) => a.iter().filter_map(|t| t.as_str()).collect(),
        _ => vec![],
    }
}

/// What a declaration written for the current Manifest version must also get right: each value says its type and, when it is a whole
/// number, its size; each rule stands where it can apply; a default is a value the rules allow; an object says whether other fields may be there.
pub fn imprecise(schema: &Value) -> Vec<String> {
    let mut out = vec![];
    if !schema.is_null() {
        precise(schema, "", &mut out);
    }
    out
}

fn precise(schema: &Value, path: &str, out: &mut Vec<String>) {
    let Some(obj) = schema.as_object() else {
        return;
    };
    let name = if path.is_empty() { "input" } else { path };
    let types = types_of(obj);
    let mut say = |what: &str| out.push(format!("{name}: {what}"));
    if types.is_empty()
        && !["enum", "const", "oneOf"]
            .iter()
            .any(|k| obj.contains_key(*k))
    {
        say("has no type");
    }
    const SAFE: i128 = (1 << 53) - 1;
    let bound = |k: &str| {
        obj.get(k)
            .and_then(|l| l.as_number())
            .and_then(|n| n.as_i128())
    };
    if types.contains(&"integer")
        && !obj.contains_key("format")
        && !(bound("minimum").is_some_and(|m| m >= -SAFE)
            && bound("maximum").is_some_and(|m| m <= SAFE))
    {
        say("a whole number needs the format int32 or uint32, or a string with int64 or uint64, or a minimum and maximum within 2^53");
    }
    let format = obj.get("format").and_then(|f| f.as_str()).unwrap_or("");
    for (rules, on) in [
        (&["minLength", "maxLength"][..], "string"),
        (&["minItems", "maxItems", "items"][..], "array"),
        (
            &[
                "properties",
                "required",
                "additionalProperties",
                "minProperties",
                "maxProperties",
            ][..],
            "object",
        ),
        (&["minimum", "maximum"][..], "number"),
    ] {
        for rule in rules.iter().filter(|r| obj.contains_key(**r)) {
            let fits = types.contains(&on)
                || (on == "number"
                    && (types.contains(&"integer") || ["int64", "uint64"].contains(&format)));
            if !fits {
                say(&format!("{rule} does nothing on this type"));
            }
        }
    }
    for (low, high) in [
        ("minimum", "maximum"),
        ("minLength", "maxLength"),
        ("minItems", "maxItems"),
        ("minProperties", "maxProperties"),
    ] {
        if let (Some(a), Some(b)) = (
            obj.get(low).and_then(|v| v.as_number()),
            obj.get(high).and_then(|v| v.as_number()),
        ) {
            if compare(a, b).is_gt() {
                say(&format!("{low} is above {high}"));
            }
        }
    }
    // a value that may be of every type says so itself
    let anything = ["string", "number", "boolean", "null", "object", "array"]
        .iter()
        .all(|t| types.contains(t));
    if types.contains(&"array") && !anything && !obj.contains_key("items") {
        say("a list says what its items are");
    }
    if let Some(d) = obj.get("default") {
        if let Err(e) = validate(schema, d) {
            say(&format!("the default is not allowed: {}", e.message));
        }
    }
    let props = obj.get("properties").and_then(|p| p.as_object());
    if types.contains(&"object") {
        if !obj.contains_key("additionalProperties") {
            say("says nothing about other fields; set additionalProperties to false, true or a type");
        }
        for key in obj
            .get("required")
            .and_then(|r| r.as_array())
            .into_iter()
            .flatten()
            .filter_map(|k| k.as_str())
        {
            if !props.is_some_and(|p| p.contains_key(key)) {
                say(&format!("requires {key}, which it does not describe"));
            }
        }
    }
    for (key, sub) in props.into_iter().flatten() {
        precise(sub, &join(path, key), out);
    }
    for (key, at) in [("items", "[]"), ("additionalProperties", "*")] {
        if let Some(sub) = obj.get(key) {
            precise(sub, &join(path, at), out);
        }
    }
    for sub in obj
        .get("oneOf")
        .and_then(|a| a.as_array())
        .into_iter()
        .flatten()
    {
        precise(sub, path, out);
    }
}

/// Why a value `narrow` allows might be refused by `wide`, or `None` when every one is accepted. It errs on the side of refusing: two rules it
/// cannot compare must be written alike.
pub fn not_within(narrow: &Value, wide: &Value) -> Option<String> {
    within(narrow, wide, "")
}

fn within(n: &Value, w: &Value, path: &str) -> Option<String> {
    let name = if path.is_empty() { "the value" } else { path };
    let empty = serde_json::Map::new();
    let (no, wo) = (
        n.as_object().unwrap_or(&empty),
        w.as_object().unwrap_or(&empty),
    );
    if wo
        .keys()
        .all(|k| k.starts_with("x-") || NOTES.contains(&k.as_str()))
    {
        return None;
    }
    // a fixed set of values can be tried one by one
    let fixed: Option<Vec<&Value>> = no.get("const").map(|c| vec![c]).or_else(|| {
        no.get("enum")
            .and_then(|e| e.as_array())
            .map(|a| a.iter().collect())
    });
    if let Some(values) = fixed {
        return values
            .into_iter()
            .find(|v| validate(w, v).is_err())
            .map(|v| format!("{name}: {v} is not accepted"));
    }
    if ["const", "enum"].iter().any(|k| wo.contains_key(*k)) {
        return Some(format!("{name}: only some values are accepted"));
    }
    let (nt, wt) = (types_of(no), types_of(wo));
    let covers = |t: &&str| wt.contains(t) || (*t == "integer" && wt.contains(&"number"));
    if !wt.is_empty() && (nt.is_empty() || !nt.iter().all(covers)) {
        return Some(format!(
            "{name}: {} where {} is expected",
            if nt.is_empty() {
                "any type".into()
            } else {
                nt.join(" or ")
            },
            wt.join(" or ")
        ));
    }
    for k in ["format", "x-resource"] {
        if wo.contains_key(k) && wo.get(k) != no.get(k) {
            return Some(format!("{name}: {k} differs"));
        }
    }
    if wo.contains_key("oneOf")
        && (wo["oneOf"] != no.get("oneOf").cloned().unwrap_or_default()
            || wo.get("discriminator") != no.get("discriminator"))
    {
        return Some(format!("{name}: the alternatives differ"));
    }
    let num =
        |o: &serde_json::Map<String, Value>, k: &str| o.get(k).and_then(|v| v.as_number()).cloned();
    for k in ["minimum", "minLength", "minItems", "minProperties"] {
        if let Some(limit) = num(wo, k) {
            if num(no, k).is_none_or(|v| compare(&v, &limit).is_lt()) {
                return Some(format!("{name}: {k} is {limit}"));
            }
        }
    }
    for k in ["maximum", "maxLength", "maxItems", "maxProperties"] {
        if let Some(limit) = num(wo, k) {
            if num(no, k).is_none_or(|v| compare(&v, &limit).is_gt()) {
                return Some(format!("{name}: {k} is {limit}"));
            }
        }
    }
    let list = |o: &serde_json::Map<String, Value>| -> Vec<String> {
        o.get("required")
            .and_then(|r| r.as_array())
            .into_iter()
            .flatten()
            .filter_map(|k| k.as_str().map(String::from))
            .collect()
    };
    let needed = list(no);
    if let Some(key) = list(wo).into_iter().find(|k| !needed.contains(k)) {
        return Some(format!("{}: is required", join(path, &key)));
    }
    if nt.contains(&"object") {
        let props = |o: &serde_json::Map<String, Value>| {
            o.get("properties")
                .and_then(|p| p.as_object())
                .cloned()
                .unwrap_or_default()
        };
        let (np, wp) = (props(no), props(wo));
        // what each side says about a field it does not list; `None` when it may not be there
        let other = |o: &serde_json::Map<String, Value>| match o.get("additionalProperties") {
            Some(Value::Bool(false)) => None,
            Some(s @ Value::Object(_)) => Some(s.clone()),
            _ => Some(Value::Object(Default::default())),
        };
        let (rest_n, rest_w) = (other(no), other(wo));
        for key in np.keys().chain(wp.keys().filter(|k| !np.contains_key(*k))) {
            let Some(a) = np.get(key).or(rest_n.as_ref()) else {
                continue;
            };
            let at = join(path, key);
            match wp.get(key).or(rest_w.as_ref()) {
                None => return Some(format!("{at}: is not allowed")),
                Some(b) => {
                    if let Some(why) = within(a, b, &at) {
                        return Some(why);
                    }
                }
            }
        }
        if let Some(a) = &rest_n {
            match &rest_w {
                None => return Some(format!("{name}: other fields are not allowed")),
                Some(b) => {
                    if let Some(why) = within(a, b, &join(path, "*")) {
                        return Some(why);
                    }
                }
            }
        }
    }
    if nt.contains(&"array") {
        if let Some(b) = wo.get("items") {
            return within(
                no.get("items").unwrap_or(&Value::Null),
                b,
                &join(path, "[]"),
            );
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn required_and_additional_properties() {
        let s = json!({"type":"object","required":["a"],"properties":{"a":{"type":"string","minLength":2}},"additionalProperties":false});
        assert!(validate(&s, &json!({"a":"ok"})).is_ok());
        assert_eq!(validate(&s, &json!({})).unwrap_err().params["field"], "a");
        assert!(validate(&s, &json!({"a":"x"})).is_err());
        assert!(validate(&s, &json!({"a":"ok","b":1})).is_err());
    }

    #[test]
    fn integer_bounds_and_union_types() {
        let s = json!({"type":"object","properties":{"p":{"type":"integer","minimum":0,"maximum":10},"d":{"type":["string","null"]}}});
        assert!(validate(&s, &json!({"p":10,"d":null})).is_ok());
        assert!(validate(&s, &json!({"p":11})).is_err());
        assert!(validate(&s, &json!({"p":1.5})).is_err());
        assert!(
            validate(&s, &json!({"p":7.0})).is_err(),
            "7.0 is a float, not an integer"
        );
        assert!(validate(&s, &json!({"d":3})).is_err());
    }

    #[test]
    fn a_rule_that_would_not_be_checked_is_named_with_its_path() {
        let s = json!({"type":"object","properties":{
            "code":{"type":"string","pattern":"^a"},"n":{"type":"strng"},
            "l":{"type":"array","items":{"type":"string","format":"email"}},
            "title":{"type":"string","title":"Name","x-tier":"owner","default":""}},
            "additionalProperties":{"oneOf":[]}});
        let mut found = unsupported(&s);
        found.sort();
        assert_eq!(found, ["*.oneOf", "code.pattern", "l.[].format", "n.type"]);
        assert!(unsupported(&Value::Null).is_empty());
    }

    fn ok(s: &Value, v: Value) -> bool {
        validate(s, &v).is_ok()
    }

    #[test]
    fn each_whole_number_has_one_size_and_one_text() {
        let f = |t: &str, f: &str| json!({"type": t, "format": f});
        assert!(ok(&f("integer", "int32"), json!(i32::MAX)));
        for bad in [json!(i32::MAX as i64 + 1), json!(7.0), json!("7")] {
            assert!(!ok(&f("integer", "int32"), bad));
        }
        assert!(ok(&f("integer", "uint32"), json!(u32::MAX)));
        assert!(!ok(&f("integer", "uint32"), json!(-1)));
        for good in [
            "9007199254740993",
            "9223372036854775807",
            "-9223372036854775808",
            "0",
        ] {
            assert!(ok(&f("string", "int64"), json!(good)), "{good}");
        }
        for bad in ["9223372036854775808", "07", "+7", "-0", "7.0", "", " 7"] {
            assert!(!ok(&f("string", "int64"), json!(bad)), "{bad}");
        }
        assert!(!ok(&f("string", "int64"), json!(7)));
        assert!(ok(&f("string", "uint64"), json!("18446744073709551615")));
        assert!(!ok(&f("string", "uint64"), json!("-1")));
        let small = json!({"type":"string","format":"int64","maximum":10});
        assert!(ok(&small, json!("10")) && !ok(&small, json!("11")));
    }

    #[test]
    fn decimals_and_bytes_have_one_text_per_value() {
        let d = json!({"type":"string","format":"decimal"});
        for good in [
            "0",
            "12.5",
            "-3",
            "0.1",
            "100",
            "123456789012345678901234567890.01",
        ] {
            assert!(ok(&d, json!(good)), "{good}");
        }
        for bad in ["1.50", "1.", ".5", "-0", "01", "1e3", "", "-", "1,5", "NaN"] {
            assert!(!ok(&d, json!(bad)), "{bad}");
        }
        let b = json!({"type":"string","format":"bytes"});
        for good in ["", "AA==", "AAA=", "AAAA", "+/8="] {
            assert!(ok(&b, json!(good)), "{good}");
        }
        for bad in ["A", "AB==", "AAB=", "AA", "-_8=", "A===", "===="] {
            assert!(!ok(&b, json!(bad)), "{bad}");
        }
    }

    #[test]
    fn large_bounds_are_compared_exactly_and_text_is_counted_in_code_points() {
        let s = json!({"type":"integer","maximum":9007199254740992u64});
        assert!(!ok(&s, json!(9007199254740993u64)));
        let t = json!({"type":"string","maxLength":2});
        assert!(ok(&t, json!("👍é")) && !ok(&t, json!("👍e\u{301}")));
    }

    #[test]
    fn missing_null_false_and_zero_are_different() {
        let s = json!({"type":"object","required":["n"],"properties":{"n":{"type":["integer","null"],"format":"int32"},"o":{"type":"boolean"}}});
        assert!(ok(&s, json!({"n":null})) && ok(&s, json!({"n":0,"o":false})));
        assert!(
            !ok(&s, json!({})) && !ok(&s, json!({"n":false})) && !ok(&s, json!({"n":0,"o":null}))
        );
    }

    fn shapes() -> Value {
        json!({"discriminator":{"propertyName":"kind"},"oneOf":[
            {"type":"object","required":["kind","r"],"properties":{"kind":{"const":"circle"},"r":{"type":"number"}},"additionalProperties":false},
            {"type":"object","required":["kind"],"properties":{"kind":{"const":"dot"}},"additionalProperties":false}]})
    }

    #[test]
    fn alternatives_are_chosen_by_their_tag() {
        let s = shapes();
        assert!(unsupported(&s).is_empty() && imprecise(&s).is_empty());
        assert!(ok(&s, json!({"kind":"circle","r":1})) && ok(&s, json!({"kind":"dot"})));
        assert_eq!(
            validate(&s, &json!({"kind":"circle"})).unwrap_err().params["field"],
            "r"
        );
        assert!(
            !ok(&s, json!({"kind":"dot","r":1}))
                && !ok(&s, json!({"kind":"box"}))
                && !ok(&s, json!({}))
        );
        assert!(!ok(&s, json!("dot")));
        let mut loose = s.clone();
        loose["discriminator"] = json!({"propertyName":"r"});
        assert_eq!(unsupported(&loose), ["oneOf"]);
    }

    #[test]
    fn a_format_on_the_wrong_type_or_unknown_is_refused() {
        for s in [
            json!({"type":"string","format":"int32"}),
            json!({"type":"integer","format":"int64"}),
            json!({"type":"string","format":"date"}),
        ] {
            assert_eq!(unsupported(&s), ["format"]);
        }
    }

    #[test]
    fn a_precise_declaration_leaves_nothing_to_guess() {
        let good = json!({"type":"object","required":["a"],"additionalProperties":false,"properties":{
            "a":{"type":"integer","format":"int32","default":0},"b":{"type":"array","items":{"type":"string"}},"c":{"type":"integer","minimum":0,"maximum":100}}});
        assert!(imprecise(&good).is_empty() && imprecise(&Value::Null).is_empty());
        for (bad, what) in [
            (json!({"type":"integer"}), "whole number"),
            (json!({}), "no type"),
            (json!({"type":"string","minimum":1}), "does nothing"),
            (
                json!({"type":"string","minLength":3,"maxLength":2}),
                "above",
            ),
            (json!({"type":"string","default":4}), "default"),
            (json!({"type":"array"}), "items"),
            (json!({"type":"object"}), "other fields"),
            (
                json!({"type":"object","additionalProperties":false,"required":["x"]}),
                "requires x",
            ),
        ] {
            let found = imprecise(&bad);
            assert!(
                found.len() == 1 && found[0].contains(what),
                "{bad}: {found:?}"
            );
        }
    }

    #[test]
    fn what_fits_inside_another_declaration() {
        let closed = |props: Value, req: Value| json!({"type":"object","additionalProperties":false,"properties":props,"required":req});
        let a = closed(json!({"id":{"type":"string"}}), json!(["id"]));
        let b = closed(
            json!({"id":{"type":"string"},"lang":{"type":"string"}}),
            json!(["id"]),
        );
        assert_eq!(not_within(&a, &a), None);
        assert_eq!(
            not_within(&a, &b),
            None,
            "an extra optional field is accepted"
        );
        assert!(not_within(&b, &a).unwrap().contains("lang"));
        let strict = closed(
            json!({"id":{"type":"string"},"lang":{"type":"string"}}),
            json!(["id", "lang"]),
        );
        assert!(not_within(&a, &strict).unwrap().contains("lang"));
        let s = |v: Value| v;
        for (n, w, fits) in [
            (
                s(json!({"type":"string","maxLength":5})),
                json!({"type":"string","maxLength":9}),
                true,
            ),
            (
                json!({"type":"string"}),
                json!({"type":"string","maxLength":9}),
                false,
            ),
            (json!({"enum":["a"]}), json!({"type":"string"}), true),
            (json!({"type":"string"}), json!({"enum":["a"]}), false),
            (
                json!({"type":["string","null"]}),
                json!({"type":"string"}),
                false,
            ),
            (
                json!({"type":"integer","format":"int32"}),
                json!({"type":"number"}),
                true,
            ),
            (
                json!({"type":"string"}),
                json!({"type":"string","format":"int64"}),
                false,
            ),
            (
                json!({"type":"array","items":{"type":"string"}}),
                json!({"type":"array","items":{"type":"number"}}),
                false,
            ),
            (
                json!({"type":"object"}),
                json!({"type":"object","additionalProperties":false}),
                false,
            ),
            (json!({"type":"string"}), Value::Null, true),
            (shapes(), shapes(), true),
        ] {
            assert_eq!(not_within(&n, &w).is_none(), fits, "{n} in {w}");
        }
    }

    #[test]
    fn the_number_of_entries_of_an_object_is_checked() {
        let s = json!({"type":"object","minProperties":1,"maxProperties":2});
        assert!(validate(&s, &json!({})).is_err());
        assert!(validate(&s, &json!({"a":1,"b":2})).is_ok());
        assert!(validate(&s, &json!({"a":1,"b":2,"c":3})).is_err());
    }
}
