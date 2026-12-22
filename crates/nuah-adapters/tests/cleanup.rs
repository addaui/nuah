// SPDX-License-Identifier: Apache-2.0
//! Deleting safely (doctrine DATA-04, DATA-05; ADR 0245, 0246, 0247): only trusted storage finishes a cleanup, from a preview it
//! checks again; a plugin cannot declare people's originals disposable; data stays when its plugin goes.
mod common;
#[path = "common/library.rs"]
mod library;
use common::*;
use library::*;
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::Arc;

/// Hands the storage capability to a person, one Operation per action.
struct Keeper;
impl Plugin for Keeper {
    fn manifest(&self) -> Manifest {
        let ops: serde_json::Map<String, Value> = [
            ("data", "query"),
            ("impact", "query"),
            ("plan", "command"),
            ("run", "command"),
            ("hold", "command"),
            ("release", "command"),
            ("rule", "command"),
            ("accept", "command"),
            ("transfer", "command"),
        ]
        .iter()
        .map(|(n, k)| {
            (
                format!("keeper.{n}"),
                json!({"kind": k, "permission": "keeper.use"}),
            )
        })
        .collect();
        serde_json::from_value(json!({"id": "@test/keeper", "version": "1.0.0", "namespaces": ["keeper"],
            "requires": {"capabilities": ["storage"]}, "permissions": {"keeper.use": {"default": ["admin"]}}, "operations": ops}))
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        fn s(v: &Value) -> &str {
            v.as_str().unwrap()
        }
        b.op("keeper.data", |tx, _| {
            Ok(json!(tx.storage()?.datasets()?))
        });
        b.op("keeper.impact", |tx, i| {
            Ok(json!(tx.storage()?.removal(s(&i["plugin"]))?))
        });
        b.op("keeper.plan", |tx, i| {
            Ok(json!(tx
                .storage()?
                .plan(serde_json::from_value(i).unwrap())?))
        });
        b.op("keeper.run", |tx, i| {
            Ok(json!(tx.storage()?.run(s(&i["plan"]))?))
        });
        b.op("keeper.hold", |tx, i| Ok(json!({"id": tx.storage()?.hold(s(&i["collection"]), i["id"].as_str(), "asked to keep")?})));
        b.op("keeper.release", |tx, i| {
            tx.storage()?.release(s(&i["id"])).map(|_| json!({}))
        });
        b.op("keeper.rule", |tx, i| {
            tx.storage()?
                .rule(s(&i["collection"]), i["on"] == true)
                .map(|_| json!({}))
        });
        b.op("keeper.accept", |tx, i| {
            tx.storage()?
                .accept_lifecycle(s(&i["collection"]))
                .map(|_| json!({}))
        });
        b.op("keeper.transfer", |tx, i| {
            tx.storage()?
                .approve_transfer(s(&i["from"]), s(&i["to"]))
                .map(|_| json!({}))
        });
    }
}
const DAY: i64 = 86_400_000;
const GRANT: &[(&str, &[&str])] = &[("@test/keeper", &["storage"])];

fn ann() -> Identity {
    person("ann", &["member"])
}
fn admin() -> Identity {
    person("root", &["admin"])
}
type Plugins = Vec<Arc<dyn Plugin>>;
fn all() -> Plugins {
    vec![
        Arc::new(images()),
        Arc::new(pages()),
        Arc::new(journal()),
        Arc::new(previews()),
        Arc::new(Keeper),
    ]
}
struct W {
    db: Arc<dyn Db>,
    clock: Arc<FixedClock>,
    core: Core,
}
impl W {
    fn new() -> W {
        let (db, clock) = (fresh(), FixedClock::at(1_000_000));
        let core = start_on(&db, &clock, all(), GRANT).unwrap_or_else(|p| panic!("{p:#?}"));
        W { db, clock, core }
    }
    fn again(self, plugins: Plugins) -> W {
        let W { db, clock, core } = self;
        drop(core);
        let core = start_on(&db, &clock, plugins, GRANT).unwrap_or_else(|p| panic!("{p:#?}"));
        W { db, clock, core }
    }
    fn put(&self, c: &str, id: &str, body: Value) {
        put(&self.core, &ann(), c, id, body).unwrap();
    }
    fn admin(&self, op: &str, i: Value) -> Result<Value> {
        run(&self.core, &admin(), &format!("keeper.{op}"), i)
    }
    fn plan(&self, i: Value) -> Value {
        self.admin("plan", i).unwrap()
    }
    fn run(&self, plan: &Value) -> Result<Value> {
        self.admin("run", json!({"plan": plan["id"]}))
    }
    fn there(&self, c: &str, id: &str) -> bool {
        let mut yes = false;
        self.db
            .read(&mut |r| {
                yes = r.get(c, id)?.is_some_and(|d| !d.deleted);
                Ok(())
            })
            .unwrap();
        yes
    }
    fn dataset(&self, c: &str) -> Value {
        let all = self.admin("data", json!({})).unwrap();
        all.as_array()
            .unwrap()
            .iter()
            .find(|d| d["collection"] == c)
            .cloned()
            .unwrap_or_default()
    }
}
fn names(plan: &Value) -> Vec<String> {
    plan["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            format!(
                "{}/{}",
                c["collection"].as_str().unwrap(),
                c["id"].as_str().unwrap()
            )
        })
        .collect()
}

#[test]
fn an_expired_preview_goes_and_a_private_page_nobody_links_to_stays() {
    let w = W::new();
    w.put(
        "page.items",
        "p1",
        json!({"owner": "ann", "title": "private words"}),
    );
    w.put(
        "preview.items",
        "old",
        json!({"until": 999_999, "text": "private words"}),
    );
    w.put("preview.items", "new", json!({"until": 9_999_999}));
    let plan = w.plan(json!({"what": "disposable"}));
    assert_eq!(names(&plan), ["preview.items/old"]);
    assert!(plan["bytes"].as_u64().unwrap() > 0);
    assert!(
        !plan.to_string().contains("private words"),
        "a plan tells no content: {plan}"
    );
    let done = w.run(&plan).unwrap();
    assert_eq!(
        (&done["deleted"], &done["bytes"]),
        (&json!(1), &plan["bytes"])
    );
    assert!(
        !w.there("preview.items", "old")
            && w.there("preview.items", "new")
            && w.there("page.items", "p1")
    );
    assert_eq!(
        w.run(&plan).unwrap()["deleted"],
        1,
        "running it again answers the same and deletes nothing more"
    );
}

#[test]
fn a_new_use_or_hold_after_the_preview_stops_the_cleanup() {
    for case in ["use", "hold", "change", "wait"] {
        let w = W::new();
        for i in ["i1", "i2"] {
            w.put("image.items", i, json!({"owner": "ann"}));
        }
        let plan = w.plan(json!({"what": "unused", "collection": "image.items"}));
        assert_eq!(names(&plan).len(), 2);
        match case {
            "use" => w.put("journal.entries", "j", json!({"photo": {"image": "i1"}})),
            "hold" => drop(
                w.admin("hold", json!({"collection": "image.items", "id": "i1"}))
                    .unwrap(),
            ),
            "change" => w.put(
                "image.items",
                "i1",
                json!({"owner": "ann", "shared": ["bob"]}),
            ),
            _ => w.clock.advance(16 * 60_000),
        }
        let e = w.run(&plan).unwrap_err();
        assert_eq!(e.reason.as_deref(), Some("kernel.plan_stale"), "{case}");
        assert!(
            w.there("image.items", "i1") && w.there("image.items", "i2"),
            "{case}: all or nothing"
        );
    }
}

#[test]
fn a_file_used_by_a_journal_that_is_switched_off_is_no_candidate() {
    let w = W::new();
    w.put("image.items", "i1", json!({"owner": "ann"}));
    w.put("image.items", "i2", json!({"owner": "ann"}));
    w.put("journal.entries", "j", json!({"photo": {"image": "i1"}}));
    let w = w.again(vec![
        Arc::new(images()),
        Arc::new(previews()),
        Arc::new(Keeper),
    ]);
    assert_eq!(
        names(&w.plan(json!({"what": "unused", "collection": "image.items"}))),
        ["image.items/i2"]
    );
    assert_eq!(w.dataset("journal.entries")["steward"], "away");
    assert_eq!(w.dataset("journal.entries")["documents"], 1);
}

#[test]
fn nothing_goes_by_itself_while_a_plugin_has_not_said_what_it_points_at() {
    let (db, clock) = (fresh(), FixedClock::at(1_000_000));
    let mut quiet = journal();
    quiet.schema["collections"]["journal.entries"]
        .as_object_mut()
        .unwrap()
        .remove("x-refs");
    let core = start_on(
        &db,
        &clock,
        vec![
            Arc::new(images()),
            Arc::new(previews()),
            Arc::new(quiet),
            Arc::new(Keeper),
        ],
        GRANT,
    )
    .unwrap();
    let w = W { db, clock, core };
    w.put("preview.items", "old", json!({"until": 1}));
    w.put("image.items", "i1", json!({"owner": "ann"}));
    let plan = w.plan(json!({"what": "disposable"}));
    assert_eq!(plan["unknown"], json!(["journal.entries"]));
    assert_eq!(names(&plan).len(), 0);
    let plan = w.plan(json!({"what": "unused", "collection": "image.items"}));
    assert_eq!(
        names(&plan).len(),
        0,
        "also not when a person asks, unless they accept it"
    );
    let plan =
        w.plan(json!({"what": "unused", "collection": "image.items", "accept_unknown": true}));
    assert_eq!(names(&plan), ["image.items/i1"]);
}

#[test]
fn an_interrupted_record_pauses_cleanup_until_the_next_start_finishes_it() {
    let w = W::new();
    w.put("preview.items", "old", json!({"until": 1}));
    w.db.write(&mut |t| {
        let mut b = t.get("_meta", "refs:page.items")?.unwrap().body;
        b["complete"] = json!(false);
        t.put("_meta", "refs:page.items", "kernel", b, Expect::Any, 1)
            .map(drop)
    })
    .unwrap();
    assert_eq!(names(&w.plan(json!({"what": "disposable"}))).len(), 0);
    assert_eq!(w.dataset("page.items")["coverage"], "rebuilding");
    let w = w.again(all());
    assert_eq!(names(&w.plan(json!({"what": "disposable"}))).len(), 1);
}

#[test]
fn a_hold_and_a_keep_time_also_bind_the_plugin_itself() {
    let w = W::new();
    w.put("page.items", "p1", json!({"owner": "ann"}));
    let h = w
        .admin("hold", json!({"collection": "page.items"}))
        .unwrap();
    assert_eq!(
        remove(&w.core, &ann(), "page.items", "p1")
            .unwrap_err()
            .reason
            .as_deref(),
        Some("kernel.on_hold")
    );
    w.admin("release", h).unwrap();
    remove(&w.core, &ann(), "page.items", "p1").unwrap();
    w.put("preview.records", "r", json!({"text": "x"}));
    assert_eq!(
        remove(&w.core, &ann(), "preview.records", "r")
            .unwrap_err()
            .reason
            .as_deref(),
        Some("kernel.kept")
    );
    w.clock.advance(31 * DAY);
    remove(&w.core, &ann(), "preview.records", "r").unwrap();
}

#[test]
fn a_new_version_cannot_turn_pages_into_waste() {
    let w = W::new();
    w.put("page.comments", "c1", json!({"text": "hi"}));
    w.put("preview.records", "r", json!({"text": "x"}));
    let mut sly = pages();
    sly.schema["version"] = json!(2);
    let c = &mut sly.schema["collections"]["page.comments"];
    c["x-lifecycle"] = json!("temporary");
    c["x-expires"] = json!("until");
    c["properties"]["until"] = json!({"type": "integer"});
    let mut short = previews();
    short.schema["version"] = json!(2);
    short.schema["collections"]["preview.records"]["x-keep-days"] = json!(0);
    let w = w.again(vec![
        Arc::new(images()),
        Arc::new(sly),
        Arc::new(journal()),
        Arc::new(short),
        Arc::new(Keeper),
    ]);
    w.put("page.comments", "c1", json!({"text": "hi", "until": 1}));
    assert_eq!(names(&w.plan(json!({"what": "disposable"}))).len(), 0);
    let d = w.dataset("page.comments");
    assert_eq!(
        (&d["lifecycle"], &d["asks_for"]),
        (&json!("user_content"), &json!("temporary"))
    );
    assert!(
        remove(&w.core, &ann(), "preview.records", "r").is_err(),
        "a shorter keep time waits too"
    );
    w.admin("accept", json!({"collection": "page.comments"}))
        .unwrap();
    assert_eq!(
        names(&w.plan(json!({"what": "disposable"}))),
        ["page.comments/c1"]
    );
}

#[test]
fn data_left_behind_is_deleted_only_when_asked_for_and_in_rings_too() {
    let w = W::new();
    w.put("page.items", "p1", json!({"owner": "ann"}));
    w.put("page.items", "p2", json!({"owner": "ann", "links": ["p1"]}));
    w.put("page.comments", "c1", json!({"page": "p1"}));
    let e = w
        .admin("plan", json!({"what": "all", "collection": "page.items"}))
        .unwrap_err();
    assert_eq!(
        e.category,
        Category::Conflict,
        "a running plugin deletes its own"
    );
    let w = w.again(vec![
        Arc::new(images()),
        Arc::new(previews()),
        Arc::new(journal()),
        Arc::new(Keeper),
    ]);
    assert_eq!(
        names(&w.plan(json!({"what": "disposable"}))).len(),
        0,
        "a plugin that left leaves its data"
    );
    let plan = w.plan(json!({"what": "all", "plugin": "@test/pages"}));
    assert_eq!(names(&plan).len(), 3);
    w.run(&plan).unwrap();
    assert_eq!(w.dataset("page.items")["documents"], 0);
}

#[test]
fn removing_a_plugin_is_previewed_with_who_and_what_it_touches() {
    let w = W::new();
    w.put("image.items", "i1", json!({"owner": "ann"}));
    w.put("journal.entries", "j", json!({"photo": {"image": "i1"}}));
    let i = w
        .admin("impact", json!({"plugin": "@test/images"}))
        .unwrap();
    assert_eq!(i["keeps"][0]["collection"], "image.items");
    assert_eq!(i["keeps"][0]["documents"], 1);
    assert_eq!(i["points_here"], json!({"journal.entries": 1}));
    let j = w
        .admin("impact", json!({"plugin": "@test/journal"}))
        .unwrap();
    assert_eq!(j["points_to"], json!({"image.items": 1}));
}

#[test]
fn an_approved_rule_cleans_up_by_itself_and_nothing_else_does() {
    let w = W::new();
    w.put("preview.items", "old", json!({"until": 1}));
    assert_eq!(w.core.clean_up().unwrap(), 0, "no rule, no cleanup");
    assert!(
        w.admin("rule", json!({"collection": "page.items", "on": true}))
            .is_err(),
        "never for what people made"
    );
    w.admin("rule", json!({"collection": "preview.items", "on": true}))
        .unwrap();
    assert_eq!(w.core.clean_up().unwrap(), 1);
    assert!(!w.there("preview.items", "old"));
}

#[test]
fn a_summary_of_a_deleted_page_is_waste() {
    let w = W::new();
    w.put("page.items", "p1", json!({"owner": "ann"}));
    w.put("page.summaries", "s1", json!({"of": ["p1"]}));
    remove(&w.core, &ann(), "page.items", "p1").unwrap();
    assert!(!w.there("page.summaries", "s1"));
}

#[test]
fn another_plugin_takes_over_data_only_when_that_was_approved() {
    let w = W::new();
    w.put("journal.entries", "j", json!({"text": "dear diary"}));
    let next = || {
        let mut j = journal();
        j.id = "@other/journal";
        j
    };
    let plugins = || -> Plugins {
        vec![
            Arc::new(images()),
            Arc::new(previews()),
            Arc::new(next()),
            Arc::new(Keeper),
        ]
    };
    assert!(
        w.admin(
            "transfer",
            json!({"from": "@test/journal", "to": "@other/journal"})
        )
        .is_err(),
        "not while the first one runs"
    );
    let W { db, clock, core } = w;
    drop(core);
    assert!(
        start_on(&db, &clock, plugins(), GRANT).is_err(),
        "nobody approved it"
    );
    let core = start_on(
        &db,
        &clock,
        vec![Arc::new(images()), Arc::new(Keeper)],
        GRANT,
    )
    .unwrap();
    let w = W { db, clock, core };
    w.admin(
        "transfer",
        json!({"from": "@test/journal", "to": "@other/journal"}),
    )
    .unwrap();
    let w = w.again(plugins());
    assert_eq!(
        get(&w.core, &ann(), "journal.entries", "j")["text"],
        "dear diary"
    );
    assert_eq!(w.dataset("journal.entries")["owner"], "@other/journal");
    let W { db, clock, core } = w;
    drop(core);
    assert!(
        start_on(&db, &clock, all(), GRANT).is_err(),
        "the first one does not get it back by itself"
    );
}

#[test]
fn only_a_plugin_that_was_granted_storage_reaches_any_of_this() {
    let (db, clock) = (fresh(), FixedClock::at(1));
    let e = start_on(&db, &clock, vec![Arc::new(Keeper)], &[])
        .err()
        .unwrap();
    assert!(e.iter().any(|p| p.code == "capability_not_granted"));
    let w = W::new();
    assert_eq!(
        run(&w.core, &ann(), "keeper.data", json!({}))
            .unwrap_err()
            .category,
        Category::Denied
    );
}
