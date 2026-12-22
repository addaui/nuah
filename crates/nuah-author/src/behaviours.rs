// SPDX-License-Identifier: Apache-2.0
//! Expands the `behaviours` a plugin chose into ordinary declarations (doctrine DATA-03, ADR 0310 to 0315): operations, their inputs and
//! answers, and the stored fields they need. What comes out is a plain Manifest; `behaviours.json` says which handler does what and
//! which line asked for each part. Nothing is guessed: a name that is taken, a field that is not listed, or a choice that needs another
//! one is a mistake, never settled by order.

use nuah_behaviours::*;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

type Wrong = Vec<(String, String)>;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    source: String,
    version: u64,
    resources: BTreeMap<String, Chosen>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chosen {
    collection: String,
    /// The permission to see, list and export.
    read: String,
    /// The permission to write.
    change: String,
    #[serde(rename = "use")]
    uses: Vec<String>,
    /// Behaviours the plugin answers itself, with an operation of the same name.
    #[serde(default)]
    replace: Vec<String>,
    #[serde(default)]
    input: Vec<String>,
    #[serde(default)]
    view: Vec<String>,
    title: Option<String>,
    transfer: Option<Transfer>,
}

/// Words of a Collection schema that mean nothing in an operation's input or answer.
const STORED_ONLY: [&str; 8] = [
    "index",
    "unique",
    "search",
    "renamed_from",
    "removed",
    "default",
    "x-ref",
    "x-secret",
];

fn plain(s: &Value) -> Value {
    match s {
        Value::Object(o) => Value::Object(
            o.iter()
                .filter(|(k, _)| !STORED_ONLY.contains(&k.as_str()))
                .map(|(k, v)| {
                    let v = match (k.as_str(), v) {
                        // the names in here are fields, not words
                        ("properties", Value::Object(p)) => {
                            Value::Object(p.iter().map(|(n, s)| (n.clone(), plain(s))).collect())
                        }
                        ("items" | "additionalProperties", s) => plain(s),
                        ("oneOf", Value::Array(a)) => a.iter().map(plain).collect(),
                        _ => v.clone(),
                    };
                    (k.clone(), v)
                })
                .collect(),
        ),
        other => other.clone(),
    }
}
fn object(properties: Map<String, Value>, required: Vec<String>) -> Value {
    json!({"type": "object", "additionalProperties": false, "required": required, "properties": properties})
}
fn id() -> Value {
    json!({"type": "string", "minLength": 1, "maxLength": 200})
}

/// Expand `v["behaviours"]` in place. `at` gives the file and line of a pointer. Answers `behaviours.json`, or `None` when the plugin
/// chose no Behaviours.
pub fn expand(v: &mut Value, at: &dyn Fn(&str) -> String) -> Result<Option<Made>, Wrong> {
    let Some(raw) = v.as_object_mut().and_then(|o| o.remove("behaviours")) else {
        return Ok(None);
    };
    let one = |p: &str, what: String| vec![(p.to_string(), what)];
    let w: Written =
        serde_json::from_value(raw).map_err(|e| one("/behaviours", format!("behaviours: {e}")))?;
    if w.source != SOURCE {
        return Err(one(
            "/behaviours/source",
            format!(
                "there are no behaviours called {}; this tool knows {SOURCE}",
                w.source
            ),
        ));
    }
    if w.version != VERSION {
        return Err(one(
            "/behaviours/version",
            format!(
                "this tool knows version {VERSION} of {SOURCE}, not version {}",
                w.version
            ),
        ));
    }
    let mut made = Made {
        source: w.source,
        version: w.version,
        resources: BTreeMap::new(),
        made: vec![],
    };
    let mut wrong = vec![];
    for (name, c) in w.resources {
        let place = format!("/behaviours/resources/{name}");
        let mut e = Expansion {
            name: &name,
            place: &place,
            at,
            wrong: vec![],
            made: vec![],
        };
        if let Some(r) = e.resource(v, c) {
            made.resources.insert(name.clone(), r);
        }
        wrong.append(&mut e.wrong);
        made.made.append(&mut e.made);
    }
    let mut seen = BTreeSet::new();
    for r in made.resources.values() {
        if !seen.insert(&r.collection) {
            wrong.push((
                "/behaviours/resources".into(),
                format!("two resources use the collection {}", r.collection),
            ));
        }
    }
    if wrong.is_empty() {
        Ok(Some(made))
    } else {
        Err(wrong)
    }
}

struct Expansion<'a> {
    name: &'a str,
    place: &'a str,
    at: &'a dyn Fn(&str) -> String,
    wrong: Wrong,
    made: Vec<Part>,
}

impl Expansion<'_> {
    fn say(&mut self, field: &str, what: impl Into<String>) {
        self.wrong
            .push((format!("{}{field}", self.place), what.into()));
    }
    fn note(&mut self, path: String, behaviour: &str) {
        let at = (self.at)(&format!("{}/use", self.place));
        self.made.push(Part {
            path,
            behaviour: behaviour.into(),
            at,
        });
    }
    fn verbs(&mut self, field: &str, words: &[String]) -> BTreeSet<Behaviour> {
        let mut out = BTreeSet::new();
        for u in words {
            match serde_json::from_value(json!(u)) {
                Ok(b) => {
                    if !out.insert(b) {
                        self.say(field, format!("{u} is chosen twice"));
                    }
                }
                Err(_) => self.say(
                    field,
                    format!("there is no behaviour {u:?}; deleting for good is not one, the plugin decides about that itself"),
                ),
            }
        }
        out
    }

    fn resource(&mut self, v: &mut Value, c: Chosen) -> Option<Resource> {
        use Behaviour::*;
        let uses = self.verbs("/use", &c.uses);
        let own = self.verbs("/replace", &c.replace);
        for (what, needs) in [(Restore, Trash), (Trash, Read), (Edit, Read)] {
            if uses.contains(&what) && !uses.contains(&needs) {
                let word = |b: Behaviour| json!(b).as_str().unwrap_or("").to_string();
                self.say("/use", format!("{} needs {}", word(what), word(needs)));
            }
        }
        for o in &own {
            if !uses.contains(o) {
                self.say("/replace", "only a behaviour that is used can be replaced");
            }
        }
        let schema = v
            .pointer(&format!("/data/schema/collections/{}", c.collection))
            .cloned();
        let Some(schema) = schema else {
            self.say(
                "/collection",
                format!("the plugin has no collection {}", c.collection),
            );
            return None;
        };
        if schema["per_subject"] != true {
            self.say(
                "/collection",
                format!(
                    "{} is not `per_subject`: these behaviours work on what belongs to one person",
                    c.collection
                ),
            );
        }
        for (field, p) in [("/read", &c.read), ("/change", &c.change)] {
            if v["permissions"].get(p).is_none() {
                self.say(field, format!("the plugin declares no permission {p}"));
            }
        }
        let props = schema["properties"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        let need: Vec<String> =
            serde_json::from_value(schema["required"].clone()).unwrap_or_default();

        // ---- the fields each surface gets, by name ----
        let writes = uses.contains(&Create) || uses.contains(&Edit);
        let empty = vec![];
        let transfer = c
            .transfer
            .as_ref()
            .filter(|_| uses.contains(&Export) || uses.contains(&Import));
        if transfer.is_none() && (uses.contains(&Export) || uses.contains(&Import)) {
            self.say("/use", "export and import need `transfer`: the format, its fields, what makes two the same, and how many");
        }
        let title: Vec<String> = c.title.iter().cloned().collect();
        for (field, list) in [
            ("/input", &c.input),
            ("/view", &c.view),
            ("/title", &title),
            ("/transfer", transfer.map_or(&empty, |t| &t.fields)),
        ] {
            let mut seen = BTreeSet::new();
            for f in list {
                match props.get(f).filter(|s| s["removed"] != true) {
                    None => self.say(field, format!("{} has no field {f:?}", c.collection)),
                    Some(s) if s["x-secret"] == true && field != "/input" => {
                        self.say(field, format!("{f} is a secret and is never shown"))
                    }
                    Some(_) if !seen.insert(f) => self.say(field, format!("{f} is listed twice")),
                    _ => {}
                }
                if [TOUCHED, TRASHED, "id", "rev", "clear", "trashed"].contains(&f.as_str()) {
                    self.say(field, format!("{f} is kept by the behaviours"));
                }
            }
        }
        if writes && c.input.is_empty() {
            self.say("/input", "say which fields may be written");
        }
        if c.view.is_empty() {
            self.say("/view", "say which fields are shown");
        }
        if uses.contains(&Recent)
            && !c
                .title
                .as_ref()
                .is_some_and(|t| props.get(t).is_some_and(|s| s["type"] == "string"))
        {
            self.say("/title", "recent shows one text field; name it in `title`");
        }
        for f in &need {
            if uses.contains(&Create) && !c.input.contains(f) {
                self.say(
                    "/input",
                    format!("{f} is required in {} but cannot be written", c.collection),
                );
            }
            if uses.contains(&Import) && transfer.is_some_and(|t| !t.fields.contains(f)) {
                self.say(
                    "/transfer",
                    format!("{f} is required in {} but not in the format", c.collection),
                );
            }
        }
        if let Some(t) = transfer {
            if !t.fields.contains(&t.same) {
                self.say(
                    "/transfer",
                    format!(
                        "{} decides what is the same, so it must be in the format",
                        t.same
                    ),
                );
            }
            if t.most == 0 || t.most > 1000 {
                self.say("/transfer", "`most` is from 1 to 1000 rows");
            }
        }
        if !self.wrong.is_empty() {
            return None;
        }

        // ---- the stored fields ----
        let at = format!("/data/schema/collections/{}/properties", c.collection);
        let mut keep = vec![(
            TOUCHED,
            json!({"type": "integer", "index": true, "default": 0, "description": "When it was last changed"}),
        )];
        if uses.contains(&Trash) {
            keep.push((TRASHED, json!({"type": ["integer", "null"], "default": null, "description": "When it went into the trash"})));
        }
        for (f, s) in keep {
            if props.contains_key(f) {
                self.say(
                    "/collection",
                    format!(
                        "{} has a field {f} already, which the behaviours need for themselves",
                        c.collection
                    ),
                );
                continue;
            }
            v.pointer_mut(&at)?.as_object_mut()?.insert(f.into(), s);
            self.note(
                format!("data/schema/collections/{}/{f}", c.collection),
                match f {
                    TRASHED => "trash",
                    _ => "all",
                },
            );
        }

        // ---- the operations ----
        let some = |fields: &[String]| -> Map<String, Value> {
            fields
                .iter()
                .map(|f| (f.clone(), plain(&props[f])))
                .collect()
        };
        let required = |fields: &[String]| -> Vec<String> {
            fields
                .iter()
                .filter(|f| need.contains(f))
                .cloned()
                .collect()
        };
        let view = {
            let mut p = some(&c.view);
            let mut r = required(&c.view);
            p.insert("id".into(), id());
            p.insert("rev".into(), json!({"type": "integer", "format": "uint32"}));
            r.extend(["id".into(), "rev".into()]);
            if uses.contains(&Trash) {
                p.insert("trashed".into(), json!({"type": "boolean"}));
                r.push("trashed".into());
            }
            object(p, r)
        };
        let the_id = || {
            object(
                Map::from_iter([("id".to_string(), id())]),
                vec!["id".into()],
            )
        };
        let none = || object(Map::new(), vec![]);
        let row = transfer.map_or(Value::Null, |t| {
            object(some(&t.fields), required(&t.fields))
        });
        let n = self.name;
        let op = |suffix: &str| format!("{n}.{suffix}");
        let why = |list: &[(&str, &str)]| -> Value {
            list.iter()
                .map(|(r, t)| (op(r), json!(t)))
                .collect::<Map<_, _>>()
                .into()
        };
        let mut make: Vec<(Behaviour, String, Value)> = vec![];
        for u in uses.iter().filter(|u| !own.contains(u)) {
            match u {
                Create => make.push((*u, op("create"), json!({
                    "kind": "command", "permission": c.change, "description": format!("Add one to {n}"),
                    "input": object(some(&c.input), required(&c.input)), "output": view,
                    "effects": {"changes": format!("Adds one to {n}"), "recovery": "irreversible", "retry": "with_key"}}))),
                Read => make.push((*u, op("get"), json!({
                    "kind": "query", "permission": c.read, "description": format!("Read one of {n}"), "input": the_id(), "output": view}))),
                List => {
                    let mut p = Map::from_iter([
                        ("limit".to_string(), json!({"type": "integer", "format": "uint32", "minimum": 1, "maximum": PAGE})),
                        ("after".to_string(), json!({"type": "integer", "format": "uint32", "minimum": 0})),
                    ]);
                    if uses.contains(&Trash) {
                        p.insert("trashed".into(), json!({"type": "boolean", "description": "What is in the trash instead"}));
                    }
                    make.push((*u, op("list"), json!({
                        "kind": "query", "permission": c.read, "description": format!("List your {n}, last changed first"),
                        "input": object(p, vec![]),
                        "output": object(Map::from_iter([
                            ("items".to_string(), json!({"type": "array", "items": view})),
                            ("next".to_string(), json!({"type": ["integer", "null"], "format": "uint32"}))]), vec!["items".into(), "next".into()])})));
                }
                Edit => {
                    let mut p = some(&c.input);
                    p.insert("id".into(), id());
                    p.insert("rev".into(), json!({"type": "integer", "format": "uint32", "minimum": 1, "description": "The revision you read"}));
                    let free: Vec<&String> = c.input.iter().filter(|f| !need.contains(f)).collect();
                    if !free.is_empty() {
                        p.insert("clear".into(), json!({"type": "array", "maxItems": free.len(), "items": {"type": "string", "enum": free}, "description": "Fields to empty"}));
                    }
                    make.push((*u, op("edit"), json!({
                        "kind": "command", "permission": c.change, "description": format!("Change one of {n}"),
                        "input": object(p, vec!["id".into(), "rev".into()]), "output": view,
                        "reasons": why(&[("trashed", "It is in the trash"), ("changed", "It changed since it was read")]),
                        "effects": {"changes": format!("Changes one of {n}"), "recovery": "irreversible", "retry": "with_key"}})));
                }
                Trash => {
                    let mut e = json!({"changes": "Hides it from lists, Recent and exports; what it points at stays", "recovery": "irreversible", "retry": "safe"});
                    if uses.contains(&Restore) {
                        e["recovery"] = json!("reversible");
                        e["undo"] = json!(op("restore"));
                    }
                    make.push((*u, op("trash"), json!({
                        "kind": "command", "permission": c.change, "description": format!("Put one of {n} in the trash"),
                        "input": the_id(), "output": none(), "effects": e})));
                }
                Restore => make.push((*u, op("restore"), json!({
                    "kind": "command", "permission": c.change, "description": format!("Take one of {n} out of the trash"),
                    "input": the_id(), "output": view,
                    "effects": {"changes": "Shows it again", "recovery": "reversible", "undo": op("trash"), "retry": "safe"}}))),
                Recent => {
                    let t = c.title.as_ref()?;
                    let item = object(Map::from_iter([
                        ("title".to_string(), plain(&props[t])),
                        ("ref".to_string(), object(Map::from_iter([("to".to_string(), json!({"const": c.collection, "type": "string"})), ("id".to_string(), id())]), vec!["to".into(), "id".into()])),
                    ]), vec!["ref".into()]);
                    make.push((*u, op("recent"), json!({
                        "kind": "query", "permission": c.read, "description": format!("The last {RECENT} of {n} you changed"), "input": none(),
                        "output": object(Map::from_iter([("items".to_string(), json!({"type": "array", "maxItems": RECENT, "items": item}))]), vec!["items".into()])})));
                }
                Export => {
                    let next = json!({"type": ["object", "null"], "additionalProperties": false, "required": ["at", "state"],
                        "properties": {"at": {"type": "integer", "format": "uint32", "minimum": 0}, "state": {"type": "string"}}});
                    let t = transfer?;
                    let file = object(Map::from_iter([("format".to_string(), json!({"type": "string", "const": t.format})), ("items".to_string(), json!({"type": "array", "maxItems": PAGE, "items": row}))]), vec!["format".into(), "items".into()]);
                    make.push((*u, op("export"), json!({
                        "kind": "query", "permission": c.read, "description": format!("Your {n} in the format {}, page by page. Not a backup", t.format),
                        "input": object(Map::from_iter([("after".to_string(), next.clone())]), vec![]),
                        "output": object(Map::from_iter([("file".to_string(), file), ("total".to_string(), json!({"type": "integer", "format": "uint32"})), ("next".to_string(), next)]), vec!["file".into(), "total".into(), "next".into()]),
                        "reasons": why(&[("export_changed", "Something changed since the first page"), ("export_too_large", "There is more than an export holds")])})));
                }
                Import => {
                    let t = transfer?;
                    // rows are open here: a wrong one is told by its number, in the preview
                    let file = json!({"type": "object", "additionalProperties": false, "required": ["format", "items"], "properties": {
                        "format": {"type": "string"},
                        "items": {"type": "array", "maxItems": t.most, "items": {"type": "object", "additionalProperties": true}}}});
                    let input = |more: Option<(&str, Value)>| {
                        let mut p = Map::from_iter([("file".to_string(), file.clone()), ("duplicates".to_string(), json!({"type": "string", "enum": ["skip", "refuse"], "description": format!("What to do with a row whose {} is there already", t.same)}))]);
                        let mut r = vec!["file".to_string(), "duplicates".into()];
                        if let Some((k, s)) = more {
                            p.insert(k.into(), s);
                            r.push(k.into());
                        }
                        object(p, r)
                    };
                    let count = || json!({"type": "integer", "format": "uint32"});
                    make.push((*u, op("import.preview"), json!({
                        "kind": "query", "permission": c.change, "description": "What an import would do. Writes nothing and fetches nothing",
                        "input": input(None),
                        "output": object(Map::from_iter([
                            ("adds".to_string(), count()), ("duplicates".to_string(), count()),
                            ("wrong".to_string(), json!({"type": "array", "items": {"type": "object", "additionalProperties": false, "required": ["row", "why"], "properties": {"row": count(), "why": {"type": "string"}}}})),
                            ("preview".to_string(), json!({"type": "string"}))]), ["adds", "duplicates", "wrong", "preview"].map(String::from).into())})));
                    make.push((*u, op("import"), json!({
                        "kind": "command", "permission": c.change, "description": "Import exactly what a preview showed: all of it or nothing",
                        "input": input(Some(("preview", json!({"type": "string", "description": "From the preview"})))),
                        "output": object(Map::from_iter([("added".to_string(), count()), ("skipped".to_string(), count())]), vec!["added".into(), "skipped".into()]),
                        "reasons": why(&[("preview_changed", "The preview showed something else"), ("rows_wrong", "Some rows are wrong"), ("duplicates", "Some rows are there already")]),
                        "effects": {"changes": format!("Adds the rows to {n}"), "recovery": "irreversible", "retry": "with_key", "preview": op("import.preview")}})));
                }
            }
        }
        // a handler of the plugin's own keeps the promises of the one it stands for
        for o in &own {
            for suffix in o.operations() {
                let name = op(suffix);
                let Some(d) = v["operations"].get(&name) else {
                    self.say(
                        "/replace",
                        format!("the plugin says it answers {name} itself but does not declare it"),
                    );
                    continue;
                };
                let query =
                    matches!(o, Read | List | Recent | Export) || *suffix == "import.preview";
                let (kind, permission) = (
                    if query { "query" } else { "command" },
                    if matches!(o, Read | List | Recent | Export) {
                        &c.read
                    } else {
                        &c.change
                    },
                );
                if d["kind"] != kind || d["permission"] != permission.as_str() {
                    self.wrong.push((format!("/operations/{name}"), format!("{name} stands for a behaviour, so it must be a {kind} with the permission {permission}")));
                }
            }
        }
        if !v["operations"].is_object() {
            v["operations"] = json!({});
        }
        for (u, name, d) in make {
            if v["operations"].get(&name).is_some() {
                self.wrong.push((format!("/operations/{name}"), format!("{name} is declared here and made by a behaviour; list it under `replace` or give it another name")));
                continue;
            }
            v["operations"][&name] = d;
            self.note(
                format!("operations/{name}"),
                json!(u).as_str().unwrap_or(""),
            );
        }
        Some(Resource {
            collection: c.collection,
            uses: uses.into_iter().filter(|u| !own.contains(u)).collect(),
            input: c.input,
            view: c.view,
            title: c.title,
            transfer: transfer.cloned(),
            row,
        })
    }
}
