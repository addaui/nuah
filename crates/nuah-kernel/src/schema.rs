// SPDX-License-Identifier: Apache-2.0
//! A small JSON-Schema subset. The contract is checked by the kernel before any plugin code runs,
//! so every handler can trust the shape of its input.
//!
//! Supported: type (string or list), enum, required, properties, additionalProperties (false, or a
//! schema for the other keys), minLength, maxLength, minimum, maximum, items, minItems, maxItems,
//! minProperties, maxProperties. A rule outside this list is refused when the declaration is read ([`unsupported`]): a rule that is
//! written down and never checked is worse than none.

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
            let f = n.as_f64().unwrap_or(0.0);
            if let Some(min) = obj.get("minimum").and_then(|m| m.as_f64()) {
                if f < min {
                    return Err(Error::invalid(name, &format!("must be at least {min}")));
                }
            }
            if let Some(max) = obj.get("maximum").and_then(|m| m.as_f64()) {
                if f > max {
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

    #[test]
    fn the_number_of_entries_of_an_object_is_checked() {
        let s = json!({"type":"object","minProperties":1,"maxProperties":2});
        assert!(validate(&s, &json!({})).is_err());
        assert!(validate(&s, &json!({"a":1,"b":2})).is_ok());
        assert!(validate(&s, &json!({"a":1,"b":2,"c":3})).is_err());
    }
}
