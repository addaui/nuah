// SPDX-License-Identifier: Apache-2.0
//! A mandatory protection stays required when its provider goes (doctrine EXT-03, ADR 0337): the work it guards stops, the rest goes on,
//! and only a newer, explicit entry in the Profile ends it.
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::Arc;

struct Bank;
impl Plugin for Bank {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(
            json!({"id":"@test/bank","version":"1.0.0","namespaces":["bank"],
            "operations":{
                "bank.pay":{"kind":"command","hooks":{"before":{"veto":true}}},
                "bank.batch":{"kind":"command"},
                "bank.wire":{"kind":"outbound","hooks":{"before":{"veto":true}}},
                "bank.look":{"kind":"query"}}}),
        )
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("bank.pay", |_, _| Ok(json!({"paid":true})));
        b.op("bank.batch", |tx, _| tx.call("bank.pay", json!({})));
        b.outbound("bank.wire", |_, _| Ok(json!({"paid":true})));
        b.op("bank.look", |_, _| Ok(json!({"balance":1})));
    }
}
struct Guard(&'static str, bool);
impl Plugin for Guard {
    fn manifest(&self) -> Manifest {
        let hook = |op: &str| json!({"stage":"before","on":op,"handler":format!("{}.check", self.0),"access":{"veto":self.1}});
        serde_json::from_value(
            json!({"id":format!("@test/{}", self.0),"version":"1.0.0","namespaces":[self.0],
            "hooks":[hook("bank.pay"), hook("bank.wire")]}),
        )
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.before(&format!("{}.check", self.0), |_, _, _| Ok(()));
    }
}

fn base() -> Vec<Arc<dyn Plugin>> {
    vec![
        Arc::new(AdapterSqlite),
        Arc::new(AuthLocal),
        Arc::new(PolicyRoles),
        Arc::new(StdClock),
        Arc::new(StdIds),
        Arc::new(Bank),
        Arc::new(Guard("guard", true)),
        Arc::new(Guard("other", true)),
        Arc::new(Guard("watcher", false)),
    ]
}
struct Data(std::path::PathBuf);
impl Data {
    fn new(name: &str) -> Data {
        let dir =
            std::env::temp_dir().join(format!("nuah-protection-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Data(dir)
    }
    fn start(
        &self,
        guards: &[&str],
        protections: Value,
    ) -> std::result::Result<Core, Vec<Problem>> {
        Core::start(&self.dist(guards, protections))
    }
    fn dist(&self, guards: &[&str], protections: Value) -> Distribution {
        let plugins = base();
        let mut body = json!({"name":"p","plugins":{},"protections":protections});
        for p in &plugins {
            let m = p.manifest();
            let on = m.hooks.is_empty() || guards.contains(&m.id.as_str());
            let grants: Vec<String> = m
                .hooks
                .iter()
                .map(|h| h.grant("@test/bank", &h.on))
                .collect();
            body["plugins"][&m.id] = json!({"enabled":on,"grants":grants});
        }
        body["plugins"]["@nuah/db-sqlite"]["settings"] = json!({"path":self.0.join("data.db")});
        Distribution {
            name: "p".into(),
            catalog: Catalog(plugins),
            profile: serde_json::from_value(body).unwrap(),
        }
    }
}
impl Drop for Data {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn call(core: &Core, op: &str) -> Result<Value> {
    core.call_as(
        &Identity::new("ada", "Ada", &["member"]),
        op,
        json!({}),
        None,
    )
    .map(|r| r.output)
}
fn blocked(core: &Core, op: &str) -> bool {
    match call(core, op) {
        Ok(_) => false,
        Err(e) => {
            assert_eq!(
                (e.key.as_str(), &e.params["protection"]),
                ("kernel.protection_missing", &json!("payments")),
                "{e:?}"
            );
            true
        }
    }
}
fn payments(revision: u32) -> Value {
    json!({"payments":{"revision":revision,"operations":["bank.pay","bank.wire"],"stage":"before","providers":["@test/guard","@test/other"]}})
}
const G: &str = "@test/guard";

#[test]
fn guarded_work_runs_only_with_an_accepted_guard_and_the_rest_always_does() {
    let d = Data::new("runs");
    for (guards, stops) in [
        (vec![G], false),
        (vec!["@test/other"], false),
        (vec![], true),
        (vec!["@test/watcher"], true),
    ] {
        let core = d.start(&guards, payments(1)).unwrap();
        for op in ["bank.pay", "bank.batch", "bank.wire"] {
            assert_eq!(blocked(&core, op), stops, "{op} with {guards:?}");
        }
        assert!(call(&core, "bank.look").is_ok());
        let check = core
            .health()
            .checks
            .into_iter()
            .find(|c| c.name == "protection:payments");
        assert_eq!(check.is_some_and(|c| !c.ok), stops);
        assert!(core.health().ready);
    }
}
#[test]
fn an_older_profile_does_not_drop_or_weaken_a_protection() {
    let d = Data::new("older");
    d.start(&[G], payments(2)).unwrap();
    assert!(
        blocked(&d.start(&[], json!({})).unwrap(), "bank.pay"),
        "the entry is gone from the Profile"
    );
    let weaker = json!({"payments":{"revision":1,"operations":["bank.look"],"stage":"before","providers":[G]}});
    let core = d.start(&[], weaker).unwrap();
    assert!(blocked(&core, "bank.pay") && call(&core, "bank.look").is_ok());
    assert!(
        !blocked(&d.start(&["@test/other"], json!({})).unwrap(), "bank.pay"),
        "an accepted replacement is enough"
    );
}
#[test]
fn only_a_newer_entry_changes_or_ends_a_protection() {
    let d = Data::new("ends");
    d.start(&[G], payments(1)).unwrap();
    let mut changed = payments(1);
    changed["payments"]["operations"] = json!(["bank.look"]);
    assert_eq!(
        d.start(&[G], changed).err().unwrap()[0].code,
        "protection_changed"
    );
    let mut ended = payments(2);
    ended["payments"]["retired"] = json!(true);
    assert!(!blocked(&d.start(&[], ended).unwrap(), "bank.pay"));
    assert!(
        !blocked(&d.start(&[], payments(1)).unwrap(), "bank.pay"),
        "an older entry does not bring it back either"
    );
    assert!(blocked(&d.start(&[], payments(3)).unwrap(), "bank.pay"));
}
#[test]
fn a_start_that_fails_records_no_protection() {
    let d = Data::new("fails");
    d.start(&[G], json!({})).unwrap();
    let bad = json!({"payments":{"revision":1,"operations":[],"stage":"before","providers":[]}});
    assert_eq!(d.start(&[G], bad).err().unwrap()[0].code, "bad_protection");
    assert!(!blocked(&d.start(&[], json!({})).unwrap(), "bank.pay"));
}
#[test]
fn the_operator_is_told_before_switching_a_guard_off() {
    let d = Data::new("told");
    let dist = d.dist(&[G], payments(1));
    let (_, impact) = disablement_impact(&dist.catalog.descriptors(), &dist.profile, G);
    let stopped: Vec<_> = impact
        .suspended
        .iter()
        .map(|s| (s.protection.as_str(), s.operation.as_str()))
        .collect();
    assert_eq!(
        stopped,
        [("payments", "bank.pay"), ("payments", "bank.wire")]
    );
}
