// SPDX-License-Identifier: Apache-2.0
//! What a Provider may answer, what happens when it cannot, and what happens when two disagree (doctrine EXT-01, EXT-03, RULE-03;
//! ADR 0327, 0334, 0338, 0340, 0345). The order plugins are installed in never decides.
mod common;
#[path = "common/library.rs"]
mod library;
use common::*;
use library::*;
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::Arc;

/// Asks its point and keeps a document when it gets an answer.
struct Desk(Value);
impl Plugin for Desk {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": "@test/desk", "version": "1.0.0", "namespaces": ["desk"],
            "defines": {"extension_points": {"desk.ask": self.0}}, "requires": {"extension_points": ["desk.ask"]},
            "data": {"schema": {"version": 1, "collections": {"desk.items": {"type": "object", "properties": {}}}}},
            "operations": {"desk.file": {"kind": "command"}, "desk.count": {"kind": "query"},
                "desk.sign": {"kind": "command", "input": {"type": "object", "properties": {"text": {"type": "string"}, "tag": {"type": "string"}}},
                    "hooks": {"before": {"writes": ["text", "tag"], "veto": true}, "around": {"writes": ["text"], "veto": true, "answers": true}}}}}))
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("desk.file", |tx, _| {
            tx.create("desk.items", json!({}))?;
            tx.extension_call("desk.ask", json!({}))
        });
        b.op("desk.count", |tx, _| {
            Ok(json!(tx.count("desk.items", &[])?))
        });
        b.op("desk.sign", |_, i| Ok(i));
    }
}
/// Answers with what it was made with; `"fail"`, `"slow"` and `"again"` do that instead.
struct Voice {
    id: &'static str,
    says: Value,
    priority: i32,
}
fn voice(id: &'static str, says: Value) -> Arc<dyn Plugin> {
    Arc::new(Voice {
        id,
        says,
        priority: 0,
    })
}
impl Plugin for Voice {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": self.id, "version": "1.0.0", "requires": {"plugins": ["@test/desk"], "extension_points": ["desk.ask"]},
            "provides": [{"extension_point": "desk.ask", "priority": self.priority}]})).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        let says = self.says.clone();
        b.provide("desk.ask", move |tx, _| match says.as_str() {
            Some("fail") => Err(Error::internal("the line to 10.0.0.7 is down")),
            Some("slow") => {
                std::thread::sleep(std::time::Duration::from_millis(80));
                Ok(json!({"pass": true}))
            }
            Some("again") => tx.extension_call("desk.ask", json!({})),
            _ => Ok(says.clone()),
        });
    }
}
fn try_start(
    point: Value,
    voices: Vec<Arc<dyn Plugin>>,
    profile: Value,
) -> std::result::Result<Core, Vec<Problem>> {
    let mut all: Vec<Arc<dyn Plugin>> = vec![Arc::new(Desk(point))];
    all.extend(voices);
    start_profile(&fresh(), &FixedClock::at(1), all, |p| {
        if !profile["points"].is_null() {
            p.points = serde_json::from_value(profile["points"].clone()).unwrap();
        }
        if !profile["hook_order"].is_null() {
            p.hook_order = serde_json::from_value(profile["hook_order"].clone()).unwrap();
        }
        for id in p
            .enabled
            .clone()
            .into_iter()
            .filter(|i| i.starts_with("@hook/"))
        {
            let h = hook(Box::leak(id.clone().into_boxed_str()))
                .manifest()
                .hooks[0]
                .clone();
            p.grants
                .insert(id, vec![h.grant("@test/desk", "desk.sign")]);
        }
    })
}
fn start(point: Value, voices: Vec<Arc<dyn Plugin>>) -> Core {
    try_start(point, voices, json!({})).unwrap_or_else(|p| panic!("{p:#?}"))
}
fn point(purpose: &str, more: Value) -> Value {
    let mut p = json!({"policy": "many", "purpose": purpose, "input": {}});
    for (k, v) in more.as_object().into_iter().flatten() {
        p[k] = v.clone();
    }
    p
}
fn ask(core: &Core) -> Result<Value> {
    run(core, &person("ann", &["member"]), "desk.file", json!({}))
}
fn filed(core: &Core) -> Value {
    run(core, &person("ann", &["member"]), "desk.count", json!({})).unwrap()
}

#[test]
fn one_rejection_stops_the_work_whoever_else_agrees() {
    let yes = || voice("@v/yes", json!({"pass": true}));
    let no = || {
        voice(
            "@v/no",
            json!({"reject": "desk.closed", "message": "The desk is closed"}),
        )
    };
    let never = || voice("@v/a-never", json!({"reject": "desk.full"}));
    for all in [vec![yes(), no(), never()], vec![never(), no(), yes()]] {
        let core = start(point("constraint", json!({})), all);
        let e = ask(&core).unwrap_err();
        assert_eq!(
            (e.category, e.reason.as_deref()),
            (Category::Conflict, Some("kernel.rejected"))
        );
        assert_eq!(
            e.params,
            json!({"point": "desk.ask", "rejected": [
            {"provider": "@v/a-never", "reason": "desk.full"},
            {"provider": "@v/no", "reason": "desk.closed", "message": "The desk is closed"}]})
        );
        assert_eq!(filed(&core), 0);
    }
    let core = start(point("constraint", json!({})), vec![yes()]);
    assert_eq!(ask(&core).unwrap(), json!({"pass": true}));
    let core = start(point("constraint", json!({})), vec![]);
    assert_eq!(ask(&core).unwrap(), json!({"pass": true}));
}

#[test]
fn a_check_that_cannot_be_made_is_not_a_pass() {
    for (bad, limits) in [
        (json!("fail"), json!({})),
        (json!("slow"), json!({"limits": {"ms": 30}})),
        (json!({"pass": false}), json!({})),
        (json!({"pass": true, "change": {"text": "mine"}}), json!({})),
        (json!({"suggest": ["x"]}), json!({})),
        (json!(null), json!({})),
    ] {
        let core = start(
            point("constraint", limits),
            vec![
                voice("@v/yes", json!({"pass": true})),
                voice("@v/bad", bad.clone()),
            ],
        );
        let e = ask(&core).unwrap_err();
        // unavailable, which is something else than rejected, and without what the provider knows about its insides
        assert_eq!(
            (e.category, e.reason.as_deref()),
            (Category::Internal, Some("kernel.provider_failed")),
            "{bad}"
        );
        assert!(!format!("{e:?}").contains("10.0.0.7"));
        assert_eq!(e.params["provider"], "@v/bad");
        assert_eq!(filed(&core), 0);
    }
}

#[test]
fn an_optional_suggestion_may_be_missing_and_can_do_nothing_else() {
    let core = start(
        point(
            "suggestion",
            json!({"output": {"type": "string"}, "limits": {"most": 3}}),
        ),
        vec![
            voice("@v/a", json!({"suggest": ["red", "blue"]})),
            voice("@v/b", json!({"suggest": ["blue", "green", "grey"]})),
            voice("@v/c", json!("fail")),
            voice("@v/d", json!({"reject": "desk.no"})),
            voice("@v/e", json!({"suggest": [7]})),
        ],
    );
    assert_eq!(
        ask(&core).unwrap(),
        json!({"suggestions": ["red", "blue", "green"], "failed": ["@v/c", "@v/d", "@v/e"]})
    );
    assert_eq!(filed(&core), 1);
}

#[test]
fn what_several_ask_for_adds_up() {
    let core = start(
        point("requirement", json!({})),
        vec![
            voice("@v/b", json!({"needs": ["second_person", "reason"]})),
            voice("@v/a", json!({"needs": ["reason"]})),
            voice("@v/c", json!({"needs": []})),
        ],
    );
    assert_eq!(
        ask(&core).unwrap(),
        json!({"needs": ["reason", "second_person"]})
    );
}

#[test]
fn two_changes_to_the_same_field_are_not_settled_by_order() {
    let shape = json!({"output": {"type": "object", "additionalProperties": false, "properties": {"title": {"type": "string"}, "tag": {"type": "string"}}}});
    let core = start(
        point("transformation", shape.clone()),
        vec![
            voice("@v/a", json!({"change": {"title": "One"}})),
            voice("@v/b", json!({"change": {"tag": "x", "title": "One"}})),
        ],
    );
    assert_eq!(
        ask(&core).unwrap(),
        json!({"change": {"tag": "x", "title": "One"}})
    );
    let core = start(
        point("transformation", shape.clone()),
        vec![
            voice("@v/a", json!({"change": {"title": "One"}})),
            voice("@v/b", json!({"change": {"title": "Two"}})),
        ],
    );
    let e = ask(&core).unwrap_err();
    assert_eq!(e.reason.as_deref(), Some("kernel.conflicting_changes"));
    assert_eq!(
        e.params,
        json!({"point": "desk.ask", "field": "title", "providers": ["@v/a", "@v/b"]})
    );
    assert_eq!(filed(&core), 0);
    // a field the point does not offer
    let core = start(
        point("transformation", shape),
        vec![voice("@v/a", json!({"change": {"owner": "me"}}))],
    );
    assert_eq!(
        ask(&core).unwrap_err().reason.as_deref(),
        Some("kernel.provider_failed")
    );
}

#[test]
fn a_fact_that_cannot_be_had_is_said_and_the_next_source_is_not_guessed() {
    let first = |more: Value| {
        let mut p = point(
            "fact",
            json!({"policy": "first", "output": {"type": "integer"}}),
        );
        for (k, v) in more.as_object().unwrap() {
            p[k] = v.clone();
        }
        p
    };
    let loud: Arc<dyn Plugin> = Arc::new(Voice {
        id: "@v/main",
        says: json!("fail"),
        priority: 5,
    });
    let core = start(
        first(json!({})),
        vec![loud.clone(), voice("@v/spare", json!(7))],
    );
    assert_eq!(
        ask(&core).unwrap_err().reason.as_deref(),
        Some("kernel.provider_failed")
    );
    // unless the owner of the point says the next one is as good
    let core = start(
        first(json!({"on_failure": "skip"})),
        vec![loud, voice("@v/spare", json!(7))],
    );
    assert_eq!(ask(&core).unwrap(), json!(7));
    // a wrong answer is a failure too, also where no purpose is stated
    let plain = json!({"policy": "many", "input": {}, "output": {"type": "integer"}});
    let core = start(
        plain,
        vec![voice("@v/a", json!(1)), voice("@v/b", json!("two"))],
    );
    let r = ask(&core).unwrap();
    assert_eq!((&r[0]["ok"], &r[1]["ok"]), (&json!(true), &json!(false)));
}

#[test]
fn the_operator_chooses_among_what_the_owner_allows() {
    let p = |may: Value| point("suggestion", json!({"on_failure": "report", "may": may}));
    let bad = || vec![voice("@v/c", json!("fail"))];
    let strict = json!({"points": {"desk.ask": {"on_failure": "stop"}}});
    let core =
        try_start(p(json!(["stop"])), bad(), strict.clone()).unwrap_or_else(|p| panic!("{p:#?}"));
    assert!(ask(&core).is_err());
    let code = |r: std::result::Result<Core, Vec<Problem>>| {
        r.err()
            .unwrap()
            .into_iter()
            .map(|p| p.code)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        code(try_start(p(json!([])), bad(), strict)),
        ["failure_not_allowed"]
    );
    // nobody can let a check pass because it failed, not even the owner
    assert_eq!(
        code(try_start(
            point("constraint", json!({"on_failure": "skip"})),
            vec![],
            json!({})
        )),
        ["bad_point"]
    );
    assert_eq!(
        code(try_start(
            point("constraint", json!({"may": ["report"]})),
            vec![],
            json!({})
        )),
        ["bad_point"]
    );
    assert_eq!(
        code(try_start(
            point("constraint", json!({"policy": "first"})),
            vec![],
            json!({})
        )),
        ["bad_point"]
    );
    assert_eq!(
        code(try_start(
            p(json!([])),
            vec![],
            json!({"points": {"desk.gone": {"on_failure": "stop"}}})
        )),
        ["unknown_point"]
    );
}

#[test]
fn a_checker_the_operator_needs_must_be_there() {
    let need = json!({"points": {"desk.ask": {"needs": ["@v/yes"]}}});
    let core = try_start(point("constraint", json!({})), vec![], need.clone())
        .unwrap_or_else(|p| panic!("{p:#?}"));
    let e = ask(&core).unwrap_err();
    assert_eq!(e.reason.as_deref(), Some("kernel.protection_missing"));
    assert_eq!(filed(&core), 0);
    let core = try_start(
        point("constraint", json!({})),
        vec![voice("@v/yes", json!({"pass": true}))],
        need,
    )
    .unwrap_or_else(|p| panic!("{p:#?}"));
    ask(&core).unwrap();
}

#[test]
fn a_point_that_asks_itself_comes_to_an_end() {
    let core = start(
        point("constraint", json!({})),
        vec![voice("@v/loop", json!("again"))],
    );
    assert!(ask(&core).is_err());
    assert_eq!(filed(&core), 0);
}

/// Puts its name into `text`; `@hook/tag` into `tag`.
struct Pen(&'static str);
fn hook(id: &'static str) -> Pen {
    Pen(id)
}
impl Pen {
    fn field(&self) -> &'static str {
        if self.0 == "@hook/tag" {
            "tag"
        } else {
            "text"
        }
    }
}
impl Plugin for Pen {
    fn manifest(&self) -> Manifest {
        let ns = self.0.trim_start_matches("@hook/");
        serde_json::from_value(json!({"id": self.0, "version": "1.0.0", "namespaces": [ns],
            "hooks": [{"stage": "before", "on": "desk.sign", "handler": format!("{ns}.sign"), "access": {"writes": [self.field()], "veto": true}}]})).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        let (ns, field) = (
            self.0.trim_start_matches("@hook/").to_string(),
            self.field(),
        );
        b.before(&format!("{ns}.sign"), move |_, _, i| {
            i[field] = json!(format!("{}{ns}", i[field].as_str().unwrap_or("")));
            Ok(())
        });
    }
}
#[test]
fn two_hooks_on_one_field_wait_for_the_operator_to_order_them() {
    let pens = |ids: &[&'static str]| {
        ids.iter()
            .map(|i| Arc::new(hook(i)) as Arc<dyn Plugin>)
            .collect::<Vec<_>>()
    };
    let sign =
        |core: &Core| run(core, &person("ann", &["member"]), "desk.sign", json!({})).unwrap();
    let p = || point("constraint", json!({}));
    let Err(ps) = try_start(p(), pens(&["@hook/ink", "@hook/chalk"]), json!({})) else {
        panic!("accepted")
    };
    assert_eq!(ps[0].code, "hook_conflict");
    assert_eq!(
        ps[0].details,
        json!({"operation": "desk.sign", "fields": ["text"]})
    );
    assert_eq!(ps[0].plugins, ["@hook/chalk", "@hook/ink"]);
    for (order, text) in [
        (["@hook/ink", "@hook/chalk"], "inkchalk"),
        (["@hook/chalk", "@hook/ink"], "chalkink"),
    ] {
        let core = try_start(
            p(),
            pens(&["@hook/ink", "@hook/chalk"]),
            json!({"hook_order": {"desk.sign": order}}),
        )
        .unwrap_or_else(|p| panic!("{p:#?}"));
        assert_eq!(sign(&core)["text"], text);
    }
    // different fields need no order
    let core = try_start(p(), pens(&["@hook/ink", "@hook/tag"]), json!({}))
        .unwrap_or_else(|p| panic!("{p:#?}"));
    assert_eq!(sign(&core), json!({"text": "ink", "tag": "tag"}));
    // an order that leaves one of them out settles nothing
    assert!(try_start(
        p(),
        pens(&["@hook/ink", "@hook/chalk"]),
        json!({"hook_order": {"desk.sign": ["@hook/ink"]}})
    )
    .is_err());
}
