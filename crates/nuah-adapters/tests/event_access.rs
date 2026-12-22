// SPDX-License-Identifier: Apache-2.0
//! A plugin hears another plugin's Events only by grant, and a service reads a person's stream only with their credential (ADR 0222, 0250).
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

#[derive(Default, Clone)]
struct Log(Arc<Mutex<Vec<String>>>);

struct Docs;
impl Plugin for Docs {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id":"@test/docs","version":"1.0.0","namespaces":["docs"],"requires":{"capabilities":["emit"]},
            "events":{"docs.created":{},"docs.secret":{}},
            "operations":{"docs.make":{"kind":"command"}}})).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("docs.make", |tx, _| {
            for kind in ["docs.created", "docs.secret"] {
                let subject = tx.who().subject.clone();
                tx.emit(kind, Audience::Subject { subject }, json!({}))?;
            }
            Ok(json!({}))
        });
    }
}
type Held = Arc<Mutex<Option<Core>>>;
struct Reader {
    on: Vec<&'static str>,
    optional: bool,
    log: Log,
    held: Held,
}
struct Idle;
impl Service for Idle {
    fn stop(self: Box<Self>) {}
}
impl Plugin for Reader {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id":"@test/reader","version":"1.0.0","namespaces":["reader"],"requires":{"capabilities":["serve"]},
            "listeners":[{"id":"reader.hear","on":self.on,"handler":"reader.hear","optional":self.optional}]})).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        let log = self.log.clone();
        b.listener("reader.hear", move |_, d| {
            log.0.lock().unwrap().push(d.event.kind.clone());
            Ok(())
        });
    }
    fn serve(&self, ctx: ServiceContext) -> Result<Option<Box<dyn Service>>> {
        *self.held.lock().unwrap() = Some(ctx.core);
        Ok(Some(Box::new(Idle)))
    }
}

struct World {
    log: Log,
    held: Held,
    dist: Distribution,
}
fn world(on: &[&'static str], optional: bool, grants: &[&str], docs: bool) -> World {
    let (log, held) = (Log::default(), Held::default());
    let plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterSqlite),
        Arc::new(PolicyRoles),
        Arc::new(StdIds),
        Arc::new(TestClock(FixedClock::at(1_000))),
        Arc::new(AuthLocal),
        Arc::new(Docs),
        Arc::new(Reader {
            on: on.to_vec(),
            optional,
            log: log.clone(),
            held: held.clone(),
        }),
    ];
    let mut profile = Profile {
        name: "e".into(),
        enabled: plugins
            .iter()
            .map(|p| p.manifest().id)
            .filter(|id| docs || id != "@test/docs")
            .collect(),
        ..Default::default()
    };
    profile
        .settings
        .insert("@nuah/db-sqlite".into(), json!({"path": ":memory:"}));
    profile
        .grants
        .insert("@test/docs".into(), vec!["emit".into()]);
    profile.grants.insert(
        "@test/reader".into(),
        std::iter::once("serve")
            .chain(grants.iter().copied())
            .map(String::from)
            .collect(),
    );
    if !docs {
        profile.grants.remove("@test/docs");
    }
    World {
        log,
        held,
        dist: Distribution {
            name: "e".into(),
            catalog: Catalog(plugins),
            profile,
        },
    }
}
impl World {
    fn hears(&self) -> Vec<String> {
        let core = Core::start(&self.dist).unwrap_or_else(|p| panic!("{p:#?}"));
        core.call(CallRequest {
            op: "docs.make".into(),
            input: json!({}),
            credential: None,
            key: None,
            contract: None,
        })
        .unwrap();
        while core.drain_listeners().unwrap() > 0 {}
        self.log.0.lock().unwrap().clone()
    }
    fn problems(&self) -> Vec<(String, Value)> {
        Core::check(&self.dist)
            .into_iter()
            .map(|p| (p.code.to_string(), p.details))
            .collect()
    }
}
const CREATED: &str = "event:@test/docs:docs.created";

#[test]
fn an_event_of_another_plugin_needs_a_grant_that_names_its_source() {
    let w = world(&["docs.created"], false, &[], true);
    assert_eq!(
        w.problems(),
        [(
            "capability_not_granted".to_string(),
            json!({ "grant": CREATED })
        )]
    );
    assert_eq!(
        world(&["docs.created"], false, &[CREATED], true).hears(),
        ["docs.created"]
    );
    let wrong = world(
        &["docs.created"],
        false,
        &["event:@test/other:docs.created"],
        true,
    );
    assert_eq!(wrong.problems()[0].0, "capability_not_granted");
}
#[test]
fn an_optional_listener_without_its_grant_hears_nothing() {
    assert!(world(&["docs.created"], true, &[], true).hears().is_empty());
}
#[test]
fn a_pattern_hears_only_the_kinds_that_were_granted() {
    for on in ["docs.*", "*"] {
        assert_eq!(
            world(&[on], false, &[CREATED], true).hears(),
            ["docs.created"],
            "{on}"
        );
    }
}
#[test]
fn an_operator_sees_every_kind_a_pattern_asks_for() {
    let w = world(&["docs.*"], false, &[], true);
    let all: Vec<Manifest> = w.dist.catalog.0.iter().map(|p| p.manifest()).collect();
    let me = all.iter().find(|m| m.id == "@test/reader").unwrap();
    let events: Vec<_> = nuah_kernel::resolver::asks(me, all.iter())
        .into_iter()
        .filter(|a| a.grant.starts_with("event:"))
        .map(|a| (a.grant, a.of, a.optional))
        .collect();
    let of = Some("@test/docs".to_string());
    assert_eq!(
        events,
        [
            (CREATED.to_string(), of.clone(), true),
            ("event:@test/docs:docs.secret".to_string(), of, true)
        ]
    );
}
#[test]
fn a_grant_waits_for_a_source_that_is_switched_off() {
    assert!(world(&["docs.created"], false, &[CREATED], false)
        .problems()
        .is_empty());
}
#[test]
fn a_service_follows_a_person_only_with_what_they_signed_in_with() {
    let w = world(&["docs.created"], true, &[], true);
    let core = Core::start(&w.dist).unwrap();
    let running = core.start_services().unwrap();
    let service = w.held.lock().unwrap().take().unwrap();
    let start = service.pulse_now().unwrap();
    core.call(CallRequest {
        op: "docs.make".into(),
        input: json!({}),
        credential: None,
        key: None,
        contract: None,
    })
    .unwrap();
    let named = Identity::new("local", "me", &["admin"]);
    assert_eq!(
        service
            .pulse(&named, Some(&start), 10)
            .unwrap_err()
            .category,
        Category::Denied
    );
    assert_eq!(
        service.signals(&named, 0).unwrap_err().category,
        Category::Denied
    );
    assert_eq!(
        service
            .pulse_for(Some("local"), Some(&start), 10)
            .unwrap()
            .events
            .len(),
        2
    );
    assert_eq!(
        service
            .pulse_for(Some("stolen"), Some(&start), 10)
            .unwrap_err()
            .category,
        Category::Unauthenticated
    );
    assert!(service.signals_for(Some("stolen"), 0).is_err());
    assert_eq!(service.prune_log(0).unwrap_err().category, Category::Denied);
    assert_eq!(
        service.drain_listeners().unwrap_err().category,
        Category::Denied
    );
    assert!(service.start_services().is_err());
    drop(running);
}
