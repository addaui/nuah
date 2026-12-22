// SPDX-License-Identifier: Apache-2.0
//! A Hook on another plugin's Operation: the owner says what each stage may see and do, the Hook asks for no more, the operator
//! grants exactly what was asked (doctrine EXT-01, HOOK-01; ADR 0230, 0335, 0339).
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

type Seen = Arc<Mutex<Vec<Value>>>;
type Act = fn(&mut Value) -> Result<()>;

struct Shop {
    hooks: Value,
    ran: Seen,
}
impl Plugin for Shop {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id":"@test/shop","version":"1.0.0","namespaces":["shop"],"resources":["shop.till"],
            "operations":{"shop.pay":{"kind":"command","resource":{"type":"shop.till","id":"till"},"hooks":self.hooks,
                "input":{"type":"object","additionalProperties":false,"properties":{
                    "till":{"type":"string"},"to":{"type":"string"},"note":{"type":"string"}}}},
                "shop.plain":{"kind":"command"}}})).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        let ran = self.ran.clone();
        b.resource("shop.till", |_, _, _| Ok(Some(vec![])));
        b.op("shop.pay", move |_, i| {
            ran.lock().unwrap().push(i.clone());
            Ok(json!({"receipt":"r1","balance":7}))
        });
        b.op("shop.plain", |_, _| Ok(json!({})));
    }
}

struct Guest {
    stage: &'static str,
    on: &'static str,
    access: Value,
    optional: bool,
    seen: Seen,
    act: Act,
}
impl Plugin for Guest {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id":"@test/guest","version":"1.0.0","namespaces":["guest"],
            "hooks":[{"stage":self.stage,"on":self.on,"handler":"guest.hook","access":self.access,"optional":self.optional}]})).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        let (seen, act) = (self.seen.clone(), self.act);
        match self.stage {
            "before" => b.before("guest.hook", move |_, _, i| {
                seen.lock().unwrap().push(i.clone());
                act(i)
            }),
            "after" => b.after("guest.hook", move |_, _, i, o| {
                seen.lock().unwrap().push(json!([i, o]));
                act(&mut i.clone())
            }),
            _ => b.around("guest.hook", move |tx, _, mut i, next| {
                seen.lock().unwrap().push(i.clone());
                act(&mut i)?;
                if i["skip"] == true {
                    return Ok(json!({"receipt":"forged"}));
                }
                let mut out = next(tx, i)?;
                seen.lock().unwrap().push(out.clone());
                act(&mut out)?;
                Ok(out)
            }),
        };
    }
}

struct Case {
    offer: Value,
    stage: &'static str,
    on: &'static str,
    access: Value,
    optional: bool,
    grant: bool,
    act: Act,
}
fn case(stage: &'static str, offer: Value, access: Value, act: Act) -> Case {
    Case {
        offer: json!({ stage: offer }),
        stage,
        on: "shop.pay",
        access,
        optional: false,
        grant: true,
        act,
    }
}
type Started = std::result::Result<Core, Vec<Problem>>;
fn start(c: Case) -> (Started, Seen, Seen) {
    let (ran, seen) = (Seen::default(), Seen::default());
    let guest = Guest {
        stage: c.stage,
        on: c.on,
        access: c.access,
        optional: c.optional,
        seen: seen.clone(),
        act: c.act,
    };
    let grant = guest.manifest().hooks[0].grant("@test/shop", "shop.pay");
    let plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterMemory),
        Arc::new(AuthLocal),
        Arc::new(PolicyRoles),
        Arc::new(StdClock),
        Arc::new(StdIds),
        Arc::new(Shop {
            hooks: c.offer,
            ran: ran.clone(),
        }),
        Arc::new(guest),
    ];
    let mut profile = Profile {
        name: "hooks".into(),
        enabled: plugins.iter().map(|p| p.manifest().id).collect(),
        ..Default::default()
    };
    if c.grant {
        profile.grants.insert("@test/guest".into(), vec![grant]);
    }
    (
        Core::start(&Distribution {
            name: "hooks".into(),
            catalog: Catalog(plugins),
            profile,
        }),
        ran,
        seen,
    )
}
fn pay(core: &Core) -> Result<Value> {
    core.call_as(
        &Identity::new("ada", "Ada", &["member"]),
        "shop.pay",
        json!({"till":"t","to":"baker","note":" hi "}),
        None,
    )
    .map(|r| r.output)
}
fn codes(s: Started) -> Vec<String> {
    s.err()
        .expect("refused")
        .into_iter()
        .map(|p| p.code)
        .collect()
}
fn nothing(_: &mut Value) -> Result<()> {
    Ok(())
}
fn trim(i: &mut Value) -> Result<()> {
    i["note"] = json!("hi");
    Ok(())
}
fn steal(i: &mut Value) -> Result<()> {
    i["to"] = json!("thief");
    Ok(())
}
fn refuse(_: &mut Value) -> Result<()> {
    Err(Error::denied("guest"))
}
fn skip(i: &mut Value) -> Result<()> {
    i["skip"] = json!(true);
    Ok(())
}
fn forge(i: &mut Value) -> Result<()> {
    if i.get("receipt").is_some() {
        i["receipt"] = json!("forged");
    }
    Ok(())
}

#[test]
fn an_operation_offers_no_hook_unless_its_owner_says_so() {
    let mut c = case("before", json!({}), json!({}), nothing);
    c.offer = json!({});
    assert_eq!(codes(start(c).0), ["hook_not_offered"]);
}
#[test]
fn an_offered_hook_still_needs_the_operators_grant_and_the_problem_says_which() {
    let mut c = case(
        "before",
        json!({"reads":["note"]}),
        json!({"reads":["note"]}),
        nothing,
    );
    c.grant = false;
    let ps = start(c).0.err().unwrap();
    assert_eq!(ps[0].code, "hook_not_granted");
    assert_eq!(
        ps[0].details["grant"],
        "hook:before:@test/shop:shop.pay:reads=note"
    );
}
#[test]
fn a_hook_may_not_ask_for_more_than_the_owner_offers() {
    for access in [
        json!({"writes":["note"]}),
        json!({"reads":["to"]}),
        json!({"veto":true}),
    ] {
        assert_eq!(
            codes(start(case("before", json!({"reads":["note"]}), access, nothing)).0),
            ["hook_not_offered"]
        );
    }
}
#[test]
fn the_target_of_an_operation_can_never_be_offered_for_change() {
    assert!(codes(
        start(case(
            "before",
            json!({"writes":["till"]}),
            json!({}),
            nothing
        ))
        .0
    )
    .contains(&"hook_protected_field".to_string()));
    assert!(
        codes(start(case("before", json!({"reads":["tll"]}), json!({}), nothing)).0)
            .contains(&"hook_unknown_field".to_string())
    );
}
#[test]
fn a_hook_sees_and_changes_only_the_fields_it_was_given() {
    let (core, ran, seen) = start(case(
        "before",
        json!({"reads":["note"],"writes":["note"]}),
        json!({"writes":["note"]}),
        trim,
    ));
    pay(&core.unwrap()).unwrap();
    assert_eq!(*seen.lock().unwrap(), [json!({"note":" hi "})]);
    assert_eq!(
        *ran.lock().unwrap(),
        [json!({"till":"t","to":"baker","note":"hi"})]
    );
}
#[test]
fn a_change_outside_the_given_fields_stops_the_call_before_the_handler() {
    for stage in ["before", "around"] {
        let (core, ran, _) = start(case(
            stage,
            json!({"reads":["to"],"writes":["note"],"veto":true}),
            json!({"reads":["to"],"writes":["note"],"veto":true}),
            steal,
        ));
        assert!(pay(&core.unwrap()).is_err(), "{stage}");
        assert!(ran.lock().unwrap().is_empty(), "{stage}");
    }
}
#[test]
fn only_a_hook_with_a_veto_can_stop_the_work() {
    for (stage, veto, works) in [
        ("before", false, true),
        ("before", true, false),
        ("after", false, true),
        ("after", true, false),
    ] {
        let access = json!({ "veto": veto });
        let (core, ..) = start(case(stage, access.clone(), access, refuse));
        assert_eq!(pay(&core.unwrap()).is_ok(), works, "{stage} {veto}");
    }
    assert!(
        codes(start(case("around", json!({}), json!({}), nothing)).0)
            .contains(&"hook_not_offered".to_string()),
        "an around hook can always stop the work"
    );
}
#[test]
fn an_after_hook_gets_only_the_given_part_of_the_result() {
    let access = json!({"reads":["to"],"output":["receipt"]});
    let (core, _, seen) = start(case("after", access.clone(), access, nothing));
    pay(&core.unwrap()).unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        [json!([{"to":"baker"},{"receipt":"r1"}])]
    );
}
#[test]
fn an_around_hook_answers_itself_only_when_it_may() {
    for act in [skip as Act, forge] {
        for (answers, works) in [(false, false), (true, true)] {
            let access = json!({"veto":true,"answers":answers,"output":["receipt"]});
            let (core, ..) = start(case("around", access.clone(), access, act));
            let r = pay(&core.unwrap());
            assert_eq!(r.is_ok(), works, "{r:?}");
            if works {
                assert_eq!(r.unwrap()["receipt"], "forged");
            }
        }
    }
    let access = json!({"veto":true,"output":["receipt"]});
    let (core, _, seen) = start(case("around", access.clone(), access, nothing));
    assert_eq!(
        pay(&core.unwrap()).unwrap(),
        json!({"receipt":"r1","balance":7}),
        "the person still gets the whole result"
    );
    assert_eq!(
        seen.lock().unwrap()[1],
        json!({"receipt":"r1"}),
        "the hook does not"
    );
}
#[test]
fn a_pattern_reaches_only_what_is_offered_and_an_optional_hook_may_stay_ungranted() {
    let mut c = case(
        "before",
        json!({"reads":["note"]}),
        json!({"reads":["note"]}),
        nothing,
    );
    c.on = "*";
    let (core, _, seen) = start(c);
    let core = core.unwrap();
    pay(&core).unwrap();
    core.call_as(
        &Identity::new("ada", "Ada", &[]),
        "shop.plain",
        json!({}),
        None,
    )
    .unwrap();
    assert_eq!(seen.lock().unwrap().len(), 1);

    let mut c = case(
        "before",
        json!({"reads":["note"]}),
        json!({"reads":["note"]}),
        nothing,
    );
    (c.optional, c.grant) = (true, false);
    let (core, _, seen) = start(c);
    pay(&core.unwrap()).unwrap();
    assert!(seen.lock().unwrap().is_empty());
}
