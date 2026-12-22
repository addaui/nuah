// SPDX-License-Identifier: Apache-2.0
//! Which Operations a plugin may use (doctrine BIND-03, ADR 0222): its own, and those the operator granted by name. There is no
//! grant for all of them.
use nuah_adapters::*;
use nuah_kernel::setup::catalog_info;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::Arc;

struct P(Value);
impl Plugin for P {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(self.0.clone()).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        let m = self.manifest();
        for op in m.operations.keys() {
            if op.ends_with(".relay") {
                b.op(op, |tx, i| tx.call(i["op"].as_str().unwrap(), json!({})));
            } else {
                b.op(op, |_, _| Ok(json!({"done":true})));
            }
        }
        for p in &m.provides {
            b.provide(&p.extension_point, |_, _| Ok(json!({})));
        }
    }
}

fn plugins(caps: Value) -> Vec<Arc<dyn Plugin>> {
    vec![
        Arc::new(AdapterMemory),
        Arc::new(AuthLocal),
        Arc::new(PolicyRoles),
        Arc::new(StdClock),
        Arc::new(StdIds),
        Arc::new(P(
            json!({"id":"@test/desk","version":"1.0.0","namespaces":["desk"],"requires":{"capabilities":caps},
            "defines":{"extension_points":{"desk.tool":{"policy":"many","input":{"type":"object"}}}},
            "operations":{"desk.relay":{"kind":"command"},"desk.own":{"kind":"command"}}}),
        )),
        Arc::new(P(
            json!({"id":"@test/saw","version":"1.0.0","namespaces":["saw"],"requires":{"plugins":["@test/desk"]},
            "provides":[{"extension_point":"desk.tool","operations":["saw.cut"]}],
            "permissions":{"saw.admin":{"default":["admin"]}},
            "operations":{"saw.cut":{"kind":"command"},"saw.hidden":{"kind":"command"},"saw.wipe":{"kind":"command","permission":"saw.admin"}}}),
        )),
    ]
}
fn start(caps: Value, grants: &[&str]) -> std::result::Result<Core, Vec<Problem>> {
    let plugins = plugins(caps);
    let mut profile = Profile {
        name: "calls".into(),
        enabled: plugins.iter().map(|p| p.manifest().id).collect(),
        ..Default::default()
    };
    if !grants.is_empty() {
        profile.grants.insert(
            "@test/desk".into(),
            grants.iter().map(|g| g.to_string()).collect(),
        );
    }
    Core::start(&Distribution {
        name: "calls".into(),
        catalog: Catalog(plugins),
        profile,
    })
}
fn relay(core: &Core, op: &str) -> Result<Value> {
    core.call_as(
        &Identity::new("ada", "Ada", &["member"]),
        "desk.relay",
        json!({ "op": op }),
        None,
    )
    .map(|r| r.output)
}
fn codes(r: std::result::Result<Core, Vec<Problem>>) -> Vec<String> {
    r.err()
        .expect("refused")
        .into_iter()
        .map(|p| p.code)
        .collect()
}

#[test]
fn a_plugin_uses_its_own_operations_without_a_grant_and_no_others() {
    let core = start(json!([]), &[]).unwrap();
    assert!(relay(&core, "desk.own").is_ok());
    assert_eq!(
        relay(&core, "saw.cut").unwrap_err().category,
        Category::Denied
    );
}
#[test]
fn there_is_no_grant_for_every_operation() {
    assert!(codes(start(json!(["call"]), &["call"])).contains(&"broad_call".to_string()));
}
#[test]
fn a_named_operation_needs_its_grant_and_the_persons_own_right() {
    let (cut, wipe) = ("call:@test/saw:saw.cut", "call:@test/saw:saw.wipe");
    assert_eq!(codes(start(json!([cut]), &[])), ["capability_not_granted"]);
    let core = start(json!([cut, wipe]), &[cut, wipe]).unwrap();
    assert!(relay(&core, "saw.cut").is_ok());
    assert!(relay(&core, "saw.hidden").is_err());
    assert_eq!(
        relay(&core, "saw.wipe").unwrap_err().category,
        Category::Denied,
        "Ada is no admin"
    );
}
#[test]
fn what_providers_offer_at_a_point_is_asked_for_by_the_point_and_granted_by_name() {
    let ps = start(json!(["call:desk.tool"]), &[]).err().unwrap();
    assert_eq!(
        (ps[0].code.as_str(), &ps[0].details["grant"]),
        ("capability_not_granted", &json!("call:@test/saw:saw.cut"))
    );
    let core = start(json!(["call:desk.tool"]), &["call:@test/saw:saw.cut"]).unwrap();
    assert!(relay(&core, "saw.cut").is_ok());
    assert!(
        relay(&core, "saw.hidden").is_err(),
        "the provider did not offer it"
    );
    assert_eq!(
        codes(start(
            json!(["call:desk.tool"]),
            &["call:@test/saw:saw.cut", "call:@test/saw:saw.hidden"]
        )),
        ["capability_not_requested"]
    );
    assert_eq!(
        codes(start(json!(["call:saw.other"]), &[])),
        ["unknown_call_target"]
    );
}
#[test]
fn every_face_is_told_the_exact_grants_a_plugin_asks_for_and_whom_they_touch() {
    let plugins = plugins(json!(["emit", "call:desk.tool"]));
    let info = catalog_info(&Distribution {
        name: "x".into(),
        catalog: Catalog(plugins),
        profile: Profile::default(),
    });
    let desk = info["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "@test/desk")
        .unwrap();
    assert_eq!(
        desk["asks"],
        json!([{"grant":"emit","of":null,"optional":false},{"grant":"call:@test/saw:saw.cut","of":"@test/saw","optional":false}])
    );
}
