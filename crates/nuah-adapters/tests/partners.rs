// SPDX-License-Identifier: Apache-2.0
//! An optional import tells apart: ready, not there, and there but unable to serve (doctrine BIND-03, EXT-03).
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::Arc;

const PAYER: &str = "@test/payer";
const LIMITS: &str = "@test/limits";
const CHECK: &str = "call:@test/limits:limits.check";

/// Spends, and asks for limits when they are there.
struct Payer(Value);
impl Plugin for Payer {
    fn manifest(&self) -> Manifest {
        let op = |kind: &str| json!({"kind": kind, "output": {"type": "object"}});
        serde_json::from_value(json!({"id": PAYER, "version": "1.0.0", "namespaces": ["payer"], "imports": {"limits": self.0},
            "operations": {"payer.inside": op("query"), "payer.outside": op("outbound"), "payer.ask": op("query"), "payer.typo": op("query")}}))
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("payer.inside", |tx, _| {
            Ok(json!({"partner": tx.partner("limits"), "provider": tx.provider("limits")}))
        });
        b.outbound("payer.outside", |cx, _| {
            Ok(json!({"partner": cx.partner("limits"), "provider": cx.provider("limits")}))
        });
        b.op("payer.ask", |tx, _| {
            tx.import("limits", "limits.check", json!({}))
        });
        b.op("payer.typo", |tx, _| {
            Ok(json!({"partner": tx.partner("limit")}))
        });
    }
}

/// Sets the limits. `port` makes it an Adapter too.
struct Limits {
    version: &'static str,
    op: &'static str,
    port: Option<&'static str>,
}
impl Plugin for Limits {
    fn manifest(&self) -> Manifest {
        let mut m = json!({"id": LIMITS, "version": self.version, "namespaces": ["limits"],
            "operations": {self.op: {"kind": "query", "output": {"type": "object"}}}});
        if let Some(port) = self.port {
            m["fills"] = json!(port);
        }
        serde_json::from_value(m).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op(self.op, |_, _| Ok(json!({"allowed": true})));
    }
    fn fill(&self, _: &Value) -> Result<Option<PortImpl>> {
        Ok(Some(PortImpl::Clock(FixedClock::at(1000))))
    }
}
const GOOD: Limits = Limits {
    version: "1.4.0",
    op: "limits.check",
    port: None,
};

fn import() -> Value {
    json!({"plugin": LIMITS, "version": "^1", "operations": ["limits.check"], "optional": true})
}
fn dist(limits: Option<Limits>, change: impl FnOnce(&mut Profile)) -> Distribution {
    importing(import(), limits, change)
}
fn importing(
    import: Value,
    limits: Option<Limits>,
    change: impl FnOnce(&mut Profile),
) -> Distribution {
    let mut plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterMemory),
        Arc::new(PolicyRoles),
        Arc::new(TestIds),
        Arc::new(TestClock(FixedClock::at(1000))),
        Arc::new(AuthLocal),
        Arc::new(Payer(import)),
    ];
    if let Some(l) = limits {
        plugins.push(Arc::new(l));
    }
    let mut profile = Profile {
        name: "partners".into(),
        enabled: plugins.iter().map(|p| p.manifest().id).collect(),
        ..Default::default()
    };
    profile.grants.insert(PAYER.into(), vec![CHECK.into()]);
    change(&mut profile);
    Distribution {
        name: "partners".into(),
        catalog: Catalog(plugins),
        profile,
    }
}
fn start(d: &Distribution) -> Core {
    Core::start(d).unwrap_or_else(|p| panic!("{p:#?}"))
}
fn call(core: &Core, op: &str) -> Result<Value> {
    let ada = Identity::new("ada", "Ada", &["member"]);
    core.call_as(&ada, op, json!({}), None).map(|r| r.output)
}
/// What the plugin sees from inside a transaction and from outside one, which is the same.
fn seen(core: &Core) -> Value {
    let inside = call(core, "payer.inside").unwrap();
    assert_eq!(inside, call(core, "payer.outside").unwrap());
    inside
}

/// The state is `unfit` for this reason, `provider` is what it was before there were states, and the operator is told in the plan.
fn unfit(d: &Distribution, why: &str, provider: Value) {
    let core = start(d);
    let s = seen(&core);
    assert_eq!(
        (
            &s["partner"]["unfit"]["plugin"],
            &s["partner"]["unfit"]["why"],
            &s["provider"]
        ),
        (&json!(LIMITS), &json!(why), &provider),
        "{s}"
    );
    assert!(call(&core, "payer.ask").is_err());
    let planned = resolve_inert(&d.catalog.descriptors(), &d.profile);
    assert_eq!(planned.warnings, core.warnings());
    let [w] = core.warnings() else {
        panic!("{:?}", core.warnings())
    };
    assert_eq!(
        (w.code.as_str(), &w.plugins[..]),
        (
            "partner_unfit",
            &[PAYER.to_string(), LIMITS.to_string()][..]
        )
    );
    assert_eq!(
        w.details,
        json!({"plugin": PAYER, "alias": "limits", "provider": LIMITS, "why": why})
    );
    assert!(
        w.message.contains(PAYER) && w.message.contains(LIMITS),
        "{}",
        w.message
    );
}

#[test]
fn a_partner_that_serves_is_ready() {
    let core = start(&dist(Some(GOOD), |_| {}));
    assert_eq!(
        seen(&core),
        json!({"partner": {"ready": LIMITS}, "provider": LIMITS})
    );
    assert_eq!(call(&core, "payer.ask").unwrap(), json!({"allowed": true}));
    assert!(core.warnings().is_empty());
}
#[test]
fn one_that_is_not_installed_or_switched_off_is_absent() {
    let off = |p: &mut Profile| p.enabled.retain(|id| id != LIMITS);
    let chosen_and_off = |p: &mut Profile| {
        off(p);
        p.imports.insert(
            PAYER.into(),
            [("limits".to_string(), vec![LIMITS.to_string()])].into(),
        );
    };
    for d in [
        dist(None, |_| {}),
        dist(Some(GOOD), off),
        dist(Some(GOOD), chosen_and_off),
    ] {
        let core = start(&d);
        assert_eq!(seen(&core), json!({"partner": "absent", "provider": null}));
        assert!(core.warnings().is_empty(), "{:?}", core.warnings());
    }
}
#[test]
fn another_version_is_unfit_and_the_grant_it_had_does_not_stop_the_start() {
    let newer = || Limits {
        version: "2.0.0",
        ..GOOD
    };
    unfit(&dist(Some(newer()), |_| {}), "wrong_version", Value::Null);
    unfit(
        &dist(Some(newer()), |p| p.grants.clear()),
        "wrong_version",
        Value::Null,
    );
}
#[test]
fn one_without_the_operation_is_unfit() {
    let other = Limits {
        op: "limits.look",
        ..GOOD
    };
    unfit(&dist(Some(other), |_| {}), "not_offered", Value::Null);
}
#[test]
fn one_that_may_not_be_called_is_unfit() {
    unfit(
        &dist(Some(GOOD), |p| p.grants.clear()),
        "not_granted",
        json!(LIMITS),
    );
}
#[test]
fn one_that_was_left_out_of_the_choice_is_unfit() {
    let nobody = |p: &mut Profile| {
        p.imports
            .insert(PAYER.into(), [("limits".to_string(), vec![])].into());
    };
    unfit(&dist(Some(GOOD), nobody), "not_chosen", Value::Null);
    let a_typo = |p: &mut Profile| {
        p.imports.insert(
            PAYER.into(),
            [("limits".to_string(), vec!["@test/limit".to_string()])].into(),
        );
    };
    unfit(&dist(Some(GOOD), a_typo), "not_chosen", Value::Null);
}
#[test]
fn an_adapter_whose_port_went_to_another_is_unfit() {
    let clock = Limits {
        port: Some("clock"),
        ..GOOD
    };
    let other = TestClock(FixedClock::at(1000)).manifest().id;
    unfit(
        &dist(Some(clock), |p| {
            p.bindings.insert("clock".into(), other);
        }),
        "not_running",
        json!(LIMITS),
    );
}
#[test]
fn a_name_that_is_not_imported_is_never_taken_for_nobody() {
    let core = start(&dist(None, |_| {}));
    assert!(call(&core, "payer.typo").unwrap()["partner"]["unfit"].is_object());
}
#[test]
fn a_grant_for_what_was_never_asked_for_still_stops_the_start() {
    let d = dist(
        Some(Limits {
            version: "2.0.0",
            ..GOOD
        }),
        |p| {
            p.grants
                .get_mut(PAYER)
                .unwrap()
                .push("call:@test/limits:limits.reset".into())
        },
    );
    let found = Core::check(&d);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].code, "capability_not_requested");
}

/// Hears what the Core writes in its log.
#[derive(Clone, Default)]
struct Diary(Arc<std::sync::Mutex<Vec<String>>>);
impl LogAdapter for Diary {
    fn name(&self) -> &str {
        "@test/diary"
    }
    fn min_level(&self) -> Level {
        Level::Warn
    }
    fn record(&self, r: &Record) {
        self.0.lock().unwrap().push(format!("{r:?}"));
    }
}
impl Plugin for Diary {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": "@test/diary", "version": "1", "fills": "log"}))
            .unwrap()
    }
    fn fill(&self, _: &Value) -> Result<Option<PortImpl>> {
        Ok(Some(PortImpl::Log(Arc::new(self.clone()))))
    }
}
#[test]
fn the_log_of_a_start_names_both_and_is_quiet_when_it_is_repaired() {
    for (granted, lines) in [(false, 1), (true, 0)] {
        let diary = Diary::default();
        let mut d = dist(Some(GOOD), |p| {
            if !granted {
                p.grants.clear();
            }
        });
        d.catalog.0.push(Arc::new(diary.clone()));
        d.profile.enabled.push("@test/diary".into());
        let core = start(&d);
        core.flush_telemetry(std::time::Duration::from_secs(2));
        let said = diary.0.lock().unwrap().clone();
        assert_eq!(said.len(), lines, "{said:?}");
        assert!(said
            .iter()
            .all(|l| l.contains("core.partner_unfit") && l.contains(PAYER) && l.contains(LIMITS)));
    }
}
