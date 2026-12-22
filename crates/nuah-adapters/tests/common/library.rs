// SPDX-License-Identifier: Apache-2.0
//! Plugins that point at each other's documents, on a database the test can start again: images, pages with comments, a journal,
//! short-lived previews and a keeper with the `storage` capability.
#![allow(dead_code)]
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::Arc;

/// A database that outlives a Core.
pub struct Shared(pub Arc<dyn Db>);
/// The memory database, or SQLite with `NUAH_TEST_DB=sqlite`.
pub fn fresh() -> Arc<dyn Db> {
    match std::env::var("NUAH_TEST_DB").as_deref() {
        Ok("sqlite") => sqlite(),
        _ => Arc::new(MemoryDb::new()),
    }
}
pub fn sqlite() -> Arc<dyn Db> {
    Arc::new(SqliteDb::open(":memory:").unwrap())
}
impl Plugin for Shared {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id":"@test/db","version":"1.0.0","fills":"db"})).unwrap()
    }
    fn fill(&self, _: &Value) -> Result<Option<PortImpl>> {
        Ok(Some(PortImpl::Db(self.0.clone())))
    }
}

type Extract = fn(&str, &Value) -> Vec<Reference>;

/// A plugin that stores what it is told to: `<ns>.put`, `<ns>.remove`, `<ns>.get`, `<ns>.list`, each with `c` (collection) and `id`.
pub struct Store {
    pub id: &'static str,
    pub ns: &'static str,
    pub schema: Value,
    pub resources: Vec<&'static str>,
    pub extract: Option<Extract>,
}
impl Plugin for Store {
    fn manifest(&self) -> Manifest {
        let ns = self.ns;
        serde_json::from_value(json!({
            "id": self.id, "version": "1.0.0", "namespaces": [ns], "resources": self.resources,
            "data": {"schema": self.schema},
            "permissions": {format!("{ns}.use"): {"default": ["member"]}},
            "operations": {
                format!("{ns}.put"): {"kind": "command", "permission": format!("{ns}.use")},
                format!("{ns}.remove"): {"kind": "command", "permission": format!("{ns}.use")},
                format!("{ns}.get"): {"kind": "query", "permission": format!("{ns}.use")},
                format!("{ns}.list"): {"kind": "query", "permission": format!("{ns}.use")}
            }
        }))
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        let s = |v: &Value| v.as_str().unwrap().to_string();
        for kind in &self.resources {
            // `image.item` is answered from the collection `image.items`: the owner, and whoever it is shared with
            let collection = format!("{kind}s");
            b.resource(kind, move |db, who, id| {
                Ok(db
                    .get(&collection, id)?
                    .filter(|d| !d.deleted)
                    .filter(|d| {
                        d.body["owner"] == who.subject.as_str()
                            || d.body["shared"]
                                .as_array()
                                .is_some_and(|a| a.iter().any(|x| x == who.subject.as_str()))
                    })
                    .map(|_| vec!["see".into()]))
            });
        }
        b.op(&format!("{}.put", self.ns), move |tx, i| {
            tx.put(&s(&i["c"]), &s(&i["id"]), i["body"].clone(), Expect::Any)?;
            Ok(json!({}))
        });
        b.op(&format!("{}.remove", self.ns), move |tx, i| {
            Ok(json!({"gone": tx.delete(&s(&i["c"]), &s(&i["id"]))?}))
        });
        b.op(&format!("{}.get", self.ns), move |tx, i| {
            Ok(json!({"doc": tx.get(&s(&i["c"]), &s(&i["id"]))?.map(|d| d.body)}))
        });
        b.op(&format!("{}.list", self.ns), move |tx, i| {
            let c = s(&i["c"]);
            Ok(json!({
                "ids": tx.query(&c, &Query::new())?.items.into_iter().map(|d| d.id).collect::<Vec<_>>(),
                "count": tx.count(&c, &[])?
            }))
        });
    }
    fn references(&self, collection: &str, body: &Value) -> Vec<Reference> {
        self.extract
            .map(|f| f(collection, body))
            .unwrap_or_default()
    }
}

/// Images people share; a page, a journal entry or a preview may point at one.
pub fn images() -> Store {
    Store {
        id: "@test/images",
        ns: "image",
        resources: vec!["image.item"],
        extract: None,
        schema: json!({"version": 1, "collections": {"image.items": {
            "type": "object", "x-lifecycle": "shared", "x-resource": "image.item", "x-refs": "complete",
            "properties": {"owner": {"type": "string"}, "shared": {"type": "array", "items": {"type": "string"}}}}}}),
    }
}
/// Pages keep their pictures, link to each other, own their comments, and hold a rich body only the plugin can read.
pub fn pages() -> Store {
    Store {
        id: "@test/pages",
        ns: "page",
        resources: vec!["page.item"],
        extract: Some(|_, body| {
            body["rich"]["blocks"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|b| b["image"].as_str())
                .map(|id| Reference::retains("image.items", id))
                .collect()
        }),
        schema: json!({"version": 1, "collections": {
            "page.items": {"type": "object", "x-lifecycle": "user_content", "x-resource": "page.item", "x-refs": "complete",
                "x-extracts": {"version": 1, "refs": [{"to": "image.items", "as": "retains"}]},
                "properties": {
                    "owner": {"type": "string"}, "title": {"type": "string"}, "rich": {"type": "object"},
                    "cover": {"type": ["string", "null"], "x-ref": {"to": "image.items", "as": "retains"}},
                    "links": {"type": "array", "items": {"type": "string", "x-ref": {"to": "page.items", "as": "link"}}}}},
            "page.comments": {"type": "object", "x-lifecycle": "user_content", "x-refs": "complete",
                "properties": {"text": {"type": "string"},
                    "page": {"type": "string", "x-ref": {"to": "page.items", "as": "part_of"}}}},
            "page.summaries": {"type": "object", "x-lifecycle": "derived", "x-refs": "complete",
                "properties": {"text": {"type": "string"},
                    "of": {"type": "array", "items": {"type": "string", "x-ref": {"to": "page.items", "as": "derived_from"}}}}}
        }}),
    }
}
pub fn journal() -> Store {
    Store {
        id: "@test/journal",
        ns: "journal",
        resources: vec![],
        extract: None,
        schema: json!({"version": 1, "collections": {"journal.entries": {
            "type": "object", "x-lifecycle": "user_content", "x-refs": "complete",
            "properties": {"text": {"type": "string"},
                "photo": {"type": "object", "properties": {"image": {"type": "string", "x-ref": {"to": "image.items", "as": "retains"}}}}}}}}),
    }
}
/// Previews that stop mattering at `until`, and records that must be kept.
pub fn previews() -> Store {
    Store {
        id: "@test/previews",
        ns: "preview",
        resources: vec![],
        extract: None,
        schema: json!({"version": 1, "collections": {
            "preview.items": {"type": "object", "x-lifecycle": "temporary", "x-expires": "until", "x-refs": "complete",
                "properties": {"until": {"type": "integer"}, "text": {"type": "string"}}},
            "preview.records": {"type": "object", "x-lifecycle": "audit", "x-keep-days": 30, "x-refs": "complete",
                "properties": {"text": {"type": "string"}}}}}),
    }
}

/// Starts one plugin on `db` with settings.
pub fn start_with(
    db: &Arc<dyn Db>,
    clock: &Arc<FixedClock>,
    plugin: Arc<dyn Plugin>,
    settings: Option<Value>,
) -> std::result::Result<Core, Vec<Problem>> {
    let id = plugin.manifest().id;
    start_profile(db, clock, vec![plugin], |p| {
        if let Some(s) = settings {
            p.settings.insert(id, s);
        }
    })
}

/// Starts plugins on `db`.
pub fn start_on(
    db: &Arc<dyn Db>,
    clock: &Arc<FixedClock>,
    plugins: Vec<Arc<dyn Plugin>>,
    grants: &[(&str, &[&str])],
) -> std::result::Result<Core, Vec<Problem>> {
    start_profile(db, clock, plugins, |p| {
        for (id, g) in grants {
            p.grants
                .insert(id.to_string(), g.iter().map(|x| x.to_string()).collect());
        }
    })
}

/// Starts plugins on `db` with a Profile the test finishes.
pub fn start_profile(
    db: &Arc<dyn Db>,
    clock: &Arc<FixedClock>,
    plugins: Vec<Arc<dyn Plugin>>,
    finish: impl FnOnce(&mut Profile),
) -> std::result::Result<Core, Vec<Problem>> {
    let seen = Default::default();
    let mut cat = super::catalog(clock, &seen);
    let mut on = vec![
        "@test/db".to_string(),
        "@nuah/auth-local".into(),
        "@nuah/policy-roles".into(),
        "@nuah/clock-fixed".into(),
        "@nuah/ids-sequential".into(),
    ];
    cat.0.push(Arc::new(Shared(db.clone())));
    for p in plugins {
        on.push(p.manifest().id);
        cat.0.push(p);
    }
    let mut p = super::profile(&on.iter().map(String::as_str).collect::<Vec<_>>());
    finish(&mut p);
    Core::start(&Distribution {
        name: "test".into(),
        catalog: cat,
        profile: p,
    })
}
pub fn run(core: &Core, who: &Identity, op: &str, input: Value) -> Result<Value> {
    core.call_as(who, op, input, None).map(|r| r.output)
}
pub fn put(core: &Core, who: &Identity, c: &str, id: &str, body: Value) -> Result<Value> {
    let ns = c.split('.').next().unwrap();
    run(
        core,
        who,
        &format!("{ns}.put"),
        json!({"c": c, "id": id, "body": body}),
    )
}
pub fn remove(core: &Core, who: &Identity, c: &str, id: &str) -> Result<Value> {
    let ns = c.split('.').next().unwrap();
    run(
        core,
        who,
        &format!("{ns}.remove"),
        json!({"c": c, "id": id}),
    )
}
pub fn get(core: &Core, who: &Identity, c: &str, id: &str) -> Value {
    let ns = c.split('.').next().unwrap();
    run(core, who, &format!("{ns}.get"), json!({"c": c, "id": id})).unwrap()["doc"].clone()
}
