// SPDX-License-Identifier: Apache-2.0
//! What one person adds for themselves (doctrine FACE-03, ADR 0236): only what the operator and the person allowed, only for them, and
//! gone when either takes it back.
use nuah_adapters::*;
use nuah_kernel::*;
use nuah_personal::Personal;
use serde_json::{json, Value};
use std::sync::Arc;

/// Cards somebody else's plugin keeps, with work it offers for personal use.
struct Board;
impl Plugin for Board {
    fn manifest(&self) -> Manifest {
        let text = json!({"type": "string"});
        serde_json::from_value(json!({
            "id": "@t/board", "version": "1.0.0", "namespaces": ["board"],
            "permissions": {"board.read": {"default": ["member"]}, "board.write": {"default": ["member"]}, "board.lead": {"default": ["lead"]}},
            "operations": {
                "board.cards": {"kind": "query", "permission": "board.read", "input": {"type": "object", "properties": {"column": text}}},
                "board.move": {"kind": "command", "permission": "board.write", "description": "Move a card",
                    "input": {"type": "object", "required": ["card", "to"], "properties": {"card": text, "to": text}},
                    "effects": {"changes": "Moves the card", "recovery": "reversible", "undo": "board.move"}},
                "board.wipe": {"kind": "command", "permission": "board.write"},
                "board.report": {"kind": "query", "permission": "board.lead"},
                "board.hidden": {"kind": "query", "permission": "board.read"}
            },
            "provides": [{"extension_point": "personal.offer", "operations": ["board.cards", "board.move", "board.wipe", "board.report"]}]
        })).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("board.cards", |tx, i| {
            Ok(json!({"of": tx.who().subject, "column": i["column"]}))
        });
        b.op("board.move", |tx, i| {
            Ok(json!({"moved": i["card"], "to": i["to"], "by": tx.who().subject}))
        });
        for op in ["board.wipe", "board.report", "board.hidden"] {
            b.op(op, |_, _| Ok(json!({})));
        }
    }
}
/// Something that looks after the instance. Offering its work for personal use must not be enough.
struct Vault;
impl Plugin for Vault {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({
            "id": "@t/vault", "version": "1.0.0", "namespaces": ["vault"], "requires": {"capabilities": ["inspect"]},
            "permissions": {"vault.use": {"default": ["member"]}},
            "operations": {"vault.approve": {"kind": "query", "permission": "vault.use"}},
            "provides": [{"extension_point": "personal.offer", "operations": ["vault.approve"]}]
        })).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("vault.approve", |_, _| Ok(json!({})));
    }
}

/// Every grant the operator gives the plugin, except those in `without`.
fn start(without: &[&str]) -> Core {
    let plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterMemory),
        Arc::new(PolicyRoles),
        Arc::new(TestIds),
        Arc::new(TestClock(FixedClock::at(1000))),
        Arc::new(AuthLocal),
        Arc::new(Board),
        Arc::new(Vault),
        Arc::new(Personal),
    ];
    let mut p = Profile {
        name: "t".into(),
        enabled: plugins.iter().map(|p| p.manifest().id).collect(),
        ..Default::default()
    };
    let grants = [
        "emit",
        "call:@t/board:board.cards",
        "call:@t/board:board.move",
        "call:@t/board:board.report",
        "call:@t/vault:vault.approve",
    ];
    let given = grants.iter().filter(|g| !without.contains(g));
    p.grants.insert(
        "@nuah/personal".into(),
        given.map(|g| g.to_string()).collect(),
    );
    p.grants.insert("@t/vault".into(), vec!["inspect".into()]);
    Core::start(&Distribution {
        name: "t".into(),
        catalog: Catalog(plugins),
        profile: p,
    })
    .unwrap_or_else(|p| panic!("{p:#?}"))
}
fn who(name: &str) -> Identity {
    Identity::new(name, name, &["member"])
}
fn call(c: &Core, who: &Identity, op: &str, i: Value) -> Result<Value> {
    c.call_as(who, op, i, None).map(|r| r.output)
}
fn kanban() -> Value {
    json!({"format": "personal/1", "id": "kanban", "label": {"en": "My board"}, "items": [
        {"id": "todo", "kind": "place", "label": {"en": "To do"}, "operation": "board.cards", "args": {"column": "todo"}, "view": "nuah/list@1"},
        {"id": "finish", "kind": "action", "label": {"en": "Finish"}, "operation": "board.move", "args": {"to": "done"}}
    ]})
}
fn install(c: &Core, w: &Identity, x: Value) -> Result<Value> {
    call(
        c,
        w,
        "personal.install",
        json!({"extension": x, "agree": ["board.cards", "board.move"]}),
    )
}
fn item(c: &Core, w: &Identity, id: &str) -> Value {
    let l = call(c, w, "personal.list", json!({})).unwrap();
    let items = l["extensions"][0]["items"].as_array().unwrap().clone();
    items.into_iter().find(|i| i["id"] == id).unwrap()
}
fn go(c: &Core, w: &Identity, item: &str, input: Value) -> Result<Value> {
    call(
        c,
        w,
        "personal.run",
        json!({"extension": "kanban", "item": item, "input": input}),
    )
}
fn why<T: std::fmt::Debug>(r: Result<T>) -> String {
    r.unwrap_err().reason.unwrap_or_default()
}

#[test]
fn only_what_is_offered_granted_allowed_and_not_for_operators_can_be_used() {
    let c = start(&[]);
    let names = |w: &Identity| -> Vec<String> {
        let o = call(&c, w, "personal.offered", json!({})).unwrap();
        o["operations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["operation"].as_str().unwrap().into())
            .collect()
    };
    // wipe was not granted, report is for leads, hidden was never offered, vault looks after the instance
    assert_eq!(names(&who("ann")), ["board.cards", "board.move"]);
    assert_eq!(
        names(&Identity::new("bo", "bo", &["member", "lead"])),
        ["board.cards", "board.move", "board.report"]
    );
    for op in ["board.wipe", "board.hidden", "vault.approve", "board.gone"] {
        let x = json!({"format": "personal/1", "id": "x", "label": {"en": "X"}, "items": [{"id": "a", "kind": "action", "label": {"en": "A"}, "operation": op}]});
        let r = call(
            &c,
            &who("ann"),
            "personal.install",
            json!({"extension": x, "agree": [op]}),
        );
        assert_eq!(why(r), "personal.not_offered", "{op}");
    }
}

#[test]
fn a_person_agrees_to_exactly_what_it_uses_and_nobody_else_gets_it() {
    let c = start(&[]);
    let ann = who("ann");
    let short = call(
        &c,
        &ann,
        "personal.install",
        json!({"extension": kanban(), "agree": ["board.cards"]}),
    );
    let e = short.unwrap_err();
    assert_eq!(e.reason.as_deref(), Some("personal.needs_agreement"));
    assert_eq!(e.params["needs"], json!(["board.cards", "board.move"]));
    let more =
        json!({"extension": kanban(), "agree": ["board.cards", "board.move", "board.report"]});
    assert_eq!(
        why(call(&c, &ann, "personal.install", more)),
        "personal.needs_agreement"
    );
    install(&c, &ann, kanban()).unwrap();
    assert_eq!(
        go(&c, &ann, "todo", json!({})).unwrap()["output"],
        json!({"of": "ann", "column": "todo"})
    );
    let bo = call(&c, &who("bo"), "personal.list", json!({})).unwrap();
    assert_eq!(bo["extensions"], json!([]));
    assert_eq!(
        go(&c, &who("bo"), "todo", json!({})).unwrap_err().category,
        Category::NotFound
    );
}

#[test]
fn the_extension_fills_in_and_the_person_the_rest_but_cannot_undo_what_it_fixed() {
    let c = start(&[]);
    let ann = who("ann");
    install(&c, &ann, kanban()).unwrap();
    let out = go(&c, &ann, "finish", json!({"card": "7"})).unwrap();
    assert_eq!(
        out,
        json!({"operation": "board.move", "output": {"moved": "7", "to": "done", "by": "ann"}})
    );
    assert_eq!(
        why(go(&c, &ann, "finish", json!({"card": "7", "to": "bin"}))),
        "personal.fixed"
    );
    // the operation itself still checks what it gets
    assert_eq!(
        go(&c, &ann, "finish", json!({})).unwrap_err().category,
        Category::Invalid
    );
    let i = item(&c, &ann, "finish");
    assert_eq!(
        (&i["state"], &i["effects"]["changes"], &i["asks"]),
        (&json!("ready"), &json!("Moves the card"), &json!(["card"]))
    );
}

#[test]
fn code_and_anything_that_belongs_to_the_server_is_refused() {
    let c = start(&[]);
    let mut with = |field: &str, v: Value| {
        let mut x = kanban();
        x[field] = v;
        why(install(&c, &who("ann"), x))
    };
    for f in ["code", "browser", "module", "script", "html", "url"] {
        assert_eq!(
            with(f, json!("alert(1)")),
            "personal.needs_isolation",
            "{f}"
        );
    }
    for f in [
        "hooks",
        "operations",
        "permissions",
        "data",
        "listeners",
        "requires",
        "settings",
        "slots",
    ] {
        assert_eq!(with(f, json!({})), "personal.not_allowed", "{f}");
    }
    let mut x = kanban();
    x["items"][0]["script"] = json!("alert(1)");
    assert_eq!(why(install(&c, &who("ann"), x)), "personal.needs_isolation");
    let bad = |change: fn(&mut Value)| {
        let mut x = kanban();
        change(&mut x);
        assert_eq!(
            install(&c, &who("ann"), x).unwrap_err().category,
            Category::Invalid
        );
    };
    bad(|x| x["items"][0]["operation"] = json!("board.move")); // a place only reads
    bad(|x| x["items"][1]["id"] = json!("todo"));
    bad(|x| x["items"][0]["args"] = json!({"colour": "red"}));
    bad(|x| x["label"] = json!({"ar": "لوحتي"}));
    bad(|x| x["format"] = json!("personal/2"));
    bad(|x| x["surprise"] = json!(1));
}

#[test]
fn what_is_taken_back_stops_at_once_and_can_be_given_again() {
    let c = start(&[]);
    let ann = who("ann");
    install(&c, &ann, kanban()).unwrap();
    call(
        &c,
        &ann,
        "personal.revoke",
        json!({"id": "kanban", "operation": "board.move"}),
    )
    .unwrap();
    assert_eq!(
        why(go(&c, &ann, "finish", json!({"card": "7"}))),
        "personal.revoked"
    );
    assert!(go(&c, &ann, "todo", json!({})).is_ok());
    assert_eq!(item(&c, &ann, "finish")["state"], "revoked");
    call(
        &c,
        &ann,
        "personal.agree",
        json!({"id": "kanban", "operation": "board.move"}),
    )
    .unwrap();
    assert!(go(&c, &ann, "finish", json!({"card": "7"})).is_ok());
    // only something it uses can be agreed to
    assert_eq!(
        why(call(
            &c,
            &ann,
            "personal.agree",
            json!({"id": "kanban", "operation": "board.report"})
        )),
        "personal.not_offered"
    );
    call(&c, &ann, "personal.remove", json!({"id": "kanban"})).unwrap();
    assert_eq!(
        go(&c, &ann, "todo", json!({})).unwrap_err().category,
        Category::NotFound
    );
}

#[test]
fn a_right_that_ended_or_a_limited_key_gets_nothing_through_it() {
    let c = start(&[]);
    let ann = who("ann");
    install(&c, &ann, kanban()).unwrap();
    let mut key = ann.clone();
    key.limits = Some(json!({"permissions": ["personal.use"]}));
    key.via = Some("k1".into());
    assert_eq!(
        why(go(&c, &key, "todo", json!({}))),
        "personal.not_offered",
        "a key may do no more this way than straight"
    );
    let nobody = Identity::new("ann", "ann", &["guest"]);
    assert_eq!(
        go(&c, &nobody, "todo", json!({})).unwrap_err().category,
        Category::Denied
    );
}

#[test]
fn an_operation_the_operator_no_longer_grants_is_unavailable_and_the_rest_stays() {
    let db: Arc<dyn Db> = Arc::new(MemoryDb::new());
    let on = |without: &[&str]| {
        struct Shared(Arc<dyn Db>);
        impl Plugin for Shared {
            fn manifest(&self) -> Manifest {
                serde_json::from_value(json!({"id": "@t/db", "version": "1.0.0", "fills": "db"}))
                    .unwrap()
            }
            fn fill(&self, _: &Value) -> Result<Option<PortImpl>> {
                Ok(Some(PortImpl::Db(self.0.clone())))
            }
        }
        let plugins: Vec<Arc<dyn Plugin>> = vec![
            Arc::new(Shared(db.clone())),
            Arc::new(PolicyRoles),
            Arc::new(TestIds),
            Arc::new(TestClock(FixedClock::at(1000))),
            Arc::new(AuthLocal),
            Arc::new(Board),
            Arc::new(Personal),
        ];
        let mut p = Profile {
            name: "t".into(),
            enabled: plugins.iter().map(|p| p.manifest().id).collect(),
            ..Default::default()
        };
        let given = [
            "emit",
            "call:@t/board:board.cards",
            "call:@t/board:board.move",
        ];
        p.grants.insert(
            "@nuah/personal".into(),
            given
                .iter()
                .filter(|g| !without.contains(g))
                .map(|g| g.to_string())
                .collect(),
        );
        Core::start(&Distribution {
            name: "t".into(),
            catalog: Catalog(plugins),
            profile: p,
        })
        .unwrap_or_else(|p| panic!("{p:#?}"))
    };
    let ann = who("ann");
    install(&on(&[]), &ann, kanban()).unwrap();
    let c = on(&["call:@t/board:board.move"]);
    assert_eq!(
        why(go(&c, &ann, "finish", json!({"card": "7"}))),
        "personal.not_offered"
    );
    assert_eq!(item(&c, &ann, "finish")["state"], "unavailable");
    assert_eq!(
        item(&c, &ann, "finish")["effects"],
        Value::Null,
        "nothing is said about what may not be used"
    );
    assert_eq!(item(&c, &ann, "todo")["state"], "ready");
}

#[test]
fn safe_mode_stops_everything_added_without_losing_it() {
    let c = start(&[]);
    let ann = who("ann");
    install(&c, &ann, kanban()).unwrap();
    call(&c, &ann, "personal.safe", json!({"on": true})).unwrap();
    let l = call(&c, &ann, "personal.list", json!({})).unwrap();
    assert_eq!(
        (&l["safe"], &l["extensions"][0]["items"][0]["state"]),
        (&json!(true), &json!("paused"))
    );
    assert_eq!(why(go(&c, &ann, "todo", json!({}))), "personal.paused");
    install(&c, &who("bo"), kanban()).unwrap();
    assert!(
        go(&c, &who("bo"), "todo", json!({})).is_ok(),
        "one person's safe mode is theirs"
    );
    call(&c, &who("bo"), "personal.safe", json!({"on": true})).unwrap();
    call(&c, &ann, "personal.safe", json!({"on": false})).unwrap();
    assert!(go(&c, &ann, "todo", json!({})).is_ok());
}

#[test]
fn a_new_version_that_uses_more_asks_again_and_there_is_a_limit() {
    let c = start(&[]);
    let ann = who("ann");
    let mut small = kanban();
    small["items"].as_array_mut().unwrap().pop();
    call(
        &c,
        &ann,
        "personal.install",
        json!({"extension": small, "agree": ["board.cards"]}),
    )
    .unwrap();
    let again = call(
        &c,
        &ann,
        "personal.install",
        json!({"extension": kanban(), "agree": ["board.cards"]}),
    );
    assert_eq!(why(again), "personal.needs_agreement");
    install(&c, &ann, kanban()).unwrap();
    let l = call(&c, &ann, "personal.list", json!({})).unwrap();
    assert_eq!(l["extensions"].as_array().unwrap().len(), 1);
    for n in 1..20 {
        let mut x = kanban();
        x["id"] = json!(format!("k{n}"));
        install(&c, &ann, x).unwrap();
    }
    let mut x = kanban();
    x["id"] = json!("one-more");
    assert!(install(&c, &ann, x).is_err());
}

#[test]
fn the_plugin_says_everything_about_itself() {
    assert_eq!(review(&Personal.manifest()), Vec::<String>::new());
}
