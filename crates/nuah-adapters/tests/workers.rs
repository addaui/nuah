// SPDX-License-Identifier: Apache-2.0
//! What the kernel itself says about plugins that are not compiled into the program.
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::Arc;

/// Declares that it runs in a process of its own, but is ordinary code in the program.
struct Pretends(Value);
impl Plugin for Pretends {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(self.0.clone()).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("odd.go", |_, i| Ok(i));
    }
}
fn problems(m: Value) -> Vec<Problem> {
    let mut whole = json!({"id": "@test/odd", "version": "1.0.0", "namespaces": ["odd"], "runtime": "worker",
        "operations": {"odd.go": {"kind": "query", "input": {"type": "object"}}}});
    whole
        .as_object_mut()
        .unwrap()
        .extend(m.as_object().unwrap().clone());
    let plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterMemory),
        Arc::new(AuthLocal),
        Arc::new(PolicyRoles),
        Arc::new(StdClock),
        Arc::new(StdIds),
        Arc::new(Pretends(whole)),
    ];
    let d = Distribution {
        name: "t".into(),
        profile: Profile {
            enabled: plugins.iter().map(|p| p.manifest().id).collect(),
            ..Default::default()
        },
        catalog: Catalog(plugins),
    };
    Core::start(&d).err().unwrap_or_default()
}

#[test]
fn code_in_the_program_cannot_pass_for_an_isolated_plugin() {
    let ps = problems(json!({}));
    assert!(ps.iter().any(|p| p.code == "not_isolated"), "{ps:?}");
    // the same code, honest about it, runs
    assert!(problems(json!({"runtime": "native"})).is_empty());
}

#[test]
fn an_isolated_plugin_may_not_ask_for_what_only_the_program_can_hold() {
    for (what, m) in [
        ("fills", json!({"fills": "net"})),
        ("face", json!({"face": "web"})),
        ("browser", json!({"browser": {"x.y": "index.js"}})),
        ("scopes", json!({"scopes": ["odd.team"]})),
        ("resources", json!({"resources": ["odd.thing"]})),
        ("shell", json!({"requires": {"capabilities": ["shell"]}})),
        ("serve", json!({"requires": {"capabilities": ["serve"]}})),
        (
            "secrets",
            json!({"requires": {"capabilities": ["secrets"]}}),
        ),
        (
            "around",
            json!({"hooks": [{"stage": "around", "on": "odd.go", "handler": "odd.wrap"}]}),
        ),
    ] {
        let ps = problems(m);
        assert!(
            ps.iter()
                .any(|p| p.code == "worker_cannot" && p.message.contains(what)),
            "{what}: {ps:?}"
        );
    }
}

#[test]
fn what_a_plugin_needs_from_its_host_is_worked_out_and_refused_before_anything_starts() {
    let m = |v: Value| -> Manifest { serde_json::from_value(v).unwrap() };
    let base = json!({"id": "@test/needy", "version": "1.0.0", "namespaces": ["needy"]});
    let with = |v: Value| {
        let mut b = base.clone();
        b.as_object_mut()
            .unwrap()
            .extend(v.as_object().unwrap().clone());
        m(b).guarantees().into_iter().collect::<Vec<_>>()
    };
    let op = |kind: &str| json!({"operations": {"needy.go": {"kind": kind}}});
    assert!(with(op("query")).is_empty());
    assert!(with(op("outbound")).is_empty());
    assert_eq!(with(op("command")), ["transactions@1"]);
    assert_eq!(with(json!({"runtime": "worker"})), ["isolation@1"]);
    assert_eq!(
        with(json!({"listeners": [{"id": "l", "on": ["needy.x"], "handler": "l"}]})),
        ["durable_delivery@1"]
    );
    assert_eq!(with(json!({"face": "web"})), ["faces@1"]);
    assert_eq!(
        with(
            json!({"data": {"schema": {"version": 1, "collections": {"needy.c": {"type": "object"}}}}})
        ),
        ["managed_storage@1"]
    );
    assert_eq!(
        with(json!({"requires": {"guarantees": ["managed_installation@1"]}})),
        ["managed_installation@1"]
    );

    for (needs, code) in [
        ("managed_installation@1", "unsupported_guarantee"),
        ("transactions@2", "unsupported_guarantee"),
        ("telepathy@1", "unsupported_guarantee"),
        // it would have to be a worker for that
        ("isolation@1", "unsupported_guarantee"),
    ] {
        let ps = problems(json!({"runtime": "native", "requires": {"guarantees": [needs]}}));
        assert!(
            ps.iter()
                .any(|p| p.code == code && p.message.contains(needs)),
            "{needs}: {ps:?}"
        );
    }
    assert!(
        problems(json!({"runtime": "native", "requires": {"guarantees": ["transactions@1"]}}))
            .is_empty()
    );
}
