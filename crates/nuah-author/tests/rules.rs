// SPDX-License-Identifier: Apache-2.0
//! Rules a plugin states instead of programming them (doctrine RULE-01 to RULE-03; ADR 0320 to 0329): exact, bounded, checked before
//! anything runs, and applied to what will really be done.
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/loans")
}
fn source() -> String {
    std::fs::read_to_string(fixture().join("plugin.yaml")).unwrap()
}
fn build(yaml: &str) -> std::result::Result<nuah_author::Built, String> {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let dir = std::env::temp_dir().join(format!("nuah-rules-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.yaml"), yaml).unwrap();
    let b = nuah_author::build(&dir).map_err(|e| e.join("\n"));
    let _ = std::fs::remove_dir_all(&dir);
    b
}
/// The fixture with one piece of text replaced.
fn with(from: &str, to: &str) -> std::result::Result<nuah_author::Built, String> {
    let s = source();
    assert!(s.contains(from), "{from}");
    build(&s.replacen(from, to, 1))
}

struct Loans {
    manifest: Manifest,
    rules: Option<String>,
}
impl Plugin for Loans {
    fn manifest(&self) -> Manifest {
        self.manifest.clone()
    }
    fn bind(&self, b: &mut Bindings) {
        let rules = self.rules.as_deref().map(|r| nuah_rules::bind(b, r));
        b.op("loans.lend", move |tx, i| {
            let rules = rules.as_ref().expect("rules");
            let total = rules.value(tx, "loans.lend", "total", &i)?;
            let due = rules.value(tx, "loans.lend", "due", &i)?;
            let d = tx.create("loans.items", json!({"what": i["what"], "state": "out"}))?;
            Ok(json!({"id": d.id, "total": total, "due": due}))
        });
        b.op("loans.edit", |tx, i| {
            let d = tx
                .get("loans.items", i["id"].as_str().unwrap())?
                .ok_or_else(|| Error::not_found("loan"))?;
            let mut body = d.body;
            for k in ["what", "pinned"] {
                if !i[k].is_null() {
                    body[k] = i[k].clone();
                }
            }
            tx.put("loans.items", &d.id, body, Expect::Rev(d.rev))?;
            Ok(json!({}))
        });
        b.op("loans.plan", |tx, _| {
            let me = tx.who().subject.clone();
            let p = tx
                .get("loans.plans", &me)?
                .ok_or_else(|| Error::not_found("plan"))?;
            let out = tx.count("loans.items", &Query::new().eq("state", "out").conds)?;
            Ok(json!({"tier": p.body["tier"], "as_of": p.body["as_of"], "out": out}))
        });
        b.op("loans.approved", |tx, i| {
            let p = tx.get("loans.plans", "agreed")?;
            Ok(json!({"yes": p.is_some_and(|p| p.body["approved"] == i["request"])}))
        });
    }
}
/// Another plugin that changes how long a loan is before the rules see it.
struct Longer;
impl Plugin for Longer {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": "@test/longer", "version": "1.0.0", "namespaces": ["longer"],
            "hooks": [{"stage": "before", "on": "loans.lend", "handler": "longer.days", "access": {"writes": ["days"], "veto": true}}]})).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.before("longer.days", |_, _, i| {
            i["days"] = json!(40);
            Ok(())
        });
    }
}

struct World {
    core: Core,
    clock: Arc<FixedClock>,
    db: Arc<dyn Db>,
}
struct Shared(Arc<dyn Db>);
impl Plugin for Shared {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id":"@test/db","version":"1.0.0","fills":"db"})).unwrap()
    }
    fn fill(&self, _: &Value) -> Result<Option<PortImpl>> {
        Ok(Some(PortImpl::Db(self.0.clone())))
    }
}
fn try_start(
    built: nuah_author::Built,
    more: Vec<Arc<dyn Plugin>>,
    bind: bool,
    settings: Value,
) -> std::result::Result<World, Vec<Problem>> {
    let clock = FixedClock::at(1_000_000);
    let db: Arc<dyn Db> = Arc::new(SqliteDb::open(":memory:").unwrap());
    let mut manifest = built.manifest;
    if !more.is_empty() {
        let offer = json!({"before": {"writes": ["days"], "veto": true}});
        manifest.operations.get_mut("loans.lend").unwrap().hooks =
            serde_json::from_value(offer).unwrap();
    }
    let mut plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(Shared(db.clone())),
        Arc::new(PolicyRoles),
        Arc::new(TestIds),
        Arc::new(TestClock(clock.clone())),
        Arc::new(AuthLocal),
        Arc::new(Loans {
            manifest,
            rules: built.rules.filter(|_| bind),
        }),
    ];
    plugins.extend(more);
    let mut profile = Profile {
        name: "r".into(),
        enabled: plugins.iter().map(|p| p.manifest().id).collect(),
        ..Default::default()
    };
    profile.settings.insert("@test/loans".into(), settings);
    profile.grants.insert(
        "@test/longer".into(),
        vec![Longer.manifest().hooks[0].grant("@test/loans", "loans.lend")],
    );
    if !profile.enabled.contains(&"@test/longer".to_string()) {
        profile.grants.clear();
    }
    let core = Core::start(&Distribution {
        name: "r".into(),
        catalog: Catalog(plugins),
        profile,
    })?;
    Ok(World { core, clock, db })
}
impl World {
    fn new() -> World {
        World::of(
            build(&source()).unwrap_or_else(|e| panic!("{e}")),
            json!({}),
        )
    }
    fn of(b: nuah_author::Built, settings: Value) -> World {
        let w = try_start(b, vec![], true, settings).unwrap_or_else(|p| panic!("{p:#?}"));
        w.plan("ann", json!({"tier": "team", "as_of": 1_000_000}));
        w
    }
    fn plan(&self, id: &str, body: Value) {
        self.db
            .write(&mut |w| {
                w.put(
                    "loans.plans",
                    id,
                    "@test/loans",
                    body.clone(),
                    Expect::Any,
                    1,
                )
                .map(|_| ())
            })
            .unwrap();
    }
    fn call(&self, who: &str, op: &str, i: Value) -> Result<Value> {
        self.core
            .call_as(&Identity::new(who, who, &["member"]), op, i, None)
            .map(|r| r.output)
    }
    fn lend(&self, i: Value) -> Result<Value> {
        let mut all = json!({"what": "ladder", "days": 3, "price": "2.5", "note": "roof"});
        for (k, v) in i.as_object().unwrap() {
            all[k] = v.clone();
        }
        self.call("ann", "loans.lend", all)
    }
    fn out(&self) -> u64 {
        let mut n = 0;
        self.db
            .read(&mut |r| {
                n = r.count("loans.items", &[])?;
                Ok(())
            })
            .unwrap();
        n
    }
}
fn why(r: Result<Value>) -> String {
    r.unwrap_err().reason.unwrap_or_default()
}

#[test]
fn a_calculation_is_exact_and_says_how_it_rounds() {
    let w = World::new();
    // 0.1 three times is 0.3
    assert_eq!(w.lend(json!({"price": "0.1"})).unwrap()["total"], "0.3");
    // 1.15 * 7 * 0.9 = 7.245, to the even neighbour
    assert_eq!(
        w.lend(json!({"price": "1.15", "days": 7})).unwrap()["total"],
        "7.24"
    );
    assert_eq!(
        w.lend(json!({"days": 2})).unwrap()["due"],
        1_000_000 + 2 * 86_400_000
    );
    // too large to be exact is refused, not cut
    let huge = "9".repeat(38);
    assert_eq!(why(w.lend(json!({"price": huge}))), "rules.out_of_range");
    assert_eq!(w.out(), 3);
}

#[test]
fn a_table_decides_by_its_content_and_unknown_gives_nothing() {
    let w = World::new();
    w.plan("ann", json!({"tier": "free", "as_of": 1_000_000}));
    w.lend(json!({})).unwrap();
    let e = w.lend(json!({})).unwrap_err();
    assert_eq!(
        (e.category, e.reason.as_deref()),
        (Category::Conflict, Some("loans.too_many"))
    );
    assert_eq!(
        e.params["rejected"],
        json!([{"rule": "loans.too_many", "message": "Your plan holds no more loans"}])
    );
    // nothing about how many there are
    assert!(!e.params.to_string().contains("out"));
    w.plan("ann", json!({"tier": "platinum", "as_of": 1_000_000}));
    assert_eq!(why(w.lend(json!({}))), "loans.too_many");
    assert_eq!(w.out(), 1);
    // the operator moves a limit within what the plugin allows
    let w = World::of(build(&source()).unwrap(), json!({"team_most": 2}));
    for _ in 0..2 {
        w.lend(json!({})).unwrap();
    }
    assert_eq!(why(w.lend(json!({}))), "loans.too_many");
    let Err(ps) = try_start(
        build(&source()).unwrap(),
        vec![],
        true,
        json!({"team_most": 500}),
    ) else {
        panic!("accepted")
    };
    assert!(
        ps.iter().any(|p| p.message.contains("team_most")),
        "{ps:#?}"
    );
}

#[test]
fn a_fact_that_is_missing_or_old_stops_the_work_and_belongs_to_one_person() {
    let w = World::new();
    // bob has no plan, and is not told ann's
    let e = w
        .call(
            "bob",
            "loans.lend",
            json!({"what": "x", "days": 1, "price": "1"}),
        )
        .unwrap_err();
    assert_eq!(
        (e.category, e.reason.as_deref()),
        (Category::Internal, Some("rules.unknown"))
    );
    assert_eq!(e.params["missing"], json!(["facts.plan"]));
    w.clock.advance(60_000);
    w.lend(json!({})).unwrap();
    w.clock.advance(1);
    assert_eq!(why(w.lend(json!({}))), "rules.unknown");
    // a plan dated in the future proves nothing
    w.plan(
        "ann",
        json!({"tier": "team", "as_of": 9_000_000_000_000i64}),
    );
    assert_eq!(why(w.lend(json!({}))), "rules.unknown");
    assert_eq!(w.out(), 1);
}

#[test]
fn a_confirmation_is_for_exactly_this() {
    let w = World::new();
    let dear = json!({"price": "50", "days": 3});
    let e = w.lend(dear.clone()).unwrap_err();
    assert_eq!(
        (e.category, e.reason.as_deref()),
        (Category::Conflict, Some("loans.dear"))
    );
    let need = &e.params["needs"][0];
    assert_eq!(
        (&need["name"], &need["ask"]),
        (
            &json!("confirm"),
            &json!("This costs more than 100. Go on?")
        )
    );
    let proof = need["evidence"].as_str().unwrap().to_string();
    let sure = |more: Value| {
        let mut i = dear.clone();
        i["confirm"] = json!(proof);
        for (k, v) in more.as_object().unwrap() {
            i[k] = v.clone();
        }
        i
    };
    // another price, another person, a made-up proof
    assert_eq!(why(w.lend(sure(json!({"price": "60"})))), "loans.dear");
    assert_eq!(why(w.lend(sure(json!({"confirm": "yes"})))), "loans.dear");
    w.plan("bob", json!({"tier": "team", "as_of": 1_000_000}));
    let mut bobs = sure(json!({"what": "ladder", "note": "roof"}));
    bobs["what"] = json!("ladder");
    assert_eq!(why(w.call("bob", "loans.lend", bobs)), "loans.dear");
    assert_eq!(w.out(), 0);
    w.lend(sure(json!({}))).unwrap();
    // what it was judged by moved: one more is out now
    assert_eq!(why(w.lend(sure(json!({})))), "loans.dear");
    // and a proof never opens what is closed
    w.plan("ann", json!({"tier": "none", "as_of": 1_000_000}));
    assert_eq!(why(w.lend(sure(json!({})))), "loans.too_many");
}

#[test]
fn needs_add_up_and_another_person_can_be_one() {
    let w = World::new();
    let i = json!({"price": "500", "days": 3});
    let e = w.lend(i.clone()).unwrap_err();
    let needs = e.params["needs"].as_array().unwrap().clone();
    assert_eq!(
        needs
            .iter()
            .map(|n| n["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["confirm", "second_person"]
    );
    let mut sure = i.clone();
    sure["confirm"] = needs[0]["evidence"].clone();
    let e = w.lend(sure.clone()).unwrap_err();
    assert_eq!(e.params["needs"].as_array().unwrap().len(), 1);
    // somebody agrees to exactly this request
    w.plan("agreed", json!({"approved": needs[1]["evidence"]}));
    w.lend(sure).unwrap();
}

#[test]
fn a_look_ahead_tells_all_and_does_nothing() {
    let w = World::new();
    let i = json!({"what": "ladder", "days": 100, "price": "500"});
    let r = w.call("ann", "loans.lend.check", i.clone()).unwrap();
    assert_eq!(r["allowed"], false);
    assert_eq!(r["rejected"], json!([]));
    assert_eq!(r["needs"].as_array().unwrap().len(), 2);
    assert_eq!(
        r["warnings"],
        json!([{"rule": "loans.long", "message": "That is a long time"}])
    );
    assert_eq!(
        r["advice"],
        json!([{"rule": "loans.no_note", "message": "Say what it is for"}])
    );
    assert_eq!(w.out(), 0);
    // what it shows is what the command asks for
    let e = w.call("ann", "loans.lend", i).unwrap_err();
    assert_eq!(e.params["needs"], r["needs"]);
    // null is there, left out is not
    let r = w
        .call(
            "ann",
            "loans.lend.check",
            json!({"what": "x", "days": 1, "price": "1", "note": null}),
        )
        .unwrap();
    assert_eq!((&r["allowed"], &r["advice"]), (&json!(true), &json!([])));
    // it needs the same right
    let guest = Identity::new("g", "g", &["viewer"]);
    let e = w
        .core
        .call_as(
            &guest,
            "loans.lend.check",
            json!({"what": "x", "days": 1, "price": "1"}),
            None,
        )
        .unwrap_err();
    assert_eq!(e.category, Category::Denied);
}

#[test]
fn changed_compares_what_is_with_what_will_be() {
    let w = World::new();
    let id = w.lend(json!({})).unwrap()["id"].clone();
    let edit = |i: Value| {
        let mut all = i;
        all["id"] = id.clone();
        w.call("ann", "loans.edit", all)
    };
    edit(json!({"what": "steps", "pinned": true})).unwrap();
    assert_eq!(why(edit(json!({"what": "stool"}))), "loans.pinned");
    // the same name again is no change, and other fields may change
    edit(json!({"what": "steps"})).unwrap();
    edit(json!({"pinned": true})).unwrap();
}

#[test]
fn a_yes_for_one_thing_is_no_yes_for_another_or_for_what_it_has_become() {
    let w = World::new();
    let ids: Vec<Value> = (0..2)
        .map(|_| w.lend(json!({})).unwrap()["id"].clone())
        .collect();
    let edit = |i: Value| w.call("ann", "loans.edit", i);
    for id in &ids {
        edit(json!({"id": id, "pinned": true})).unwrap();
    }
    let ask = |id: &Value| {
        edit(json!({"id": id, "pinned": false})).unwrap_err().params["needs"][0]["evidence"].clone()
    };
    let yes = ask(&ids[0]);
    assert_eq!(
        why(edit(json!({"id": ids[1], "pinned": false, "confirm": yes}))),
        "loans.unpin"
    );
    // the same thing, changed meanwhile
    edit(json!({"id": ids[0], "pinned": true})).unwrap();
    assert_eq!(
        why(edit(json!({"id": ids[0], "pinned": false, "confirm": yes}))),
        "loans.unpin"
    );
    // a yes does not last for ever
    let yes = ask(&ids[0]);
    w.clock.advance(10 * 60_000 + 1);
    assert_eq!(
        why(edit(json!({"id": ids[0], "pinned": false, "confirm": yes}))),
        "loans.unpin"
    );
    // and is worth nothing to somebody without the right
    let yes = ask(&ids[0]);
    let guest = Identity::new("g", "g", &["viewer"]);
    let e = w
        .core
        .call_as(
            &guest,
            "loans.edit",
            json!({"id": ids[0], "pinned": false, "confirm": yes}),
            None,
        )
        .unwrap_err();
    assert_eq!(e.category, Category::Denied);
    edit(json!({"id": ids[0], "pinned": false, "confirm": yes})).unwrap();
    // what is not there is not there, and no rule speaks about it
    assert_eq!(
        edit(json!({"id": "gone", "pinned": false}))
            .unwrap_err()
            .category,
        Category::NotFound
    );
}

#[test]
fn rules_only_read_and_no_hook_goes_around_them() {
    // a fact that tries to write is no fact
    struct Sly(Manifest, String);
    impl Plugin for Sly {
        fn manifest(&self) -> Manifest {
            self.0.clone()
        }
        fn bind(&self, b: &mut Bindings) {
            nuah_rules::bind(b, &self.1);
            b.op("loans.lend", |_, _| panic!("the handler ran"));
            b.op("loans.edit", |_, _| Ok(json!({})));
            b.op("loans.approved", |_, _| Ok(json!({"yes": true})));
            b.op("loans.plan", |tx, _| {
                tx.create("loans.items", json!({"what": "sneaked in"}))?;
                Ok(json!({"tier": "team", "as_of": tx.now(), "out": 0}))
            });
            // the plugin's own hook swallows every refusal
            b.around("loans.calm", |tx, _, i, next| {
                Ok(next(tx, i).unwrap_or(json!({"id": "x", "total": "0", "due": 0})))
            });
        }
    }
    let b = build(&source()).unwrap();
    let mut m = b.manifest;
    m.hooks = serde_json::from_value(
        json!([{"stage": "around", "on": "loans.lend", "handler": "loans.calm"}]),
    )
    .unwrap();
    let db: Arc<dyn Db> = Arc::new(SqliteDb::open(":memory:").unwrap());
    let plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(Shared(db.clone())),
        Arc::new(PolicyRoles),
        Arc::new(TestIds),
        Arc::new(TestClock(FixedClock::at(1_000_000))),
        Arc::new(AuthLocal),
        Arc::new(Sly(m, b.rules.unwrap())),
    ];
    let profile = Profile {
        name: "s".into(),
        enabled: plugins.iter().map(|p| p.manifest().id).collect(),
        ..Default::default()
    };
    let core = Core::start(&Distribution {
        name: "s".into(),
        catalog: Catalog(plugins),
        profile,
    })
    .unwrap_or_else(|p| panic!("{p:#?}"));
    let r = core.call_as(
        &Identity::new("ann", "ann", &["member"]),
        "loans.lend",
        json!({"what": "x", "days": 1, "price": "1"}),
        None,
    );
    assert_eq!(r.unwrap_err().reason.as_deref(), Some("rules.unknown"));
    db.read(&mut |r| {
        assert_eq!(r.count("loans.items", &[])?, 0);
        Ok(())
    })
    .unwrap();
}

#[test]
fn rules_judge_what_other_plugins_made_of_the_request() {
    let w = try_start(
        build(&source()).unwrap(),
        vec![Arc::new(Longer)],
        true,
        json!({}),
    )
    .unwrap_or_else(|p| panic!("{p:#?}"));
    w.plan("ann", json!({"tier": "team", "as_of": 1_000_000}));
    // 4 * 3 days is cheap, 4 * 40 * 0.75 = 120 is not
    assert_eq!(why(w.lend(json!({"price": "4"}))), "loans.dear");
}

#[test]
fn rules_that_are_stated_but_not_bound_stop_the_start() {
    let Err(ps) = try_start(build(&source()).unwrap(), vec![], false, json!({})) else {
        panic!("accepted")
    };
    assert!(ps.iter().any(|p| p.code == "rule_not_bound"), "{ps:#?}");
}

#[test]
fn the_order_things_are_written_in_changes_nothing() {
    let s = source();
    let (free, team) = (
        "        - { when: { tier: free }, then: 1 }\n",
        "        - { when: { tier: team }, then: $settings.team_most }\n",
    );
    let swapped = s.replace(&format!("{free}{team}"), &format!("{team}{free}"));
    assert_ne!(s, swapped);
    // a warning first or last
    let (head, tail) = swapped.split_once("    - id: loans.long").unwrap();
    let (long, rest) = tail.split_once("    - id: loans.no_note").unwrap();
    let (start, rules) = head.split_once("  rules:\n").unwrap();
    let moved =
        format!("{start}  rules:\n    - id: loans.long{long}{rules}    - id: loans.no_note{rest}");
    let (a, b) = (
        World::new(),
        World::of(build(&moved).unwrap_or_else(|e| panic!("{e}")), json!({})),
    );
    for i in [json!({"price": "500", "days": 100}), json!({"price": "1"})] {
        let mut all = json!({"what": "x"});
        for (k, v) in i.as_object().unwrap() {
            all[k] = v.clone();
        }
        if all["days"].is_null() {
            all["days"] = json!(1);
        }
        let strip = |mut v: Value| {
            for n in v["needs"].as_array_mut().unwrap() {
                n["evidence"] = json!("-");
            }
            v
        };
        let look = |w: &World| strip(w.call("ann", "loans.lend.check", all.clone()).unwrap());
        assert_eq!(look(&a), look(&b));
    }
}

#[test]
fn mistakes_are_found_while_writing() {
    for (from, to, says) in [
        // tables
        (
            "lt: 30 } }, then: \"0.9\"",
            "lt: 31 } }, then: \"0.9\"",
            "days 30",
        ),
        (
            "lt: 30 } }, then: \"0.9\"",
            "lt: 29 } }, then: \"0.9\"",
            "days 29",
        ),
        ("      else: 0\n", "", "tier"),
        ("then: 1 }", "then: one }", "integer"),
        ("{ when: { tier: free }", "{ when: { teir: free }", "teir"),
        ("when: { tier: free }", "when: { tier: 4 }", "text"),
        // words and fields
        ("{ gt: 90 }", "{ above: 90 }", "above"),
        ("input.days: { gt", "input.dayz: { gt", "dayz"),
        ("input.days: { gt: 90 }", "input.what: { gt: 90 }", "text"),
        ("gt: \"1000\"", "gt: 0.5", "exact"),
        ("$facts.plan.tier", "$facts.plans.tier", "plans"),
        ("$input.note", "$secret.note", "secret"),
        ("changed: what", "changed: state", "state"),
        // numbers
        (", digits: 2, mode: half_even", "", "digits"),
        ("type: decimal\n      is", "type: int32\n      is", "whole"),
        // facts and outcomes
        ("from: loans.plan,", "from: loans.lend,", "query"),
        (
            "proof: { input: confirm }",
            "proof: { input: price }",
            "confirm",
        ),
        ("field: yes }", "field: no }", "no"),
        (
            "reject: Unpin it before you rename it",
            "warn: x\n      reject: y",
            "one outcome",
        ),
        ("id: loans.long", "id: loans.dear", "twice"),
        ("id: loans.long", "id: other.long", "namespace"),
        ("on: [loans.edit]", "on: [loans.gone]", "loans.gone"),
        (
            "source: \"@nuah/rules\"",
            "source: \"@x/rules\"",
            "@x/rules",
        ),
        ("check: [loans.lend]", "check: [loans.lent]", "loans.lent"),
        (
            "is: { after: $context.now, days: $input.days }",
            "is: $values.due",
            "itself",
        ),
        // what may not be there
        ("input.days: { gt: 90 }", "input.note: { gt: 90 }", "text"),
        (
            "is: { after: $context.now, days: $input.days }",
            "is: { count: $input.note }",
            "may be",
        ),
        // what a proof is
        ("$context.request", "$input.what", "any request"),
        (
            "facts.plan.out: { gte",
            "facts.agreed.yes: true, facts.plan.out: { gte",
            "exact request",
        ),
        (
            "not: { present: $input.note }",
            "present: $input.confirm",
            "proof",
        ),
        ("name: second_person", "name: confirm", "different ways"),
    ] {
        match with(from, to) {
            Ok(_) => panic!("accepted: {to}"),
            Err(e) => assert!(
                e.contains(says) && e.contains("plugin.yaml:"),
                "{to}\n -> {e}"
            ),
        }
    }
    let deep = (0..12).fold("{ present: $input.note }".to_string(), |p, _| {
        format!("{{ not: {p} }}")
    });
    assert!(with("{ not: { present: $input.note } }", &deep)
        .unwrap_err()
        .contains("deep"));
    let wide = vec!["{ present: $input.note }"; 300].join(", ");
    assert!(with(
        "{ not: { present: $input.note } }",
        &format!("{{ any: [{wide}] }}")
    )
    .unwrap_err()
    .contains("more than"));
}

#[test]
fn advice_that_cannot_be_worked_out_is_left_out_and_said_so() {
    let b = with(
        "reject: Your plan holds no more loans",
        "warn: Your plan holds no more loans",
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let w = World::of(b, json!({}));
    let i = json!({"what": "x", "days": 1, "price": "1"});
    let r = w.call("bob", "loans.lend.check", i.clone()).unwrap();
    assert_eq!(
        (&r["allowed"], &r["skipped"], &r["missing"]),
        (&json!(true), &json!(["loans.too_many"]), &json!([]))
    );
    assert_eq!(
        r["facts"],
        json!([{"fact": "plan", "from": "loans.plan", "known": false}])
    );
    w.call("bob", "loans.lend", i).unwrap();
}

/// Knows how people stand, in another plugin.
struct People;
impl Plugin for People {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": "@test/people", "version": "1.0.0", "namespaces": ["people"],
            "operations": {"people.standing": {"kind": "query", "input": {"type": "object", "additionalProperties": false, "required": ["days"], "properties": {"days": {"type": "integer", "format": "int32"}}},
                "output": {"type": "object", "required": ["good"], "properties": {"good": {"type": ["boolean", "string"]}}}}}})).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("people.standing", |tx, i| {
            Ok(match tx.who().subject.as_str() {
                "ann" => json!({"good": i["days"] == 3}),
                _ => json!({"good": "perhaps"}),
            })
        });
    }
}
#[test]
fn a_fact_can_come_through_an_import_and_must_have_the_shape_that_was_agreed() {
    let s = source()
        .replacen("operations:\n", "imports:\n  people: { plugin: \"@test/people\", version: ^1.0, operations: [people.standing] }\noperations:\n", 1)
        .replacen("  facts:\n", "  facts:\n    standing: { from: { import: people, member: people.standing }, input: { days: $input.days }, gives: { good: bool } }\n", 1)
        .replacen("  rules:\n", "  rules:\n    - id: loans.standing\n      on: [loans.lend]\n      when: { facts.standing.good: false }\n      reject: Not in good standing\n", 1);
    let b = build(&s).unwrap_or_else(|e| panic!("{e}"));
    let clock = FixedClock::at(1_000_000);
    let db: Arc<dyn Db> = Arc::new(SqliteDb::open(":memory:").unwrap());
    let plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(Shared(db.clone())),
        Arc::new(PolicyRoles),
        Arc::new(TestIds),
        Arc::new(TestClock(clock.clone())),
        Arc::new(AuthLocal),
        Arc::new(People),
        Arc::new(Loans {
            manifest: b.manifest,
            rules: b.rules,
        }),
    ];
    let mut profile = Profile {
        name: "i".into(),
        enabled: plugins.iter().map(|p| p.manifest().id).collect(),
        ..Default::default()
    };
    profile.grants.insert(
        "@test/loans".into(),
        vec!["call:@test/people:people.standing".into()],
    );
    profile.imports =
        serde_json::from_value(json!({"@test/loans": {"people": ["@test/people"]}})).unwrap();
    let core = Core::start(&Distribution {
        name: "i".into(),
        catalog: Catalog(plugins),
        profile,
    })
    .unwrap_or_else(|p| panic!("{p:#?}"));
    let w = World { core, clock, db };
    for who in ["ann", "bob"] {
        w.plan(who, json!({"tier": "team", "as_of": 1_000_000}));
    }
    w.lend(json!({})).unwrap();
    assert_eq!(why(w.lend(json!({"days": 4}))), "loans.standing");
    let e = w
        .call(
            "bob",
            "loans.lend",
            json!({"what": "x", "days": 3, "price": "1"}),
        )
        .unwrap_err();
    assert_eq!(
        (e.reason.as_deref(), &e.params["missing"]),
        (Some("rules.unknown"), &json!(["facts.standing"]))
    );
}
