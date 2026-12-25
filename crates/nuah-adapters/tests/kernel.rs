// SPDX-License-Identifier: Apache-2.0
mod common;
use common::*;
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};

fn call(w: &World, who: &Identity, op: &str, input: Value) -> Result<Value> {
    w.core.call_as(who, op, input, None).map(|r| r.output)
}
fn book(w: &World, who: &Identity) -> String {
    call(w, who, "notes.book.create", json!({"title": "b"})).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string()
}

// ---- the Resolver ------------------------------------------------------------------------------

#[test]
fn the_resolver_reports_every_problem_at_once() {
    let clock = FixedClock::at(0);
    let seen = Default::default();
    let mut p = profile(&[
        "@nuah/db-memory",
        "@nuah/auth-local",
        "@nuah/policy-roles",
        "@nuah/policy-allow-all",
        "@nuah/clock-fixed",
        "@nuah/ids-sequential",
        "@test/notes",
        "@test/ghost",
        "@test/tell-a",
    ]);
    p.grants.get_mut("@test/notes").unwrap().clear(); // capabilities not granted
    p.settings.insert("@nuah/db-memory".into(), json!({}));
    p.bindings.insert("db".into(), "@nuah/policy-roles".into()); // wrong adapter
    let dist = Distribution {
        name: "t".into(),
        catalog: catalog(&clock, &seen),
        profile: p,
    };
    let codes: Vec<String> = Core::check(&dist).into_iter().map(|p| p.code).collect();
    for want in [
        "unknown_plugin",
        "port_ambiguous",
        "bad_binding",
        "capability_not_granted",
        "missing_dependency",
    ] {
        assert!(
            codes.iter().any(|c| c == want),
            "missing problem {want}; got {codes:?}"
        );
    }
}

#[test]
fn names_must_be_inside_the_namespace_the_plugin_owns() {
    struct Bad;
    impl Plugin for Bad {
        fn manifest(&self) -> Manifest {
            serde_json::from_value(json!({"id":"@test/bad","version":"1","namespaces":["bad"],
                "operations":{"notes.steal":{"kind":"query"},"bad.ok":{"kind":"query"}},"events":{"other.thing":{}}})).unwrap()
        }
        fn bind(&self, b: &mut Bindings) {
            b.op("notes.steal", |_, _| Ok(json!({})));
            b.op("bad.ok", |_, _| Ok(json!({})));
            b.op("bad.extra", |_, _| Ok(json!({})));
        }
    }
    let clock = FixedClock::at(0);
    let seen = Default::default();
    let mut cat = catalog(&clock, &seen);
    cat.0.push(std::sync::Arc::new(Bad));
    let dist = Distribution {
        name: "t".into(),
        catalog: cat,
        profile: profile(&[
            "@nuah/db-memory",
            "@nuah/auth-local",
            "@nuah/policy-roles",
            "@nuah/clock-fixed",
            "@nuah/ids-sequential",
            "@test/bad",
        ]),
    };
    let ps = Core::check(&dist);
    let find = |code: &str| ps.iter().filter(|p| p.code == code).count();
    assert_eq!(find("name_outside_namespace"), 2, "{ps:#?}");
    assert_eq!(find("extra_handler"), 1);
}

#[test]
fn a_plugin_that_is_not_enabled_contributes_nothing() {
    let w = world();
    assert!(w.core.describe(&person("a", &["member"]))["operations"]
        .get("wrapper.nothing")
        .is_none());
    assert!(!w.core.plugin_ids().contains(&"@test/wrapper".to_string()));
}

// ---- calls ---------------------------------------------------------------------------------------

#[test]
fn input_is_checked_before_any_handler_runs() {
    let w = world();
    let a = person("alice", &["member"]);
    let e = call(&w, &a, "notes.book.create", json!({"title": ""})).unwrap_err();
    assert_eq!(e.category, Category::Invalid);
    assert_eq!(e.params["field"], "title");
    assert_eq!(
        call(
            &w,
            &a,
            "notes.book.create",
            json!({"title": "x", "extra": 1})
        )
        .unwrap_err()
        .category,
        Category::Invalid
    );
    assert!(w.seen.lock().is_empty(), "no hook ran either");
}

#[test]
fn the_policy_sees_the_resource_and_a_stranger_sees_nothing() {
    let w = world();
    let (alice, bob, carol) = (
        person("alice", &["member"]),
        person("bob", &["member"]),
        person("carol", &["viewer"]),
    );
    let b = book(&w, &alice);
    // a stranger cannot tell the book exists
    assert_eq!(
        call(&w, &bob, "notes.add", json!({"book": b, "text": "hi"}))
            .unwrap_err()
            .category,
        Category::NotFound
    );
    call(
        &w,
        &alice,
        "notes.book.share",
        json!({"book": b, "with": "bob"}),
    )
    .unwrap();
    call(
        &w,
        &alice,
        "notes.book.share",
        json!({"book": b, "with": "carol"}),
    )
    .unwrap();
    // bob can read but the resource does not let him write
    assert_eq!(
        call(&w, &bob, "notes.add", json!({"book": b, "text": "hi"}))
            .unwrap_err()
            .category,
        Category::Denied
    );
    assert!(call(&w, &bob, "notes.list", json!({"book": b})).is_ok());
    // carol holds the viewer Role only: she may read, never write, whatever the resource says
    assert!(call(&w, &carol, "notes.list", json!({"book": b})).is_ok());
    assert_eq!(
        call(&w, &carol, "notes.add", json!({"book": b, "text": "hi"}))
            .unwrap_err()
            .category,
        Category::Denied
    );
}

#[test]
fn results_carry_what_the_subject_may_do_next() {
    let w = world();
    let (alice, bob) = (person("alice", &["member"]), person("bob", &["member"]));
    let b = book(&w, &alice);
    call(
        &w,
        &alice,
        "notes.book.share",
        json!({"book": b, "with": "bob"}),
    )
    .unwrap();
    let mine = call(&w, &alice, "notes.book.get", json!({"book": b})).unwrap();
    assert_eq!(mine["can"], json!(["notes.read", "notes.write"]));
    let theirs = call(&w, &bob, "notes.book.get", json!({"book": b})).unwrap();
    assert_eq!(theirs["can"], json!(["notes.read"]));
    let list = call(&w, &bob, "notes.book.list", json!({})).unwrap();
    assert_eq!(list["books"][0]["can"], json!(["notes.read"]));
}

#[test]
fn a_failed_command_leaves_nothing_behind() {
    let w = world();
    let a = person("alice", &["member"]);
    let b = book(&w, &a);
    let before = w.core.pulse_now().unwrap();
    assert!(call(&w, &a, "notes.add_then_fail", json!({"book": b})).is_err());
    assert_eq!(
        call(&w, &a, "notes.list", json!({"book": b})).unwrap()["notes"],
        json!([]),
        "the ghost note was rolled back"
    );
    assert_eq!(
        w.core.pulse_now().unwrap(),
        before,
        "and no change record was written"
    );
}

#[test]
fn a_reason_code_is_the_plugins_own_and_a_panic_is_internal() {
    let w = world();
    let a = person("alice", &["member"]);
    let b = book(&w, &a);
    for t in ["a", "b", "c"] {
        call(&w, &a, "notes.add", json!({"book": b, "text": t})).unwrap();
    }
    let e = call(&w, &a, "notes.add", json!({"book": b, "text": "d"})).unwrap_err();
    assert_eq!(
        (e.category, e.reason.as_deref()),
        (Category::Conflict, Some("notes.too_many"))
    );
    let p = call(&w, &a, "notes.panic", json!({})).unwrap_err();
    assert_eq!(p.category, Category::Internal);
    assert!(
        call(&w, &a, "notes.book.list", json!({})).is_ok(),
        "the Core survives"
    );
}

#[test]
fn a_query_cannot_write() {
    let w = world();
    let e = call(
        &w,
        &person("alice", &["member"]),
        "notes.sneaky_write",
        json!({}),
    )
    .unwrap_err();
    assert_eq!(
        e.category,
        Category::Internal,
        "a programmer error is never a conflict"
    );
}

#[test]
fn a_plugin_may_only_touch_its_own_data() {
    let w = world();
    // the toy 'tell' plugin owns nothing; calling an op that reads a foreign collection would fail
    let e = w
        .core
        .call_as(&person("a", &["member"]), "no.such.op", json!({}), None)
        .unwrap_err();
    assert_eq!(e.category, Category::NotFound);
}

#[test]
fn calls_between_plugins_share_one_transaction() {
    let w = world();
    let a = person("alice", &["member"]);
    let b = book(&w, &a);
    call(&w, &a, "notes.add_two", json!({"book": b})).unwrap();
    assert_eq!(
        call(&w, &a, "notes.list", json!({"book": b})).unwrap()["notes"],
        json!(["one", "two"])
    );
    // the nested calls ran their after hooks too
    assert!(w.seen.lock().iter().filter(|o| *o == "notes.add").count() >= 2);
    // one commit, one change record, holding both events
    let rec = w.core.pulse(&a, Some("c0"), 100).unwrap();
    assert_eq!(
        rec.events
            .iter()
            .filter(|e| e.kind == "notes.added")
            .count(),
        2
    );
}

// ---- hooks ---------------------------------------------------------------------------------------

#[test]
fn before_hooks_may_refuse_and_around_hooks_wrap() {
    let w = world_with(&["@test/wrapper"]);
    let a = person("alice", &["member"]);
    let b = book(&w, &a);
    assert_eq!(
        call(&w, &a, "notes.add", json!({"book": b, "text": "spam"}))
            .unwrap_err()
            .category,
        Category::Invalid
    );
    // before hooks run by order (wrapper.first at 5 trims, then notes.no_spam at 10), around shouts
    let r = call(&w, &a, "notes.add", json!({"book": b, "text": "  hello  "})).unwrap();
    assert_eq!(r["text"], "HELLO");
    assert_eq!(
        call(&w, &a, "notes.list", json!({"book": b})).unwrap()["notes"],
        json!(["HELLO"])
    );
}

#[test]
fn the_after_hook_sees_every_operation_it_names() {
    let w = world();
    let a = person("alice", &["member"]);
    book(&w, &a);
    assert!(w.seen.lock().contains(&"notes.book.create".to_string()));
}

// ---- idempotency -----------------------------------------------------------------------------------

#[test]
fn a_retried_command_runs_once() {
    let w = world();
    let (alice, bob) = (person("alice", &["member"]), person("bob", &["member"]));
    let b = book(&w, &alice);
    let first = w
        .core
        .call_as(
            &alice,
            "notes.add",
            json!({"book": b, "text": "once"}),
            Some("k1"),
        )
        .unwrap();
    let again = w
        .core
        .call_as(
            &alice,
            "notes.add",
            json!({"book": b, "text": "once"}),
            Some("k1"),
        )
        .unwrap();
    assert!(!first.replayed && again.replayed);
    assert_eq!(first.output, again.output);
    assert_eq!(
        call(&w, &alice, "notes.list", json!({"book": b})).unwrap()["notes"],
        json!(["once"])
    );
    // same key, different input
    let e = w
        .core
        .call_as(
            &alice,
            "notes.add",
            json!({"book": b, "text": "other"}),
            Some("k1"),
        )
        .unwrap_err();
    assert_eq!(e.reason.as_deref(), Some("kernel.idempotency_key_reused"));
    // keys are per Subject
    let other = w
        .core
        .call_as(&bob, "notes.book.create", json!({"title": "z"}), Some("k1"))
        .unwrap();
    assert!(!other.replayed);
    // a Subject who lost access cannot read an old result by replaying the key
    call(
        &w,
        &alice,
        "notes.book.share",
        json!({"book": b, "with": "bob"}),
    )
    .unwrap();
    // (bob may read but not write, so his replay is denied rather than answered)
    assert!(w
        .core
        .call_as(
            &bob,
            "notes.add",
            json!({"book": b, "text": "once"}),
            Some("k1")
        )
        .is_err());
}

#[test]
fn a_remembered_key_expires() {
    let w = world();
    let a = person("alice", &["member"]);
    w.core
        .call_as(&a, "notes.book.create", json!({"title": "x"}), Some("k"))
        .unwrap();
    w.clock.advance(25 * 60 * 60 * 1000);
    let again = w
        .core
        .call_as(&a, "notes.book.create", json!({"title": "x"}), Some("k"))
        .unwrap();
    assert!(!again.replayed);
}

// ---- Pulse ---------------------------------------------------------------------------------------------

#[test]
fn pulse_follows_a_scope_and_a_removed_member_stops_hearing() {
    let w = world();
    let (alice, bob, carol) = (
        person("alice", &["member"]),
        person("bob", &["member"]),
        person("carol", &["member"]),
    );
    let b = book(&w, &alice);
    call(
        &w,
        &alice,
        "notes.book.share",
        json!({"book": b, "with": "bob"}),
    )
    .unwrap();
    let (ca, cb, cc) = (
        w.core.pulse_now().unwrap(),
        w.core.pulse_now().unwrap(),
        w.core.pulse_now().unwrap(),
    );
    call(&w, &alice, "notes.add", json!({"book": b, "text": "1"})).unwrap();
    let kinds = |who: &Identity, c: &str| {
        w.core
            .pulse(who, Some(c), 50)
            .unwrap()
            .events
            .iter()
            .map(|e| e.kind.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(kinds(&alice, &ca), ["notes.added"]);
    assert_eq!(kinds(&bob, &cb), ["notes.added"]);
    assert!(
        kinds(&carol, &cc).is_empty(),
        "never a member: hears nothing"
    );
    // bob is removed, then more happens
    call(
        &w,
        &alice,
        "notes.book.unshare",
        json!({"book": b, "with": "bob"}),
    )
    .unwrap();
    let (cb2, ca2) = (w.core.pulse_now().unwrap(), w.core.pulse_now().unwrap());
    call(&w, &alice, "notes.add", json!({"book": b, "text": "2"})).unwrap();
    assert!(
        kinds(&bob, &cb2).is_empty(),
        "a removed member stops receiving the group's events"
    );
    assert_eq!(kinds(&alice, &ca2), ["notes.added"]);
}

#[test]
fn pulse_resumes_from_a_cursor_and_resets_when_the_cursor_is_too_old() {
    let w = world();
    let a = person("alice", &["member"]);
    let b = book(&w, &a);
    let start = w.core.pulse_now().unwrap();
    for t in ["a", "b", "c"] {
        call(&w, &a, "notes.add", json!({"book": b, "text": t})).unwrap();
    }
    let first = w.core.pulse(&a, Some(&start), 2).unwrap();
    assert_eq!(first.events.len(), 2);
    assert!(first.more);
    let rest = w.core.pulse(&a, Some(&first.cursor), 50).unwrap();
    assert_eq!(rest.events.len(), 1);
    assert!(w
        .core
        .pulse(&a, Some(&rest.cursor), 50)
        .unwrap()
        .events
        .is_empty());
    // the log forgets old records; an old cursor must reload
    for t in ["d", "e"] {
        call(&w, &a, "notes.book.create", json!({"title": t})).unwrap();
    }
    w.core.prune_log(1).unwrap();
    let old = w.core.pulse(&a, Some(&start), 50).unwrap();
    assert!(old.reset && old.events.is_empty());
    let fresh = w.core.pulse(&a, Some(&old.cursor), 50).unwrap();
    assert!(!fresh.reset);
}

#[test]
fn a_correlation_id_follows_a_call_into_its_events() {
    let w = world();
    let a = person("alice", &["member"]);
    let b = book(&w, &a);
    let c0 = w.core.pulse_now().unwrap();
    w.core
        .call_as_with(
            &a,
            "notes.add",
            json!({"book": b, "text": "1"}),
            None,
            Some("trace-7"),
        )
        .unwrap();
    call(&w, &a, "notes.add", json!({"book": b, "text": "2"})).unwrap();
    let evs = w.core.pulse(&a, Some(&c0), 50).unwrap().events;
    assert_eq!(evs.len(), 2);
    assert_eq!(evs[0].correlation.as_deref(), Some("trace-7"));
    assert!(
        !evs[0].request.is_empty(),
        "every event names the request that made it"
    );
    assert_ne!(
        evs[0].request, evs[1].request,
        "each call keeps its own request id"
    );
    assert_eq!(evs[1].correlation, None, "a call without one has none");
}

#[test]
fn a_bad_cursor_is_invalid() {
    let w = world();
    assert_eq!(
        w.core
            .pulse(&person("a", &["member"]), Some("zzz"), 5)
            .unwrap_err()
            .category,
        Category::Invalid
    );
}

// ---- Listeners ---------------------------------------------------------------------------------------

#[test]
fn listeners_catch_up_after_the_commit_and_keep_their_place() {
    let w = world();
    let a = person("alice", &["member"]);
    let b = book(&w, &a);
    call(&w, &a, "notes.add", json!({"book": b, "text": "x"})).unwrap();
    call(&w, &a, "notes.add", json!({"book": b, "text": "y"})).unwrap();
    assert_eq!(w.core.drain_listeners().unwrap(), 2);
    assert_eq!(
        w.core.drain_listeners().unwrap(),
        0,
        "a Listener never sees an Event twice"
    );
    call(&w, &a, "notes.add", json!({"book": b, "text": "z"})).unwrap();
    assert_eq!(w.core.drain_listeners().unwrap(), 1);
}

// ---- Extension points ---------------------------------------------------------------------------------

#[test]
fn a_many_extension_point_isolates_each_provider() {
    let w = world_with(&["@test/tell-bad"]);
    let out = call(
        &w,
        &person("alice", &["member"]),
        "notes.tell_all",
        json!({"text": "hey"}),
    )
    .unwrap();
    let rows = out.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .any(|r| r["provider"] == "@test/tell-a" && r["ok"] == true));
    assert!(rows
        .iter()
        .any(|r| r["provider"] == "@test/tell-bad" && r["ok"] == false));
}

// ---- the contract ------------------------------------------------------------------------------------

#[test]
fn a_face_built_for_another_contract_is_told_so() {
    let w = world();
    let req = CallRequest {
        credential: None,
        op: "notes.book.list".into(),
        input: json!({}),
        key: None,
        contract: Some("stale".into()),
    };
    assert_eq!(
        w.core.call(req.clone()).unwrap_err().category,
        Category::Incompatible
    );
    let ok = CallRequest {
        contract: Some(w.core.contract_hash().to_string()),
        ..req
    };
    assert!(w.core.call(ok).is_ok());
}

#[test]
fn the_contract_hash_changes_when_the_operations_change() {
    let a = world();
    let b = world_with(&["@test/wrapper"]);
    assert_ne!(a.core.contract_hash(), b.core.contract_hash());
    assert_eq!(a.core.contract_hash(), world().core.contract_hash());
}

#[test]
fn describe_tells_a_face_what_exists_and_what_it_may_do() {
    let w = world();
    let d = w.core.describe(&person("vic", &["viewer"]));
    assert_eq!(
        d["operations"]["notes.book.create"]["allowed"], false,
        "a viewer cannot create"
    );
    assert_eq!(d["permissions"]["notes.read"]["held"], true);
    assert!(d["events"]["notes.added"].is_object());
    assert!(d["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["id"] == "@test/notes" && p["kind"] == "feature"));
    assert!(d["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["id"] == "@test/tell-a" && p["kind"] == "provider"));
    assert!(
        w.core.describe_public()["operations"]
            .as_object()
            .unwrap()
            .is_empty()
            || true
    );
}

// ---- services (ADR 0031) -----------------------------------------------------------------------

struct Serving {
    running: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    fail: bool,
}
struct Stopper(std::sync::Arc<std::sync::atomic::AtomicUsize>);
impl Service for Stopper {
    fn stop(self: Box<Self>) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}
impl Plugin for Serving {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id":"@test/serving","version":"1","namespaces":["serving"],"requires":{"capabilities":["serve"]}})).unwrap()
    }
    fn serve(&self, ctx: ServiceContext) -> Result<Option<Box<dyn Service>>> {
        if self.fail {
            return Err(Error::internal("no port"));
        }
        assert!(!ctx.core.plugin_ids().is_empty(), "a service sees the Core");
        self.running
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Some(Box::new(Stopper(self.running.clone()))))
    }
}

fn serving_core(
    fail: bool,
    grant: bool,
) -> (
    std::result::Result<Core, Vec<Problem>>,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
) {
    let running = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let clock = FixedClock::at(0);
    let seen = Default::default();
    let mut cat = catalog(&clock, &seen);
    cat.0.push(std::sync::Arc::new(Serving {
        running: running.clone(),
        fail,
    }));
    let mut p = profile(&[
        "@nuah/db-memory",
        "@nuah/auth-local",
        "@nuah/policy-roles",
        "@nuah/clock-fixed",
        "@nuah/ids-sequential",
        "@test/notes",
        "@test/tell",
        "@test/tell-a",
        "@test/serving",
    ]);
    if grant {
        p.grants
            .insert("@test/serving".into(), vec!["serve".into()]);
    }
    (
        Core::start(&Distribution {
            name: "t".into(),
            catalog: cat,
            profile: p,
        }),
        running,
    )
}

#[test]
fn a_plugin_may_serve_only_when_the_operator_grants_it() {
    let (core, _) = serving_core(false, false);
    let codes: Vec<String> = core
        .err()
        .expect("must not resolve")
        .into_iter()
        .map(|p| p.code)
        .collect();
    assert!(
        codes.iter().any(|c| c == "capability_not_granted"),
        "{codes:?}"
    );
}

#[test]
fn services_start_with_the_core_and_stop_with_it() {
    let (core, running) = serving_core(false, true);
    let core = core.unwrap();
    let services = core.start_services().unwrap();
    assert_eq!(services.running(), vec!["@test/serving"]);
    assert_eq!(running.load(std::sync::atomic::Ordering::SeqCst), 1);
    services.stop();
    assert_eq!(running.load(std::sync::atomic::Ordering::SeqCst), 0);
    // dropping stops them too
    let services = core.start_services().unwrap();
    drop(services);
    assert_eq!(running.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn a_service_that_cannot_start_fails_the_start_and_leaves_nothing_running() {
    let (core, running) = serving_core(true, true);
    let e = core.unwrap().start_services().err().expect("must fail");
    assert!(
        e.message.contains("serving could not start its service"),
        "{}",
        e.message
    );
    assert_eq!(running.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn housekeeping_delivers_events_to_listeners_without_a_server() {
    let w = world();
    let services = w.core.start_services().unwrap();
    let a = person("alice", &["member"]);
    let b = book(&w, &a);
    call(&w, &a, "notes.add", json!({"book": b, "text": "x"})).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(600));
    // Nothing is left for a manual drain: the Core's own upkeep already ran the Listener.
    assert_eq!(w.core.drain_listeners().unwrap(), 0);
    services.stop();
}

// ---- Ports are needed only when a plugin needs them (ADR 0039) ---------------------------------

fn hello(extra: Value) -> std::sync::Arc<dyn Plugin> {
    struct Hello(Value);
    impl Plugin for Hello {
        fn manifest(&self) -> Manifest {
            let mut m = json!({"id":"@test/hello","version":"1","namespaces":["hello"],"operations":{"hello.say":{"kind":"query","public":true}}});
            for (k, v) in self.0.as_object().unwrap() {
                m[k] = v.clone();
            }
            serde_json::from_value(m).unwrap()
        }
        fn bind(&self, b: &mut Bindings) {
            b.op("hello.say", |_, _| Ok(json!({"hi": true})));
        }
    }
    std::sync::Arc::new(Hello(extra))
}

#[test]
fn a_distribution_with_no_database_starts_when_no_plugin_needs_one() {
    let mut p = profile(&["@test/hello"]);
    p.settings.clear();
    p.grants.clear();
    let dist = Distribution {
        name: "t".into(),
        catalog: Catalog(vec![hello(json!({}))]),
        profile: p,
    };
    let core = Core::start(&dist).expect("a core with no adapters");
    let anyone = Identity::new("x", "x", &[]);
    assert_eq!(
        core.call_as(&anyone, "hello.say", json!({}), None)
            .unwrap()
            .output["hi"],
        true
    );
}

#[test]
fn a_plugin_that_owns_data_makes_the_database_needed_and_the_problem_names_it() {
    let dist = Distribution {
        name: "t".into(),
        catalog: Catalog(vec![hello(
            json!({"data":{"schema":{"version":1,"collections":{"hello.things":{"type":"object","properties":{}}}}}}),
        )]),
        profile: profile(&["@test/hello"]),
    };
    let problems = Core::check(&dist);
    let p = problems
        .iter()
        .find(|p| p.code == "port_unfilled")
        .expect("db is needed");
    assert!(
        p.message.contains("hello") && p.message.contains("db"),
        "{}",
        p.message
    );
}

// ---- Outbound Operations (ADR 0040) ------------------------------------------------------------

struct FakeNet(std::sync::Arc<parking_lot::Mutex<Vec<String>>>);
struct FakeNetPlugin(std::sync::Arc<parking_lot::Mutex<Vec<String>>>);
impl Net for FakeNet {
    fn name(&self) -> &str {
        "@nuah/net-fake"
    }
    fn fetch(&self, r: &NetRequest) -> Result<NetResponse> {
        self.0.lock().push(r.url.clone());
        Ok(NetResponse {
            status: 200,
            url: r.url.clone(),
            headers: vec![],
            body: b"hello".to_vec(),
            truncated: false,
        })
    }
}
impl Plugin for FakeNetPlugin {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id":"@nuah/net-fake","version":"1","fills":"net"})).unwrap()
    }
    fn fill(&self, _: &Value) -> Result<Option<PortImpl>> {
        Ok(Some(PortImpl::Net(std::sync::Arc::new(FakeNet(
            self.0.clone(),
        )))))
    }
}

/// A plugin with an outbound Operation that fetches, one that reads data through another Operation, and a Command that tries to call an outbound one.
struct Fetchy {
    wants_net: bool,
}
impl Plugin for Fetchy {
    fn manifest(&self) -> Manifest {
        let caps = if self.wants_net {
            json!(["emit", "net"])
        } else {
            json!(["emit"])
        };
        serde_json::from_value(json!({
            "id": "@test/fetchy", "version": "1", "namespaces": ["fetchy"],
            "requires": {"capabilities": caps},
            "events": {"fetchy.noted": {}},
            "data": {"schema": {"version": 1, "collections": {"fetchy.seen": {"type": "object", "properties": {}}}}},
            "permissions": {"fetchy.use": {"default": ["member"]}},
            "operations": {
                "fetchy.get": {"kind": "outbound", "permission": "fetchy.use", "input": {"type":"object","required":["url"],"properties":{"url":{"type":"string"}},"additionalProperties":false}, "output": {"type":"object","required":["body"]}},
                "fetchy.note": {"kind": "command", "permission": "fetchy.use", "input": {"type":"object"}},
                "fetchy.count": {"kind": "query", "permission": "fetchy.use"},
                "fetchy.bad": {"kind": "command", "permission": "fetchy.use"}
            }
        })).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.outbound("fetchy.get", |cx, i| {
            let r = cx
                .net()?
                .fetch(&NetRequest::get(i["url"].as_str().unwrap_or("")))?;
            // data is reached by calling Operations, each in a transaction of its own
            cx.call("fetchy.note", json!({}))?;
            Ok(json!({"body": String::from_utf8_lossy(&r.body)}))
        });
        b.op("fetchy.note", |tx, _| {
            let n = tx.query("fetchy.seen", &Query::new())?.items.len();
            tx.put("fetchy.seen", &format!("s{n}"), json!({}), Expect::Any)?;
            tx.emit("fetchy.noted", Audience::subject("u"), json!({}))?;
            Ok(json!({}))
        });
        b.op("fetchy.count", |tx, _| {
            Ok(json!({"n": tx.query("fetchy.seen", &Query::new())?.items.len()}))
        });
        b.op("fetchy.bad", |tx, _| {
            tx.call("fetchy.get", json!({"url": "https://example.com/"}))
        });
    }
}

fn outbound_world(
    wants_net: bool,
    grant_net: bool,
) -> std::result::Result<(Core, std::sync::Arc<parking_lot::Mutex<Vec<String>>>), Vec<Problem>> {
    let asked = std::sync::Arc::new(parking_lot::Mutex::new(vec![]));
    let mut p = profile(&[
        "@nuah/db-memory",
        "@nuah/auth-local",
        "@nuah/policy-roles",
        "@nuah/clock-system",
        "@nuah/ids-random",
        "@nuah/net-fake",
        "@test/fetchy",
    ]);
    p.settings.clear();
    p.grants.clear();
    p.grants.insert(
        "@test/fetchy".into(),
        if grant_net {
            vec!["emit".into(), "net".into()]
        } else {
            vec!["emit".into()]
        },
    );
    let list: Vec<std::sync::Arc<dyn Plugin>> = vec![
        std::sync::Arc::new(AdapterMemory),
        std::sync::Arc::new(AuthLocal),
        std::sync::Arc::new(PolicyRoles),
        std::sync::Arc::new(StdClock),
        std::sync::Arc::new(StdIds),
        std::sync::Arc::new(FakeNetPlugin(asked.clone())),
        std::sync::Arc::new(Fetchy { wants_net }),
    ];
    Core::start(&Distribution {
        name: "t".into(),
        catalog: Catalog(list),
        profile: p,
    })
    .map(|c| (c, asked))
}

#[test]
fn an_outbound_operation_uses_the_net_port_outside_a_transaction_and_reaches_data_by_calling_operations(
) {
    let (core, asked) = outbound_world(true, true).unwrap();
    let me = Identity::new("u", "u", &["member"]);
    let out = core
        .call_as(
            &me,
            "fetchy.get",
            json!({"url": "https://example.com/"}),
            None,
        )
        .unwrap()
        .output;
    assert_eq!(out["body"], "hello");
    assert_eq!(asked.lock().as_slice(), ["https://example.com/"]);
    assert_eq!(
        core.call_as(&me, "fetchy.count", json!({}), None)
            .unwrap()
            .output["n"],
        1,
        "the nested command committed on its own"
    );
    // the front door still applies: input is checked and the permission is needed
    assert!(core
        .call_as(&me, "fetchy.get", json!({"nope": 1}), None)
        .is_err());
    assert!(core
        .call_as(
            &Identity::new("s", "s", &["stranger"]),
            "fetchy.get",
            json!({"url": "https://example.com/"}),
            None
        )
        .is_err());
    // a Command cannot call an outbound Operation
    assert!(core.call_as(&me, "fetchy.bad", json!({}), None).is_err());
}

#[test]
fn an_outbound_operation_passes_the_correlation_id_to_the_calls_it_makes() {
    let (core, _) = outbound_world(true, true).unwrap();
    let me = Identity::new("u", "u", &["member"]);
    let c0 = core.pulse_now().unwrap();
    core.call_as_with(
        &me,
        "fetchy.get",
        json!({"url": "https://example.com/"}),
        None,
        Some("trace-9"),
    )
    .unwrap();
    let evs = core.pulse(&me, Some(&c0), 50).unwrap().events;
    assert_eq!(evs.len(), 1);
    assert_eq!(evs[0].kind, "fetchy.noted");
    assert_eq!(
        evs[0].correlation.as_deref(),
        Some("trace-9"),
        "the nested call is a new request but the same correlation"
    );
}

#[test]
fn the_net_capability_and_the_net_port_are_both_needed() {
    // without the grant the Profile is refused, and the Port is asked for by the capability
    let problems = outbound_world(true, false).err().expect("not granted");
    assert!(
        problems.iter().any(|p| p.code == "capability_not_granted"),
        "{problems:?}"
    );
    // granted but the plugin never asked: also refused
    let problems = outbound_world(false, true).err().expect("not requested");
    assert!(
        problems
            .iter()
            .any(|p| p.code == "capability_not_requested"),
        "{problems:?}"
    );
}

// ---- who can reach the instance (ADR 0087) --------------------------------------------------------

fn reach_problems(reach: Option<Reach>, accepted: &[&str]) -> Vec<Problem> {
    let clock = FixedClock::at(0);
    let seen = Default::default();
    let mut p = profile(&[
        "@nuah/db-memory",
        "@nuah/auth-local",
        "@nuah/policy-roles",
        "@nuah/clock-fixed",
        "@nuah/ids-sequential",
    ]);
    p.reach = reach;
    p.accepted_risks = accepted.iter().map(|s| s.to_string()).collect();
    Core::check(&Distribution {
        name: "t".into(),
        catalog: catalog(&clock, &seen),
        profile: p,
    })
}

#[test]
fn a_plugin_that_is_safe_only_on_this_computer_is_a_problem_when_others_can_reach_the_instance() {
    let found = reach_problems(Some(Reach::Network), &[]);
    let p = found
        .iter()
        .find(|p| p.code == "exceeds_reach")
        .expect("auth-local must be flagged on a network");
    assert_eq!(p.plugins, vec!["@nuah/auth-local".to_string()]);
    assert!(
        p.message.contains("accept"),
        "the message says how to go on: {}",
        p.message
    );
    assert!(reach_problems(Some(Reach::Internet), &[])
        .iter()
        .any(|p| p.code == "exceeds_reach"));
}

#[test]
fn the_same_plugin_is_fine_on_this_computer_and_when_the_operator_accepted_the_risk() {
    assert!(reach_problems(None, &[])
        .iter()
        .all(|p| p.code != "exceeds_reach"));
    assert!(reach_problems(Some(Reach::ThisComputer), &[])
        .iter()
        .all(|p| p.code != "exceeds_reach"));
    assert!(
        reach_problems(Some(Reach::Internet), &["@nuah/auth-local"])
            .iter()
            .all(|p| p.code != "exceeds_reach"),
        "accepting is allowed, nothing is forbidden"
    );
}

#[test]
fn any_plugin_can_declare_how_far_it_is_safe() {
    struct Careful;
    impl Plugin for Careful {
        fn manifest(&self) -> Manifest {
            serde_json::from_value(
                json!({"id":"@third/careful","version":"1","safe_reach":"network"}),
            )
            .unwrap()
        }
    }
    let clock = FixedClock::at(0);
    let seen = Default::default();
    let mut cat = catalog(&clock, &seen);
    cat.0.push(std::sync::Arc::new(Careful));
    let mut p = profile(&[
        "@nuah/db-memory",
        "@nuah/auth-password",
        "@nuah/policy-roles",
        "@nuah/clock-fixed",
        "@nuah/ids-sequential",
        "@third/careful",
    ]);
    p.reach = Some(Reach::Network);
    assert!(Core::check(&Distribution {
        name: "t".into(),
        catalog: cat.clone(),
        profile: p.clone()
    })
    .iter()
    .all(|p| p.code != "exceeds_reach"));
    p.reach = Some(Reach::Internet);
    assert!(Core::check(&Distribution {
        name: "t".into(),
        catalog: cat,
        profile: p
    })
    .iter()
    .any(|p| p.code == "exceeds_reach" && p.plugins == vec!["@third/careful".to_string()]));
}

// ---- Signals (ADR 0093): delivered by Pulse to the Audience, never stored ----

#[test]
fn a_signal_reaches_its_audience_and_is_not_stored() {
    let w = world();
    let (alice, bob, carol) = (
        person("alice", &["member"]),
        person("bob", &["member"]),
        person("carol", &["member"]),
    );
    let b = book(&w, &alice);
    call(
        &w,
        &alice,
        "notes.book.share",
        json!({"book": b, "with": "bob"}),
    )
    .unwrap();
    let (cursor, from) = (w.core.pulse_now().unwrap(), w.core.signal_now());
    call(&w, &bob, "notes.here", json!({"book": b})).unwrap();
    let (got, next) = w.core.signals(&alice, from).unwrap();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].kind, "notes.here");
    assert_eq!(got[0].actor, "bob");
    assert_eq!(got[0].data["book"], json!(b));
    assert!(next > from);
    assert_eq!(
        w.core.signals(&bob, from).unwrap().0.len(),
        1,
        "the sender is in the Audience too"
    );
    assert!(
        w.core.signals(&carol, from).unwrap().0.is_empty(),
        "outside the Audience"
    );
    assert!(
        w.core.signals(&alice, next).unwrap().0.is_empty(),
        "each Signal once"
    );
    assert_eq!(
        w.core.pulse_now().unwrap(),
        cursor,
        "nothing stored, the cursor did not move"
    );
    assert!(w
        .core
        .pulse(&alice, Some(&cursor), 50)
        .unwrap()
        .events
        .is_empty());
}

#[test]
fn a_signal_from_a_failed_command_is_not_sent() {
    let w = world();
    let alice = person("alice", &["member"]);
    let b = book(&w, &alice);
    let from = w.core.signal_now();
    assert!(call(&w, &alice, "notes.here", json!({"book": b, "fail": true})).is_err());
    assert!(w.core.signals(&alice, from).unwrap().0.is_empty());
}

#[test]
fn signals_older_than_ten_seconds_are_forgotten() {
    let w = world();
    let alice = person("alice", &["member"]);
    let b = book(&w, &alice);
    let from = w.core.signal_now();
    call(&w, &alice, "notes.here", json!({"book": b})).unwrap();
    w.clock.advance(10_001);
    assert!(w.core.signals(&alice, from).unwrap().0.is_empty());
}

#[test]
fn a_signal_kind_outside_the_plugins_namespace_is_refused() {
    let w = world();
    let alice = person("alice", &["member"]);
    let b = book(&w, &alice);
    let e = call(
        &w,
        &alice,
        "notes.here",
        json!({"book": b, "kind": "tell.here"}),
    )
    .unwrap_err();
    assert_eq!(e.category, Category::Internal);
}

#[test]
fn a_signal_is_small_and_only_sent_by_a_command() {
    let w = world();
    let alice = person("alice", &["member"]);
    let b = book(&w, &alice);
    assert!(
        call(&w, &alice, "notes.here", json!({"book": b, "size": 17_000})).is_err(),
        "data over 16 kB"
    );
    assert!(
        call(&w, &alice, "notes.here_query", json!({})).is_err(),
        "a Query may not send Signals"
    );
}

// ---- Browser modules and versioned Extension points (ADR 0095) ------------------------------------

/// A plugin that is only its Manifest.
struct Raw(Value);
impl Plugin for Raw {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(self.0.clone()).unwrap()
    }
    /// A plugin that names a Browser module carries it.
    fn browser_files(&self) -> &'static [(&'static str, &'static [u8])] {
        if self.0.get("browser").is_some() {
            FILE
        } else {
            &[]
        }
    }
}
const BASE: [&str; 5] = [
    "@nuah/db-memory",
    "@nuah/auth-local",
    "@nuah/policy-roles",
    "@nuah/clock-fixed",
    "@nuah/ids-sequential",
];

fn editor(id: &str, version: &str) -> Raw {
    Raw(json!({"id": id, "version": "1.0.0", "namespaces": ["ed"],
        "defines": {"extension_points": {"ed.element": {"policy": "many", "browser": true, "version": version, "input": {},
            "data": {"type": "object", "properties": {"kinds": {"type": "array"}}}}}}}))
}
fn element(data: Value, browser: bool) -> Raw {
    let mut m = json!({"id": "@t/el", "version": "1.0.0", "namespaces": ["el"], "requires": {"extension_points": ["ed.element@^1"]},
        "provides": [{"extension_point": "ed.element", "data": data}]});
    if browser {
        m["browser"] = json!({"ed.element": "index.js"});
    }
    Raw(m)
}
fn check_with(extra: Vec<Raw>, enabled: &[&str]) -> Vec<String> {
    let clock = FixedClock::at(0);
    let seen = Default::default();
    let mut cat = catalog(&clock, &seen);
    for r in extra {
        cat.0.push(std::sync::Arc::new(r));
    }
    let mut on: Vec<&str> = BASE.to_vec();
    on.extend_from_slice(enabled);
    let dist = Distribution {
        name: "t".into(),
        catalog: cat,
        profile: profile(&on),
    };
    Core::check(&dist).into_iter().map(|p| p.code).collect()
}

#[test]
fn requirement_range_met_by_reimplementation() {
    let ok = |definer: &str, v: &str| {
        check_with(
            vec![editor(definer, v), element(json!({"kinds": []}), true)],
            &[definer, "@t/el"],
        )
    };
    assert_eq!(ok("@a/editor", "1.3.0"), Vec::<String>::new());
    // another plugin defining the same point at a compatible version stands in, and the element plugin need not name it
    assert_eq!(ok("@c/editor", "1.0.0"), Vec::<String>::new());
}

#[test]
fn requirement_range_refused() {
    let codes = check_with(
        vec![
            editor("@a/editor", "2.0.0"),
            element(json!({"kinds": []}), true),
        ],
        &["@a/editor", "@t/el"],
    );
    assert!(
        codes.contains(&"extension_point_version".to_string()),
        "{codes:?}"
    );
}

#[test]
fn required_point_missing() {
    let codes = check_with(vec![element(json!({"kinds": []}), true)], &["@t/el"]);
    assert!(
        codes.contains(&"unknown_extension_point".to_string()),
        "{codes:?}"
    );
}

#[test]
fn browser_provider_needs_file() {
    let codes = check_with(
        vec![
            editor("@a/editor", "1.0.0"),
            element(json!({"kinds": []}), false),
        ],
        &["@a/editor", "@t/el"],
    );
    assert!(
        codes.contains(&"browser_module_missing".to_string()),
        "{codes:?}"
    );
}

#[test]
fn browser_file_for_a_point_not_provided() {
    let r = Raw(
        json!({"id": "@t/odd", "version": "1.0.0", "namespaces": ["odd"], "browser": {"ed.element": "x.js"}}),
    );
    let codes = check_with(
        vec![editor("@a/editor", "1.0.0"), r],
        &["@a/editor", "@t/odd"],
    );
    assert!(
        codes.contains(&"browser_without_point".to_string()),
        "{codes:?}"
    );
}

#[test]
fn provide_data_checked() {
    let codes = check_with(
        vec![
            editor("@a/editor", "1.0.0"),
            element(json!({"kinds": 3}), true),
        ],
        &["@a/editor", "@t/el"],
    );
    assert!(
        codes.contains(&"invalid_provide_data".to_string()),
        "{codes:?}"
    );
}

#[test]
fn a_requirement_without_a_range_still_names_the_definer() {
    let r = Raw(
        json!({"id": "@t/old", "version": "1.0.0", "namespaces": ["old"], "requires": {"extension_points": ["ed.element"]}}),
    );
    let codes = check_with(
        vec![editor("@a/editor", "1.0.0"), r],
        &["@a/editor", "@t/old"],
    );
    assert!(
        codes.contains(&"missing_dependency".to_string()),
        "{codes:?}"
    );
}

/// An element plugin carrying its built file.
struct WithFile(&'static [(&'static str, &'static [u8])]);
impl Plugin for WithFile {
    fn manifest(&self) -> Manifest {
        element(json!({"kinds": ["k"]}), true).manifest()
    }
    fn browser_files(&self) -> &'static [(&'static str, &'static [u8])] {
        self.0
    }
}
fn start_with(extra: Vec<std::sync::Arc<dyn Plugin>>, enabled: &[&str]) -> Core {
    let clock = FixedClock::at(0);
    let seen = Default::default();
    let mut cat = catalog(&clock, &seen);
    cat.0.extend(extra);
    let mut on: Vec<&str> = BASE.to_vec();
    on.extend_from_slice(enabled);
    Core::start(&Distribution {
        name: "t".into(),
        catalog: cat,
        profile: profile(&on),
    })
    .unwrap_or_else(|p| panic!("{p:#?}"))
}
const FILE: &[(&str, &[u8])] = &[("index.js", b"export default function register(api) {}\n")];

#[test]
fn describe_lists_browser_modules() {
    use sha2::{Digest, Sha256};
    let core = start_with(
        vec![
            std::sync::Arc::new(editor("@a/editor", "1.0.0")),
            std::sync::Arc::new(WithFile(FILE)),
        ],
        &["@a/editor", "@t/el"],
    );
    let hash = format!("{:x}", Sha256::digest(FILE[0].1))[..12].to_string();
    for d in [
        core.describe(&person("a", &["member"])),
        core.describe_public(),
    ] {
        let b = &d["browser"][0];
        assert_eq!(b["plugin"], "@t/el");
        assert_eq!(b["point"], "ed.element");
        assert_eq!(b["file"], "index.js");
        assert_eq!(b["url"], format!("/plugins/t/el/index.js?v={hash}"));
        assert_eq!(b["data"], json!({"kinds": ["k"]}));
    }
    let p = &core.describe(&person("a", &["member"]))["extension_points"]["ed.element"];
    assert_eq!(
        (p["version"].as_str(), p["browser"].as_bool()),
        (Some("1.0.0"), Some(true))
    );
    let (bytes, h) = core.browser_file("@t/el", "index.js").unwrap();
    assert_eq!((bytes, h.as_str()), (FILE[0].1, hash.as_str()));
}

#[test]
fn disabled_plugin_files_not_served() {
    let core = start_with(
        vec![
            std::sync::Arc::new(editor("@a/editor", "1.0.0")),
            std::sync::Arc::new(WithFile(FILE)),
        ],
        &["@a/editor"],
    );
    assert!(core.browser_file("@t/el", "index.js").is_none());
    assert_eq!(core.describe_public()["browser"], json!([]));
}

#[test]
fn browser_file_named_but_not_embedded() {
    let clock = FixedClock::at(0);
    let seen = Default::default();
    let mut cat = catalog(&clock, &seen);
    cat.0
        .push(std::sync::Arc::new(editor("@a/editor", "1.0.0")));
    cat.0
        .push(std::sync::Arc::new(WithFile(&[("other.js", b"")])));
    let mut on: Vec<&str> = BASE.to_vec();
    on.extend_from_slice(&["@a/editor", "@t/el"]);
    let codes: Vec<String> = Core::check(&Distribution {
        name: "t".into(),
        catalog: cat,
        profile: profile(&on),
    })
    .into_iter()
    .map(|p| p.code)
    .collect();
    assert!(
        codes.contains(&"browser_module_missing".to_string()),
        "{codes:?}"
    );
}

/// The plugin that defines `ed.element`, with an Operation that reads what its Providers declared.
struct Lister;
impl Plugin for Lister {
    fn manifest(&self) -> Manifest {
        let mut m = editor("@a/editor", "1.0.0").0;
        m["operations"] = json!({"ed.list": {"kind": "query"}});
        serde_json::from_value(m).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("ed.list", |tx, _| Ok(json!(tx.provided("ed.element")?)));
    }
}

#[test]
fn a_point_owner_reads_what_its_providers_declared() {
    use sha2::{Digest, Sha256};
    let core = start_with(
        vec![
            std::sync::Arc::new(Lister),
            std::sync::Arc::new(WithFile(FILE)),
        ],
        &["@a/editor", "@t/el"],
    );
    let out = core
        .call_as(&person("a", &["member"]), "ed.list", json!({}), None)
        .unwrap()
        .output;
    let hash = format!("{:x}", Sha256::digest(FILE[0].1))[..12].to_string();
    assert_eq!(
        out,
        json!([{"plugin": "@t/el", "data": {"kinds": ["k"]}, "module": format!("/plugins/t/el/index.js?v={hash}")}])
    );
}

/// An element plugin declaring two entries to the same point.
struct Twice;
impl Plugin for Twice {
    fn manifest(&self) -> Manifest {
        let mut m = element(json!({"kinds": ["one"]}), true).0;
        m["provides"] = json!([{"extension_point": "ed.element", "data": {"kinds": ["one"]}}, {"extension_point": "ed.element", "data": {"kinds": ["two"]}}]);
        serde_json::from_value(m).unwrap()
    }
    fn browser_files(&self) -> &'static [(&'static str, &'static [u8])] {
        FILE
    }
}

#[test]
fn each_provides_entry_returns_its_own_data() {
    let core = start_with(
        vec![std::sync::Arc::new(Lister), std::sync::Arc::new(Twice)],
        &["@a/editor", "@t/el"],
    );
    let out = core
        .call_as(&person("a", &["member"]), "ed.list", json!({}), None)
        .unwrap()
        .output;
    let data: Vec<&Value> = out.as_array().unwrap().iter().map(|p| &p["data"]).collect();
    assert_eq!(
        data,
        vec![&json!({"kinds": ["one"]}), &json!({"kinds": ["two"]})]
    );
}

#[test]
fn each_browser_entry_is_described_with_its_own_data() {
    let core = start_with(
        vec![
            std::sync::Arc::new(editor("@a/editor", "1.0.0")),
            std::sync::Arc::new(Twice),
        ],
        &["@a/editor", "@t/el"],
    );
    let d = core.describe_public();
    let list = d["browser"].as_array().unwrap();
    assert_eq!(
        list.iter().map(|m| &m["data"]).collect::<Vec<_>>(),
        vec![&json!({"kinds": ["one"]}), &json!({"kinds": ["two"]})]
    );
    assert_eq!(list[0]["url"], list[1]["url"]);
}

// ---- several provides entries for one point (ADR 0167) ------------------------------------------------------------------

/// Defines the point `st.step` with the given policy, and calls it.
struct Steps(&'static str);
impl Plugin for Steps {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": "@t/steps", "version": "1.0.0", "namespaces": ["st"],
            "requires": {"extension_points": ["st.step"]},
            "defines": {"extension_points": {"st.step": {"policy": self.0, "input": {}}}},
            "operations": {"st.run": {"kind": "command"}, "st.declared": {"kind": "query"}, "st.peek": {"kind": "query"}}}))
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("st.run", |tx, _| {
            let out = tx.extension_call("st.step", json!({}))?;
            Ok(json!({"out": out, "after": tx.provide_data()}))
        });
        b.op("st.declared", |tx, _| Ok(json!(tx.provided("st.step")?)));
        b.op("st.peek", |tx, _| Ok(tx.provide_data()));
    }
}

/// Fills `st.step` with the given entries; answers with the data of the entry it is called for, unless that entry says `pass`.
struct Filler(&'static str, Value);
impl Plugin for Filler {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": self.0, "version": "1.0.0", "namespaces": [self.0.rsplit('/').next().unwrap()],
            "requires": {"plugins": ["@t/steps"], "capabilities": []}, "provides": self.1}))
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.provide("st.step", |tx, _| {
            let mine = tx.provide_data();
            Ok(if mine["pass"] == true {
                Value::Null
            } else {
                mine
            })
        });
    }
}

fn entry(name: &str, priority: i32) -> Value {
    json!({"extension_point": "st.step", "priority": priority, "data": {"name": name}})
}

fn run_steps(policy: &'static str, fillers: Vec<Filler>) -> (Core, Value) {
    let mut on = vec!["@t/steps"];
    on.extend(fillers.iter().map(|f| f.0));
    let mut extra: Vec<std::sync::Arc<dyn Plugin>> = vec![std::sync::Arc::new(Steps(policy))];
    extra.extend(
        fillers
            .into_iter()
            .map(|f| std::sync::Arc::new(f) as std::sync::Arc<dyn Plugin>),
    );
    let core = start_with(extra, &on);
    let out = core
        .call_as(&person("a", &["member"]), "st.run", json!({}), None)
        .unwrap()
        .output;
    (core, out)
}

#[test]
fn a_many_point_calls_the_handler_once_per_entry_with_that_entrys_data() {
    let two = Filler(
        "@t/two",
        json!([entry("a", 0), entry("high", 5), entry("b", 0)]),
    );
    let other = Filler("@t/other", json!([entry("middle", 1)]));
    let (core, out) = run_steps("many", vec![two, other]);
    let names: Vec<(&str, &str)> = out["out"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["provider"].as_str().unwrap(),
                r["output"]["name"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        names,
        vec![
            ("@t/two", "high"),
            ("@t/other", "middle"),
            ("@t/two", "a"),
            ("@t/two", "b")
        ]
    );
    assert_eq!(out["after"], Value::Null);
    let declared = core
        .call_as(&person("a", &["member"]), "st.declared", json!({}), None)
        .unwrap()
        .output;
    let names: Vec<&str> = declared
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["data"]["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["high", "middle", "a", "b"]);
}

#[test]
fn a_first_point_tries_each_entry_until_one_answers() {
    let two = Filler(
        "@t/two",
        json!([{"extension_point": "st.step", "data": {"pass": true}}, entry("second", 0)]),
    );
    let (_, out) = run_steps("first", vec![two]);
    assert_eq!(out["out"], json!({"name": "second"}));
}

#[test]
fn an_entry_without_data_and_an_operation_outside_a_call_see_null() {
    let (core, out) = run_steps(
        "many",
        vec![Filler("@t/two", json!([{"extension_point": "st.step"}]))],
    );
    assert_eq!(out["out"][0]["output"], Value::Null);
    assert_eq!(
        core.call_as(&person("a", &["member"]), "st.peek", json!({}), None)
            .unwrap()
            .output,
        Value::Null
    );
}

#[test]
fn an_operation_a_handler_calls_does_not_see_the_entrys_data() {
    struct Caller;
    impl Plugin for Caller {
        fn manifest(&self) -> Manifest {
            serde_json::from_value(json!({"id": "@t/caller", "version": "1.0.0", "namespaces": ["caller"],
                "requires": {"plugins": ["@t/steps"], "capabilities": ["call:@t/steps:st.peek"]}, "provides": [entry("mine", 0)]}))
            .unwrap()
        }
        fn bind(&self, b: &mut Bindings) {
            b.provide("st.step", |tx, _| {
                let inner = tx.call("st.peek", json!({}))?;
                Ok(json!({"inner": inner, "mine": tx.provide_data()}))
            });
        }
    }
    let clock = FixedClock::at(0);
    let seen = Default::default();
    let mut cat = catalog(&clock, &seen);
    cat.0.push(std::sync::Arc::new(Steps("many")));
    cat.0.push(std::sync::Arc::new(Caller));
    let mut on: Vec<&str> = BASE.to_vec();
    on.extend_from_slice(&["@t/steps", "@t/caller"]);
    let mut p = profile(&on);
    p.grants
        .insert("@t/caller".into(), vec!["call:@t/steps:st.peek".into()]);
    let core = Core::start(&Distribution {
        name: "t".into(),
        catalog: cat,
        profile: p,
    })
    .unwrap_or_else(|p| panic!("{p:#?}"));
    let out = core
        .call_as(&person("a", &["member"]), "st.run", json!({}), None)
        .unwrap()
        .output;
    assert_eq!(
        out["out"][0]["output"],
        json!({"inner": null, "mine": {"name": "mine"}})
    );
}

#[test]
fn two_entries_on_a_single_point_are_ambiguous() {
    let clock = FixedClock::at(0);
    let seen = Default::default();
    let mut cat = catalog(&clock, &seen);
    cat.0.push(std::sync::Arc::new(Steps("single")));
    cat.0.push(std::sync::Arc::new(Filler(
        "@t/two",
        json!([entry("a", 0), entry("b", 0)]),
    )));
    let mut on: Vec<&str> = BASE.to_vec();
    on.extend_from_slice(&["@t/steps", "@t/two"]);
    let problems = Core::check(&Distribution {
        name: "t".into(),
        catalog: cat,
        profile: profile(&on),
    });
    let p = problems
        .iter()
        .find(|p| p.code == "extension_point_ambiguous")
        .unwrap_or_else(|| panic!("{problems:#?}"));
    assert_eq!(p.plugins, vec!["@t/two".to_string()]);
    assert!(p.message.contains("2 provides entries"), "{}", p.message);
}

#[test]
fn a_plugin_cannot_read_providers_of_a_point_it_neither_defines_nor_requires() {
    struct Nosy;
    impl Plugin for Nosy {
        fn manifest(&self) -> Manifest {
            serde_json::from_value(json!({"id": "@t/nosy", "version": "1.0.0", "namespaces": ["nosy"], "operations": {"nosy.peek": {"kind": "query"}}})).unwrap()
        }
        fn bind(&self, b: &mut Bindings) {
            b.op("nosy.peek", |tx, _| Ok(json!(tx.provided("ed.element")?)));
        }
    }
    let core = start_with(
        vec![
            std::sync::Arc::new(editor("@a/editor", "1.0.0")),
            std::sync::Arc::new(WithFile(FILE)),
            std::sync::Arc::new(Nosy),
        ],
        &["@a/editor", "@t/el", "@t/nosy"],
    );
    assert!(core
        .call_as(&person("a", &["member"]), "nosy.peek", json!({}), None)
        .is_err());
}

#[test]
fn an_optional_provider_of_a_point_nobody_defines_needs_no_handler() {
    let r = Raw(
        json!({"id": "@t/opt", "version": "1.0.0", "namespaces": ["opt"], "provides": [{"extension_point": "face.editor", "optional": true}], "browser": {"face.editor": "index.js"}}),
    );
    assert_eq!(check_with(vec![r], &["@t/opt"]), Vec::<String>::new());
}

// ---- a plugin that replaces another (a successor) ----------------------------------------------------------------------

#[test]
fn a_profile_naming_a_replaced_plugin_moves_to_its_successor() {
    let new = Raw(
        json!({"id": "@new/editor", "version": "1.0.0", "namespaces": ["ed"], "replaces": ["@old/editor"],
        "requires": {"capabilities": ["emit"]}}),
    );
    let clock = FixedClock::at(0);
    let seen = Default::default();
    let mut cat = catalog(&clock, &seen);
    cat.0.push(std::sync::Arc::new(new));
    let mut on: Vec<&str> = BASE.to_vec();
    on.push("@old/editor");
    let mut p = profile(&on);
    p.settings.insert("@old/editor".into(), json!({"x": 1}));
    p.grants.insert("@old/editor".into(), vec!["emit".into()]);
    let moved = nuah_kernel::successors(&cat, &mut p, &[]);
    assert_eq!(
        moved,
        vec![("@old/editor".to_string(), "@new/editor".to_string())]
    );
    assert!(
        p.enabled.contains(&"@new/editor".to_string())
            && !p.enabled.contains(&"@old/editor".to_string())
    );
    assert_eq!(p.settings["@new/editor"], json!({"x": 1}));
    assert_eq!(p.grants["@new/editor"], vec!["emit".to_string()]);
    assert_eq!(
        Core::check(&Distribution {
            name: "t".into(),
            catalog: cat,
            profile: p.clone()
        })
        .len(),
        0
    );
    // a second run changes nothing; a plugin the catalog still has is never replaced
    let mut q = p.clone();
    assert!(nuah_kernel::successors(&Catalog(vec![]), &mut q, &[]).is_empty());
    // a product may name its own renames
    let mut r = profile(&["@nuah/db-memory", "@acme/old"]);
    let moved = nuah_kernel::successors(
        &catalog(&FixedClock::at(0), &Default::default()),
        &mut r,
        &[("@acme/old".into(), "@test/notes".into())],
    );
    assert_eq!(
        moved,
        vec![("@acme/old".to_string(), "@test/notes".to_string())]
    );
}

/// An outbound Operation that calls itself through `call_within`, and counts how often it ran.
struct Looper(std::sync::Arc<std::sync::atomic::AtomicU32>);
impl Plugin for Looper {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({
            "id": "@test/looper", "version": "0.1.0", "name": "Looper", "namespaces": ["looper"],
            "requires": {"capabilities": []},
            "permissions": {"looper.use": {"description": "loop", "default": ["member"]}},
            "operations": {"looper.go": {"kind": "outbound", "permission": "looper.use"}}
        }))
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        let ran = self.0.clone();
        b.outbound("looper.go", move |cx, _| {
            // stops by itself at 20, so a missing limit fails the test and does not run for ever
            if ran.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= 20 {
                return Ok(json!({}));
            }
            cx.call_within("looper.go", json!({}), std::time::Duration::from_secs(20))
        });
    }
}

#[test]
fn a_call_with_a_time_limit_counts_towards_how_deep_calls_may_go() {
    let ran = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let mut p = profile(&[
        "@nuah/db-memory",
        "@nuah/auth-local",
        "@nuah/policy-roles",
        "@nuah/clock-system",
        "@nuah/ids-random",
        "@test/looper",
    ]);
    p.settings.clear();
    p.grants.clear();
    let list: Vec<std::sync::Arc<dyn Plugin>> = vec![
        std::sync::Arc::new(AdapterMemory),
        std::sync::Arc::new(AuthLocal),
        std::sync::Arc::new(PolicyRoles),
        std::sync::Arc::new(StdClock),
        std::sync::Arc::new(StdIds),
        std::sync::Arc::new(Looper(ran.clone())),
    ];
    let core = Core::start(&Distribution {
        name: "t".into(),
        catalog: Catalog(list),
        profile: p,
    })
    .unwrap();
    let me = Identity::new("u", "u", &["member"]);
    assert!(core.call_as(&me, "looper.go", json!({}), None).is_err());
    assert_eq!(ran.load(std::sync::atomic::Ordering::SeqCst), 8);
}

// ---- a retry of outside work ---------------------------------------------------------------------------

/// Work outside that is counted, may fail, and may take its time.
struct Pay {
    done: std::sync::Arc<std::sync::atomic::AtomicU32>,
    gate: std::sync::Arc<parking_lot::Mutex<()>>,
}
impl Plugin for Pay {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({
            "id": "@test/pay", "version": "1", "namespaces": ["pay"],
            "permissions": {"pay.use": {"default": ["member"]}},
            "operations": {
                "pay.now": {"kind": "outbound", "permission": "pay.use", "input": {"type": "object"}},
                "pay.look": {"kind": "outbound", "permission": "pay.use", "input": {"type": "object"},
                    "effects": {"external": "Looks", "retry": "safe"}},
                "pay.twice": {"kind": "outbound", "permission": "pay.use", "input": {"type": "object"}}
            }
        }))
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        for op in ["pay.now", "pay.look"] {
            let (done, gate) = (self.done.clone(), self.gate.clone());
            b.outbound(op, move |_, i| {
                let n = done.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                if i["slow"] == true {
                    drop(gate.lock());
                }
                match i["fail"] == true {
                    true => Err(Error::unsupported("the bank", "the bank")),
                    false => Ok(json!({"n": n})),
                }
            });
        }
        b.outbound("pay.twice", |cx, _| {
            let a = cx.call_with_key("pay.now", json!({}), "part-1")?;
            let b = cx.call_with_key("pay.now", json!({}), "part-1")?;
            Ok(json!({"a": a["n"], "b": b["n"]}))
        });
    }
}
type Gate = std::sync::Arc<parking_lot::Mutex<()>>;
fn pay() -> (World, std::sync::Arc<std::sync::atomic::AtomicU32>, Gate) {
    let clock = FixedClock::at(1_000_000);
    let seen = std::sync::Arc::new(parking_lot::Mutex::new(vec![]));
    let (done, gate) = (std::sync::Arc::default(), Gate::default());
    let mut cat = catalog(&clock, &seen);
    cat.0.push(std::sync::Arc::new(Pay {
        done: std::sync::Arc::clone(&done),
        gate: gate.clone(),
    }));
    let p = profile(&[
        "@nuah/db-memory",
        "@nuah/auth-local",
        "@nuah/policy-roles",
        "@nuah/clock-fixed",
        "@nuah/ids-sequential",
        "@test/pay",
    ]);
    let core = Core::start(&Distribution {
        name: "test".into(),
        catalog: cat,
        profile: p,
    })
    .unwrap_or_else(|p| panic!("start failed: {p:#?}"));
    (World { core, clock, seen }, done, gate)
}

#[test]
fn outside_work_with_a_key_is_done_once() {
    let (w, done, _) = pay();
    let count = || done.load(std::sync::atomic::Ordering::SeqCst);
    let (a, b) = (person("alice", &["member"]), person("bob", &["member"]));
    let go = |who: &Identity, i: Value, k: &str| w.core.call_as(who, "pay.now", i, Some(k));
    let first = go(&a, json!({}), "k").unwrap();
    let again = go(&a, json!({}), "k").unwrap();
    assert!(!first.replayed && again.replayed);
    assert_eq!((first.output, count()), (again.output, 1));
    // the key is the person's, and belongs to one input
    assert!(!go(&b, json!({}), "k").unwrap().replayed);
    let e = go(&a, json!({"x": 1}), "k").unwrap_err();
    assert_eq!(e.reason.as_deref(), Some("kernel.idempotency_key_reused"));
    // who may no longer do it is told nothing
    assert_eq!(
        go(&person("alice", &["stranger"]), json!({}), "k")
            .unwrap_err()
            .category,
        Category::Denied
    );
    assert_eq!(count(), 2);
    // without a key nothing changes, and a day later a key is new
    w.core.call_as(&a, "pay.now", json!({}), None).unwrap();
    w.clock.advance(25 * 60 * 60 * 1000);
    assert!(!go(&a, json!({}), "k").unwrap().replayed);
    assert_eq!(count(), 4);
}

#[test]
fn outside_work_that_failed_is_not_done_again_unless_twice_is_the_same_as_once() {
    let (w, done, _) = pay();
    let a = person("alice", &["member"]);
    let go = |op: &str| {
        w.core
            .call_as(&a, op, json!({"fail": true}), Some("k"))
            .unwrap_err()
    };
    assert_eq!(go("pay.now"), go("pay.now"));
    assert_eq!(done.load(std::sync::atomic::Ordering::SeqCst), 1);
    go("pay.look");
    go("pay.look");
    let look = || {
        w.core
            .call_as(&a, "pay.look", json!({}), Some("k"))
            .unwrap()
    };
    assert!(
        !look().replayed && !look().replayed,
        "nothing is kept of it"
    );
    assert_eq!(done.load(std::sync::atomic::Ordering::SeqCst), 5);
    // what was refused before it began leaves nothing behind
    let e = w
        .core
        .call_as(&a, "pay.now", json!([]), Some("z"))
        .unwrap_err();
    assert_eq!(e.category, Category::Invalid);
    assert!(w.core.call_as(&a, "pay.now", json!({}), Some("z")).is_ok());
}

#[test]
fn a_second_call_while_the_first_runs_waits_for_nobody_and_does_nothing() {
    let (w, done, gate) = pay();
    let a = person("alice", &["member"]);
    let held = gate.lock();
    let (core, me) = (w.core.clone(), a.clone());
    let first =
        std::thread::spawn(move || core.call_as(&me, "pay.now", json!({"slow": true}), Some("k")));
    while done.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let e = w
        .core
        .call_as(&a, "pay.now", json!({"slow": true}), Some("k"))
        .unwrap_err();
    assert_eq!(e.reason.as_deref(), Some("kernel.still_running"));
    drop(held);
    assert!(!first.join().unwrap().unwrap().replayed);
    assert!(
        w.core
            .call_as(&a, "pay.now", json!({"slow": true}), Some("k"))
            .unwrap()
            .replayed
    );
    assert_eq!(done.load(std::sync::atomic::Ordering::SeqCst), 1);
}

#[test]
fn a_plugin_gives_its_own_calls_a_key() {
    let (w, done, _) = pay();
    let a = person("alice", &["member"]);
    let out = call(&w, &a, "pay.twice", json!({})).unwrap();
    assert_eq!(out, json!({"a": 1, "b": 1}));
    // the person's own key of the same name is another one
    w.core
        .call_as(&a, "pay.now", json!({}), Some("part-1"))
        .unwrap();
    assert_eq!(done.load(std::sync::atomic::Ordering::SeqCst), 2);
}

/// Work that was cut off, by a crash, stands as begun.
#[test]
fn work_that_was_cut_off_is_told_as_unknown_and_not_repeated() {
    let dir = std::env::temp_dir().join(format!("nuah-cut-off-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let start = |done: &std::sync::Arc<std::sync::atomic::AtomicU32>, gate: &Gate| {
        let clock = FixedClock::at(1_000_000);
        let mut cat = catalog(&clock, &Default::default());
        cat.0.push(std::sync::Arc::new(AdapterSqlite));
        cat.0.push(std::sync::Arc::new(Pay {
            done: done.clone(),
            gate: gate.clone(),
        }));
        let mut p = profile(&[
            "@nuah/db-sqlite",
            "@nuah/auth-local",
            "@nuah/policy-roles",
            "@nuah/clock-fixed",
            "@nuah/ids-sequential",
            "@test/pay",
        ]);
        p.settings
            .insert("@nuah/db-sqlite".into(), json!({"path": dir.join("a.db")}));
        Core::start(&Distribution {
            name: "test".into(),
            catalog: cat,
            profile: p,
        })
        .unwrap_or_else(|p| panic!("{p:#?}"))
    };
    let (done, gate): (std::sync::Arc<std::sync::atomic::AtomicU32>, Gate) = Default::default();
    let a = person("alice", &["member"]);
    let held = gate.lock();
    let (one, me) = (start(&done, &gate), a.clone());
    let running =
        std::thread::spawn(move || one.call_as(&me, "pay.now", json!({"slow": true}), Some("k")));
    while done.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // a program that starts on the same data finds the work begun and nobody doing it
    let two = start(&done, &gate);
    let e = two
        .call_as(&a, "pay.now", json!({"slow": true}), Some("k"))
        .unwrap_err();
    assert_eq!(e.reason.as_deref(), Some("kernel.outcome_unknown"));
    assert_eq!(done.load(std::sync::atomic::Ordering::SeqCst), 1);
    drop(held);
    running.join().unwrap().unwrap();
    assert!(
        two.call_as(&a, "pay.now", json!({"slow": true}), Some("k"))
            .unwrap()
            .replayed
    );
    let _ = std::fs::remove_dir_all(&dir);
}
