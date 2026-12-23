// SPDX-License-Identifier: Apache-2.0
//! Backing an instance up, trying the backup out and putting it back, as an operator does it (DATA-06, ADMIN-04; ADR 0361, 0363).

use nuah_adapters::*;
use nuah_kernel::*;
use nuah_shell::admin::{self, Admin, At};
use nuah_shell::change::Change;
use nuah_shell::edit::{write_profile, ProfileStore};
use nuah_shell::ledger::Actor;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

/// Notes that may keep a picture; `on` can be switched on later and keeps data too.
struct Notes;
impl Plugin for Notes {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": "@t/notes", "version": "1.0.0", "namespaces": ["notes"],
            "data": {"schema": {"version": 1, "collections": {
                "notes.pictures": {"type": "object", "x-refs": "complete", "properties": {"name": {"type": "string"}}},
                "notes.items": {"type": "object", "x-refs": "complete", "properties": {"text": {"type": "string"}, "picture": {"type": "string", "x-ref": {"to": "notes.pictures", "as": "retains"}}}}}}},
            "permissions": {"notes.use": {"default": ["member"]}},
            "operations": {"notes.add": {"kind": "command", "permission": "notes.use"}, "notes.count": {"kind": "query", "permission": "notes.use"}}}))
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("notes.add", |tx, _| {
            let p = tx.create("notes.pictures", json!({"name": "sea"}))?;
            tx.create("notes.items", json!({"text": "hello", "picture": p.id}))?;
            Ok(json!({}))
        });
        b.op("notes.count", |tx, _| {
            Ok(json!({"n": tx.count("notes.items", &[])?}))
        });
    }
}
struct Extra;
impl Plugin for Extra {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": "@t/extra", "version": "1.0.0", "namespaces": ["extra"],
            "data": {"schema": {"version": 1, "collections": {"extra.items": {"type": "object", "x-refs": "complete", "properties": {}}}}}}))
        .unwrap()
    }
}

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn dir(name: &str, within_days: Option<u32>) -> Dir {
    let d = std::env::temp_dir().join(format!("nuah-restore-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let mut p = Profile {
        name: "t".into(),
        ..Default::default()
    };
    p.enabled = [
        "@nuah/db-sqlite",
        "@nuah/auth-local",
        "@nuah/policy-roles",
        "@nuah/clock-system",
        "@nuah/ids-random",
        "@t/notes",
    ]
    .map(String::from)
    .to_vec();
    p.settings
        .insert("@nuah/db-sqlite".into(), json!({"path": d.join("live.db")}));
    p.changes.rehearsed_within_days = within_days;
    write_profile(&d.join("nuah.json"), &p).unwrap();
    Dir(d)
}
fn store(d: &Dir) -> ProfileStore {
    let catalog = Catalog(vec![
        Arc::new(AdapterSqlite),
        Arc::new(AuthLocal),
        Arc::new(PolicyRoles),
        Arc::new(StdClock),
        Arc::new(StdIds),
        Arc::new(Notes),
        Arc::new(Extra),
    ]);
    ProfileStore::new("t", catalog, Profile::default(), d.0.join("nuah.json"))
}
fn core(s: &ProfileStore) -> Core {
    Core::start(&s.dist(s.stored().unwrap().unwrap())).unwrap_or_else(|p| panic!("{p:#?}"))
}
fn call(c: &Core, op: &str) -> Value {
    c.call_as(
        &Identity::new("ann", "Ann", &["member"]),
        op,
        json!({}),
        None,
    )
    .unwrap()
    .output
}
fn backup(s: &ProfileStore, to: PathBuf) -> (Value, i32) {
    admin::run(
        s,
        Admin::Backup {
            to,
            at: At::default(),
        },
    )
}
fn rehearse(s: &ProfileStore, from: PathBuf) -> (Value, i32) {
    admin::run(
        s,
        Admin::Rehearse {
            from,
            at: At::default(),
        },
    )
}
fn restore(s: &ProfileStore, from: PathBuf, yes: bool, incomplete: bool) -> (Value, i32) {
    admin::run(
        s,
        Admin::Restore {
            from,
            yes,
            incomplete,
            at: At::default(),
        },
    )
}
fn is(v: &Value, of: &str) -> String {
    v["results"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["of"] == of)
        .unwrap_or_else(|| panic!("{v}"))["is"]
        .as_str()
        .unwrap()
        .into()
}
/// The backup without its pictures, whole in every other way.
fn without_pictures(d: &Dir, from: &str) -> PathBuf {
    let text = std::fs::read(d.0.join(from)).unwrap();
    let all = MemoryDb::new();
    import(&all, &mut &text[..]).unwrap();
    let less = MemoryDb::new();
    let mut docs = vec![];
    all.read(&mut |r| {
        docs = r.scan("", "", 10_000)?;
        Ok(())
    })
    .unwrap();
    less.write(&mut |w| {
        docs.iter()
            .filter(|x| x.collection != "notes.pictures")
            .try_for_each(|x| w.restore(x.clone()))
    })
    .unwrap();
    let to = d.0.join("less.backup");
    export(&less, &mut std::fs::File::create(&to).unwrap()).unwrap();
    to
}

#[test]
fn a_backup_is_private_never_overwrites_and_says_what_it_does_not_hold() {
    let d = dir("make", None);
    let s = store(&d);
    let running = core(&s);
    call(&running, "notes.add");
    let to = d.0.join("a.backup");
    let (v, code) = backup(&s, to.clone()); // while it runs
    assert_eq!(
        (code, &v["backup"]["collections"]["notes.items"]),
        (0, &json!(1)),
        "{v}"
    );
    assert!(v["not_in_backup"].as_array().unwrap().len() >= 3, "{v}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&to).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let was = std::fs::read(&to).unwrap();
    assert_ne!(backup(&s, to.clone()).1, 0);
    assert_eq!(std::fs::read(&to).unwrap(), was);
}

#[test]
fn a_rehearsal_reads_it_back_apart_from_the_real_one_and_is_remembered() {
    let d = dir("try", None);
    let s = store(&d);
    call(&core(&s), "notes.add");
    backup(&s, d.0.join("a.backup"));
    let (v, code) = rehearse(&s, d.0.join("a.backup"));
    assert_eq!((code, &v["passed"]), (0, &json!(true)), "{v}");
    for of in [
        "file",
        "ownership",
        "documents",
        "references",
        "secrets",
        "start",
    ] {
        assert_eq!(is(&v, of), "proved", "{v}");
    }
    assert_eq!(call(&core(&s), "notes.count")["n"], 1);
    assert_eq!(s.status_now().unwrap()["rehearsal"]["passed"], true);
    let left: Vec<_> = std::fs::read_dir(d.0.join("nuah.json.history"))
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .filter(|n| n.to_string_lossy().contains("copy"))
        .collect();
    assert!(left.is_empty(), "the copy is thrown away: {left:?}");
}

#[test]
fn a_backup_without_the_pictures_starts_but_does_not_pass() {
    let d = dir("less", None);
    let s = store(&d);
    call(&core(&s), "notes.add");
    backup(&s, d.0.join("a.backup"));
    let less = without_pictures(&d, "a.backup");
    let (v, code) = rehearse(&s, less);
    assert_eq!((code, &v["passed"]), (admin::FAILED, &json!(false)), "{v}");
    assert_eq!(
        (is(&v, "start"), is(&v, "references")),
        ("proved".into(), "failed".into()),
        "it starts, and still is not all there"
    );
}

#[test]
fn a_restore_is_agreed_to_goes_into_an_empty_database_and_is_looked_through_first() {
    let d = dir("back", None);
    let s = store(&d);
    call(&core(&s), "notes.add");
    let good = d.0.join("a.backup");
    backup(&s, good.clone());
    let (v, code) = restore(&s, good.clone(), true, false);
    assert_ne!(code, 0, "what is there is never overwritten: {v}");
    assert_eq!(call(&core(&s), "notes.count")["n"], 1);
    for f in ["live.db", "live.db-wal", "live.db-shm"] {
        let _ = std::fs::remove_file(d.0.join(f));
    }
    assert_eq!(
        restore(&s, good.clone(), false, false).1,
        admin::NEEDS_APPROVAL
    );
    let less = without_pictures(&d, "a.backup");
    assert_eq!(restore(&s, less.clone(), true, false).1, admin::PROBLEMS);
    let mut cut = std::fs::read(&good).unwrap();
    cut.truncate(cut.len() - 40);
    std::fs::write(d.0.join("cut"), cut).unwrap();
    assert_ne!(
        restore(&s, d.0.join("cut"), true, true).1,
        0,
        "a damaged file is never restored"
    );
    let (v, code) = restore(&s, good, true, false);
    assert_eq!(
        (
            code,
            &v["restored"]["collections"]["notes.items"],
            &v["identical"]
        ),
        (0, &json!(1), &json!(true)),
        "{v}"
    );
    assert_eq!(call(&core(&s), "notes.count")["n"], 1);
}

#[test]
fn an_operator_may_put_back_what_is_left_when_that_is_all_there_is() {
    let d = dir("rest", None);
    let s = store(&d);
    call(&core(&s), "notes.add");
    backup(&s, d.0.join("a.backup"));
    let less = without_pictures(&d, "a.backup");
    for f in ["live.db", "live.db-wal", "live.db-shm"] {
        let _ = std::fs::remove_file(d.0.join(f));
    }
    let (v, code) = restore(&s, less, true, true);
    assert_eq!(code, 0, "{v}");
    assert_eq!(
        is(&v, "references"),
        "failed",
        "and is told what is missing"
    );
}

#[test]
fn a_rule_can_ask_for_a_tried_backup_before_stored_data_is_put_at_risk() {
    let d = dir("rule", Some(7));
    let s = store(&d);
    call(&core(&s), "notes.add");
    let who = Actor::operator();
    let with_extra = || {
        let mut p = s.stored().unwrap().unwrap();
        p.enabled.push("@t/extra".into());
        s.preview(
            &Change::Profile {
                profile: Box::new(p),
                base: Some(s.base().unwrap()),
                first_account: None,
            },
            &who,
        )
        .unwrap()
    };
    let asked = |v: &Value| {
        v["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["code"] == "restore_not_proved")
    };
    assert!(asked(&with_extra()), "{}", with_extra());
    // switching off what keeps data leaves it stored: nothing to prove
    assert!(!asked(
        &s.preview(&Change::Without("@t/notes".into()), &who)
            .unwrap()
    ));
    backup(&s, d.0.join("a.backup"));
    rehearse(&s, without_pictures(&d, "a.backup"));
    assert!(asked(&with_extra()), "one that did not pass is no proof");
    rehearse(&s, d.0.join("a.backup"));
    let v = with_extra();
    assert!(!asked(&v) && v["rehearsal"]["passed"] == true, "{v}");
}

#[test]
fn a_new_backup_requires_new_evidence_and_approval() {
    let d = dir("replacement", Some(7));
    let s = store(&d);
    call(&core(&s), "notes.add");
    let who = Actor::operator();
    let mut profile = s.stored().unwrap().unwrap();
    profile.enabled.push("@t/extra".into());
    let change = Change::Profile {
        profile: Box::new(profile),
        base: Some(s.base().unwrap()),
        first_account: None,
    };
    let first = d.0.join("first.backup");
    backup(&s, first.clone());
    assert_eq!(rehearse(&s, first.clone()).1, 0);
    let plan = s.propose(&change, &who).unwrap();
    let id = plan["plan"].as_str().unwrap();
    s.approve_plan(id, &who).unwrap();
    call(&core(&s), "notes.add");
    let second = d.0.join("second.backup");
    assert_eq!(backup(&s, second.clone()).1, 0);
    assert_eq!(
        s.apply_plan(id, &who).unwrap_err().reason.as_deref(),
        Some("change.stale")
    );
    rehearse(&s, first);
    assert!(s.approve_plan(id, &who).is_err());
    assert_eq!(rehearse(&s, second).1, 0);
    let new = s.propose(&change, &who).unwrap();
    assert_eq!(new["plan"], id);
    assert!(s.apply_plan(id, &who).is_err());
    s.approve_plan(id, &who).unwrap();
    s.apply_plan(id, &who).unwrap();
}

#[test]
fn a_file_database_requires_proof_by_default() {
    let d = dir("default-window", None);
    let s = store(&d);
    call(&core(&s), "notes.add");
    let mut profile = s.stored().unwrap().unwrap();
    profile.enabled.push("@t/extra".into());
    let change = Change::Profile {
        profile: Box::new(profile),
        base: Some(s.base().unwrap()),
        first_account: None,
    };
    let plan = s.preview(&change, &Actor::operator()).unwrap();
    assert!(
        plan["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["code"] == "restore_not_proved"),
        "{plan}"
    );
}
