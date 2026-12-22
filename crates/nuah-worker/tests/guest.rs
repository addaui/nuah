// SPDX-License-Identifier: Apache-2.0
//! Plugins in processes of their own: what a good one can do, what a bad one cannot, and when the Host refuses to start one at all.
#![cfg(target_os = "linux")]

use nuah_adapters::*;
use nuah_kernel::*;
use nuah_worker::{Boundary, Guest, Runtimes};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn packages() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/packages")
}
/// Whether this computer can isolate anything and has what the guests are written in. Not being able to is never a pass: it is said,
/// and with `NUAH_REQUIRE_ISOLATION` set it fails.
fn able() -> bool {
    let why = Boundary::check().err().or_else(|| {
        let r = Runtimes::installed();
        ["node", "python"]
            .iter()
            .find(|n| r.get(n).is_none())
            .map(|n| format!("{n} is not installed"))
    });
    if let Some(why) = why {
        assert!(std::env::var("NUAH_REQUIRE_ISOLATION").is_err(), "{why}");
        eprintln!("NOT TESTED: {why}");
        return false;
    }
    true
}
fn open(name: &str) -> Arc<dyn Plugin> {
    Arc::new(Guest::open(&packages().join(name), &Runtimes::installed()).unwrap())
}
fn dist(names: &[&str], grants: &[(&str, &[&str])]) -> Distribution {
    let mut plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterMemory),
        Arc::new(AuthLocal),
        Arc::new(PolicyRoles),
        Arc::new(StdClock),
        Arc::new(StdIds),
    ];
    plugins.extend(names.iter().map(|n| open(n)));
    Distribution {
        name: "proof".into(),
        profile: Profile {
            name: "proof".into(),
            enabled: plugins.iter().map(|p| p.manifest().id).collect(),
            grants: grants
                .iter()
                .map(|(p, g)| (p.to_string(), g.iter().map(|g| g.to_string()).collect()))
                .collect(),
            ..Default::default()
        },
        catalog: Catalog(plugins),
    }
}
const SHELF: (&str, &[&str]) = ("@proof/shelf", &["emit"]);
const GREETER: (&str, &[&str]) = ("@proof/greeter", &["call:@proof/shelf:shelf.list"]);
fn person(name: &str) -> Identity {
    Identity::new(name, name, &["member"])
}
fn ask(core: &Core, who: &str, op: &str, input: Value) -> Result<Value> {
    core.call_as(&person(who), op, input, None)
        .map(|r| r.output)
}

#[test]
fn guests_in_two_languages_work_with_data_events_and_each_other() {
    if !able() {
        return;
    }
    let core = Core::start(&dist(&["shelf", "greeter"], &[SHELF, GREETER])).unwrap();
    let book = ask(
        &core,
        "ada",
        "shelf.add",
        json!({"title": "Emma", "pages": 400}),
    )
    .unwrap();
    ask(
        &core,
        "bob",
        "shelf.add",
        json!({"title": "Ulysses", "pages": 700}),
    )
    .unwrap();
    assert_eq!(
        ask(&core, "ada", "shelf.list", json!({})).unwrap(),
        json!({"titles": ["Emma"]})
    );
    let one = json!({"id": book["id"]});
    assert_eq!(
        ask(&core, "ada", "shelf.get", one.clone()).unwrap()["pages"],
        400
    );
    assert_eq!(
        ask(&core, "bob", "shelf.get", one).unwrap_err().category,
        Category::NotFound
    );
    assert_eq!(
        ask(&core, "ada", "greeter.hello", json!({"name": "Ada"})).unwrap(),
        json!({"text": "Hello, Ada! You keep 1 books.", "who": "ada"})
    );
}

#[test]
fn what_a_guest_wrote_is_gone_when_it_fails() {
    if !able() {
        return;
    }
    let core = Core::start(&dist(&["shelf"], &[SHELF])).unwrap();
    let e = ask(
        &core,
        "ada",
        "shelf.add",
        json!({"title": "Lost", "pages": 1, "then_fail": true}),
    )
    .unwrap_err();
    assert_eq!(
        (e.category, e.reason.as_deref()),
        (Category::Conflict, Some("shelf.asked_to_fail"))
    );
    assert_eq!(
        ask(&core, "ada", "shelf.list", json!({})).unwrap(),
        json!({"titles": []})
    );
}

#[test]
fn a_guest_has_only_the_rights_it_was_granted() {
    if !able() {
        return;
    }
    // without the grant the instance does not start, exactly as for a plugin in the program
    let problems = Core::start(&dist(&["shelf", "greeter"], &[SHELF]))
        .err()
        .unwrap();
    assert!(
        problems
            .iter()
            .any(|p| p.message.contains("call:@proof/shelf:shelf.list")),
        "{problems:?}"
    );
    let core = Core::start(&dist(&["shelf", "rude"], &[SHELF])).unwrap();
    for op in ["rude.read_books", "rude.call_books", "rude.write"] {
        ask(&core, "ada", op, json!({})).expect_err(op);
    }
}

#[test]
fn a_guest_cannot_leave_its_room() {
    if !able() {
        return;
    }
    let core = Core::start(&dist(&["shelf", "rude"], &[SHELF])).unwrap();
    let seen = ask(&core, "ada", "rude.look_around", json!({})).unwrap();
    for k in ["home", "etc", "own_files", "internet", "computer"] {
        assert!(
            seen[k].as_str().is_some_and(|s| s.starts_with("refused")),
            "{k}: {seen}"
        );
    }
    assert_eq!(seen["shell"], "ENOENT");
    assert_eq!(
        seen["interfaces"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|i| *i != "lo")
            .count(),
        0
    );
    assert!(seen["processes"].as_u64().unwrap() <= 3, "{seen}");
    let env = seen["env"].to_string();
    assert!(
        !env.contains("HOME") && !env.contains("USER") && !env.contains("PATH"),
        "{env}"
    );
    // its files are what they were
    assert!(std::fs::read_to_string(packages().join("rude/main.mjs"))
        .unwrap()
        .contains("untrusted"));
}

#[test]
fn a_guest_that_misbehaves_is_stopped_and_the_next_call_works() {
    if !able() {
        return;
    }
    let core = Core::start(&dist(&["shelf", "rude"], &[SHELF])).unwrap();
    for op in [
        "rude.spin",
        "rude.die",
        "rude.eat",
        "rude.shout",
        "rude.flood",
    ] {
        let began = Instant::now();
        let e = ask(&core, "ada", op, json!({})).expect_err(op);
        assert_eq!(e.category, Category::Internal, "{op}: {e:?}");
        assert!(
            began.elapsed() < Duration::from_secs(12),
            "{op} took {:?}",
            began.elapsed()
        );
        // the program and the other guest did not notice; the same plugin answers again
        ask(&core, "ada", "shelf.list", json!({})).unwrap();
        assert_eq!(
            ask(&core, "ada", "rude.wrong_shape", json!({}))
                .unwrap_err()
                .category,
            Category::Internal
        );
    }
    let e = ask(&core, "ada", "rude.spin", json!({})).unwrap_err();
    assert_eq!(e.reason.as_deref(), Some("kernel.timeout"));
}

#[test]
fn a_guest_cannot_speak_for_the_kernel() {
    if !able() {
        return;
    }
    let core = Core::start(&dist(&["shelf", "rude"], &[SHELF])).unwrap();
    for op in ["rude.lie", "rude.forge"] {
        let e = ask(&core, "ada", op, json!({})).unwrap_err();
        assert_eq!((e.category, e.reason), (Category::Internal, None), "{op}");
    }
}

#[test]
fn a_guest_that_calls_itself_comes_to_an_end() {
    if !able() {
        return;
    }
    let mut d = dist(&["shelf", "rude"], &[SHELF]);
    d.profile.limits.transaction.ms = Some(20_000);
    let core = Core::start(&d).unwrap();
    let e = ask(&core, "ada", "rude.call_itself", json!({})).unwrap_err();
    assert!(e.message.contains("too deeply"), "{e:?}");
}

#[test]
fn processes_end_with_the_core() {
    if !able() {
        return;
    }
    let guest = Arc::new(Guest::open(&packages().join("shelf"), &Runtimes::installed()).unwrap());
    let mut d = dist(&[], &[SHELF]);
    d.profile.enabled.push("@proof/shelf".into());
    d.catalog.0.push(guest.clone());
    let core = Core::start(&d).unwrap();
    ask(&core, "ada", "shelf.list", json!({})).unwrap();
    assert!(guest.running() >= 1);
    core.start_services().unwrap().stop();
    assert_eq!(guest.running(), 0);
}

#[test]
fn a_process_outlives_the_thread_that_asked_for_it() {
    if !able() {
        return;
    }
    let guest = Arc::new(Guest::open(&packages().join("shelf"), &Runtimes::installed()).unwrap());
    let mut d = dist(&[], &[SHELF]);
    d.profile.enabled.push("@proof/shelf".into());
    d.catalog.0.push(guest.clone());
    let core = std::thread::spawn(move || Core::start(&d).unwrap())
        .join()
        .unwrap();
    std::thread::sleep(Duration::from_millis(200));
    ask(&core, "ada", "shelf.list", json!({})).unwrap();
    assert_eq!(guest.running(), 1);
}

fn copy(name: &str, to: &str, change: impl Fn(&mut Value, &mut Value)) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nuah-guest-{}-{to}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let from = packages().join(name);
    std::fs::copy(from.join("main.mjs"), dir.join("main.mjs")).unwrap();
    let read = |f: &str| {
        serde_json::from_str::<Value>(&std::fs::read_to_string(from.join(f)).unwrap()).unwrap()
    };
    let (mut plugin, mut worker) = (read("plugin.json"), read("worker.json"));
    change(&mut plugin, &mut worker);
    std::fs::write(dir.join("plugin.json"), plugin.to_string()).unwrap();
    std::fs::write(dir.join("worker.json"), worker.to_string()).unwrap();
    dir
}

#[test]
fn reading_a_package_runs_nothing_and_refuses_what_it_does_not_understand() {
    let r = Runtimes::installed();
    let refused = |dir: &Path| Guest::open(dir, &r).err().expect("refused");
    let bad = copy("shelf", "keys", |_, w| w["extra"] = json!(1));
    assert!(refused(&bad).contains("extra"));
    let bad = copy("shelf", "protocol", |_, w| w["protocol"] = json!(9));
    assert!(refused(&bad).contains("protocol 9"));
    let bad = copy("shelf", "entry", |_, w| {
        w["entry"] = json!("../../etc/passwd")
    });
    assert!(refused(&bad).contains("inside the package"));
    let bad = copy("shelf", "native", |p, _| p["runtime"] = json!("native"));
    assert!(refused(&bad).contains("runtime"));
    let bad = copy("shelf", "artifact", |p, _| {
        p["artifact"] = json!("sha256:0")
    });
    assert!(refused(&bad).contains("artifact"));
    let bad = copy("shelf", "link", |_, _| {});
    std::os::unix::fs::symlink("/etc/passwd", bad.join("notes.txt")).unwrap();
    assert!(refused(&bad).contains("link"));
}

#[test]
fn the_declaration_is_tied_to_the_files() {
    let r = Runtimes::installed();
    let a = copy("shelf", "same", |_, _| {});
    let first = Guest::open(&a, &r).unwrap().manifest().artifact.unwrap();
    assert_eq!(
        Guest::open(&a, &r).unwrap().manifest().artifact.unwrap(),
        first
    );
    std::fs::write(a.join("main.mjs"), "export const operations = {};").unwrap();
    assert_ne!(
        Guest::open(&a, &r).unwrap().manifest().artifact.unwrap(),
        first
    );
}

#[test]
fn files_changed_after_they_were_read_do_not_run() {
    if !able() {
        return;
    }
    let dir = copy("shelf", "changed", |_, _| {});
    let mut d = dist(&[], &[SHELF]);
    d.catalog
        .0
        .push(Arc::new(Guest::open(&dir, &Runtimes::installed()).unwrap()));
    d.profile.enabled.push("@proof/shelf".into());
    std::fs::write(dir.join("main.mjs"), "export const operations = {};").unwrap();
    let problems = Core::start(&d).err().unwrap();
    assert!(
        problems
            .iter()
            .any(|p| p.code == "not_isolated" && p.message.contains("changed")),
        "{problems:?}"
    );
}

#[test]
fn a_guest_must_bring_every_handler_it_declares() {
    if !able() {
        return;
    }
    let dir = copy("shelf", "handlers", |_, _| {});
    std::fs::write(dir.join("main.mjs"), "export const operations = {};").unwrap();
    let mut d = dist(&[], &[SHELF]);
    d.catalog
        .0
        .push(Arc::new(Guest::open(&dir, &Runtimes::installed()).unwrap()));
    d.profile.enabled.push("@proof/shelf".into());
    let problems = Core::start(&d).err().unwrap();
    assert!(
        problems.iter().any(|p| p.message.contains("shelf.add")),
        "{problems:?}"
    );
}

#[test]
fn without_a_boundary_nothing_starts() {
    let dir = copy("shelf", "nowhere", |_, _| {});
    let guest = Guest::open(&dir, &Runtimes::installed())
        .unwrap()
        .with_boundary(Err("this computer cannot isolate".into()));
    let mut d = dist(&[], &[SHELF]);
    d.catalog.0.push(Arc::new(guest));
    d.profile.enabled.push("@proof/shelf".into());
    // looking at it is fine: nothing runs for that
    assert!(Core::check_for_setup(&d).is_empty());
    let problems = Core::start(&d).err().unwrap();
    assert_eq!(problems[0].code, "not_isolated");
    assert!(problems[0].message.contains("cannot isolate"));
}
