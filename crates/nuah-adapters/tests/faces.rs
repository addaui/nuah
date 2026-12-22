// SPDX-License-Identifier: Apache-2.0
//! What plugins offer to every Face: destinations and openers (doctrine FACE-01, ADR 0228, 0301, 0317).
mod common;
#[path = "common/library.rs"]
mod library;
use common::*;
use library::*;
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::Arc;

/// Notes with a place to go, a place for administrators and a way to open one note.
struct Notes(fn(&mut Value));
fn notes_manifest() -> Value {
    json!({
        "id": "@test/memos", "version": "1.0.0", "name": "Notes", "namespaces": ["notes"], "resources": ["notes.note"],
        "permissions": {"notes.read": {"default": ["member"]}, "notes.manage": {"default": ["admin"]}},
        "operations": {
            "notes.list": {"kind": "query", "permission": "notes.read", "output": {"type": "object", "properties": {"notes": {"type": "array", "items": {"type": "object"}}}}},
            "notes.get": {"kind": "query", "permission": "notes.read", "resource": {"type": "notes.note", "id": "id"},
                "input": {"type": "object", "required": ["id"], "properties": {"id": {"type": "string"}}}},
            "notes.health": {"kind": "query", "permission": "notes.manage",
                "output": {"type": "object", "properties": {"checks": {"type": "array", "items": {"type": "object"}}}}},
            "notes.tidy": {"kind": "command", "permission": "notes.manage"}
        },
        "destinations": [
            {"id": "notes.home", "label": {"en": "Notes", "ar": "ملاحظات"}, "icon": "note", "operation": "notes.list", "view": "nuah/list@1", "order": 2},
            {"id": "notes.checks", "label": {"en": "Notes health"}, "area": "administration", "operation": "notes.health", "view": "nuah/checks@1"},
            {"id": "notes.cleaning", "label": {"en": "Tidy up"}, "operation": "notes.list", "needs": ["notes.tidy"]}
        ],
        "openers": [{"id": "notes.open", "label": {"en": "Open the note"}, "resource": "notes.note", "operation": "notes.get", "args": {"id": "$ref.id"}}]
    })
}
impl Plugin for Notes {
    fn manifest(&self) -> Manifest {
        let mut m = notes_manifest();
        (self.0)(&mut m);
        serde_json::from_value(m).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.resource("notes.note", |_, who, id| {
            Ok((id == format!("of-{}", who.subject)).then(|| vec!["notes.read".into()]))
        });
        b.op("notes.list", |_, _| Ok(json!({"notes": []})));
        b.op("notes.get", |_, i| Ok(json!({"id": i["id"]})));
        b.op("notes.health", |_, _| Ok(json!({"checks": []})));
        b.op("notes.tidy", |_, _| Ok(json!({})));
    }
}
/// Another way to open a note, from a plugin that knows nothing of how Notes does it.
struct Reader;
impl Plugin for Reader {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({
            "id": "@test/reader", "version": "1.0.0", "namespaces": ["reader"],
            "permissions": {"reader.use": {"default": ["reader"]}},
            "operations": {"reader.show": {"kind": "query", "permission": "reader.use",
                "input": {"type": "object", "required": ["note"], "properties": {"note": {"type": "string"}, "book": {"type": "string"}}}}},
            "openers": [
                {"id": "reader.open", "label": {"en": "Read"}, "resource": "notes.note", "operation": "reader.show", "args": {"note": "$ref.id", "book": "$ref.scope"}, "versions": [2]},
                {"id": "reader.print", "label": {"en": "Print"}, "resource": "notes.note", "intent": "print", "operation": "reader.show", "args": {"note": "$ref.id"}}
            ]
        })).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("reader.show", |_, i| Ok(i));
    }
}
fn start(change: fn(&mut Value), reader: bool) -> std::result::Result<Core, Vec<Problem>> {
    let mut plugins: Vec<Arc<dyn Plugin>> = vec![Arc::new(Notes(change))];
    if reader {
        plugins.push(Arc::new(Reader));
    }
    start_on(&fresh(), &FixedClock::at(1000), plugins, &[])
}
fn started(reader: bool) -> Core {
    start(|_| {}, reader).unwrap_or_else(|p| panic!("{p:#?}"))
}
fn ids(d: &Value, what: &str) -> Vec<String> {
    d[what]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["id"].as_str().unwrap().into())
        .collect()
}
fn note(id: &str) -> ResourceRef {
    ResourceRef {
        kind: "notes.note".into(),
        id: id.into(),
        scope: None,
        version: None,
    }
}

#[test]
fn each_person_finds_the_destinations_they_may_use_once_and_in_order() {
    let c = started(false);
    let member = c.describe(&person("ann", &["member"]));
    assert_eq!(ids(&member, "destinations"), ["notes.home"]);
    let d = &member["destinations"][0];
    assert_eq!(
        (&d["label"]["ar"], &d["area"], &d["operation"], &d["plugin"]),
        (
            &json!("ملاحظات"),
            &json!("product"),
            &json!("notes.list"),
            &json!("@test/memos")
        )
    );
    let boss = c.describe(&person("bo", &["admin", "member"]));
    assert_eq!(
        ids(&boss, "destinations"),
        ["notes.checks", "notes.cleaning", "notes.home"]
    );
    // hiding a destination is not what protects it
    let e = run(&c, &person("ann", &["member"]), "notes.health", json!({})).unwrap_err();
    assert_eq!(e.category, Category::Denied);
    assert!(ids(&c.describe(&person("eve", &[])), "destinations").is_empty());
}

#[test]
fn a_limited_key_is_offered_only_what_it_may_call() {
    let c = started(false);
    let mut key = person("bo", &["admin", "member"]);
    key.limits = Some(json!({"permissions": ["notes.read"]}));
    let d = c.describe(&key);
    assert_eq!(ids(&d, "destinations"), ["notes.home"]);
    assert_eq!(d["operations"]["notes.tidy"]["allowed"], false);
}

#[test]
fn a_reference_opens_through_an_opener_and_carries_no_address() {
    let c = started(false);
    let ann = person("ann", &["member"]);
    let o = serde_json::to_value(c.opening(&ann, &note("of-ann"), "open", None)).unwrap();
    assert_eq!(
        o,
        json!({"state": "open", "opener": "notes.open", "label": {"en": "Open the note"}, "plugin": "@test/memos",
            "operation": "notes.get", "input": {"id": "of-ann"}, "view": null})
    );
    // the opener reads for itself: finding one says nothing about the note
    let other = serde_json::to_value(c.opening(&ann, &note("of-bo"), "open", None)).unwrap();
    assert_eq!(other["state"], "open");
    let e = run(&c, &ann, "notes.get", other["input"].clone()).unwrap_err();
    assert_eq!(e.category, Category::NotFound);
}

#[test]
fn without_an_eligible_opener_only_text_is_left() {
    let c = started(true);
    let none = |who: &Identity, r: &ResourceRef, intent: &str| {
        serde_json::to_value(c.opening(who, r, intent, Some("notes.open"))).unwrap()
            == json!({"state": "none"})
    };
    let ann = person("ann", &["member"]);
    assert!(none(&person("eve", &[]), &note("x"), "open"));
    assert!(none(&ann, &note("x"), "print"), "only the reader prints");
    let mut elsewhere = note("x");
    elsewhere.kind = "other.thing".into();
    assert!(none(&ann, &elsewhere, "open"));
    // an opener that cannot take the place the reference names must not open the same id somewhere else
    let mut placed = note("x");
    placed.scope = Some("book-7".into());
    assert!(none(&ann, &placed, "open"));
}

#[test]
fn with_several_openers_the_person_chooses_and_a_choice_that_ended_is_not_used() {
    let c = started(true);
    let both = person("cy", &["member", "reader"]);
    let say = |who: &Identity, r: &ResourceRef, preferred: Option<&str>| {
        serde_json::to_value(c.opening(who, r, "open", preferred)).unwrap()
    };
    let mut r = note("of-cy");
    r.version = Some(2);
    let o = say(&both, &r, None);
    assert_eq!(o["state"], "choose");
    assert_eq!(ids(&o, "openers"), ["notes.open", "reader.open"]);
    assert_eq!(
        say(&both, &r, Some("reader.open"))["operation"],
        "reader.show"
    );
    // the same choice, after the right to use it ended
    assert_eq!(
        say(&person("cy", &["member"]), &r, Some("reader.open"))["opener"],
        "notes.open"
    );
    r.version = Some(1);
    assert_eq!(say(&both, &r, Some("reader.open"))["opener"], "notes.open");
    r.scope = Some("book-7".into());
    r.version = Some(2);
    assert_eq!(
        say(&both, &r, None)["input"],
        json!({"note": "of-cy", "book": "book-7"})
    );
}

#[test]
fn a_destination_or_opener_that_cannot_work_is_a_problem_before_the_start() {
    let refused = |change: fn(&mut Value), code: &str, says: &str| {
        let Err(ps) = start(change, false) else {
            panic!("started, though {says}")
        };
        assert!(
            ps.iter()
                .any(|p| p.code == code && p.message.contains(says)),
            "{says}: {ps:#?}"
        );
    };
    let bad = "bad_destination";
    refused(
        |m| m["destinations"][0]["id"] = json!("tasks.home"),
        "name_outside_namespace",
        "tasks.home",
    );
    refused(
        |m| m["destinations"][1]["id"] = json!("notes.home"),
        "duplicate_destination",
        "notes.home",
    );
    refused(
        |m| m["destinations"][0]["label"] = json!({"ar": "ملاحظات"}),
        bad,
        "English",
    );
    refused(
        |m| m["destinations"][0]["operation"] = json!("notes.gone"),
        bad,
        "notes.gone",
    );
    refused(
        |m| m["destinations"][0]["operation"] = json!("notes.tidy"),
        bad,
        "only reads",
    );
    refused(
        |m| m["destinations"][0]["needs"] = json!(["notes.gone"]),
        bad,
        "notes.gone",
    );
    refused(
        |m| m["destinations"][0]["operation"] = json!("notes.get"),
        bad,
        "requires id",
    );
    refused(
        |m| m["destinations"][0]["view"] = json!("list"),
        bad,
        "view",
    );
    refused(
        |m| m["destinations"][0]["view"] = json!("nuah/checks@1"),
        bad,
        "checks",
    );
    refused(
        |m| m["openers"][0]["resource"] = json!("tasks.task"),
        "bad_opener",
        "tasks.task",
    );
    refused(
        |m| m["openers"][0]["args"] = json!({"id": "$page.id"}),
        "bad_opener",
        "$page.id",
    );
    refused(
        |m| m["openers"][0]["args"] = json!({"id": "fixed"}),
        "bad_opener",
        "$ref.id",
    );
}

#[test]
fn a_change_says_what_a_face_cannot_show() {
    let face: Manifest = serde_json::from_value(json!({
        "id": "@test/face", "version": "1.0.0", "face": "pocket",
        "offers": {"views": ["nuah/value@1"], "areas": ["product"]}
    }))
    .unwrap();
    let catalog = DescriptorCatalog {
        manifests: vec![face, serde_json::from_value(notes_manifest()).unwrap()],
        source: DeclarationSource::Descriptor,
    };
    let base = Profile {
        enabled: vec!["@test/face".into()],
        ..Default::default()
    };
    let mut next = base.clone();
    next.enabled.push("@test/memos".into());
    let i = compare_profiles(&catalog, &base, &next);
    let said: Vec<String> = i
        .faces
        .iter()
        .map(|g| format!("{} {}", g.item, g.why))
        .collect();
    assert_eq!(said.len(), 3, "{said:#?}");
    assert!(
        said[0].starts_with("notes.checks") && said[0].contains("administration"),
        "{said:#?}"
    );
    assert!(
        said[1].starts_with("notes.home")
            && said[1].contains("nuah/list@1")
            && said[1].contains("plain"),
        "{said:#?}"
    );
    assert!(
        said[2].starts_with("notes.open") && said[2].contains("text"),
        "{said:#?}"
    );
    assert!(
        compare_profiles(&catalog, &next, &next).faces.is_empty(),
        "nothing new to say"
    );
}
