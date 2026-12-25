// SPDX-License-Identifier: Apache-2.0
//! An optional partner that is switched on and cannot serve does not stop the start, and whoever runs the instance is told (EXT-03, BIND-03).
use nuah_adapters::*;
use nuah_kernel::*;
use nuah_shell::change::Change;
use nuah_shell::edit::{write_profile, ProfileStore};
use nuah_shell::ledger::Actor;
use serde_json::{json, Value};
use std::sync::Arc;

struct Named(Value);
impl Plugin for Named {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(self.0.clone()).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        for op in self.0["operations"].as_object().into_iter().flatten() {
            b.op(op.0, |_, _| Ok(json!({})));
        }
    }
}

#[test]
fn the_plan_the_status_and_the_map_warn_until_it_is_repaired() {
    let dir = std::env::temp_dir().join(format!("nuah-partners-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let grant = "call:@t/limits:limits.check".to_string();
    let plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterMemory),
        Arc::new(AuthLocal),
        Arc::new(PolicyRoles),
        Arc::new(StdClock),
        Arc::new(StdIds),
        Arc::new(Named(
            json!({"id": "@t/limits", "version": "1.0.0", "namespaces": ["limits"], "operations": {"limits.check": {"kind": "query"}}}),
        )),
        Arc::new(Named(
            json!({"id": "@t/payer", "version": "1.0.0", "namespaces": ["payer"],
            "imports": {"limits": {"plugin": "@t/limits", "version": "^1", "operations": ["limits.check"], "optional": true}}}),
        )),
    ];
    let mut broken = Profile {
        name: "p".into(),
        enabled: plugins.iter().map(|p| p.manifest().id).collect(),
        ..Default::default()
    };
    let mut well = broken.clone();
    well.grants.insert("@t/payer".into(), vec![grant]);
    let path = dir.join("nuah.json");
    write_profile(&path, &well).unwrap();
    let s = ProfileStore::new("t", Catalog(plugins), Profile::default(), path.clone());
    let who = Actor::operator();
    let draft = |p: &Profile| Change::Profile {
        profile: Box::new(p.clone()),
        base: Some(s.base().unwrap()),
        first_account: None,
    };
    let warned = |s: &ProfileStore| {
        let status = s.status_now().unwrap()["resolved"]["warnings"].clone();
        assert_eq!(status, s.state().unwrap()["warnings"]);
        let map = json!(s.composition(&json!({})).unwrap());
        assert_eq!(status, *map.get("warnings").unwrap_or(&json!([])));
        status
    };
    assert_eq!(warned(&s), json!([]));

    let plan = s.preview(&draft(&broken), &who).unwrap();
    assert_eq!(plan["ready"], true, "{plan}");
    let w = &plan["impact"]["warnings"];
    assert_eq!(w[0]["plugins"], json!(["@t/payer", "@t/limits"]));
    assert!(w[0]["message"].as_str().unwrap().contains("does not grant"));

    write_profile(&path, &broken).unwrap();
    assert_eq!(warned(&s), *w);
    let plan = s.preview(&draft(&well), &who).unwrap();
    assert_eq!(plan["impact"]["warnings"], json!([]));
    // switched off is a choice, not a fault
    broken.enabled.retain(|id| id != "@t/limits");
    let plan = s.preview(&draft(&broken), &who).unwrap();
    assert_eq!(plan["impact"]["warnings"], json!([]));
    let _ = std::fs::remove_dir_all(&dir);
}
