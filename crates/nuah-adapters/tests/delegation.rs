// SPDX-License-Identifier: Apache-2.0
//! Work for a person who is away runs only under the approval they gave (doctrine EXEC-02, ADR 0229, 0255).
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

type Held = Arc<Mutex<Option<Core>>>;

/// Runs things later, for people.
struct Clockwork(Held);
struct Idle;
impl Service for Idle {
    fn stop(self: Box<Self>) {}
}
impl Plugin for Clockwork {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id":"@test/clockwork","version":"1.0.0","namespaces":["clockwork"],
            "requires":{"capabilities":["serve","delegate","emit"]},
            "events":{"clockwork.rang":{}},"listeners":[{"id":"clockwork.hear","on":["clockwork.rang"],"handler":"clockwork.hear"}],
            "permissions":{"clockwork.own":{"default":["plugin:@test/clockwork"]}},
            "operations":{"clockwork.approve":{"kind":"command"},"clockwork.end":{"kind":"command"},"clockwork.list":{"kind":"query"},"clockwork.ring":{"kind":"command"},
                "clockwork.tidy":{"kind":"command","permission":"clockwork.own"},
                "clockwork.via_self":{"kind":"outbound"}}})).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("clockwork.approve", |tx, i| {
            let operations = i["ops"].as_array().unwrap().iter().map(|o| o.as_str().unwrap().into()).collect();
            let until = tx.now() + i["for"].as_i64().unwrap_or(1000);
            Ok(json!({"id": tx.delegate(NewDelegation { purpose: "Nightly shop".into(), operations, until })?}))
        });
        b.op("clockwork.end", |tx, i| {
            Ok(json!(tx.revoke_delegation(i["id"].as_str().unwrap())?))
        });
        b.op("clockwork.ring", |tx, _| {
            tx.emit("clockwork.rang", Audience::subject("ada"), json!({}))?;
            Ok(json!({}))
        });
        b.listener("clockwork.hear", |_, d| {
            HEARD.lock().unwrap().push(d.delegation.clone());
            Ok(())
        });
        b.op("clockwork.list", |tx, _| Ok(json!(tx.delegations()?)));
        b.op("clockwork.tidy", |tx, _| Ok(json!(tx.who().acting_for)));
        b.outbound("clockwork.via_self", |cx, _| {
            cx.call_as_self("clockwork.tidy", json!({}))
        });
    }
    fn serve(&self, ctx: ServiceContext) -> Result<Option<Box<dyn Service>>> {
        *self.0.lock().unwrap() = Some(ctx.core);
        Ok(Some(Box::new(Idle)))
    }
}
/// `strict` stands for a release that takes other input under the same name.
struct Shop(bool);
impl Plugin for Shop {
    fn manifest(&self) -> Manifest {
        let input = if self.0 {
            json!({"type":"object","required":["to"]})
        } else {
            json!({"type":"object"})
        };
        serde_json::from_value(json!({"id":"@test/shop","version":"1.0.0","namespaces":["shop"],
            "requires":{"capabilities":["call:@test/clockwork:clockwork.approve"]},
            "permissions":{"shop.buy":{"default":["member"]}},
            "operations":{"shop.order":{"kind":"command","permission":"shop.buy","input":input},"shop.refund":{"kind":"command","permission":"shop.buy"},
                "shop.slow":{"kind":"outbound","permission":"shop.buy"},"shop.grow":{"kind":"command","permission":"shop.buy"}}})).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("shop.order", |tx, _| {
            Ok(json!([tx.who().subject, tx.who().via.is_some()]))
        });
        b.op("shop.refund", |_, _| Ok(json!({})));
        b.op("shop.grow", |tx, i| tx.call("clockwork.approve", i));
        b.outbound("shop.slow", |cx, i| {
            // the person ends the approval while this runs
            CORE.with(|c| {
                c.borrow().as_ref().unwrap().call_as(
                    &ada(),
                    "clockwork.end",
                    json!({"id": i["id"]}),
                    None,
                )
            })?;
            cx.call("shop.refund", json!({}))
        });
    }
}
/// The approval behind each ring heard. Only one test rings.
static HEARD: Mutex<Vec<Option<String>>> = Mutex::new(vec![]);
thread_local!(static CORE: std::cell::RefCell<Option<Core>> = const { std::cell::RefCell::new(None) });

/// Sign-in with one account that a test can close or change.
struct Door(Arc<Mutex<Option<Identity>>>);
impl Auth for Door {
    fn name(&self) -> &str {
        "door"
    }
    fn authenticate(&self, _: &dyn DbRead, _: &str, _: Millis) -> Result<Option<Identity>> {
        Ok(self.0.lock().unwrap().clone())
    }
    fn person(&self, _: &dyn DbRead, subject: &str) -> Result<Option<Identity>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .clone()
            .filter(|i| i.subject == subject))
    }
}
struct DoorPlugin(Arc<Mutex<Option<Identity>>>);
impl Plugin for DoorPlugin {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id":"@test/door","version":"1.0.0","fills":"auth"})).unwrap()
    }
    fn fill(&self, _: &Value) -> Result<Option<PortImpl>> {
        Ok(Some(PortImpl::Auth(Arc::new(Door(self.0.clone())))))
    }
}

fn ada() -> Identity {
    Identity::new("ada", "Ada", &["member"])
}
struct World {
    core: Core,
    service: Core,
    account: Arc<Mutex<Option<Identity>>>,
    clock: Arc<FixedClock>,
    _running: Services,
}
fn world() -> World {
    world_on(":memory:", false)
}
fn world_on(path: &str, strict: bool) -> World {
    let (held, account, clock) = (
        Held::default(),
        Arc::new(Mutex::new(Some(ada()))),
        FixedClock::at(1_000_000),
    );
    let plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterSqlite),
        Arc::new(PolicyRoles),
        Arc::new(StdIds),
        Arc::new(TestClock(clock.clone())),
        Arc::new(DoorPlugin(account.clone())),
        Arc::new(Clockwork(held.clone())),
        Arc::new(Shop(strict)),
    ];
    let mut profile = Profile {
        name: "d".into(),
        enabled: plugins.iter().map(|p| p.manifest().id).collect(),
        ..Default::default()
    };
    profile
        .settings
        .insert("@nuah/db-sqlite".into(), json!({ "path": path }));
    for p in &plugins {
        let m = p.manifest();
        if !m.requires.capabilities.is_empty() {
            profile.grants.insert(m.id, m.requires.capabilities);
        }
    }
    let core = Core::start(&Distribution {
        name: "d".into(),
        catalog: Catalog(plugins),
        profile,
    })
    .unwrap_or_else(|p| panic!("{p:#?}"));
    let running = core.start_services().unwrap();
    let service = held.lock().unwrap().take().unwrap();
    World {
        core,
        service,
        account,
        clock,
        _running: running,
    }
}
impl World {
    fn ask(&self, op: &str, input: Value) -> Result<Value> {
        self.core.call_as(&ada(), op, input, None).map(|r| r.output)
    }
    fn approve(&self, ops: &[&str]) -> String {
        self.ask("clockwork.approve", json!({ "ops": ops }))
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .into()
    }
}
fn key(r: Result<Value>) -> String {
    r.unwrap_err().key
}

#[test]
fn a_service_cannot_act_as_a_person_or_an_administrator_by_naming_them() {
    let w = world();
    for who in [
        ada(),
        Identity::new("system", "System", &["admin"]),
        Identity::new("@test/clockwork", "x", &["admin"]),
    ] {
        assert_eq!(
            w.service
                .call_as(&who, "shop.order", json!({}), None)
                .unwrap_err()
                .category,
            Category::Denied
        );
    }
    assert!(w.service.call_as_self("clockwork.tidy", json!({})).is_ok());
    assert!(
        w.service.call_as_self("shop.order", json!({})).is_err(),
        "not granted by name"
    );
    assert!(
        w.ask("clockwork.tidy", json!({})).is_err(),
        "the plugin's own Operation is not a person's"
    );
}
#[test]
fn an_approval_covers_the_named_operations_for_that_person_until_its_time() {
    let w = world();
    let id = w.approve(&["shop.order"]);
    assert_eq!(
        w.service
            .call_delegated(&id, "shop.order", json!({}))
            .unwrap(),
        json!(["ada", true])
    );
    assert_eq!(
        key(w.service.call_delegated(&id, "shop.refund", json!({}))),
        "kernel.denied"
    );
    assert_eq!(
        w.ask("clockwork.list", json!({})).unwrap()[0]["operations"],
        json!(["shop.order"])
    );
    w.clock.advance(2000);
    assert_eq!(
        key(w.service.call_delegated(&id, "shop.order", json!({}))),
        "kernel.delegation_ended"
    );
}
#[test]
fn ending_it_stops_the_next_step_even_inside_running_work() {
    let w = world();
    let id = w.approve(&["shop.order", "shop.slow"]);
    CORE.with(|c| *c.borrow_mut() = Some(w.core.clone()));
    assert_eq!(
        key(w
            .service
            .call_delegated(&id, "shop.slow", json!({ "id": id }))),
        "kernel.delegation_ended"
    );
    assert_eq!(
        key(w.service.call_delegated(&id, "shop.order", json!({}))),
        "kernel.delegation_ended"
    );
    CORE.with(|c| *c.borrow_mut() = None);
}
#[test]
fn it_never_gives_more_than_the_person_may_do_now() {
    let w = world();
    let id = w.approve(&["shop.order"]);
    *w.account.lock().unwrap() = Some(Identity::new("ada", "Ada", &[]));
    assert_eq!(
        key(w.service.call_delegated(&id, "shop.order", json!({}))),
        "kernel.denied",
        "the role was taken away"
    );
    *w.account.lock().unwrap() = None;
    assert_eq!(
        key(w.service.call_delegated(&id, "shop.order", json!({}))),
        "kernel.unauthenticated",
        "the account is closed"
    );
}
#[test]
fn work_under_an_approval_can_pass_on_a_part_but_never_more() {
    let w = world();
    let id = w.approve(&["shop.grow", "shop.order"]);
    let grow = |ops: Value, time: i64| {
        w.service
            .call_delegated(&id, "shop.grow", json!({"ops": ops, "for": time}))
    };
    assert_eq!(key(grow(json!(["shop.refund"]), 10)), "kernel.denied");
    assert_eq!(
        key(grow(json!(["shop.order"]), 5000)),
        "kernel.denied",
        "not for longer either"
    );
    let part = grow(json!(["shop.order"]), 500).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(w
        .service
        .call_delegated(&part, "shop.order", json!({}))
        .is_ok());
    w.ask("clockwork.end", json!({ "id": id })).unwrap();
    assert_eq!(
        key(w.service.call_delegated(&part, "shop.order", json!({}))),
        "kernel.delegation_ended"
    );
}
#[test]
fn a_changed_operation_needs_a_new_approval() {
    let dir = std::env::temp_dir().join(format!("nuah-delegation-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("data.db");
    let path = path.to_str().unwrap();
    let id = {
        let w = world_on(path, false);
        w.approve(&["shop.order", "shop.refund"])
    };
    let w = world_on(path, true);
    assert_eq!(
        key(w
            .service
            .call_delegated(&id, "shop.order", json!({"to":"x"}))),
        "kernel.delegation_changed"
    );
    assert!(w
        .service
        .call_delegated(&id, "shop.refund", json!({}))
        .is_ok());
    drop(w);
    let _ = std::fs::remove_dir_all(&dir);
}
#[test]
fn an_api_key_or_a_plugin_gives_no_standing_approval() {
    let w = world();
    let mut keyed = ada();
    keyed.via = Some("key1".into());
    let plugin = Identity::new("@test/x", "x", &["plugin:@test/x"]);
    for who in [keyed, plugin] {
        assert!(w
            .core
            .call_as(
                &who,
                "clockwork.approve",
                json!({"ops":["shop.order"]}),
                None
            )
            .is_err());
    }
}
#[test]
fn a_plugin_acting_as_itself_records_whose_request_it_was() {
    let w = world();
    assert_eq!(
        w.ask("clockwork.via_self", json!({})).unwrap(),
        json!("ada")
    );
}

#[test]
fn an_event_tells_who_hears_it_whether_an_approval_was_behind_it() {
    let w = world();
    w.ask("clockwork.ring", json!({})).unwrap();
    let id = w.approve(&["clockwork.ring"]);
    w.service
        .call_delegated(&id, "clockwork.ring", json!({}))
        .unwrap();
    // the Core's own upkeep may be delivering at the same moment
    let started = std::time::Instant::now();
    while HEARD.lock().unwrap().len() < 2 && started.elapsed().as_secs() < 10 {
        let _ = w.core.drain_listeners();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(*HEARD.lock().unwrap(), [None, Some(id)]);
}
