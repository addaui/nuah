// SPDX-License-Identifier: Apache-2.0
//! What one person adds to their own Face (doctrine FACE-03, ADR 0236): places and actions, each made of one Operation another plugin
//! offers at `personal.offer`.
//!
//! Three have to agree before anything runs: the plugin that owns the Operation offers it, the operator grants it to this plugin, and the
//! person agrees when adding. Each is asked again at every use, and so are the person's own rights, by the Operation itself. An addition is
//! data. It cannot carry code: no Face can yet keep foreign code away from the rest of the page, so code is refused rather than trusted.
//! Nothing here reaches another person, and safe mode stops all of it at once.

use nuah_kernel::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const FORMAT: &str = "personal/1";
/// How many additions one person can have.
pub const MOST: u64 = 20;
/// How many items one addition can have.
pub const ITEMS: usize = 30;
const KEPT: &str = "personal.additions";
const STATE: &str = "personal.state";

/// Fields that would need code to run in the page.
const CODE: [&str; 9] = [
    "code", "browser", "module", "script", "style", "html", "url", "frame", "worker",
];
/// Fields that belong to a plugin the operator installs.
const SERVER: [&str; 16] = [
    "hooks",
    "listeners",
    "operations",
    "permissions",
    "data",
    "requires",
    "imports",
    "provides",
    "defines",
    "settings",
    "slots",
    "events",
    "fills",
    "face",
    "grants",
    "roles",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ItemKind {
    /// Somewhere to look.
    Place,
    /// Something to do, on a press.
    Action,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    id: String,
    kind: ItemKind,
    label: BTreeMap<String, String>,
    operation: String,
    #[serde(default)]
    args: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    view: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Addition {
    format: String,
    id: String,
    label: BTreeMap<String, String>,
    items: Vec<Item>,
}

fn says(category: Category, reason: &str, message: impl Into<String>) -> Error {
    Error::new(category, reason, message).with_reason(reason)
}
fn word(s: &str) -> bool {
    (1..=60).contains(&s.len())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// Refuse what an addition may never hold, by the reason a person can act on.
fn no_foreign_parts(v: &Value) -> Result<()> {
    let items = v["items"].as_array().into_iter().flatten();
    for part in std::iter::once(v).chain(items) {
        for name in part.as_object().into_iter().flat_map(|o| o.keys()) {
            if CODE.contains(&name.as_str()) {
                return Err(says(Category::Unsupported, "personal.needs_isolation", format!("It holds {name}, which runs in the page. Code can only be added when it can be kept apart from sign-in, approvals and other plugins, and no Face can do that yet")));
            }
            if SERVER.contains(&name.as_str()) {
                return Err(says(
                    Category::Denied,
                    "personal.not_allowed",
                    format!("It holds {name}, which only a plugin the operator installs can have"),
                ));
            }
        }
    }
    Ok(())
}

fn read(v: &Value) -> Result<Addition> {
    no_foreign_parts(v)?;
    let a: Addition = serde_json::from_value(v.clone())
        .map_err(|e| Error::invalid("extension", &e.to_string()))?;
    let bad = |why: &str| Err(Error::invalid("extension", why));
    if a.format != FORMAT {
        return bad("is not of the format personal/1");
    }
    if !word(&a.id) || a.items.iter().any(|i| !word(&i.id)) {
        return bad("needs ids of small letters, digits, dashes and underscores");
    }
    if a.items.is_empty() || a.items.len() > ITEMS {
        return bad("needs between 1 and 30 items");
    }
    let labels = std::iter::once(&a.label).chain(a.items.iter().map(|i| &i.label));
    for l in labels {
        if l.get("en").is_none_or(|t| t.trim().is_empty()) || l.values().any(|t| t.len() > 200) {
            return bad(
                "needs an English label of at most 200 characters for itself and each item",
            );
        }
    }
    let ids: BTreeSet<&String> = a.items.iter().map(|i| &i.id).collect();
    if ids.len() != a.items.len() {
        return bad("uses an id twice");
    }
    Ok(a)
}

/// What this person may put in an addition now, by Operation.
fn offered(tx: &Tx) -> BTreeMap<String, Value> {
    tx.callable()
        .into_iter()
        .filter(|o| o["platform"] != true)
        .map(|mut o| {
            o.as_object_mut().map(|o| o.remove("platform"));
            (o["operation"].as_str().unwrap_or_default().to_string(), o)
        })
        .collect()
}
fn not_offered(op: &str) -> Error {
    says(
        Category::Denied,
        "personal.not_offered",
        format!("{op} cannot be used here"),
    )
}

/// The Operations it uses, after checking that each can be used that way.
fn needs(a: &Addition, offered: &BTreeMap<String, Value>) -> Result<BTreeSet<String>> {
    for i in &a.items {
        let o = offered
            .get(&i.operation)
            .ok_or_else(|| not_offered(&i.operation))?;
        if i.kind == ItemKind::Place && o["kind"] != "query" {
            return Err(Error::invalid(
                "extension",
                &format!(
                    "shows {}, which changes something; make it an action",
                    i.operation
                ),
            ));
        }
        if let Some(known) = o["input"]["properties"].as_object() {
            if let Some(n) = i.args.keys().find(|n| !known.contains_key(*n)) {
                return Err(Error::invalid(
                    "extension",
                    &format!("gives {n} to {}, which does not know it", i.operation),
                ));
            }
        }
    }
    Ok(a.items.iter().map(|i| i.operation.clone()).collect())
}

/// Where this person's document is kept. Two people may choose the same name.
fn place(tx: &Tx, id: &str) -> String {
    format!("{}/{id}", tx.who().subject)
}
fn kept(tx: &Tx, id: &str) -> Result<(Addition, BTreeSet<String>)> {
    let d = tx
        .get(KEPT, &place(tx, id))?
        .ok_or_else(|| Error::not_found("addition"))?;
    parts(&d.body)
}
fn parts(body: &Value) -> Result<(Addition, BTreeSet<String>)> {
    let broken = |e: serde_json::Error| Error::internal(format!("a stored addition: {e}"));
    Ok((
        serde_json::from_value(body["addition"].clone()).map_err(broken)?,
        serde_json::from_value(body["agreed"].clone()).map_err(broken)?,
    ))
}
fn keep(tx: &mut Tx, a: &Addition, agreed: &BTreeSet<String>) -> Result<()> {
    let (doc, at) = (place(tx, &a.id), tx.now());
    tx.put(
        KEPT,
        &doc,
        json!({"addition": a, "agreed": agreed, "at": at}),
        Expect::Any,
    )?;
    changed(tx)
}
/// Tell this person's Faces to forget what they show from additions and ask again.
fn changed(tx: &mut Tx) -> Result<()> {
    let me = tx.who().subject.clone();
    tx.emit("personal.changed", Audience::subject(&me), json!({}))
}
fn safe(tx: &Tx) -> Result<bool> {
    Ok(tx
        .get(STATE, &place(tx, "safe"))?
        .is_some_and(|d| d.body["on"] == true))
}
fn text<'v>(i: &'v Value, k: &str) -> &'v str {
    i[k].as_str().unwrap_or("")
}

pub struct Personal;
impl Plugin for Personal {
    fn manifest(&self) -> Manifest {
        let object = |fields: Value, required: &[&str]| json!({"type": "object", "additionalProperties": false, "required": required, "properties": fields});
        let any = json!({"type": "object", "additionalProperties": true, "properties": {}});
        let name = json!({"type": "string", "minLength": 1, "maxLength": 200});
        let words = json!({"type": "string"});
        let names = json!({"type": "array", "maxItems": ITEMS, "items": name});
        let nothing = object(json!({}), &[]);
        let one = object(json!({"id": name}), &["id"]);
        let of = object(json!({"id": name, "operation": name}), &["id", "operation"]);
        let many = json!({"type": "array", "items": any});
        let reasons = |which: &[&str]| -> Value {
            let all = [
                (
                    "personal.needs_isolation",
                    "It holds code, and no Face can keep that apart yet",
                ),
                (
                    "personal.not_allowed",
                    "It holds something only an installed plugin can have",
                ),
                (
                    "personal.not_offered",
                    "It uses work that is not offered, not granted or not allowed for this person",
                ),
                (
                    "personal.needs_agreement",
                    "The person has to agree to exactly the work it uses",
                ),
                ("personal.revoked", "The person took this work back from it"),
                ("personal.paused", "Safe mode is on"),
                ("personal.fixed", "The addition already says this value"),
            ];
            all.iter()
                .filter(|(k, _)| which.contains(k))
                .map(|(k, v)| (k.to_string(), json!(v)))
                .collect::<Map<_, _>>()
                .into()
        };
        let query = |description: &str, input: &Value, output: Value| json!({"kind": "query", "permission": "personal.use", "description": description, "input": input, "output": output});
        let command = |description: &str,
                       input: &Value,
                       changes: &str,
                       undo: &str,
                       why: &[&str]| {
            json!({"kind": "command", "permission": "personal.use", "description": description, "input": input, "output": nothing, "reasons": reasons(why),
                "effects": {"changes": changes, "recovery": "reversible", "undo": undo, "retry": "safe", "cancel": "finishes", "events": ["personal.changed"]}})
        };
        let stored = |fields: Value| json!({"type": "object", "per_subject": true, "x-lifecycle": "preferences", "x-refs": "complete", "properties": fields});
        let mut kept = stored(
            json!({"addition": {"type": "object"}, "agreed": {"type": "array", "items": words}, "at": {"type": "integer"}}),
        );
        kept["x-most"] = json!([{"name": "additions", "most": MOST}]);
        serde_json::from_value(json!({
            "manifest": 2, "id": "@nuah/personal", "version": "0.1.0", "name": "Personal additions", "publisher": "nuah", "namespaces": ["personal"],
            "description": "Lets a person add places and actions to their own Face, from work other plugins offer and the operator allows",
            "requires": {"capabilities": ["emit", "call:personal.offer"], "optional": ["call:personal.offer"]},
            "defines": {"extension_points": {"personal.offer": {"policy": "many", "description": "Operations a person may use in what they add for themselves", "input": null}}},
            "data": {"schema": {"version": 1, "collections": {KEPT: kept, STATE: stored(json!({"on": {"type": "boolean"}}))}}},
            "events": {"personal.changed": {"description": "What this person added, or what it may use, is not what it was", "data": nothing}},
            "permissions": {"personal.use": {"description": "Add places and actions to one's own Face", "default": ["member", "admin"]}},
            "operations": {
                "personal.offered": query("The work this person may use in an addition", &nothing, object(json!({"operations": many}), &["operations"])),
                "personal.list": query("What this person added, and what of it works now", &nothing, object(json!({"safe": {"type": "boolean"}, "extensions": many}), &["safe", "extensions"])),
                "personal.binding": query("What an item runs, if it may run now", &object(json!({"extension": name, "item": name}), &["extension", "item"]), object(json!({"operation": words, "args": any}), &["operation", "args"])),
                "personal.install": command("Add something, or replace what has the same id. `agree` names exactly the work it uses", &object(json!({"extension": any, "agree": names}), &["extension", "agree"]),
                    "Adds it to this person's own Face", "personal.remove", &["personal.needs_isolation", "personal.not_allowed", "personal.not_offered", "personal.needs_agreement"]),
                "personal.remove": command("Take an addition away", &one, "It is gone from this person's Face; what it worked with stays", "personal.install", &[]),
                "personal.revoke": command("Take one piece of work back from an addition", &of, "The addition can no longer use it", "personal.agree", &[]),
                "personal.agree": command("Let an addition use a piece of work again", &of, "The addition can use it", "personal.revoke", &["personal.not_offered"]),
                "personal.safe": command("Stop everything this person added, or go on with it", &object(json!({"on": {"type": "boolean"}}), &["on"]), "Nothing added runs while it is on", "personal.safe", &[]),
                "personal.run": {"kind": "outbound", "permission": "personal.use", "description": "Do what an item says, as this person", "reasons": reasons(&["personal.not_offered", "personal.revoked", "personal.paused", "personal.fixed"]),
                    "input": object(json!({"extension": name, "item": name, "input": any}), &["extension", "item"]),
                    "output": object(json!({"operation": words, "output": {"type": ["object", "array", "string", "number", "boolean", "null"], "additionalProperties": true}}), &["operation", "output"]),
                    "effects": {"changes": "Whatever the item's work says it changes", "external": "Whatever the item's work says it reaches", "recovery": "irreversible", "retry": "unsafe", "cancel": "finishes"}}
            }
        }))
        .expect("the manifest of @nuah/personal")
    }

    fn bind(&self, b: &mut Bindings) {
        b.op("personal.offered", |tx, _| {
            Ok(json!({"operations": offered(tx).into_values().collect::<Vec<_>>()}))
        });
        b.op("personal.list", |tx, _| {
            let (paused, offered) = (safe(tx)?, offered(tx));
            let mut out = vec![];
            for d in tx.query(KEPT, &Query::new())?.items {
                let (a, agreed) = parts(&d.body)?;
                let items: Vec<Value> = a.items.iter().map(|i| {
                    let o = offered.get(&i.operation);
                    let state = match (o, agreed.contains(&i.operation)) {
                        (None, _) => "unavailable",
                        (_, false) => "revoked",
                        _ if paused => "paused",
                        _ => "ready",
                    };
                    let o = o.cloned().unwrap_or(Value::Null);
                    let asks: Vec<&Value> = o["input"]["required"].as_array().into_iter().flatten()
                        .filter(|r| r.as_str().is_some_and(|r| !i.args.contains_key(r))).collect();
                    json!({"id": i.id, "kind": i.kind, "label": i.label, "operation": i.operation, "view": i.view, "state": state, "asks": asks,
                        "input": o["input"], "effects": o["effects"]})
                }).collect();
                out.push(json!({"id": a.id, "label": a.label, "items": items, "agreed": agreed, "at": d.body["at"]}));
            }
            Ok(json!({"safe": paused, "extensions": out}))
        });
        b.op("personal.install", |tx, i| {
            let a = read(&i["extension"])?;
            let needs = needs(&a, &offered(tx))?;
            let agree: BTreeSet<String> = i["agree"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_str().map(String::from))
                .collect();
            if agree != needs {
                return Err(says(
                    Category::Conflict,
                    "personal.needs_agreement",
                    format!(
                        "It uses {}; agree to exactly that",
                        needs.iter().cloned().collect::<Vec<_>>().join(", ")
                    ),
                )
                .with_params(json!({"needs": needs})));
            }
            keep(tx, &a, &needs)?;
            Ok(json!({}))
        });
        b.op("personal.remove", |tx, i| {
            if !tx.delete(KEPT, &place(tx, text(&i, "id")))? {
                return Err(Error::not_found("addition"));
            }
            changed(tx)?;
            Ok(json!({}))
        });
        b.op("personal.revoke", |tx, i| {
            let (a, mut agreed) = kept(tx, text(&i, "id"))?;
            if agreed.remove(text(&i, "operation")) {
                keep(tx, &a, &agreed)?;
            }
            Ok(json!({}))
        });
        b.op("personal.agree", |tx, i| {
            let (a, mut agreed) = kept(tx, text(&i, "id"))?;
            let op = text(&i, "operation");
            if !a.items.iter().any(|x| x.operation == op) || !offered(tx).contains_key(op) {
                return Err(not_offered(op));
            }
            agreed.insert(op.into());
            keep(tx, &a, &agreed)?;
            Ok(json!({}))
        });
        b.op("personal.safe", |tx, i| {
            let doc = place(tx, "safe");
            tx.put(STATE, &doc, json!({"on": i["on"]}), Expect::Any)?;
            changed(tx)?;
            Ok(json!({}))
        });
        b.op("personal.binding", |tx, i| {
            let (a, agreed) = kept(tx, text(&i, "extension"))?;
            let item = a
                .items
                .iter()
                .find(|x| x.id == text(&i, "item"))
                .ok_or_else(|| Error::not_found("item"))?;
            if safe(tx)? {
                return Err(says(Category::Denied, "personal.paused", "Safe mode is on"));
            }
            if !agreed.contains(&item.operation) {
                return Err(says(
                    Category::Denied,
                    "personal.revoked",
                    "This addition may no longer do that",
                ));
            }
            if !offered(tx).contains_key(&item.operation) {
                return Err(not_offered(&item.operation));
            }
            Ok(json!({"operation": item.operation, "args": item.args}))
        });
        b.outbound("personal.run", |cx, i| {
            let b = cx.call("personal.binding", json!({"extension": i["extension"], "item": i["item"]}))?;
            let op = text(&b, "operation");
            let mut input = b["args"].as_object().cloned().unwrap_or_default();
            for (k, v) in i["input"].as_object().into_iter().flatten() {
                if input.contains_key(k) {
                    return Err(says(Category::Invalid, "personal.fixed", format!("{k} is already set by the addition")));
                }
                input.insert(k.clone(), v.clone());
            }
            // which addition asked stays on the record beside the operation's own
            cx.log(Level::Info, "personal.run", json!({"by": cx.who().subject, "extension": i["extension"], "item": i["item"], "operation": op}));
            let output = cx.call(op, Value::Object(input))?;
            Ok(json!({"operation": op, "output": output}))
        });
    }
}
