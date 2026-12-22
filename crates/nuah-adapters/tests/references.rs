// SPDX-License-Identifier: Apache-2.0
//! References between documents (doctrine DATA-04, DATA-05; ADR 0244): declared in the schema file, kept in the same commit as the
//! document, and asked before anything is deleted.
mod common;
#[path = "common/library.rs"]
mod library;
use common::*;
use library::*;
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::Arc;

fn ann() -> Identity {
    person("ann", &["member"])
}
fn bob() -> Identity {
    person("bob", &["member"])
}
fn world() -> (Core, Arc<dyn Db>, Arc<FixedClock>) {
    let (db, clock) = (fresh(), FixedClock::at(1_000_000));
    let core = start_on(&db, &clock, all(), &[]).unwrap_or_else(|p| panic!("{p:#?}"));
    (core, db, clock)
}
fn all() -> Vec<Arc<dyn Plugin>> {
    vec![Arc::new(images()), Arc::new(pages()), Arc::new(journal())]
}
fn image(core: &Core, id: &str, shared: Value) {
    put(
        core,
        &ann(),
        "image.items",
        id,
        json!({"owner": "ann", "shared": shared}),
    )
    .unwrap();
}

#[test]
fn an_image_stays_while_a_page_or_a_journal_entry_shows_it() {
    let (core, ..) = world();
    image(&core, "i1", json!([]));
    for p in ["p1", "p2"] {
        put(
            &core,
            &ann(),
            "page.items",
            p,
            json!({"owner": "ann", "cover": "i1"}),
        )
        .unwrap();
    }
    put(
        &core,
        &ann(),
        "journal.entries",
        "j1",
        json!({"photo": {"image": "i1"}}),
    )
    .unwrap();
    let e = remove(&core, &ann(), "image.items", "i1").unwrap_err();
    assert_eq!(e.category, Category::Conflict);
    assert_eq!(e.reason.as_deref(), Some("kernel.still_used"));
    assert!(
        !format!("{e:?}").contains("j1"),
        "who uses it is not told: {e:?}"
    );
    remove(&core, &ann(), "page.items", "p1").unwrap();
    remove(&core, &ann(), "page.items", "p2").unwrap();
    assert!(
        remove(&core, &ann(), "image.items", "i1").is_err(),
        "the journal still shows it"
    );
    put(
        &core,
        &ann(),
        "journal.entries",
        "j1",
        json!({"text": "no photo"}),
    )
    .unwrap();
    assert_eq!(
        remove(&core, &ann(), "image.items", "i1").unwrap()["gone"],
        true
    );
}

#[test]
fn a_reference_inside_a_rich_body_counts_when_the_plugin_reads_it() {
    let (core, ..) = world();
    image(&core, "i1", json!([]));
    let body = json!({"owner": "ann", "rich": {"blocks": [{"image": "i1"}, {"text": "x"}]}});
    put(&core, &ann(), "page.items", "p1", body).unwrap();
    assert!(remove(&core, &ann(), "image.items", "i1").is_err());
}

#[test]
fn nobody_can_hold_on_to_what_they_may_not_see() {
    let (core, ..) = world();
    image(&core, "i1", json!([]));
    let e = put(
        &core,
        &bob(),
        "page.items",
        "pb",
        json!({"owner": "bob", "cover": "i1"}),
    )
    .unwrap_err();
    let missing = put(
        &core,
        &bob(),
        "page.items",
        "pb",
        json!({"owner": "bob", "cover": "nope"}),
    )
    .unwrap_err();
    assert_eq!(
        (e.category, &e.reason, &e.message),
        (missing.category, &missing.reason, &missing.message),
        "a hidden image and a missing one look the same"
    );
    assert_eq!(
        remove(&core, &ann(), "image.items", "i1").unwrap()["gone"],
        true,
        "the forged pin holds nothing"
    );
}

#[test]
fn keeping_a_reference_needs_no_new_right_but_adding_one_does() {
    let (core, ..) = world();
    image(&core, "i1", json!(["bob"]));
    put(
        &core,
        &bob(),
        "page.items",
        "pb",
        json!({"owner": "bob", "cover": "i1"}),
    )
    .unwrap();
    image(&core, "i1", json!([])); // no longer shared with bob
    put(
        &core,
        &bob(),
        "page.items",
        "pb",
        json!({"owner": "bob", "cover": "i1", "title": "same picture"}),
    )
    .unwrap();
    assert!(put(
        &core,
        &bob(),
        "page.items",
        "pb2",
        json!({"owner": "bob", "cover": "i1"})
    )
    .is_err());
}

#[test]
fn a_link_does_not_hold_its_target_and_survives_it() {
    let (core, ..) = world();
    put(&core, &ann(), "page.items", "p1", json!({"owner": "ann"})).unwrap();
    put(
        &core,
        &ann(),
        "page.items",
        "p2",
        json!({"owner": "ann", "links": ["p1", "gone"]}),
    )
    .unwrap();
    remove(&core, &ann(), "page.items", "p1").unwrap();
    assert_eq!(
        get(&core, &ann(), "page.items", "p2")["links"],
        json!(["p1", "gone"])
    );
}

#[test]
fn what_is_part_of_a_document_goes_with_it() {
    let (core, ..) = world();
    put(&core, &ann(), "page.items", "p1", json!({"owner": "ann"})).unwrap();
    put(
        &core,
        &ann(),
        "page.comments",
        "c1",
        json!({"page": "p1", "text": "hi"}),
    )
    .unwrap();
    remove(&core, &ann(), "page.items", "p1").unwrap();
    assert_eq!(get(&core, &ann(), "page.comments", "c1"), Value::Null);
}

#[test]
fn something_made_from_two_pages_is_hidden_when_either_is_out_of_reach() {
    let (core, ..) = world();
    let page = |id: &str, shared: Value| {
        put(
            &core,
            &ann(),
            "page.items",
            id,
            json!({"owner": "ann", "title": id}),
        )
        .unwrap();
        let _ = shared;
    };
    page("p1", json!([]));
    page("p2", json!([]));
    put(
        &core,
        &ann(),
        "page.summaries",
        "s1",
        json!({"text": "secret plan", "of": ["p1", "p2"]}),
    )
    .unwrap();
    assert_eq!(
        get(&core, &ann(), "page.summaries", "s1")["text"],
        "secret plan"
    );
    assert_eq!(get(&core, &bob(), "page.summaries", "s1"), Value::Null);
    let l = run(&core, &bob(), "page.list", json!({"c": "page.summaries"})).unwrap();
    assert_eq!(
        l,
        json!({"ids": [], "count": 0}),
        "neither the list nor the count tells"
    );
    assert_eq!(
        run(&core, &ann(), "page.list", json!({"c": "page.summaries"})).unwrap()["count"],
        1
    );
    put(&core, &ann(), "page.items", "p2", json!({"owner": "carol"})).unwrap();
    assert_eq!(
        get(&core, &ann(), "page.summaries", "s1"),
        Value::Null,
        "one lost source hides it"
    );
}

#[test]
fn the_record_stays_when_the_plugin_goes() {
    let (core, db, clock) = world();
    image(&core, "i1", json!([]));
    put(
        &core,
        &ann(),
        "journal.entries",
        "j1",
        json!({"photo": {"image": "i1"}}),
    )
    .unwrap();
    drop(core);
    let core = start_on(&db, &clock, vec![Arc::new(images())], &[]).unwrap();
    assert!(
        remove(&core, &ann(), "image.items", "i1").is_err(),
        "a journal that is switched off still holds its photo"
    );
}

#[test]
fn a_failed_change_leaves_the_record_as_it_was() {
    let (core, ..) = world();
    image(&core, "i1", json!([]));
    put(
        &core,
        &ann(),
        "page.items",
        "p1",
        json!({"owner": "ann", "cover": "i1"}),
    )
    .unwrap();
    assert!(put(
        &core,
        &ann(),
        "page.items",
        "p1",
        json!({"owner": "ann", "cover": "nope"})
    )
    .is_err());
    assert!(remove(&core, &ann(), "image.items", "i1").is_err());
}

#[test]
fn data_from_before_references_is_read_at_the_next_start() {
    let (db, clock) = (fresh(), FixedClock::at(1_000_000));
    let mut old = journal();
    old.schema = json!({"version": 1, "collections": {"journal.entries": {"type": "object",
        "properties": {"text": {"type": "string"}, "photo": {"type": "object", "properties": {"image": {"type": "string"}}}}}}});
    let core = start_on(&db, &clock, vec![Arc::new(images()), Arc::new(old)], &[]).unwrap();
    image(&core, "i1", json!([]));
    put(
        &core,
        &ann(),
        "journal.entries",
        "j1",
        json!({"photo": {"image": "i1"}}),
    )
    .unwrap();
    drop(core);
    let mut new = journal();
    new.schema["version"] = json!(2);
    let core = start_on(&db, &clock, vec![Arc::new(images()), Arc::new(new)], &[]).unwrap();
    assert!(remove(&core, &ann(), "image.items", "i1").is_err());
}

#[test]
fn a_reference_the_schema_cannot_mean_is_refused_at_the_start() {
    for (field, why) in [
        (
            json!({"type": "integer", "x-ref": {"to": "image.items", "as": "retains"}}),
            "a number is no id",
        ),
        (
            json!({"type": "string", "x-ref": {"to": "image.items", "as": "owns"}}),
            "unknown kind",
        ),
        (
            json!({"type": "string", "x-ref": {"as": "retains"}}),
            "no target",
        ),
    ] {
        let (db, clock) = (fresh(), FixedClock::at(1));
        let mut j = journal();
        j.schema = json!({"version": 1, "collections": {"journal.entries": {"type": "object", "properties": {"photo": field}}}});
        let e = start_on(&db, &clock, vec![Arc::new(images()), Arc::new(j)], &[])
            .err()
            .expect(why);
        assert!(e.iter().any(|p| p.code == "bad_reference"), "{why}: {e:#?}");
    }
    let (db, clock) = (fresh(), FixedClock::at(1));
    let mut i = images();
    i.schema["collections"]["image.items"]
        .as_object_mut()
        .unwrap()
        .remove("x-resource");
    let e = start_on(&db, &clock, vec![Arc::new(i), Arc::new(journal())], &[])
        .err()
        .expect("nobody can say who may see an image");
    assert!(e.iter().any(|p| p.code == "reference_unanswered"), "{e:#?}");
}

#[test]
fn a_plugin_names_only_the_references_it_declared() {
    let (db, clock) = (fresh(), FixedClock::at(1));
    let mut p = pages();
    p.extract = Some(|_, _| vec![Reference::retains("journal.entries", "j1")]);
    let core = start_on(&db, &clock, vec![Arc::new(images()), Arc::new(p)], &[]).unwrap();
    assert!(put(&core, &ann(), "page.items", "p1", json!({"owner": "ann"})).is_err());
}

#[test]
fn a_new_version_cannot_drop_what_others_still_show_but_may_rename_it() {
    let (core, db, clock) = world();
    image(&core, "i1", json!([]));
    put(
        &core,
        &ann(),
        "journal.entries",
        "j1",
        json!({"photo": {"image": "i1"}}),
    )
    .unwrap();
    drop(core);
    let mut gone = images();
    gone.resources = vec![];
    gone.schema = json!({"version": 2, "collections": {"image.items": {"removed": true}}});
    let e = start_on(&db, &clock, vec![Arc::new(gone)], &[])
        .err()
        .expect("the journal needs it");
    assert!(e.iter().any(|p| p.code == "upgrade_refused"), "{e:#?}");

    let mut moved = images();
    let mut c = moved.schema["collections"]["image.items"].take();
    c["renamed_from"] = json!(["image.items"]);
    c["x-resource"] = json!("image.picture");
    moved.resources = vec!["image.picture"];
    moved.schema = json!({"version": 2, "collections": {"image.pictures": c}});
    let e = start_on(&db, &clock, vec![Arc::new(moved), Arc::new(journal())], &[])
        .err()
        .expect("the journal means the old name");
    assert!(e.iter().any(|p| p.code == "reference_unanswered"), "{e:#?}");
    let mut moved = images();
    moved.schema = json!({"version": 2, "collections": {"image.pictures": {"type": "object", "x-lifecycle": "shared", "x-resource": "image.picture",
        "x-refs": "complete", "renamed_from": ["image.items"], "properties": {"owner": {"type": "string"}, "shared": {"type": "array", "items": {"type": "string"}}}}}});
    moved.resources = vec!["image.picture"];
    let core =
        start_on(&db, &clock, vec![Arc::new(moved)], &[]).unwrap_or_else(|p| panic!("{p:#?}"));
    assert_eq!(get(&core, &ann(), "image.pictures", "i1")["owner"], "ann");
    assert!(
        remove(&core, &ann(), "image.pictures", "i1").is_err(),
        "the journal, switched off, still holds it under its new name"
    );
}

#[test]
fn sqlite_keeps_the_record_too() {
    let (db, clock) = (sqlite(), FixedClock::at(1_000_000));
    let core = start_on(&db, &clock, all(), &[]).unwrap_or_else(|p| panic!("{p:#?}"));
    image(&core, "i1", json!([]));
    put(
        &core,
        &ann(),
        "page.items",
        "p1",
        json!({"owner": "ann", "cover": "i1"}),
    )
    .unwrap();
    assert!(remove(&core, &ann(), "image.items", "i1").is_err());
    put(
        &core,
        &ann(),
        "page.items",
        "p1",
        json!({"owner": "ann", "cover": null}),
    )
    .unwrap();
    assert_eq!(
        remove(&core, &ann(), "image.items", "i1").unwrap()["gone"],
        true
    );
}
