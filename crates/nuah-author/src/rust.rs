// SPDX-License-Identifier: Apache-2.0
//! Typed Rust handlers and import clients for one plugin. The author implements `Handlers`; a declaration that changed no longer compiles
//! against an old handler. The generated code decides nothing: the kernel checks every call and every value all the same.

use crate::{distinct, imports, pascal, short, GENERATOR};
use nuah_kernel::{Manifest, OpKind};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::fmt::Write;

struct Types {
    out: String,
    names: BTreeSet<String>,
    wrong: Option<String>,
}

fn text(v: &Value) -> String {
    v.to_string()
}

fn doc(out: &mut String, indent: &str, s: &str) {
    for line in s.lines().filter(|l| !l.trim().is_empty()) {
        let _ = writeln!(out, "{indent}/// {}", line.trim());
    }
}

fn ident(name: &str) -> String {
    const WORDS: &str = " as async await break const continue dyn else enum extern false fn for if impl in let loop match mod move mut pub ref return static struct trait true type unsafe use where while abstract become box do final gen macro override priv try typeof unsized virtual yield ";
    let mut s: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    if s.is_empty()
        || s.starts_with(|c: char| c.is_ascii_digit())
        || ["self", "super", "crate", "_"].contains(&s.as_str())
    {
        s = format!("_{s}_");
    }
    if WORDS.contains(&format!(" {s} ")) {
        format!("r#{s}")
    } else {
        s
    }
}

impl Types {
    fn claim(&mut self, name: &str) {
        if !self.names.insert(name.into()) {
            self.wrong.get_or_insert(format!(
                "two types would both be called {name} in the generated code"
            ));
        }
    }

    /// The Rust type of a value; types it needs are written under `name`.
    fn of(&mut self, s: &Value, name: &str) -> String {
        let kinds: Vec<&str> = match &s["type"] {
            Value::String(t) => vec![t],
            Value::Array(a) => a.iter().filter_map(|t| t.as_str()).collect(),
            _ => vec![],
        };
        if let Some(options) = s["enum"].as_array() {
            let words: Vec<&str> = options.iter().filter_map(|o| o.as_str()).collect();
            let null = options.iter().any(Value::is_null);
            if words.is_empty() || words.len() + usize::from(null) != options.len() {
                return "serde_json::Value".into();
            }
            self.words(name, &words);
            return if null {
                format!("Option<{name}>")
            } else {
                name.into()
            };
        }
        if s["oneOf"].is_array() {
            return self.either(s, name);
        }
        let real: Vec<&str> = kinds.iter().copied().filter(|k| *k != "null").collect();
        let [kind] = real[..] else {
            return "serde_json::Value".into();
        };
        let t = match (kind, s["format"].as_str().unwrap_or("")) {
            ("boolean", _) => "bool".into(),
            ("number", _) => "f64".into(),
            ("integer", "int32") => "i32".into(),
            ("integer", "uint32") => "u32".into(),
            ("integer", _) => "i64".into(),
            ("string", "int64") => "nuah_kernel::Int64".into(),
            ("string", "uint64") => "nuah_kernel::Uint64".into(),
            ("string", "decimal") => "nuah_kernel::Decimal".into(),
            ("string", "bytes") => "nuah_kernel::Bytes".into(),
            ("string", _) => "String".into(),
            ("array", _) => format!("Vec<{}>", self.of(&s["items"], &format!("{name}Item"))),
            _ if s["properties"].is_object() || s["additionalProperties"] == json!(false) => {
                self.object(s, name, None);
                name.into()
            }
            _ if s["additionalProperties"].is_object() => {
                format!(
                    "std::collections::BTreeMap<String, {}>",
                    self.of(&s["additionalProperties"], &format!("{name}Entry"))
                )
            }
            _ => "serde_json::Map<String, serde_json::Value>".into(),
        };
        if kinds.contains(&"null") {
            format!("Option<{t}>")
        } else {
            t
        }
    }

    fn words(&mut self, name: &str, words: &[&str]) {
        self.claim(name);
        let variants: Vec<String> = words.iter().map(|w| pascal(w)).collect();
        if let Err(e) = distinct(variants.iter().cloned(), &format!("values of {name}")) {
            self.wrong.get_or_insert(e);
        }
        let _ = writeln!(self.out, "#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]\npub enum {name} {{");
        for (w, v) in words.iter().zip(variants) {
            let _ = writeln!(
                self.out,
                "    #[serde(rename = {})]\n    {v},",
                text(&json!(w))
            );
        }
        self.out += "}\n\n";
    }

    fn either(&mut self, s: &Value, name: &str) -> String {
        let tag = s["discriminator"]["propertyName"].as_str().unwrap_or("");
        let all: Vec<(&str, &Value)> = s["oneOf"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|a| Some((a["properties"][tag]["const"].as_str()?, a)))
            .collect();
        if all.len() != s["oneOf"].as_array().map_or(0, Vec::len) {
            return "serde_json::Value".into();
        }
        for (word, a) in &all {
            self.object(a, &format!("{name}{}", pascal(word)), Some(tag));
        }
        self.claim(name);
        let _ = writeln!(self.out, "#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]\n#[serde(tag = {})]\npub enum {name} {{", text(&json!(tag)));
        for (word, _) in &all {
            let v = pascal(word);
            let _ = writeln!(
                self.out,
                "    #[serde(rename = {})]\n    {v}({name}{v}),",
                text(&json!(word))
            );
        }
        self.out += "}\n\n";
        name.into()
    }

    fn object(&mut self, s: &Value, name: &str, without: Option<&str>) {
        self.claim(name);
        let required: Vec<&str> = s["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|k| k.as_str())
            .collect();
        let mut body = String::new();
        let mut idents = vec![];
        for (field, of) in s["properties"]
            .as_object()
            .into_iter()
            .flatten()
            .filter(|(f, _)| Some(f.as_str()) != without)
        {
            let t = self.of(of, &format!("{name}{}", pascal(field)));
            let id = ident(field);
            doc(&mut body, "    ", of["description"].as_str().unwrap_or(""));
            if id.trim_start_matches("r#") != field {
                let _ = writeln!(body, "    #[serde(rename = {})]", text(&json!(field)));
            }
            let t = if required.contains(&field.as_str()) {
                t
            } else if t.starts_with("Option<") {
                body += "    #[serde(default, deserialize_with = \"nuah_kernel::given\", skip_serializing_if = \"Option::is_none\")]\n";
                format!("Option<{t}>")
            } else {
                body += "    #[serde(default, skip_serializing_if = \"Option::is_none\")]\n";
                format!("Option<{t}>")
            };
            let _ = writeln!(body, "    pub {id}: {t},");
            idents.push(id);
        }
        match &s["additionalProperties"] {
            Value::Bool(false) => {}
            each => {
                let t = if each.is_object() {
                    self.of(each, &format!("{name}Entry"))
                } else {
                    "serde_json::Value".into()
                };
                let _ = writeln!(body, "    /// Every other field.\n    #[serde(flatten)]\n    pub other: std::collections::BTreeMap<String, {t}>,");
                idents.push("other".into());
            }
        }
        if let Err(e) = distinct(idents.into_iter(), &format!("fields of {name}")) {
            self.wrong.get_or_insert(e);
        }
        let _ = writeln!(self.out, "#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]\npub struct {name} {{\n{body}}}\n");
    }
}

/// The generated file. `known` holds the Manifests of plugins that are imported by name.
pub fn generate(m: &Manifest, known: &[Manifest]) -> Result<String, String> {
    let mut t = Types {
        out: String::new(),
        names: [
            "Handlers",
            "Tx",
            "Outbound",
            "Bindings",
            "Delivery",
            "Result",
            "Error",
            "Arc",
            "Serialize",
            "Deserialize",
        ]
        .map(String::from)
        .into(),
        wrong: None,
    };
    let (mut methods, mut binds, mut clients, mut reasons) =
        (String::new(), String::new(), String::new(), String::new());
    let listeners = m
        .listeners
        .iter()
        .map(|l| format!("on_{}", short(m, &l.id)));
    distinct(
        m.operations.keys().map(|o| short(m, o)).chain(listeners),
        "handlers",
    )?;
    for (op, d) in &m.operations {
        let s = short(m, op);
        let (name, f) = (pascal(&s), ident(&s));
        let input = t.of(&d.input, &format!("{name}Input"));
        let output = t.of(&d.output, &format!("{name}Output"));
        let (cx, bind) = if d.kind == OpKind::Outbound {
            ("Outbound<'_>", "outbound")
        } else {
            ("Tx<'_>", "op")
        };
        doc(&mut methods, "    ", &d.description);
        let _ = writeln!(
            methods,
            "    fn {f}(&self, cx: &mut {cx}, input: {input}) -> Result<{output}>;"
        );
        let _ = writeln!(
            binds,
            "    let me = h.clone();\n    b.{bind}({}, move |cx, i| to(me.{f}(cx, from(i)?)?));",
            text(&json!(op))
        );
    }
    for l in &m.listeners {
        let f = ident(&format!("on_{}", short(m, &l.id)));
        let _ = writeln!(
            methods,
            "    fn {f}(&self, tx: &mut Tx<'_>, d: &Delivery) -> Result<()>;"
        );
        let _ = writeln!(
            binds,
            "    let me = h.clone();\n    b.listener({}, move |tx, d| me.{f}(tx, d));",
            text(&json!(l.handler))
        );
    }
    let all: BTreeSet<&String> = m
        .operations
        .values()
        .flat_map(|d| d.reasons.keys())
        .chain(m.hooks.iter().flat_map(|h| h.reasons.keys()))
        .collect();
    distinct(
        all.iter().map(|r| short(m, r).to_ascii_uppercase()),
        "reasons",
    )?;
    for r in all {
        let _ = writeln!(
            reasons,
            "    pub const {}: &str = {};",
            short(m, r).to_ascii_uppercase(),
            text(&json!(r))
        );
    }
    for (alias, members) in imports(m, known)? {
        let client = pascal(alias);
        t.claim(&client);
        let (mut tx, mut out) = (String::new(), String::new());
        distinct(
            members.iter().map(|x| ident(x.name)),
            &format!("members of {alias}"),
        )?;
        for x in &members {
            let base = format!("{client}{}", pascal(x.name));
            let input = t.of(x.input, &format!("{base}Input"));
            let output = t.of(x.output, &format!("{base}Output"));
            let f = ident(x.name);
            let bare = f.trim_start_matches("r#");
            let (a, n) = (text(&json!(alias)), text(&json!(x.name)));
            let mut code = String::new();
            doc(&mut code, "    ", x.description);
            for r in &x.reasons {
                let _ = writeln!(code, "    /// Fails with the reason `{r}`.");
            }
            let _ = writeln!(code, "    pub fn {f}(&mut self, input: {input}) -> Result<{output}> {{\n        from(self.0.import({a}, {n}, to(input)?)?)\n    }}");
            let _ = writeln!(code, "    /// The same at the provider the thing already belongs to; no other answers for it.\n    pub fn {bare}_at(&mut self, provider: &str, input: {input}) -> Result<{output}> {{\n        from(self.0.import_at({a}, provider, {n}, to(input)?)?)\n    }}");
            out += &code;
            if x.kind != OpKind::Outbound {
                tx += &code;
            }
        }
        let _ = writeln!(clients, "/// What this plugin imports as `{alias}`: these members and no others.\npub struct {client}<'c, C>(pub &'c mut C);\n");
        for (cx, code) in [("Tx", tx), ("Outbound", out)] {
            let _ = writeln!(clients, "#[allow(dead_code)]\nimpl {client}<'_, {cx}<'_>> {{\n{code}    /// The provider that takes new work: keep it beside the id of what it makes.\n    pub fn provider(&self) -> Option<String> {{\n        self.0.provider({})\n    }}\n}}\n", text(&json!(alias)));
        }
    }
    if let Some(e) = t.wrong {
        return Err(e);
    }
    let reasons = if reasons.is_empty() {
        reasons
    } else {
        format!("/// The reasons this plugin fails with.\n#[allow(dead_code)]\npub mod reasons {{\n{reasons}}}\n\n")
    };
    Ok(format!(
        r#"// Generated by nuah-author (generator {GENERATOR}) from {} {}. Do not edit: change the declaration and generate again.

#[allow(unused_imports)]
use nuah_kernel::{{Bindings, Delivery, Error, Outbound, Result, Tx}};
#[allow(unused_imports)]
use serde::{{Deserialize, Serialize}};
use std::sync::Arc;

{}{clients}{reasons}/// What the plugin does. Each method is one declared Operation or Listener.
pub trait Handlers: Send + Sync + 'static {{
{methods}    /// Bind what has no typed form here: hooks, scopes, resources, extension points.
    fn others(self: Arc<Self>, _b: &mut Bindings)
    where
        Self: Sized,
    {{
    }}
}}

/// Connect the handlers to the kernel.
pub fn bind<H: Handlers>(h: Arc<H>, b: &mut Bindings) {{
{binds}    h.others(b);
}}

#[allow(dead_code)]
fn from<T: serde::de::DeserializeOwned>(v: serde_json::Value) -> Result<T> {{
    serde_json::from_value(v).map_err(|e| Error::internal(format!("a value does not have its declared shape: {{e}}")))
}}

#[allow(dead_code)]
fn to<T: Serialize>(v: T) -> Result<serde_json::Value> {{
    serde_json::to_value(v).map_err(|e| Error::internal(format!("a value cannot be written as JSON: {{e}}")))
}}
"#,
        m.id, m.version, t.out
    ))
}
