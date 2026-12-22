// SPDX-License-Identifier: Apache-2.0
//! Short forms of value types (doctrine RUNTIME-04, ADR 0294), each with exactly one long form in the kernel's value model.
//!
//! A shape is a list of fields. A bare type is required and not null:
//!
//! ```yaml
//! input:
//!   title: text
//!   note: text?                 # may be left out
//!   parent: text | null         # must be given, may be null
//!   tags: text[]
//!   size: { is: int32, min: 1, max: 100, default: 10, optional: true }
//!   kind: { enum: [draft, final] }
//!   page: { is: text, ref: pages.page }
//!   place: { fields: { x: number, y: number } }
//!   labels: { map: text }
//!   shape: { either: kind, of: { dot: {}, circle: { r: number } } }
//! ```
//!
//! `$json` holds a long form as it is. Types used more than once stand under `types` by name.

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

type Wrong = Vec<(String, String)>;

const BUILT_IN: [(&str, &str); 13] = [
    ("text", r#"{"type":"string"}"#),
    ("bool", r#"{"type":"boolean"}"#),
    ("number", r#"{"type":"number"}"#),
    ("int32", r#"{"type":"integer","format":"int32"}"#),
    ("uint32", r#"{"type":"integer","format":"uint32"}"#),
    ("int64", r#"{"type":"string","format":"int64"}"#),
    ("uint64", r#"{"type":"string","format":"uint64"}"#),
    ("decimal", r#"{"type":"string","format":"decimal"}"#),
    ("bytes", r#"{"type":"string","format":"bytes"}"#),
    (
        "any",
        r#"{"type":["string","number","boolean","null","object","array"],"additionalProperties":true}"#,
    ),
    ("object", r#"{"type":"object","additionalProperties":true}"#),
    // the instance's own time: milliseconds since 1970, in UTC
    (
        "time",
        r#"{"type":"integer","minimum":0,"maximum":9007199254740991,"description":"Milliseconds since 1970-01-01 UTC"}"#,
    ),
    (
        "money",
        r#"{"type":"object","additionalProperties":false,"required":["amount","currency"],"properties":{"amount":{"type":"string","format":"decimal"},"currency":{"type":"string","minLength":3,"maxLength":3,"description":"The ISO 4217 code"}}}"#,
    ),
];

struct Types<'a> {
    named: BTreeMap<&'a str, &'a Value>,
    open: Vec<String>,
    wrong: Wrong,
    /// Types that contain themselves: told however deep they are found.
    cycles: Wrong,
}

/// Turn a declaration as it is written into a Manifest: every short form expanded, `types` gone.
pub fn expand(mut v: Value) -> Result<Value, Wrong> {
    let types = v
        .as_object_mut()
        .and_then(|o| o.remove("types"))
        .unwrap_or(json!({}));
    let Some(named) = types.as_object() else {
        return Err(vec![(
            "/types".into(),
            "`types` is a list of names, each with a type".into(),
        )]);
    };
    let mut t = Types {
        named: named.iter().map(|(k, v)| (k.as_str(), v)).collect(),
        open: vec![],
        wrong: vec![],
        cycles: vec![],
    };
    for (name, of) in named {
        let at = format!("/types/{name}");
        if BUILT_IN.iter().any(|(b, _)| b == name) {
            t.say(&at, format!("{name} is a type of its own already"));
        }
        t.open.push(name.clone());
        t.one(of, &at);
        t.open.pop();
    }
    t.places(&mut v, "");
    for (i, c) in v
        .get_mut("contracts")
        .and_then(|x| x.as_array_mut())
        .into_iter()
        .flatten()
        .enumerate()
    {
        t.places(c, &format!("/contracts/{i}"));
    }
    t.rules(&mut v);
    if let Some(s) = v.as_object_mut().and_then(|o| o.remove("settings")) {
        if v.get("settings_schema").is_some() {
            t.say(
                "/settings",
                "settings are given twice, as `settings` and `settings_schema`",
            );
        }
        v["settings_schema"] = t.shape(&s, "/settings");
    }
    t.wrong.append(&mut t.cycles);
    if t.wrong.is_empty() {
        Ok(v)
    } else {
        Err(t.wrong)
    }
}

impl Types<'_> {
    fn say(&mut self, at: &str, what: impl Into<String>) {
        self.wrong.push((at.into(), what.into()));
    }

    /// Every place of a Manifest or a Contract that holds a shape.
    fn places(&mut self, v: &mut Value, at: &str) {
        for (field, d) in v
            .get_mut("operations")
            .and_then(|x| x.as_object_mut())
            .into_iter()
            .flatten()
        {
            let Some(d) = d.as_object_mut() else { continue };
            for k in ["input", "output"] {
                let here = format!("{at}/operations/{field}/{k}");
                let s = d.get(k).cloned().unwrap_or(json!({}));
                d.insert(k.into(), self.shape(&s, &here));
            }
        }
        for (kind, d) in v
            .get_mut("events")
            .and_then(|x| x.as_object_mut())
            .into_iter()
            .flatten()
        {
            let Some(d) = d.as_object_mut() else { continue };
            let s = d.get("data").cloned().unwrap_or(json!({}));
            d.insert(
                "data".into(),
                self.shape(&s, &format!("{at}/events/{kind}/data")),
            );
        }
        if let Some(points) = v
            .pointer_mut("/defines/extension_points")
            .and_then(|p| p.as_object_mut())
        {
            for (name, d) in points {
                for k in ["input", "output", "data"] {
                    if let Some(s) = d.get(k).cloned() {
                        d[k] = self.shape(&s, &format!("{at}/defines/extension_points/{name}/{k}"));
                    }
                }
            }
        }
    }

    /// The types in `rules`: what a table takes and gives, what a calculation gives, what a fact answers.
    fn rules(&mut self, v: &mut Value) {
        let mut each =
            |kind: &str, f: &mut dyn FnMut(&mut Self, &mut Map<String, Value>, String)| {
                let all = v.pointer_mut(&format!("/rules/{kind}"));
                for (name, d) in all.and_then(|x| x.as_object_mut()).into_iter().flatten() {
                    if let Some(d) = d.as_object_mut() {
                        f(self, d, format!("/rules/{kind}/{name}"));
                    }
                }
            };
        each("tables", &mut |t, d, at| {
            for (k, s) in d
                .get_mut("in")
                .and_then(|i| i.as_object_mut())
                .into_iter()
                .flatten()
            {
                *s = t.one(s, &format!("{at}/in/{k}"));
            }
            if let Some(s) = d.get_mut("out") {
                *s = t.one(s, &format!("{at}/out"));
            }
        });
        each("values", &mut |t, d, at| {
            if let Some(s) = d.get_mut("type") {
                *s = t.one(s, &format!("{at}/type"));
            }
        });
        each("facts", &mut |t, d, at| {
            if let Some(s) = d.get_mut("gives") {
                *s = t.shape(s, &format!("{at}/gives"));
            }
        });
    }

    /// A shape: a list of fields, the name of a type, or a long form.
    fn shape(&mut self, v: &Value, at: &str) -> Value {
        match v {
            Value::Object(o) if o.contains_key("$json") => self.long(o, at),
            Value::Object(o) => self.fields(o, None, at),
            v => self.one(v, at),
        }
    }

    fn long(&mut self, o: &Map<String, Value>, at: &str) -> Value {
        if o.len() > 1 {
            self.say(at, "`$json` stands alone");
        }
        o["$json"].clone()
    }

    fn fields(&mut self, o: &Map<String, Value>, other: Option<&Value>, at: &str) -> Value {
        let (mut props, mut required) = (Map::new(), vec![]);
        for (name, of) in o {
            let at = format!("{at}/{name}");
            if name.starts_with('$') || name.is_empty() {
                self.say(&at, format!("{name:?} is not a name for a field"));
            }
            let (of, optional) = match of {
                Value::String(s) if s.trim_end().ends_with('?') => {
                    (json!(s.trim_end().trim_end_matches('?')), true)
                }
                Value::Object(d) => {
                    let mut d = d.clone();
                    let optional = d.remove("optional");
                    if optional.as_ref().is_some_and(|o| !o.is_boolean()) {
                        self.say(&at, "`optional` is true or false");
                    }
                    (Value::Object(d), optional == Some(json!(true)))
                }
                of => (of.clone(), false),
            };
            props.insert(name.clone(), self.one(&of, &at));
            if !optional {
                required.push(json!(name));
            }
        }
        let other = match other {
            None | Some(Value::Bool(false)) => json!(false),
            Some(Value::Bool(true)) => json!(true),
            Some(t) => self.one(t, &format!("{at}/other")),
        };
        let mut out = json!({"type": "object", "additionalProperties": other});
        if !props.is_empty() {
            out["properties"] = Value::Object(props);
        }
        if !required.is_empty() {
            out["required"] = Value::Array(required);
        }
        out
    }

    /// One type.
    fn one(&mut self, v: &Value, at: &str) -> Value {
        match v {
            Value::String(s) => self.word(s, at),
            Value::Object(o) if o.contains_key("$json") => self.long(o, at),
            Value::Object(o) => self.described(o, at),
            _ => {
                self.say(
                    at,
                    "a type is a name such as text, or a description such as { is: text, max: 80 }",
                );
                Value::Null
            }
        }
    }

    fn word(&mut self, s: &str, at: &str) -> Value {
        let s = s.trim();
        if let Some(of) = s.strip_suffix("| null") {
            let t = self.word(of, at);
            return self.nullable(t, at);
        }
        if let Some(of) = s.strip_suffix("[]") {
            return json!({"type": "array", "items": self.word(of, at)});
        }
        if s.ends_with('?') {
            self.say(at, "only a field can be left out (`?`)");
            return Value::Null;
        }
        if let Some((_, long)) = BUILT_IN.iter().find(|(name, _)| *name == s) {
            return serde_json::from_str(long).unwrap_or_default();
        }
        let Some(of) = self.named.get(s).copied() else {
            let known: Vec<&str> = BUILT_IN
                .iter()
                .map(|b| b.0)
                .chain(self.named.keys().copied())
                .collect();
            self.say(
                at,
                format!("there is no type {s:?} (known: {})", known.join(", ")),
            );
            return Value::Null;
        };
        if self.open.iter().any(|o| o == s) {
            let what = format!("the type {s} contains itself");
            if self.cycles.iter().all(|c| c.1 != what) {
                self.cycles.push((at.into(), what));
            }
            return Value::Null;
        }
        self.open.push(s.into());
        let before = self.wrong.len();
        let out = self.one(of, at);
        // what is wrong inside a named type is told where it is written, once
        self.wrong.truncate(before);
        self.open.pop();
        out
    }

    fn nullable(&mut self, mut t: Value, at: &str) -> Value {
        if let Some(options) = t.get_mut("enum").and_then(|e| e.as_array_mut()) {
            options.push(Value::Null);
        } else {
            match t.get("type").cloned() {
                Some(Value::String(one)) => t["type"] = json!([one, "null"]),
                _ => self.say(at, "this type cannot also be null"),
            }
        }
        t
    }

    fn described(&mut self, o: &Map<String, Value>, at: &str) -> Value {
        const FORMS: [&str; 6] = ["is", "enum", "fields", "list", "map", "either"];
        let forms: Vec<&str> = FORMS.into_iter().filter(|f| o.contains_key(*f)).collect();
        let [form] = forms[..] else {
            self.say(
                at,
                format!("says what it is with exactly one of {}", FORMS.join(", ")),
            );
            return Value::Null;
        };
        let mut used = vec![
            form, "about", "default", "nullable", "min", "max", "ref", "secret", "tier", "apply",
            "title",
        ];
        let of = &o[form];
        let mut t = match form {
            "is" => self.one(of, at),
            "enum" => {
                if !of.as_array().is_some_and(|a| !a.is_empty()) {
                    self.say(at, "`enum` is a list of values");
                }
                json!({ "enum": of })
            }
            "fields" => {
                used.push("other");
                match of.as_object() {
                    Some(f) => self.fields(f, o.get("other"), at),
                    None => {
                        self.say(at, "`fields` is a list of fields");
                        Value::Null
                    }
                }
            }
            "list" => json!({"type": "array", "items": self.one(of, at)}),
            "map" => json!({"type": "object", "additionalProperties": self.one(of, at)}),
            _ => {
                used.push("of");
                let tag = of.as_str().unwrap_or("");
                let mut all = vec![];
                for (name, f) in o
                    .get("of")
                    .and_then(|a| a.as_object())
                    .into_iter()
                    .flatten()
                {
                    let at = format!("{at}/of/{name}");
                    let Some(f) = f.as_object().filter(|f| !f.contains_key(tag)) else {
                        self.say(
                            &at,
                            format!("an alternative is a list of fields without {tag}"),
                        );
                        continue;
                    };
                    let mut one = self.fields(f, None, &at);
                    one["properties"][tag] = json!({ "const": name });
                    let mut required = one["required"].as_array().cloned().unwrap_or_default();
                    required.push(json!(tag));
                    one["required"] = Value::Array(required);
                    all.push(one);
                }
                if tag.is_empty() || all.is_empty() {
                    self.say(at, "`either` names the field that tells them apart, and `of` lists the alternatives");
                }
                json!({"discriminator": {"propertyName": tag}, "oneOf": all})
            }
        };
        if let Some(k) = o.keys().find(|k| !used.contains(&k.as_str())) {
            self.say(at, format!("{k:?} means nothing here"));
        }
        if !t.is_object() {
            return t;
        }
        let kind = t["type"].as_str().unwrap_or("").to_string();
        for (k, rules) in [
            ("min", ["minLength", "minItems", "minProperties", "minimum"]),
            ("max", ["maxLength", "maxItems", "maxProperties", "maximum"]),
        ] {
            let Some(limit) = o.get(k) else { continue };
            let rule = match (kind.as_str(), t.get("format").and_then(|f| f.as_str())) {
                ("string", Some("int64" | "uint64")) => rules[3],
                ("string", None) => rules[0],
                ("array", _) => rules[1],
                ("object", _) => rules[2],
                ("integer" | "number", _) => rules[3],
                _ => {
                    self.say(at, format!("`{k}` cannot be checked on this type"));
                    continue;
                }
            };
            t[rule] = limit.clone();
        }
        for (k, long) in [
            ("about", "description"),
            ("title", "title"),
            ("default", "default"),
            ("ref", "x-resource"),
            ("secret", "x-secret"),
            ("tier", "x-tier"),
            ("apply", "x-apply"),
        ] {
            if let Some(v) = o.get(k) {
                t[long] = v.clone();
            }
        }
        if o.contains_key("ref") && kind != "string" {
            self.say(at, "a reference is text: the id of the resource");
        }
        match o.get("nullable") {
            Some(Value::Bool(true)) => self.nullable(t, at),
            None | Some(Value::Bool(false)) => t,
            _ => {
                self.say(at, "`nullable` is true or false");
                t
            }
        }
    }
}
