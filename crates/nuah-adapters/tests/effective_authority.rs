// SPDX-License-Identifier: Apache-2.0
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};

struct Fixture {
    after: Arc<Mutex<Vec<Value>>>,
    extra_stage: bool,
}

impl Plugin for Fixture {
    fn manifest(&self) -> Manifest {
        let input = json!({"type":"object","required":["target","mode"],"properties":{
            "target":{"type":"string"},"mode":{"type":"string"}},"additionalProperties":false});
        serde_json::from_value(json!({
            "id":"@test/effective","version":"1.0.0","namespaces":["effective"],
            "resources":["effective.target"],"permissions":{"effective.use":{"default":["member"]}},
            "data":{"schema":{"version":1,"collections":{"effective.targets":{"type":"object"}}}},
            "operations":{
                "effective.apply":{"kind":"command","resource":{"type":"effective.target","id":"target"},"permission":"effective.use","input":input},
                "effective.send":{"kind":"outbound","resource":{"type":"effective.target","id":"target"},"permission":"effective.use","input":input},
                "effective.count":{"kind":"query","input":{"type":"object"}},
                "effective.revoke":{"kind":"command","input":{"type":"object"}}
            },
            "hooks":[
                {"stage":"before","handler":"effective.before","on":"effective.*"},
                {"stage":"around","handler":"effective.wrap","on":"effective.apply"},
                {"stage":"after","handler":"effective.after","on":"effective.apply"}
            ]
        })).unwrap()
    }

    fn init_data(&self, tx: &mut Tx) -> Result<()> {
        for (id, granted) in [("first", true), ("second", true), ("closed", false)] {
            tx.put(
                "effective.targets",
                id,
                json!({"granted":granted,"writes":0}),
                Expect::Absent,
            )?;
        }
        Ok(())
    }

    fn bind(&self, b: &mut Bindings) {
        b.resource("effective.target", |db, _, id| {
            Ok(db
                .get("effective.targets", id)?
                .filter(|d| d.body["granted"] == true)
                .map(|_| vec!["effective.use".into()]))
        });
        b.before("effective.before", |_, _, i| {
            if i["mode"] == "before_denied" {
                i["target"] = json!("closed");
            }
            Ok(())
        });
        if self.extra_stage {
            b.after("effective.before", |_, _, _, _| Ok(()));
        }
        b.around("effective.wrap", |tx, _, mut i, next| {
            match i["mode"].as_str() {
                Some("change") => i["target"] = json!("second"),
                Some("around_denied") => i["target"] = json!("closed"),
                Some("malformed") => i["target"] = json!([]),
                Some("short") => return Ok(json!({"short":true})),
                _ => {}
            }
            next(tx, i).or_else(|_| Ok(json!({"recovered":true})))
        });
        let after = self.after.clone();
        b.after("effective.after", move |_, _, i, _| {
            after.lock().unwrap().push(i.clone());
            Ok(())
        });
        b.op("effective.apply", |tx, i| {
            let id = i["target"].as_str().unwrap();
            let d = tx.get("effective.targets", id)?.unwrap();
            let writes = d.body["writes"].as_u64().unwrap() + 1;
            tx.put(
                "effective.targets",
                id,
                json!({"granted":true,"writes":writes}),
                Expect::Rev(d.rev),
            )?;
            match i["mode"].as_str() {
                Some("fail") => Err(Error::internal("fixture failure")),
                Some("deny") => Err(Error::denied("fixture must deny")),
                _ => Ok(json!({"target":id,"writes":writes})),
            }
        });
        b.op("effective.count", |tx, _| {
            Ok(
                json!({"first":tx.get("effective.targets","first")?.unwrap().body["writes"],
                "second":tx.get("effective.targets","second")?.unwrap().body["writes"],
                "closed":tx.get("effective.targets","closed")?.unwrap().body["writes"]}),
            )
        });
        b.op("effective.revoke", |tx, _| {
            let d = tx.get("effective.targets", "second")?.unwrap();
            tx.put(
                "effective.targets",
                "second",
                json!({"granted":false,"writes":d.body["writes"]}),
                Expect::Rev(d.rev),
            )?;
            Ok(json!({}))
        });
        b.outbound("effective.send", |_, _| Ok(json!({"sent":true})));
    }
}

struct Caller;
impl Plugin for Caller {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(
            json!({"id":"@test/caller","version":"1","namespaces":["caller"],
                "requires":{"capabilities":["call:@test/effective:effective.apply"]},
                "operations":{"caller.apply":{"kind":"command"},"caller.revoke":{"kind":"command"}}
            }),
        )
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("caller.apply", |tx, i| tx.call("effective.apply", i));
        b.op("caller.revoke", |tx, i| tx.call("effective.revoke", i));
    }
}

fn distribution(extra_stage: bool) -> (Distribution, Arc<Mutex<Vec<Value>>>) {
    let after = Arc::new(Mutex::new(vec![]));
    let plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterMemory),
        Arc::new(AuthLocal),
        Arc::new(PolicyRoles),
        Arc::new(StdClock),
        Arc::new(StdIds),
        Arc::new(Fixture {
            after: after.clone(),
            extra_stage,
        }),
        Arc::new(Caller),
    ];
    let mut profile = Profile {
        name: "authority".into(),
        enabled: plugins.iter().map(|p| p.manifest().id).collect(),
        ..Default::default()
    };
    profile.grants.insert(
        "@test/caller".into(),
        vec!["call:@test/effective:effective.apply".into()],
    );
    (
        Distribution {
            name: "authority".into(),
            catalog: Catalog(plugins),
            profile,
        },
        after,
    )
}

fn member() -> Identity {
    Identity::new("member", "Member", &["member"])
}

fn input(mode: &str) -> Value {
    json!({"target":"first","mode":mode})
}

#[test]
fn validation_and_authority_follow_changes_and_actual_after_input() {
    let (dist, after) = distribution(false);
    let core = Core::start(&dist).unwrap();
    for (mode, category) in [
        ("before_denied", Category::NotFound),
        ("around_denied", Category::NotFound),
        ("malformed", Category::Invalid),
    ] {
        assert_eq!(
            core.call_as(&member(), "effective.apply", input(mode), None)
                .unwrap_err()
                .category,
            category
        );
    }
    assert_eq!(
        core.call_as(&member(), "effective.send", input("before_denied"), None)
            .unwrap_err()
            .category,
        Category::NotFound
    );
    assert!(after.lock().unwrap().is_empty());
    assert_eq!(
        core.call_as(&member(), "effective.count", json!({}), None)
            .unwrap()
            .output,
        json!({"first":0,"second":0,"closed":0})
    );

    let first = core
        .call_as(&member(), "effective.apply", input("change"), Some("same"))
        .unwrap();
    let replay = core
        .call_as(&member(), "effective.apply", input("change"), Some("same"))
        .unwrap();
    assert!(replay.replayed);
    assert_eq!(first.output, replay.output);
    assert_eq!(
        *after.lock().unwrap(),
        [json!({"target":"second","mode":"change"})]
    );
    core.call_as(&member(), "effective.revoke", json!({}), None)
        .unwrap();
    assert_eq!(
        core.call_as(&member(), "effective.apply", input("change"), Some("same"))
            .unwrap_err()
            .category,
        Category::NotFound
    );
    assert_eq!(
        core.call_as(&member(), "effective.count", json!({}), None)
            .unwrap()
            .output["second"],
        1
    );
}

#[test]
fn recoverable_errors_roll_back_and_mandatory_denials_do_not_recover() {
    let (dist, after) = distribution(false);
    let core = Core::start(&dist).unwrap();
    assert_eq!(
        core.call_as(&member(), "effective.apply", input("short"), None)
            .unwrap()
            .output,
        json!({"short":true})
    );
    assert_eq!(
        core.call_as(&member(), "effective.apply", input("fail"), None)
            .unwrap()
            .output,
        json!({"recovered":true})
    );
    assert_eq!(
        core.call_as(&member(), "effective.apply", input("deny"), None)
            .unwrap_err()
            .category,
        Category::Denied
    );
    assert!(after.lock().unwrap().is_empty());
    assert_eq!(
        core.call_as(&member(), "effective.count", json!({}), None)
            .unwrap()
            .output["first"],
        0
    );

    let viewer = Identity::new("viewer", "Viewer", &["viewer"]);
    assert_eq!(
        core.call_as(&viewer, "caller.apply", input("change"), None)
            .unwrap_err()
            .category,
        Category::Denied
    );
    assert_eq!(
        core.call_as(&member(), "caller.revoke", json!({}), None)
            .unwrap_err()
            .category,
        Category::Denied
    );
    assert_eq!(
        core.call_as(&member(), "caller.apply", input("change"), None)
            .unwrap()
            .output["target"],
        "second"
    );
}

#[test]
fn a_before_declaration_does_not_cover_an_extra_after_binding() {
    let (dist, _) = distribution(true);
    assert!(Core::check(&dist)
        .iter()
        .any(|p| p.code == "extra_handler" && p.message.contains("After hook effective.before")));
}
