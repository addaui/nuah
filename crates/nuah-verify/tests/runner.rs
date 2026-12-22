// SPDX-License-Identifier: Apache-2.0
//! The runner itself: it must find a wrong Host, and never call something proven that is not.

use nuah_kernel::Problem;
use nuah_verify::*;
use serde_json::{json, Value};
use std::path::Path;

/// A Host that gives the answers it was told to give.
struct Says(
    fn(&str, Value) -> std::result::Result<Reply, Refusal>,
    Vec<&'static str>,
);
impl Host for Says {
    fn about(&self) -> About {
        About {
            name: "says".into(),
            version: "1".into(),
            guarantees: self.1.iter().map(|s| s.to_string()).collect(),
            gaps: vec![],
        }
    }
    fn start(&self, s: &Setup) -> std::result::Result<Box<dyn Running>, NoStart> {
        match s.name {
            "broken" => Err(NoStart::Refused(vec![Problem {
                code: "odd".into(),
                plugins: vec!["@t/x".into()],
                message: "no".into(),
                details: Value::Null,
            }])),
            "gone" => Err(NoStart::Unavailable("no such computer".into())),
            _ => Ok(Box::new(Up(self.0))),
        }
    }
}
struct Up(fn(&str, Value) -> std::result::Result<Reply, Refusal>);
impl Running for Up {
    fn call(&self, c: &Call) -> std::result::Result<std::result::Result<Reply, Refusal>, String> {
        if c.op == "lost" {
            return Err("the line went dead".into());
        }
        Ok((self.0)(c.op, c.input.clone()))
    }
}
fn echo(op: &str, i: Value) -> std::result::Result<Reply, Refusal> {
    match op {
        "no" => Err(Refusal {
            category: nuah_kernel::Category::Denied,
            reason: Some("t.no".into()),
            message: "no".into(),
        }),
        _ => Ok(Reply {
            output: i,
            replayed: false,
        }),
    }
}
fn check(scenario: Value) -> Outcome {
    let suite = json!({"verify": 1, "name": "t", "people": {"ada": []}, "compositions": {"c": {}, "broken": {}, "gone": {}}, "scenarios": [scenario]});
    run(
        &Suite::parse("t.json", &suite.to_string(), Path::new(".")).unwrap(),
        &Says(echo, vec!["a@1"]),
    )
    .results
    .remove(0)
}
fn step(s: Value) -> Outcome {
    check(json!({"id": "s", "rule": "TEST-01", "promise": "p", "in": "c", "steps": [s]}))
}

#[test]
fn it_compares_with_what_was_written_down() {
    use Status::*;
    for (s, want) in [
        (
            json!({"call": "x", "input": {"a": 1}, "expect": {"output": {"a": 1}}}),
            Passed,
        ),
        (
            json!({"call": "x", "input": {"a": 1, "b": 2}, "expect": {"output": {"a": 1}}}),
            Failed,
        ),
        (
            json!({"call": "x", "input": {"a": 1, "b": 2}, "expect": {"has": {"a": 1}}}),
            Passed,
        ),
        (
            json!({"call": "x", "input": {"a": 1}, "expect": {"has": {"b": 1}}}),
            Failed,
        ),
        (
            json!({"call": "x", "expect": {"refused": "denied"}}),
            Failed,
        ),
        (
            json!({"call": "no", "expect": {"refused": "denied"}}),
            Passed,
        ),
        (
            json!({"call": "no", "expect": {"refused": "denied", "reason": "t.no"}}),
            Passed,
        ),
        (
            json!({"call": "no", "expect": {"refused": "denied", "reason": "t.other"}}),
            Failed,
        ),
        (
            json!({"call": "no", "expect": {"refused": "conflict"}}),
            Failed,
        ),
        (json!({"call": "no", "expect": {"has": {}}}), Failed),
        (
            json!({"call": "x", "expect": {"has": {}, "replayed": true}}),
            Failed,
        ),
        // a Host that stops answering did not refuse
        (
            json!({"call": "lost", "expect": {"refused": "internal"}}),
            Failed,
        ),
    ] {
        let got = step(s.clone());
        assert_eq!(got.status, want, "{s}: {}", got.detail);
    }
}

#[test]
fn a_forbidden_effect_fails_the_scenario() {
    let got = check(
        json!({"id": "s", "rule": "TEST-01", "promise": "p", "in": "c",
        "steps": [{"call": "x", "input": {"a": 7}, "expect": {"has": {}}, "keep": {"seven": "/a"}}],
        "forbidden": [{"call": "x", "input": {"b": {"$kept": "seven"}}, "expect": {"output": {"b": 8}}}]}),
    );
    assert_eq!(got.status, Status::Failed);
    assert!(
        got.detail.contains("forbidden") && got.detail.contains('7'),
        "{}",
        got.detail
    );
}

#[test]
fn what_was_not_shown_is_never_a_pass() {
    use Status::*;
    let s = |extra: Value| {
        let mut b = json!({"id": "s", "rule": "TEST-01", "promise": "p", "in": "c", "steps": [{"call": "x", "expect": {"has": {}}}]});
        b.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        check(b)
    };
    assert_eq!(s(json!({"needs": ["b@1"]})).status, Unsupported);
    assert_eq!(s(json!({"needs": ["a@1"]})).status, Passed);
    assert_eq!(s(json!({"in": "gone"})).status, Unavailable);
    assert_eq!(s(json!({"in": "broken"})).status, Failed);
    assert_eq!(s(json!({"skip": "not today"})).status, Skipped);
    let refusal = |r: Value, c: &str| {
        check(json!({"id": "s", "rule": "TEST-01", "promise": "p", "in": c, "refused_start": r}))
    };
    assert_eq!(refusal(json!({"code": "odd"}), "broken").status, Passed);
    assert_eq!(refusal(json!({"code": "even"}), "broken").status, Failed);
    assert_eq!(
        refusal(json!({"code": "odd", "plugin": "@t/y"}), "broken").status,
        Failed
    );
    assert_eq!(refusal(json!({"code": "odd"}), "c").status, Failed);
    // one that is not a pass keeps the whole from being one, unless it was said not to matter
    for (extra, whole) in [(json!({}), false), (json!({"optional": true}), true)] {
        let mut b = json!({"id": "s", "rule": "TEST-01", "promise": "p", "in": "gone", "steps": [{"call": "x", "expect": {"has": {}}}]});
        b.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        let ok = json!({"id": "ok", "rule": "TEST-01", "promise": "p", "in": "c", "steps": [{"call": "x", "expect": {"has": {}}}]});
        let suite = json!({"verify": 1, "name": "t", "compositions": {"c": {}, "gone": {}}, "scenarios": [b, ok]});
        let r = run(
            &Suite::parse("t.json", &suite.to_string(), Path::new(".")).unwrap(),
            &Says(echo, vec![]),
        );
        assert_eq!(r.passed(), whole);
    }
}

#[test]
fn a_suite_that_could_not_show_anything_is_refused() {
    let base = json!({"verify": 1, "name": "t", "people": {"ada": []}, "compositions": {"c": {}}, "scenarios": [
        {"id": "s", "rule": "TEST-01", "promise": "p", "in": "c", "steps": [{"as": "ada", "call": "x", "expect": {"has": {}}}]}]});
    let refused = |at: &str, v: Value| {
        let mut s = base.clone();
        *s.pointer_mut(at).unwrap() = v;
        Suite::parse("t.json", &s.to_string(), Path::new("."))
            .err()
            .unwrap_or_else(|| panic!("{at} was accepted"))
    };
    Suite::parse("t.json", &base.to_string(), Path::new(".")).unwrap();
    assert!(refused("/scenarios", json!([])).contains("no scenario"));
    assert!(refused("/verify", json!(2)).contains("format 2"));
    assert!(refused("/scenarios/0/steps", json!([])).contains("shows nothing"));
    assert!(refused("/scenarios/0/in", json!("d")).contains("composition d"));
    assert!(refused("/scenarios/0/steps/0/as", json!("eve")).contains("eve"));
    assert!(refused("/scenarios/0/steps/0/expect", json!({})).contains("expect"));
    assert!(refused(
        "/scenarios/0/steps/0/expect",
        json!({"output": {}, "refused": "denied"})
    )
    .contains("expect"));
    assert!(refused(
        "/scenarios/0/steps/0",
        json!({"call": "x", "input": {"$kept": "y"}, "expect": {"has": {}}})
    )
    .contains("y"));
    let twice = json!([base["scenarios"][0], base["scenarios"][0]]);
    assert!(refused("/scenarios", twice).contains("twice"));
}

#[test]
fn evidence_counts_only_for_what_it_was_made_with() {
    let text = json!({"verify": 1, "name": "t", "compositions": {"c": {}}, "scenarios": [{"id": "s", "rule": "TEST-01", "promise": "p", "in": "c", "steps": [{"call": "x", "expect": {"has": {}}}]}]});
    let suite = Suite::parse("t.json", &text.to_string(), Path::new(".")).unwrap();
    let r = run(&suite, &Says(echo, vec![]));
    assert!(r.passed());
    let back: Report = serde_json::from_value(serde_json::to_value(&r).unwrap()).unwrap();
    assert!(back.stale(&suite, &r.artifacts).is_empty());
    let mut other = text.clone();
    other["scenarios"][0]["promise"] = json!("another");
    let other = Suite::parse("t.json", &other.to_string(), Path::new(".")).unwrap();
    assert!(back.stale(&other, &r.artifacts)[0].contains("cases"));
    let more = [("x".to_string(), "sha256:1".to_string())].into();
    assert!(back.stale(&suite, &more)[0].contains("x"));
}
