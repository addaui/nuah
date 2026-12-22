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
