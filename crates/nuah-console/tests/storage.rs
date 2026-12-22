// SPDX-License-Identifier: Apache-2.0
//! What an administrator can do about stored data (DATA-04, DATA-05): look, plan, and only then delete, each a right of its own.
use nuah_adapters::*;
use nuah_console::Storage;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::Arc;

struct Caches;
impl Plugin for Caches {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": "@t/caches", "version": "1.0.0", "namespaces": ["cache"],
            "data": {"schema": {"version": 1, "collections": {"cache.items": {"type": "object", "x-lifecycle": "temporary", "x-expires": "until", "x-refs": "complete",
                "properties": {"until": {"type": "integer"}, "text": {"type": "string"}}}}}},
            "operations": {"cache.add": {"kind": "command", "signed_in": true}}})).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("cache.add", |tx, _| {
            tx.create("cache.items", json!({"until": 5, "text": "secret words"}))
                .map(|_| json!({}))
        });
    }
}

fn core(granted: bool) -> Core {
    let clock = FixedClock::at(1000);
    let plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterMemory),
        Arc::new(PolicyRoles),
        Arc::new(TestIds),
        Arc::new(TestClock(clock)),
        Arc::new(AuthLocal),
        Arc::new(Caches),
        Arc::new(Storage),
    ];
    let mut profile = Profile {
        name: "t".into(),
        enabled: plugins.iter().map(|p| p.manifest().id).collect(),
        ..Default::default()
    };
    if granted {
        profile
            .grants
            .insert("@nuah/storage".into(), vec!["storage".into()]);
    }
    profile.permissions.insert(
        "storage.inspect".into(),
        vec!["admin".into(), "helper".into()],
    );
    Core::start(&Distribution {
        name: "t".into(),
        catalog: Catalog(plugins),
        profile,
    })
    .unwrap_or_else(|p| panic!("{p:#?}"))
}
fn call(c: &Core, role: &str, op: &str, i: Value) -> Result<Value> {
    c.call_as(&Identity::new(role, role, &[role]), op, i, None)
        .map(|r| r.output)
}

#[test]
fn an_administrator_looks_plans_and_then_deletes_what_the_plan_named() {
    let c = core(true);
    call(&c, "admin", "cache.add", json!({})).unwrap();
    let d = call(&c, "admin", "storage.datasets", json!({})).unwrap();
    let mine = d["datasets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["collection"] == "cache.items")
        .unwrap();
    assert_eq!(
        (&mine["documents"], &mine["lifecycle"]),
        (&json!(1), &json!("temporary"))
    );
    let p = call(
        &c,
        "admin",
        "storage.cleanup.plan",
        json!({"what": "disposable"}),
    )
    .unwrap();
    assert_eq!(p["candidates"].as_array().unwrap().len(), 1);
    assert!(!p.to_string().contains("secret words"));
    let done = call(&c, "admin", "storage.cleanup.run", json!({"plan": p["id"]})).unwrap();
    assert_eq!(done["deleted"], 1);
}

#[test]
fn a_hold_stops_a_plan_and_can_be_let_go() {
    let c = core(true);
    call(&c, "admin", "cache.add", json!({})).unwrap();
    let h = call(
        &c,
        "admin",
        "storage.hold",
        json!({"collection": "cache.items", "reason": "asked to keep"}),
    )
    .unwrap();
    let plan = || {
        call(
            &c,
            "admin",
            "storage.cleanup.plan",
            json!({"what": "disposable"}),
        )
        .unwrap()["candidates"]
            .as_array()
            .unwrap()
            .len()
    };
    assert_eq!(plan(), 0);
    assert_eq!(
        call(&c, "admin", "storage.holds", json!({})).unwrap()["holds"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    call(&c, "admin", "storage.release", json!({"hold": h["hold"]})).unwrap();
    assert_eq!(plan(), 1);
}

#[test]
fn who_may_look_may_not_delete_and_nobody_may_without_the_grant() {
    let c = core(true);
    assert!(call(&c, "helper", "storage.datasets", json!({})).is_ok());
    assert!(call(
        &c,
        "helper",
        "storage.removal",
        json!({"plugin": "@t/caches"})
    )
    .is_ok());
    for (op, i) in [
        ("storage.cleanup.plan", json!({"what": "disposable"})),
        ("storage.cleanup.run", json!({"plan": "x"})),
        (
            "storage.hold",
            json!({"collection": "cache.items", "reason": "r"}),
        ),
        (
            "storage.rule",
            json!({"collection": "cache.items", "on": true}),
        ),
        (
            "storage.lifecycle.accept",
            json!({"collection": "cache.items"}),
        ),
        (
            "storage.transfer.approve",
            json!({"from": "@a/b", "to": "@c/d"}),
        ),
    ] {
        assert_eq!(
            call(&c, "helper", op, i).unwrap_err().category,
            Category::Denied,
            "{op}"
        );
    }
}

#[test]
fn the_declaration_is_one_the_review_accepts() {
    let wrong = nuah_kernel::declaration::review(&Storage.manifest());
    assert!(wrong.is_empty(), "{wrong:#?}");
}
