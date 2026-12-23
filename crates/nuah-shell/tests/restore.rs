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

/// Why the last rehearsal is no proof for a change that keeps new data; `None` when it is.
fn missing(s: &ProfileStore) -> Option<String> {
    let v = s.preview(&extra(s), &Actor::operator()).unwrap();
    let p = v["problems"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["code"] == "restore_not_proved")
        .cloned();
    assert_eq!(v["rehearsal"]["still_holds"] == true, p.is_none(), "{v}");
    p.map(|p| p["details"]["evidence"].as_str().unwrap().to_string())
}
fn extra(s: &ProfileStore) -> Change {
    let mut p = s.stored().unwrap().unwrap();
    p.enabled.push("@t/extra".into());
    Change::Profile {
        profile: Box::new(p),
        base: Some(s.base().unwrap()),
        first_account: None,
    }
}
/// Start it as the Host does, and stop it again.
fn run_once(s: &ProfileStore) {
    let notes = s.check_release().unwrap();
    let run = s.begin(&notes).unwrap();
    let c = core(s);
    s.ready(&run, &c).unwrap();
    s.stopped(&run);
}

#[test]
fn what_is_missing_is_told_apart_from_what_failed() {
    let d = dir("why", None);
    let s = store(&d);
    call(&core(&s), "notes.add");
    assert_eq!(missing(&s).as_deref(), Some("not_tried"));
    let a = d.0.join("a.backup");
    backup(&s, a.clone());
    assert_eq!(missing(&s).as_deref(), Some("not_tried"));
    assert_eq!(rehearse(&s, a.clone()).1, 0);
    assert_eq!(missing(&s), None);
    let b = d.0.join("b.backup");
    backup(&s, b);
    assert_eq!(missing(&s).as_deref(), Some("another_backup"));
    rehearse(&s, without_pictures(&d, "a.backup"));
    assert_eq!(missing(&s).as_deref(), Some("failed"));
}

#[test]
fn a_backup_that_is_gone_or_changed_proves_nothing_and_its_place_is_never_told() {
    let d = dir("gone", None);
    let s = store(&d);
    call(&core(&s), "notes.add");
    let (a, away) = (d.0.join("a.backup"), d.0.join("away"));
    backup(&s, a.clone());
    rehearse(&s, a.clone());
    let who = Actor::operator();
    let plan = s.propose(&extra(&s), &who).unwrap();
    let id = plan["plan"].as_str().unwrap();
    s.approve_plan(id, &who).unwrap();
    std::fs::rename(&a, &away).unwrap();
    assert_eq!(missing(&s).as_deref(), Some("not_available"));
    let shown = format!(
        "{}{}",
        s.preview(&extra(&s), &who).unwrap(),
        s.status_now().unwrap()
    );
    assert!(!shown.contains("a.backup"), "{shown}");
    assert_eq!(
        s.apply_plan(id, &who).unwrap_err().reason.as_deref(),
        Some("change.stale")
    );
    // put back as it was, it counts again; something else of the same size does not
    std::fs::rename(&away, &a).unwrap();
    assert_eq!(missing(&s), None);
    let size = std::fs::metadata(&a).unwrap().len() as usize;
    std::fs::write(&a, vec![b'x'; size]).unwrap();
    assert_eq!(missing(&s).as_deref(), Some("not_available"));
    assert!(s.apply_plan(id, &who).is_err());
}

#[test]
fn a_backup_of_another_database_that_was_in_the_same_place_proves_nothing() {
    let d = dir("swap", None);
    let s = store(&d);
    run_once(&s);
    call(&core(&s), "notes.add");
    let a = d.0.join("a.backup");
    backup(&s, a.clone());
    rehearse(&s, a.clone());
    run_once(&s);
    assert_eq!(missing(&s), None, "the same database, started again");
    for f in ["live.db", "live.db-wal", "live.db-shm"] {
        let _ = std::fs::remove_file(d.0.join(f));
    }
    run_once(&s);
    assert_eq!(missing(&s).as_deref(), Some("another_database"));
    // the database put back from its backup is the one that was backed up
    for f in ["live.db", "live.db-wal", "live.db-shm"] {
        let _ = std::fs::remove_file(d.0.join(f));
    }
    assert_eq!(restore(&s, a, true, false).1, 0);
    run_once(&s);
    assert_eq!(missing(&s), None);
}

/// Keeps a secret for whoever asks.
struct Letters;
impl Plugin for Letters {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(
            json!({"id": "@t/letters", "version": "1.0.0", "namespaces": ["letters"],
            "requires": {"capabilities": ["secrets"]},
            "permissions": {"letters.use": {"default": ["member"]}},
            "operations": {"letters.set": {"kind": "command", "permission": "letters.use"}}}),
        )
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("letters.set", |tx, _| {
            tx.set_secret("key", "very private")?;
            Ok(json!({}))
        });
    }
}

#[test]
fn a_rehearsal_that_opened_secrets_needs_the_same_key_to_be_there_still() {
    let d = dir("key", None);
    let mut p: Profile = store(&d).stored().unwrap().unwrap();
    p.enabled
        .extend(["@nuah/secrets-file".to_string(), "@t/letters".into()]);
    p.grants.insert("@t/letters".into(), vec!["secrets".into()]);
    let key = d.0.join("key");
    p.settings
        .insert("@nuah/secrets-file".into(), json!({"key_file": key}));
    write_profile(&d.0.join("nuah.json"), &p).unwrap();
    let mut catalog = store(&d).catalog;
    catalog
        .0
        .extend([Arc::new(SecretsFile) as Arc<dyn Plugin>, Arc::new(Letters)]);
    let s = ProfileStore::new("t", catalog, Profile::default(), d.0.join("nuah.json"));
    call(&core(&s), "letters.set");
    let a = d.0.join("a.backup");
    backup(&s, a.clone());
    let (v, code) = rehearse(&s, a);
    assert_eq!((code, is(&v, "secrets")), (0, "proved".into()), "{v}");
    assert_eq!(missing(&s), None);
    let was = std::fs::read_to_string(&key).unwrap();
    std::fs::remove_file(&key).unwrap();
    assert_eq!(missing(&s).as_deref(), Some("key_not_available"));
    assert!(!key.exists(), "looking never makes a new key");
    // another key, private to its owner like the first
    std::fs::write(&key, "ab".repeat(32)).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&key, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
    assert_eq!(missing(&s).as_deref(), Some("key_not_available"));
    std::fs::write(&key, was).unwrap();
    assert_eq!(missing(&s), None);
}

#[test]
fn a_backup_taken_in_the_middle_of_an_upgrade_is_incomplete_not_failed() {
    let d = dir("half", None);
    let s = store(&d);
    call(&core(&s), "notes.add");
    SqliteDb::open(&d.0.join("live.db").to_string_lossy())
        .unwrap()
        .write(&mut |w| {
            w.put(
                "_meta",
                "upgrade:@t/notes",
                "kernel",
                json!({"to": 1}),
                Expect::Any,
                1,
            )?;
            Ok(())
        })
        .unwrap();
    let a = d.0.join("a.backup");
    backup(&s, a.clone());
    let (v, code) = rehearse(&s, a);
    assert_eq!(
        (code, &v["outcome"], is(&v, "documents")),
        (admin::FAILED, &json!("incomplete"), "not_tested".into()),
        "{v}"
    );
    assert_eq!(missing(&s).as_deref(), Some("incomplete"));
}

#[test]
fn a_backup_says_how_far_it_goes_and_what_it_leaves_out() {
    let d = dir("mark", None);
    let s = store(&d);
    call(&core(&s), "notes.add");
    let first = backup(&s, d.0.join("a.backup")).0["backup"]["up_to"].clone();
    call(&core(&s), "notes.add");
    let b = d.0.join("b.backup");
    let second = backup(&s, b.clone()).0["backup"]["up_to"].clone();
    assert!(first.as_u64() > Some(0) && second.as_u64() > first.as_u64());
    rehearse(&s, b);
    let plan = s.preview(&extra(&s), &Actor::operator()).unwrap();
    for r in [&plan["rehearsal"], &s.status_now().unwrap()["rehearsal"]] {
        assert_eq!(
            (&r["up_to"], &r["still_holds"]),
            (&second, &json!(true)),
            "{r}"
        );
        assert!(r["not_in_backup"].as_array().unwrap().len() >= 3, "{r}");
    }
}

#[test]
fn going_back_out_of_trouble_waits_for_no_backup_and_an_ordinary_change_does() {
    let d = dir("out", None);
    let s = store(&d);
    run_once(&s);
    let who = Actor::operator();
    let mut p = s.stored().unwrap().unwrap();
    p.enabled.retain(|x| x != "@t/notes");
    write_profile(&s.path, &p).unwrap();
    run_once(&s);
    assert_eq!(missing(&s).as_deref(), Some("not_tried"));
    let e = s.change_now(&extra(&s)).unwrap_err();
    assert_eq!(e.reason.as_deref(), Some("change.problems"), "{e:?}");
    let back = Change::GoBack {
        revision: 1,
        with_grants: false,
    };
    let v = s.preview(&back, &who).unwrap();
    assert_eq!(v["impact"]["switched_on"], json!(["@t/notes"]), "{v}");
    s.change_now(&back).unwrap();
}
