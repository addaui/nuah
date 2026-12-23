// SPDX-License-Identifier: Apache-2.0
//! Trying a change out (FACE-03, TEST-02; ADR 0354 to 0358). This file is also the small product that is tried out: a simulation starts the
//! program again inside a boundary, where nothing of this test can be seen.

use nuah_adapters::*;
use nuah_kernel::*;
use nuah_shell::admin::{self, Admin, At, Wanted};
use nuah_shell::edit::{write_profile, ProfileStore};
use nuah_shell::simulate::Level;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Letters that are kept, counted by a Listener, and sent by a service outside.
struct Letters;
impl Plugin for Letters {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": "@t/letters", "version": "1.0.0", "namespaces": ["letters"],
            "requires": {"capabilities": ["emit", "net"], "ports": ["db", "net"]},
            "settings_schema": {"properties": {"key": {"type": "string", "x-secret": true, "x-tier": "operator", "x-apply": "restart"}, "sender": {"type": "string", "x-tier": "operator", "x-apply": "restart"}}},
            "data": {"schema": {"version": 1, "collections": {"letters.items": {"type": "object", "properties": {"text": {"type": "string"}}}, "letters.seen": {"type": "object", "properties": {}}}}},
            "permissions": {"letters.use": {"default": ["member"]}, "letters.restore": {"default": ["admin"]}},
            "events": {"letters.written": {"data": {"type": "object"}}},
            "listeners": [{"id": "letters.count", "on": ["letters.written"], "handler": "letters.count"}],
            "operations": {
                "letters.write": {"kind": "command", "permission": "letters.use", "input": {"type": "object", "required": ["text"], "properties": {"text": {"type": "string"}}}},
                "letters.count": {"kind": "query", "permission": "letters.use"},
                "letters.restore": {"kind": "command", "permission": "letters.restore"},
                "letters.send": {"kind": "outbound", "permission": "letters.use"},
                "letters.look": {"kind": "query", "permission": "letters.use"}}}))
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("letters.write", |tx, i| {
            tx.create("letters.items", i)?;
            let to = Audience::subject(&tx.who().subject.clone());
            tx.emit("letters.written", to, json!({}))?;
            Ok(json!({}))
        });
        b.op("letters.count", |tx, _| {
            Ok(json!({"n": tx.count("letters.items", &[])?, "seen": tx.count("letters.seen", &[])?}))
        });
        b.listener("letters.count", |tx, _| {
            tx.create("letters.seen", json!({})).map(|_| ())
        });
        b.op("letters.restore", |_, _| Ok(json!({})));
        b.outbound("letters.send", |cx, _| {
            let r = cx
                .net()?
                .fetch(&NetRequest::get("https://post.example/send?pin=1234"))?;
            Ok(json!({"status": r.status, "said": String::from_utf8_lossy(&r.body)}))
        });
        // what code can reach that does not ask the Host
        b.op("letters.look", |tx, _| {
            let home = std::env::var("HOME").is_ok() || std::env::vars().any(|(k, _)| k.contains("NUAH"));
            Ok(json!({"key": tx.settings()["key"], "sender": tx.settings()["sender"], "environment": home,
                "files": Path::new("/home").exists() || Path::new("/etc/passwd").exists(),
                "network": std::net::TcpStream::connect("127.0.0.1:1").map(|_| "open".into()).unwrap_or_else(|e| e.kind().to_string()),
                "interfaces": std::fs::read_to_string("/proc/net/dev").unwrap_or_default().lines().count() - 2}))
        });
    }
}

struct Small;
impl nuah_shell::Product for Small {
    fn name(&self) -> &str {
        "small"
    }
    fn catalog(&self) -> Catalog {
        Catalog(vec![
            Arc::new(AdapterSqlite),
            Arc::new(AuthLocal),
            Arc::new(PolicyRoles),
            Arc::new(StdClock),
            Arc::new(StdIds),
            Arc::new(NoWeb),
            Arc::new(Letters),
        ])
    }
    fn starting_point(&self, _: &Path) -> Profile {
        Profile::default()
    }
}
/// The instance's own way outside. A simulation must never ask it for anything.
struct NoWeb;
impl Plugin for NoWeb {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": "@t/web", "version": "1.0.0", "fills": "net"})).unwrap()
    }
    fn fill(&self, _: &Value) -> Result<Option<PortImpl>> {
        panic!("the instance's own network was asked for")
    }
}

const CASES: &str = r#"
verify: 1
name: letters
people: {ann: [member], root: [admin]}
compositions: {instance: {}}
outside:
  - {method: GET, url: "https://post.example/send?pin=1234", is: fake, reviewed: "by the test, 22 Dec 2026", status: 202, body: "taken"}
scenarios:
  - id: writing
    rule: TEST-01
    promise: a letter is kept and counted
    in: instance
    steps:
      - {as: ann, call: letters.write, input: {text: hello}, expect: {output: {}}}
      - {as: ann, call: letters.count, expect: {output: {n: 1, seen: 1}}}
  - id: restoring
    rule: BUILD-04
    promise: only an administrator restores
    in: instance
    steps:
      - {as: root, call: letters.restore, expect: {output: {}}}
    forbidden:
      - {as: ann, call: letters.restore, expect: {refused: denied}}
  - id: sending
    rule: TEST-02
    promise: a letter is handed over
    in: instance
    steps:
      - {as: ann, call: letters.send, expect: {output: {status: 202, said: taken}}}
  - id: looking
    rule: TEST-02
    promise: code that does not ask reaches nothing, and gets no secret
    in: instance
    steps:
      - {as: ann, call: letters.look, expect: {has: {key: made-up, sender: Ann, environment: false, files: false, network: connection refused, interfaces: 1}}}
"#;

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn everything(d: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = vec![];
    for e in std::fs::read_dir(d).unwrap().flatten() {
        match e.path() {
            p if p.is_dir() => out.extend(everything(&p)),
            p => out.push((p.clone(), std::fs::read(p).unwrap())),
        }
    }
    out.sort();
    out
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("simulate-inside") {
        nuah_shell::run(Small);
    }
    if let Err(e) = nuah_worker::Boundary::check() {
        assert!(!cfg!(target_os = "linux"), "{e}");
        println!("NOT TRIED: {e}\n\ntest result: ok. 0 passed; 0 failed; 6 ignored; 0 measured; 0 filtered out");
        return;
    }
    let d = Dir(std::env::temp_dir().join(format!("nuah-simulate-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&d.0);
    std::fs::create_dir_all(&d.0).unwrap();
    let mut p = Profile {
        name: "small".into(),
        ..Default::default()
    };
    p.enabled = nuah_shell::Product::catalog(&Small)
        .0
        .iter()
        .map(|p| p.manifest().id)
        .collect();
    p.settings.insert(
        "@nuah/db-sqlite".into(),
        json!({"path": d.0.join("live.db")}),
    );
    p.settings.insert(
        "@t/letters".into(),
        json!({"key": "a real secret", "sender": "Ann"}),
    );
    p.grants
        .insert("@t/letters".into(), vec!["emit".into(), "net".into()]);
    let file = d.0.join("nuah.json");
    write_profile(&file, &p).unwrap();
    let store = ProfileStore::new(
        "small",
        nuah_shell::Product::catalog(&Small),
        Profile::default(),
        file.clone(),
    );
    let cases = d.0.join("cases.yaml");
    std::fs::write(&cases, CASES).unwrap();
    let at = || At::default();
    let to = |f: &dyn Fn(&mut Profile)| {
        let mut q = p.clone();
        f(&mut q);
        let draft =
            d.0.join(format!("{}.json", nuah_kernel::Ids::new_id(&RandomIds)));
        write_profile(&draft, &q).unwrap();
        Wanted {
            file: Some(draft),
            base: Some(store.base().unwrap()),
            ..Default::default()
        }
    };
    let simulate = |wanted: Wanted, level| {
        admin::run(
            &store,
            Admin::Simulate {
                wanted,
                cases: cases.clone(),
                level,
                at: at(),
            },
        )
    };
    let is = |v: &Value| -> Vec<String> {
        let all = v["scenarios"].as_array().unwrap_or_else(|| panic!("{v:#}"));
        all.iter()
            .map(|s| s["is"].as_str().unwrap().into())
            .collect()
    };

    // a harmless change: everything holds on both sides, and nothing of the instance was touched
    let harmless = to(&|q| q.name = "renamed".into());
    let before = everything(&d.0);
    let (v, code) = simulate(harmless.clone(), Level::Simulated);
    assert_eq!((code, &v["passed"]), (0, &json!(true)), "{v:#}");
    assert_eq!(is(&v), ["holds"; 4], "{v:#}");
    let new: Vec<_> = everything(&d.0)
        .into_iter()
        .filter(|f| !before.contains(f))
        .map(|f| f.0)
        .collect();
    assert_eq!(new.len(), 1, "only the report is new: {new:?}");
    assert!(new[0].ends_with("simulation.json"));
    assert!(!v.to_string().contains("a real secret"));
    // it does not pretend to be more than it is
    assert_eq!(
        (
            &v["level"],
            &v["evidence"]["observed"],
            &v["evidence"]["rehearsed"]
        ),
        (&json!("simulated"), &json!("unknown"), &json!(null))
    );
    // what went outside is told without what was private in the address
    assert_eq!(
        v["outside"]["with_the_change"],
        json!([{"during": "letters.send", "method": "GET", "to": "https://post.example", "was": "fake"}])
    );
    println!("test a_change_is_tried_without_touching_the_instance ... ok");

    // the Console asks for the same, with the cases as text, and hears the same
    let root = Identity::new("root", "Root", &["admin"]);
    let mut q = serde_json::to_value(&p).unwrap();
    q["name"] = json!("renamed");
    let change = json!({"profile": q, "base": store.base().unwrap()});
    let seen = ShellServices::simulate(&store, &change, CASES, &root).unwrap();
    assert_eq!(
        (is(&seen), &seen["cases"]),
        (is(&v), &v["cases"]),
        "{seen:#}"
    );
    let odd = ShellServices::simulate(&store, &change, "verify: 1\nname: [", &root).unwrap_err();
    assert_eq!(odd.category, Category::Invalid, "{odd:?}");
    // one at a time: each takes two processes and a good part of the computer
    let all: Vec<_> = std::thread::scope(|s| {
        let go = || ShellServices::simulate(&store, &change, CASES, &root);
        let started: Vec<_> = (0..3).map(|_| s.spawn(go)).collect();
        started.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let busy = |r: &Result<Value>| {
        r.as_ref()
            .is_err_and(|e| e.reason.as_deref() == Some("simulation.busy"))
    };
    assert_eq!(
        (
            all.iter().filter(|r| r.is_ok()).count(),
            all.iter().filter(|r| busy(r)).count()
        ),
        (1, 2),
        "{all:?}"
    );
    println!("test the_console_can_ask_for_it_too ... ok");

    // writing still works, but what must not be possible is
    let looser = to(&|q| {
        q.permissions.insert(
            "letters.restore".into(),
            vec!["admin".into(), "member".into()],
        );
    });
    let (v, code) = simulate(looser, Level::Simulated);
    assert_eq!((code, &v["passed"]), (admin::PROBLEMS, &json!(false)));
    assert_eq!(is(&v), ["holds", "regression", "holds", "holds"], "{v:#}");
    println!("test a_right_that_became_too_wide_is_a_regression ... ok");

    // without a reviewed answer the door stays closed, on both sides
    std::fs::write(&cases, CASES.replace("pin=1234\", is", "pin=9\", is")).unwrap();
    let (v, _) = simulate(harmless.clone(), Level::Simulated);
    assert_eq!(is(&v), ["holds", "holds", "fails", "holds"], "{v:#}");
    assert_eq!(v["outside"]["with_the_change"][0]["was"], "blocked");
    std::fs::write(&cases, CASES).unwrap();
    println!("test nothing_outside_is_reached ... ok");

    // what this Host cannot do it does not do halfway
    for level in [Level::Shadow, Level::Sandbox] {
        let (v, _) = simulate(harmless.clone(), level);
        assert_eq!(v["error"]["reason"], "simulation.unsupported", "{v}");
    }
    println!("test an_unsupported_level_is_refused ... ok");

    // an instance can ask for it: the reviewed cases, on this very change, with a good end
    let (v, _) = simulate(harmless.clone(), Level::Simulated);
    let mut asks = p.clone();
    asks.changes.simulated_with = Some(v["cases"].as_str().unwrap().into());
    write_profile(&file, &asks).unwrap();
    let wanted = to(&|q| {
        q.changes = asks.changes.clone();
        q.name = "renamed".into();
    });
    let plan = |w: &Wanted| {
        admin::run(
            &store,
            Admin::Plan {
                wanted: w.clone(),
                at: at(),
            },
        )
        .0
    };
    let codes = |v: &Value| -> Vec<Value> {
        v["problems"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["code"].clone())
            .collect()
    };
    assert_eq!(codes(&plan(&wanted)), [json!("simulation_missing")]);
    std::fs::write(&cases, CASES.replace("name: letters", "name: others")).unwrap();
    simulate(wanted.clone(), Level::Simulated);
    assert_eq!(
        codes(&plan(&wanted)),
        [json!("simulation_missing")],
        "other cases do not count"
    );
    std::fs::write(&cases, CASES).unwrap();
    simulate(wanted.clone(), Level::Simulated);
    let v = plan(&wanted);
    assert_eq!(
        (codes(&v).len(), &v["simulation"]["passed"]),
        (0, &json!(true)),
        "{v:#}"
    );
    let another = to(&|q| {
        q.changes = asks.changes.clone();
        q.name = "another".into();
    });
    assert_eq!(
        codes(&plan(&another)),
        [json!("simulation_missing")],
        "it was of another change"
    );
    let who = nuah_shell::ledger::Actor::operator();
    let mut candidate = asks.clone();
    candidate.name = "renamed".into();
    let change = nuah_shell::change::Change::Profile {
        profile: Box::new(candidate),
        base: Some(store.base().unwrap()),
        first_account: None,
    };
    store.propose(&change, &who).unwrap();
    store
        .simulate(&change, &cases, Level::Simulated, &who)
        .unwrap();
    let ready = store.propose(&change, &who).unwrap();
    let id = ready["plan"].as_str().unwrap();
    store.approve_plan(id, &who).unwrap();
    simulate(another, Level::Simulated);
    assert_eq!(
        store.apply_plan(id, &who).unwrap_err().reason.as_deref(),
        Some("change.stale")
    );
    println!("test an_instance_can_ask_for_a_simulation ... ok");
    println!("\ntest result: ok. 6 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out");
}
