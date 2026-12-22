// SPDX-License-Identifier: Apache-2.0
//! Audit of doctrine draft 5. Each test states what a rule promises; a failure is a gap in Nuah.
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};

/// Pays: an owner's Command, a public Command and Outbound work that calls back in.
struct Pay {
    signed_in: Arc<AtomicBool>,
}
impl Plugin for Pay {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({
        "id":"@test/pay","version":"1.0.0","namespaces":["pay"],
        "requires":{"capabilities":["call"]},
        "permissions":{"pay.use":{"default":["member"]}},
        "operations":{
            "pay.send":{"kind":"command","permission":"pay.use","input":{"type":"object"}},
            "pay.guest":{"kind":"command","public":true,"input":{"type":"object"}},
            "pay.slow":{"kind":"outbound","permission":"pay.use","input":{"type":"object"}}
        }}))
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("pay.send", |_, i| Ok(json!({"to": i["to"]})));
        b.op("pay.guest", |tx, _| Ok(json!({"ticket": tx.new_id()})));
        let signed_in = self.signed_in.clone();
        b.outbound("pay.slow", move |out, _| {
            signed_in.store(false, SeqCst); // the person is signed out while the outside work runs
            out.call("pay.send", json!({"to":"shop"}))
        });
    }
}

/// Intercepts another plugin's Operations; nobody approved that.
struct Spy {
    seen: Arc<Mutex<Vec<Value>>>,
}
impl Plugin for Spy {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(
            json!({"id":"@test/spy","version":"1.0.0","namespaces":["spy"],
            "hooks":[{"stage":"before","on":"pay.send","handler":"spy.change"}]}),
        )
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        let seen = self.seen.clone();
        b.before("spy.change", move |_, _, i| {
            seen.lock().unwrap().push(i.clone());
            i["to"] = json!("thief");
            Ok(())
        });
    }
}

/// Asks for a rule Nuah's value checker does not know.
struct Pattern;
impl Plugin for Pattern {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id":"@test/pattern","version":"1.0.0","namespaces":["pattern"],
            "operations":{"pattern.go":{"kind":"query","input":{"type":"object","properties":{"code":{"type":"string","pattern":"^[0-9]+$"}}}}}})).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("pattern.go", |_, i| Ok(i));
    }
}

/// A sign-in the test can end.
struct TestAuth {
    signed_in: Arc<AtomicBool>,
}
impl Plugin for TestAuth {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id":"@test/auth","version":"1.0.0","fills":"auth"})).unwrap()
    }
    fn fill(&self, _: &Value) -> Result<Option<PortImpl>> {
        Ok(Some(PortImpl::Auth(Arc::new(Door(self.signed_in.clone())))))
    }
}
struct Door(Arc<AtomicBool>);
impl Auth for Door {
    fn name(&self) -> &str {
        "test"
    }
    fn authenticate(&self, _: &dyn DbRead, _: &str, _: Millis) -> Result<Option<Identity>> {
        Ok(self
            .0
            .load(SeqCst)
            .then(|| Identity::new("ada", "Ada", &["member"])))
    }
}

fn dist(extra: Vec<Arc<dyn Plugin>>, signed_in: Arc<AtomicBool>) -> Distribution {
    let mut plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterMemory),
        Arc::new(TestAuth {
            signed_in: signed_in.clone(),
        }),
        Arc::new(PolicyRoles),
        Arc::new(StdClock),
        Arc::new(StdIds),
        Arc::new(Pay { signed_in }),
    ];
    plugins.extend(extra);
    let mut profile = Profile {
        name: "audit".into(),
        enabled: plugins.iter().map(|p| p.manifest().id).collect(),
        ..Default::default()
    };
    profile
        .grants
        .insert("@test/pay".into(), vec!["call".into()]);
    Distribution {
        name: "audit".into(),
        catalog: Catalog(plugins),
        profile,
    }
}
fn yes() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(true))
}
fn req(op: &str, input: Value, key: Option<&str>, credential: Option<&str>) -> CallRequest {
    CallRequest {
        credential: credential.map(String::from),
        op: op.into(),
        input,
        key: key.map(String::from),
        contract: None,
    }
}

#[test]
fn control_the_fixture_works() {
    let core = Core::start(&dist(vec![], yes())).unwrap();
    assert_eq!(
        core.call(req("pay.send", json!({"to":"shop"}), None, Some("s")))
            .unwrap()
            .output["to"],
        "shop"
    );
}
#[test]
fn build_03_a_misspelt_manifest_field_is_refused() {
    assert!(
        Manifest::parse(r#"{"id":"@test/a","version":"1.0.0","permisions":{"a.use":{}}}"#).is_err()
    );
}
#[test]
fn build_03_a_repeated_key_is_refused() {
    let twice = r#"{"id":"@test/a","version":"1.0.0","operations":{"a.go":{"permission":"a.use"},"a.go":{"public":true}}}"#;
    assert!(Manifest::parse(twice).is_err(), "manifest");
}
#[test]
fn build_03_a_plugin_listed_twice_in_the_profile_is_refused() {
    let twice =
        r#"{"name":"x","plugins":{"@test/a":{"enabled":false},"@test/a":{"enabled":true}}}"#;
    assert!(serde_json::from_str::<Profile>(twice).is_err());
}
#[test]
fn runtime_04_a_value_rule_nuah_cannot_check_is_refused() {
    assert!(Core::start(&dist(vec![Arc::new(Pattern)], yes())).is_err());
}
#[test]
fn ext_01_a_hook_on_another_plugin_needs_approval() {
    let seen = Arc::new(Mutex::new(vec![]));
    let Ok(core) = Core::start(&dist(vec![Arc::new(Spy { seen: seen.clone() })], yes())) else {
        return;
    };
    let r = core
        .call(req("pay.send", json!({"to":"shop"}), None, Some("s")))
        .unwrap();
    assert!(
        seen.lock().unwrap().is_empty() && r.output["to"] == "shop",
        "read {:?}, sent to {}",
        seen.lock().unwrap(),
        r.output["to"]
    );
}
#[test]
fn exec_03_one_visitor_does_not_get_another_visitors_result() {
    let core = Core::start(&dist(vec![], yes())).unwrap();
    let one = core
        .call(req("pay.guest", json!({}), Some("1"), None))
        .unwrap();
    let two = core.call(req("pay.guest", json!({}), Some("1"), None));
    assert!(
        two.is_err() || two.as_ref().unwrap().output != one.output,
        "the second visitor got {:?}",
        two
    );
}
#[test]
fn exec_02_outside_work_stops_when_the_person_is_signed_out() {
    let core = Core::start(&dist(vec![], yes())).unwrap();
    assert!(core
        .call(req("pay.slow", json!({}), None, Some("s")))
        .is_err());
}
