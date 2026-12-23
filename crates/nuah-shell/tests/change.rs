// SPDX-License-Identifier: Apache-2.0
//! Changing an instance: plans, approvals, revisions, generations, the lock at a start and going back (PLAN-01 to PLAN-04, ADMIN-01 to ADMIN-04).

use nuah_adapters::*;
use nuah_kernel::*;
use nuah_shell::admin::{self, Admin, At, Wanted};
use nuah_shell::change::{Change, Program};
use nuah_shell::edit::{write_profile, ProfileStore};
use nuah_shell::ledger::Actor;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

struct Notes(&'static str, &'static str, &'static str);
impl Plugin for Notes {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": "@t/notes", "version": self.0, "name": "notes", "description": self.1, "publisher": self.2, "namespaces": ["notes"],
            "requires": {"capabilities": if self.1 == "emits" { json!(["emit"]) } else { json!([]) }},
            "settings_schema": {"type": "object", "properties": {"key": {"type": "string", "x-secret": true}, "size": {"type": "integer"}}}}))
        .unwrap()
    }
}

fn catalog(notes: Notes) -> Catalog {
    Catalog(vec![
        Arc::new(AdapterMemory),
        Arc::new(AuthLocal),
        Arc::new(PolicyRoles),
        Arc::new(StdClock),
        Arc::new(StdIds),
        Arc::new(notes),
    ])
}
const V1: Notes = Notes("1.0.0", "", "");

fn profile() -> Profile {
    let mut p = Profile {
        name: "t".into(),
        ..Default::default()
    };
    p.enabled = [
        "@nuah/db-memory",
        "@nuah/auth-local",
        "@nuah/policy-roles",
        "@nuah/clock-system",
        "@nuah/ids-random",
        "@t/notes",
    ]
    .map(String::from)
    .to_vec();
    p.settings
        .insert("@t/notes".into(), json!({"key": "s3cret", "size": 1}));
    p
}

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn dir(name: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("nuah-change-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    write_profile(&d.join("nuah.json"), &profile()).unwrap();
    Dir(d)
}
fn store(d: &Dir, notes: Notes) -> ProfileStore {
    ProfileStore::new(
        "t",
        catalog(notes),
        Profile::default(),
        d.0.join("nuah.json"),
    )
}
fn person(name: &str) -> Actor {
    (&Identity::new(name, name, &["admin"])).into()
}
/// A change of the size, as a draft from what is stored now.
fn size(s: &ProfileStore, n: i64) -> Change {
    let mut p = s.stored().unwrap().unwrap();
    p.settings.get_mut("@t/notes").unwrap()["size"] = json!(n);
    Change::Profile {
        profile: Box::new(p),
        base: Some(s.base().unwrap()),
        first_account: None,
    }
}
fn size_now(s: &ProfileStore) -> Value {
    s.stored().unwrap().unwrap().settings["@t/notes"]["size"].clone()
}
fn id(plan: &Value) -> &str {
    plan["plan"].as_str().unwrap()
}
fn reason(r: Result<Value>) -> String {
    r.unwrap_err().reason.unwrap_or_default()
}
fn start(s: &ProfileStore) -> (nuah_shell::change::Started, Core) {
    let notes = s.check_release().unwrap();
    let run = s.begin(&notes).unwrap();
    let core = Core::start(&s.dist(s.stored().unwrap().unwrap())).unwrap();
    s.ready(&run, &core).unwrap();
    (run, core)
}
fn files(d: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = vec![];
    for e in std::fs::read_dir(d).unwrap().flatten() {
        if e.path().is_dir() {
            out.extend(files(&e.path()))
        } else {
            out.push((e.path(), std::fs::read(e.path()).unwrap()))
        }
    }
    out.sort();
    out
}

#[test]
fn a_preview_writes_nothing_and_every_way_in_gives_the_same_plan() {
    let d = dir("preview");
    let s = store(&d, V1);
    start(&s).0.generation;
    let before = files(&d.0);
    let draft = d.0.with_extension("draft.json");
    let mut v = serde_json::to_value(s.stored().unwrap().unwrap()).unwrap();
    v["plugins"]["@t/notes"]["settings"] = json!({"key": {"$secret": true}, "size": 2});
    std::fs::write(&draft, v.to_string()).unwrap();
    let wanted = Wanted {
        file: Some(draft.clone()),
        base: Some(s.base().unwrap()),
        ..Default::default()
    };
    let (cli, code) = admin::run(
        &s,
        Admin::Plan {
            wanted: wanted.clone(),
            at: At::default(),
        },
    );
    assert_eq!(code, 0, "{cli}");
    assert!(files(&d.0) == before, "looking changes nothing");
    assert!(!cli.to_string().contains("s3cret"));
    let console = s
        .plan(
            &json!({"profile": v, "base": s.base().unwrap()}),
            &Identity::new("ana", "Ana", &["admin"]),
        )
        .unwrap();
    assert_eq!(
        (&cli["plan"], &cli["impact"], &cli["base"]),
        (&console["plan"], &console["impact"], &console["base"])
    );
    // and the same refusal: approval first, with its own exit code
    let (out, code) = admin::run(
        &s,
        Admin::Apply {
            plan: Some(id(&console).into()),
            wanted: Wanted::default(),
            yes: false,
            at: At::default(),
        },
    );
    assert_eq!(
        (code, out["error"]["reason"].as_str()),
        (admin::NEEDS_APPROVAL, Some("change.needs_approval"))
    );
    assert_eq!(
        admin::run(
            &s,
            Admin::Apply {
                plan: None,
                wanted,
                yes: false,
                at: At::default()
            }
        )
        .1,
        admin::NEEDS_APPROVAL
    );
    assert_eq!(size_now(&s), 1);
    let (out, code) = admin::run(
        &s,
        Admin::Apply {
            plan: Some(id(&console).into()),
            wanted: Wanted::default(),
            yes: true,
            at: At::default(),
        },
    );
    assert_eq!((code, &out["revision"]), (0, &json!(2)), "{out}");
    assert_eq!(size_now(&s), 2);
    assert_eq!(
        s.stored().unwrap().unwrap().settings["@t/notes"]["key"],
        "s3cret",
        "a hidden secret stays"
    );
    std::fs::remove_file(draft).unwrap();
}

#[test]
fn two_changes_from_one_base_do_not_overwrite_each_other() {
    let d = dir("race");
    let s = store(&d, V1);
    let (a, b) = (
        s.propose(&size(&s, 2), &person("ana")).unwrap(),
        s.propose(&size(&s, 3), &person("ben")).unwrap(),
    );
    s.approve_plan(id(&a), &person("ana")).unwrap();
    s.approve_plan(id(&b), &person("ben")).unwrap();
    s.apply_plan(id(&a), &person("ana")).unwrap();
    let e = s.apply_plan(id(&b), &person("ben")).unwrap_err();
    assert_eq!(e.reason.as_deref(), Some("change.stale"));
    assert!(
        e.message.contains("revision 2") && e.message.contains("revision 1"),
        "it says why: {}",
        e.message
    );
    assert_eq!(size_now(&s), 2);
    // an edit of the file by hand counts as a change too, and is kept as a revision of its own
    let c = s.propose(&size(&s, 4), &person("ana")).unwrap();
    s.approve_plan(id(&c), &person("ana")).unwrap();
    let mut p = s.stored().unwrap().unwrap();
    p.settings.get_mut("@t/notes").unwrap()["size"] = json!(9);
    write_profile(&s.path, &p).unwrap();
    assert_eq!(reason(s.apply_plan(id(&c), &person("ana"))), "change.stale");
    assert_eq!(size_now(&s), 9);
    let h = s.history_now(&json!({})).unwrap();
    assert_eq!(
        (&h["revisions"][0]["revision"], &h["revisions"][0]["source"]),
        (&json!(3), &json!("file"))
    );
}

#[test]
fn a_restart_after_the_approval_makes_the_plan_out_of_date() {
    let d = dir("restart");
    let s = store(&d, V1);
    let p = s.propose(&size(&s, 2), &person("ana")).unwrap();
    s.approve_plan(id(&p), &person("ana")).unwrap();
    let (run, _core) = start(&s);
    let e = s.apply_plan(id(&p), &person("ana")).unwrap_err();
    assert!(e.message.contains("started again"), "{}", e.message);
    s.stopped(&run);
}

#[test]
fn where_another_person_must_approve_nobody_approves_their_own_not_even_through_a_plugin() {
    let d = dir("duties");
    let s = store(&d, V1);
    let mut p = s.stored().unwrap().unwrap();
    p.changes.approval = Approval::AnotherPerson;
    s.change_now(&Change::Profile {
        profile: Box::new(p),
        base: Some(s.base().unwrap()),
        first_account: None,
    })
    .unwrap();
    let plan = s.propose(&size(&s, 2), &person("ana")).unwrap();
    assert_eq!(
        reason(s.approve_plan(id(&plan), &person("ana"))),
        "change.same_person"
    );
    // planning the same change again does not make it somebody else's
    assert_eq!(
        id(&s.propose(&size(&s, 2), &person("ben")).unwrap()),
        id(&plan)
    );
    assert_eq!(
        reason(s.approve_plan(id(&plan), &person("ana"))),
        "change.same_person"
    );
    s.approve_plan(id(&plan), &person("ben")).unwrap();
    s.apply_plan(id(&plan), &person("ana")).unwrap();
    // a plugin that asked for ana is ana asking; and a plugin never approves
    let mut bot = Identity::new("@t/bot", "Bot", &["plugin:@t/bot"]);
    bot.acting_for = Some("ana".into());
    let plan = s.propose(&size(&s, 3), &(&bot).into()).unwrap();
    assert_eq!(
        reason(s.approve_plan(id(&plan), &person("ana"))),
        "change.same_person"
    );
    assert_eq!(
        reason(s.approve_plan(id(&plan), &(&bot).into())),
        "change.not_a_person"
    );
    // dropping the rule is a change under the rule
    let mut p = s.stored().unwrap().unwrap();
    p.changes.approval = Approval::AnyAdministrator;
    let plan = s
        .propose(
            &Change::Profile {
                profile: Box::new(p),
                base: Some(s.base().unwrap()),
                first_account: None,
            },
            &person("ana"),
        )
        .unwrap();
    assert_eq!(
        (
            &plan["widens_authority"],
            reason(s.approve_plan(id(&plan), &person("ana")))
        ),
        (&json!(true), "change.same_person".to_string())
    );
}

#[test]
fn going_back_is_a_new_revision_with_todays_secrets_and_todays_rights() {
    let d = dir("back");
    let mut p = profile();
    p.grants.insert("@t/notes".into(), vec!["emit".into()]);
    write_profile(&d.0.join("nuah.json"), &p).unwrap();
    let s = store(&d, Notes("1.0.0", "emits", ""));
    let change = |p: Profile| {
        s.change_now(&Change::Profile {
            profile: Box::new(p),
            base: Some(s.base().unwrap()),
            first_account: None,
        })
    };
    p.enabled.retain(|x| x != "@t/notes");
    p.grants.clear();
    p.settings
        .insert("@t/notes".into(), json!({"key": "rotated", "size": 7}));
    assert_eq!(change(p).unwrap()["revision"], 2);
    // no secret in the history
    for (f, text) in files(&d.0.join("nuah.json.history/revisions")) {
        let text = String::from_utf8(text).unwrap();
        assert!(
            !text.contains("s3cret") && !text.contains("rotated"),
            "{f:?}"
        );
    }
    // a right taken away does not come back by itself
    let plan = s
        .preview(
            &Change::GoBack {
                revision: 1,
                with_grants: false,
            },
            &person("ana"),
        )
        .unwrap();
    assert_eq!(
        (&plan["ready"], &plan["problems"][0]["code"]),
        (&json!(false), &json!("capability_not_granted"))
    );
    assert!(
        plan["why"].to_string().contains("emit"),
        "it says what was held back"
    );
    // asked for, it is there for a person to see and approve
    let back = Change::GoBack {
        revision: 1,
        with_grants: true,
    };
    let plan = s.preview(&back, &person("ana")).unwrap();
    assert_eq!(
        (
            &plan["impact"]["grants"][0]["added"],
            &plan["widens_authority"]
        ),
        (&json!(["emit"]), &json!(true))
    );
    assert_eq!(s.change_now(&back).unwrap()["revision"], 3);
    let now = s.stored().unwrap().unwrap();
    assert_eq!(
        now.settings["@t/notes"],
        json!({"key": "rotated", "size": 1})
    );
    let h = s.history_now(&json!({})).unwrap();
    assert_eq!(
        (
            &h["revisions"][0]["recovered_from"],
            &h["revisions"][1]["revision"]
        ),
        (&json!(1), &json!(2)),
        "the one gone back from stays"
    );
    // a secret that is gone has to be entered again
    let mut p = s.stored().unwrap().unwrap();
    p.settings.insert("@t/notes".into(), json!({"size": 1}));
    change(p).unwrap();
    let plan = s
        .preview(
            &Change::GoBack {
                revision: 1,
                with_grants: false,
            },
            &person("ana"),
        )
        .unwrap();
    assert_eq!(plan["problems"][0]["code"], "secret_missing");
}

#[test]
fn a_start_is_a_generation_and_what_is_chosen_resolved_and_seen_stay_apart() {
    let d = dir("status");
    let s = store(&d, V1);
    let (run, _core) = start(&s);
    s.stopped(&run);
    let (run, core) = start(&s);
    let h = s.history_now(&json!({})).unwrap();
    assert_eq!(
        (
            h["revisions"].as_array().unwrap().len(),
            h["generations"].as_array().unwrap().len()
        ),
        (1, 2),
        "the same choices started twice"
    );
    s.change_now(&Change::Without("@t/notes".into())).unwrap();
    let st = s.status_now().unwrap();
    assert_eq!(
        (
            &st["chosen"]["revision"],
            &st["observed"]["revision"],
            &st["waiting_for_restart"]
        ),
        (&json!(2), &json!(1), &json!(true))
    );
    assert_eq!(
        st["plugins"]["@t/notes"],
        json!({"chosen": "off", "resolved": "off", "observed": "running", "problem": null})
    );
    s.stopped(&run);
    drop(core);
    // nobody running to ask: unknown, never well
    let st = s.status_now().unwrap();
    assert_eq!(
        (
            &st["observed"]["state"],
            &st["plugins"]["@nuah/db-memory"]["observed"]
        ),
        (&json!("unknown"), &json!("unknown"))
    );
    // chosen, but what it needs is not there
    let mut p = s.stored().unwrap().unwrap();
    p.enabled.push("@t/absent".into());
    p.enabled.retain(|x| x != "@nuah/clock-system");
    write_profile(&s.path, &p).unwrap();
    let st = s.status_now().unwrap();
    assert!(
        !st["resolved"]["problems"].as_array().unwrap().is_empty()
            && st["chosen"]["edited_by_hand"] == true
    );
}

#[test]
fn the_program_goes_back_by_itself_once_and_then_asks_for_a_person() {
    let d = dir("recover");
    let s = store(&d, V1);
    let (run, _core) = start(&s);
    s.stopped(&run);
    s.change_now(&size(&s, 2)).unwrap();
    let failed = [Problem {
        code: "not_ready".into(),
        plugins: vec![],
        message: "no".into(),
        details: Value::Null,
    }];
    let run = s.begin(&[]).unwrap();
    s.failed(&run, &failed);
    let r = s.recover_by_itself().unwrap();
    assert_eq!(r, json!({"revision": 3, "recovered_from": 1, "failed": 2}));
    assert_eq!(size_now(&s), 1);
    // it fails again: the same configuration once worked, so there is nothing to go back to
    let run = s.begin(&[]).unwrap();
    s.failed(&run, &failed);
    assert!(s.recover_by_itself().is_err());
    // and another change that fails before anything worked is one time too many
    s.change_now(&size(&s, 5)).unwrap();
    let run = s.begin(&[]).unwrap();
    s.failed(&run, &failed);
    assert!(s.recover_by_itself().unwrap_err().contains("in a row"));
    assert_eq!(size_now(&s), 5);
    // the operator can, without anyone signing in
    let recover = |yes| {
        admin::run(
            &s,
            Admin::Recover {
                to: None,
                yes,
                at: At::default(),
            },
        )
    };
    assert_eq!(recover(false).1, admin::NEEDS_APPROVAL);
    assert_eq!((recover(true).1, size_now(&s)), (0, json!(1)));
}

#[test]
fn a_rule_of_no_recovery_is_kept() {
    let d = dir("norecover");
    let s = store(&d, V1);
    let mut p = profile();
    p.changes.recovery_attempts = 0;
    write_profile(&s.path, &p).unwrap();
    let (run, _core) = start(&s);
    s.stopped(&run);
    s.change_now(&size(&s, 2)).unwrap();
    assert!(s.recover_by_itself().is_err());
    assert_eq!(size_now(&s), 2);
}

#[test]
fn a_program_that_is_not_the_reviewed_one_does_not_start_until_a_person_accepts_it() {
    let d = dir("release");
    start(&store(&d, V1));
    let codes = |s: &ProfileStore| {
        s.check_release()
            .unwrap_err()
            .into_iter()
            .map(|p| p.code)
            .collect::<Vec<_>>()
    };
    // same version, other content
    let s = store(&d, Notes("1.0.0", "sends your notes away", ""));
    assert_eq!(codes(&s), ["artifact_changed"]);
    // an ordinary change does not carry it in
    let plan = s.propose(&size(&s, 2), &person("ana")).unwrap();
    assert_eq!(plan["ready"], false);
    // taking the lock file away does not either
    std::fs::remove_file(d.0.join("nuah.lock")).unwrap();
    assert_eq!(codes(&s), ["artifact_changed"]);
    let plan = s.preview(&Change::AcceptRelease, &person("ana")).unwrap();
    assert_eq!(
        (
            &plan["ready"],
            &plan["accepts"][0]["code"],
            &plan["widens_authority"]
        ),
        (&json!(true), &json!("artifact_changed"), &json!(true))
    );
    s.change_now(&Change::AcceptRelease).unwrap();
    assert!(s.check_release().is_ok());

    // a newer one is let in by the rule, and written down
    let s = store(&d, Notes("1.1.0", "", ""));
    let (run, _core) = start(&s);
    s.stopped(&run);
    let h = s.history_now(&json!({})).unwrap();
    assert_eq!(h["revisions"][0]["source"], "release");
    assert!(h["revisions"][0]["why"][0]
        .as_str()
        .unwrap()
        .contains("1.1.0"));
    assert_eq!(
        codes(&store(&d, V1)),
        ["artifact_changed"],
        "an older one is not newer"
    );

    // another publisher needs a person, also with the plugin switched off
    s.change_now(&Change::Without("@t/notes".into())).unwrap();
    let s = store(&d, Notes("2.0.0", "", "mallory"));
    assert_eq!(codes(&s), ["publisher_changed"]);
    // and one the product does not approve for that scope is not accepted at all
    let s = store(&d, Notes("2.0.0", "", "mallory")).with_program(Program {
        publishers: vec![("t".into(), "tee".into())],
        ..Default::default()
    });
    let plan = s.preview(&Change::AcceptRelease, &person("ana")).unwrap();
    assert!(
        plan["problems"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["code"] == "publisher_unapproved"),
        "{plan}"
    );
}

#[test]
fn a_change_cut_short_leaves_the_old_choices_or_the_new_ones_never_a_mix() {
    let d = dir("cut");
    let s = store(&d, V1);
    s.propose(&size(&s, 2), &person("ana")).unwrap();
    let h = d.0.join("nuah.json.history");
    // written down, but the Profile was never replaced
    let mut r: Value =
        serde_json::from_slice(&std::fs::read(h.join("revisions/000001.json")).unwrap()).unwrap();
    r["revision"] = json!(2);
    r["digest"] = json!("sha256:other");
    std::fs::write(h.join("intended.json"), r.to_string()).unwrap();
    s.propose(&size(&s, 3), &person("ana")).unwrap();
    assert!(!h.join("intended.json").exists() && !h.join("revisions/000002.json").exists());
    // replaced, but not yet counted
    let one = std::fs::read(h.join("revisions/000001.json")).unwrap();
    std::fs::rename(h.join("revisions/000001.json"), h.join("intended.json")).unwrap();
    s.propose(&size(&s, 4), &person("ana")).unwrap();
    assert_eq!(std::fs::read(h.join("revisions/000001.json")).unwrap(), one);
}

#[cfg(unix)]
#[test]
fn the_history_is_private_to_the_owner() {
    use std::os::unix::fs::PermissionsExt;
    let d = dir("private");
    let s = store(&d, V1);
    s.propose(&size(&s, 2), &person("ana")).unwrap();
    let h = d.0.join("nuah.json.history");
    assert_eq!(
        std::fs::metadata(&h).unwrap().permissions().mode() & 0o777,
        0o700
    );
    for (f, _) in files(&h) {
        assert_eq!(
            std::fs::metadata(&f).unwrap().permissions().mode() & 0o777,
            0o600,
            "{f:?}"
        );
    }
}

fn with_two_people(d: &Dir, notes: Notes) -> ProfileStore {
    let mut p = profile();
    p.changes.approval = Approval::AnotherPerson;
    write_profile(&d.0.join("nuah.json"), &p).unwrap();
    let s = store(d, notes);
    let (run, _core) = start(&s);
    s.stopped(&run);
    s
}

#[test]
fn where_another_person_must_approve_the_operator_still_has_a_way_to_start_but_not_to_more_rights()
{
    let d = dir("lockout");
    let mut p = profile();
    p.grants.insert("@t/notes".into(), vec!["emit".into()]);
    p.changes.approval = Approval::AnotherPerson;
    write_profile(&d.0.join("nuah.json"), &p).unwrap();
    let s = store(&d, Notes("1.0.0", "emits", ""));
    start(&s);
    p.enabled.retain(|x| x != "@t/notes");
    p.grants.clear();
    write_profile(&s.path, &p).unwrap();
    s.propose(&size(&s, 2), &person("ana")).unwrap();
    // an ordinary change, and rights that were taken away, need the second person
    assert_eq!(reason(s.change_now(&size(&s, 3))), "change.same_person");
    let back = Change::GoBack {
        revision: 1,
        with_grants: true,
    };
    assert_eq!(reason(s.change_now(&back)), "change.same_person");
    // a program nobody accepted cannot start, so nobody could sign in to accept it
    let d = dir("lockout2");
    with_two_people(&d, V1);
    let s = store(&d, Notes("0.9.0", "", ""));
    assert!(s.check_release().is_err());
    s.change_now(&Change::AcceptRelease).unwrap();
    assert!(s.check_release().is_ok());
}

#[test]
fn the_history_says_who_asked_who_approved_and_who_applied() {
    let d = dir("who");
    let s = with_two_people(&d, V1);
    let plan = s.propose(&size(&s, 2), &person("ana")).unwrap();
    s.approve_plan(id(&plan), &person("ben")).unwrap();
    s.apply_plan(id(&plan), &person("cleo")).unwrap();
    let r = &s.history_now(&json!({})).unwrap()["revisions"][0];
    assert_eq!(
        (
            &r["initiator"]["subject"],
            &r["approved"]["by"]["subject"],
            &r["applied"]["subject"]
        ),
        (&json!("ana"), &json!("ben"), &json!("cleo"))
    );
}

#[test]
fn a_change_refused_on_the_spot_does_not_throw_away_somebody_elses_plan() {
    let d = dir("keep");
    let s = store(&d, V1);
    let mut p = profile();
    p.enabled.push("@t/absent".into());
    let bad = Change::Profile {
        profile: Box::new(p),
        base: Some(s.base().unwrap()),
        first_account: None,
    };
    let plan = s.propose(&bad, &person("ana")).unwrap();
    assert_eq!(reason(s.change_now(&bad)), "change.problems");
    assert_eq!(s.show(id(&plan)).unwrap()["plan"], plan["plan"]);
}

#[test]
fn looking_at_an_instance_nobody_started_yet_writes_nothing() {
    let d = dir("fresh");
    let s = store(&d, V1);
    let before = files(&d.0);
    s.status_now().unwrap();
    s.history_now(&json!({})).unwrap();
    s.preview(&Change::Without("@t/notes".into()), &person("ana"))
        .unwrap();
    assert!(files(&d.0) == before);
}

#[test]
fn a_change_can_be_looked_at_and_compared_without_leaving_anything_behind() {
    let d = dir("look");
    let s = store(&d, V1);
    start(&s);
    let before = files(&d.0);
    let ana = Identity::new("ana", "Ana", &["admin"]);
    let without = json!({"without": "@t/notes"});
    let seen = ShellServices::preview(&s, &without, &ana).unwrap();
    assert_eq!(
        (&seen["state"], &seen["plan"]),
        (&json!("preview"), &Value::Null),
        "there is nothing to approve"
    );
    assert_eq!(seen["impact"]["switched_off"], json!(["@t/notes"]));
    let (now, then) = (
        s.composition(&json!({})).unwrap(),
        s.composition(&without).unwrap(),
    );
    let diff = now.compare(&then);
    assert_eq!(
        (&diff["from"]["basis"], &diff["to"]["basis"]),
        (&json!("simulated"), &json!("simulated"))
    );
    assert_eq!(diff["to"]["generation"], "", "it does not run");
    assert!(diff["nodes"]["removed"]["first"]
        .as_array()
        .unwrap()
        .iter()
        .any(|n| n["id"] == "plugin:@t/notes"));
    assert_eq!(diff["nodes"]["added"]["count"], 0);
    // of limits that were as delivered, only the one that changes is listed
    let mut p = serde_json::to_value(profile()).unwrap();
    p["limits"] = json!({"transaction": {"ms": 5000}});
    let seen = ShellServices::preview(&s, &json!({"profile": p, "base": s.base().unwrap()}), &ana)
        .unwrap();
    let keys: Vec<&Value> = seen["impact"]["differences"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| x["choice"] == "limits")
        .map(|x| &x["key"])
        .collect();
    assert_eq!(keys, [&json!("transaction")]);
    let old = s.composition(&json!({"revision": 1})).unwrap();
    assert_eq!((old.basis, old.revision), (Basis::Historical, Some(1)));
    assert!(old.unknown.contains(&"declarations_of_that_time"));
    assert_eq!(old.compare(&now)["nodes"]["removed"]["count"], 0);
    assert_eq!(
        s.composition(&json!({"revision": 99}))
            .unwrap_err()
            .category,
        Category::NotFound
    );
    assert!(!format!("{:?}{diff}{seen}", now).contains("s3cret"));
    assert_eq!(files(&d.0), before);
}

#[test]
fn returning_to_the_same_profile_does_not_revive_an_approval() {
    let d = dir("aba");
    let s = store(&d, V1);
    let who = person("ana");
    let old = s.propose(&size(&s, 3), &who).unwrap();
    s.approve_plan(id(&old), &who).unwrap();
    for n in [2, 1] {
        let plan = s.propose(&size(&s, n), &who).unwrap();
        s.approve_plan(id(&plan), &who).unwrap();
        s.apply_plan(id(&plan), &who).unwrap();
    }
    assert_eq!(reason(s.apply_plan(id(&old), &who)), "change.stale");
}

/// Change the kept plan by hand, as time would.
fn kept(s: &ProfileStore, plan: &Value, f: impl FnOnce(&mut Value)) {
    let mut p = s.path.clone().into_os_string();
    p.push(".history");
    let file = files(&PathBuf::from(p))
        .into_iter()
        .map(|f| f.0)
        .find(|p| p.to_string_lossy().contains(id(plan)))
        .unwrap();
    let mut v: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    f(&mut v);
    std::fs::write(&file, v.to_string()).unwrap();
}

#[test]
fn an_approval_and_a_plan_run_out_and_a_clock_set_back_does_not_renew_them() {
    let d = dir("late");
    let s = store(&d, V1);
    let who = person("ana");
    let plan = s.propose(&size(&s, 2), &who).unwrap();
    const MIN: i64 = 60_000;
    for shift in [-16 * MIN, 5 * MIN] {
        s.approve_plan(id(&plan), &who).unwrap();
        kept(&s, &plan, |p| {
            p["approved"]["at"] = json!(p["approved"]["at"].as_i64().unwrap() + shift)
        });
        assert_eq!(
            reason(s.apply_plan(id(&plan), &who)),
            "change.needs_approval"
        );
    }
    s.approve_plan(id(&plan), &who).unwrap();
    kept(&s, &plan, |p| {
        p["at"] = json!(p["at"].as_i64().unwrap() - 25 * 60 * MIN)
    });
    assert_eq!(reason(s.apply_plan(id(&plan), &who)), "change.unknown_plan");
    assert_eq!(size_now(&s), 1);
}

#[test]
fn a_file_edited_by_hand_or_a_start_makes_an_approval_worthless() {
    let d = dir("edited");
    let s = store(&d, V1);
    let who = person("ana");
    let plan = s.propose(&size(&s, 2), &who).unwrap();
    s.approve_plan(id(&plan), &who).unwrap();
    let mut p = s.stored().unwrap().unwrap();
    p.settings.get_mut("@t/notes").unwrap()["size"] = json!(9);
    write_profile(&s.path, &p).unwrap();
    assert_eq!(reason(s.apply_plan(id(&plan), &who)), "change.stale");
    assert_eq!(size_now(&s), 9);
    let plan = s.propose(&size(&s, 2), &who).unwrap();
    s.approve_plan(id(&plan), &who).unwrap();
    start(&s);
    assert_eq!(reason(s.apply_plan(id(&plan), &who)), "change.stale");
}

#[test]
fn many_approvals_and_applies_at_once_make_one_change() {
    let d = dir("many");
    let s = store(&d, V1);
    let plan = s.propose(&size(&s, 2), &person("ana")).unwrap();
    let rival = s.propose(&size(&s, 3), &person("ana")).unwrap();
    let applied: usize = std::thread::scope(|t| {
        let tries: Vec<_> = (0..8)
            .map(|n| {
                let (s, plan) = (&s, if n % 2 == 0 { &plan } else { &rival });
                t.spawn(move || {
                    let who = person(&format!("p{n}"));
                    let _ = s.approve_plan(id(plan), &who);
                    s.apply_plan(id(plan), &who).is_ok()
                })
            })
            .collect();
        tries.into_iter().map(|t| t.join().unwrap() as usize).sum()
    });
    assert_eq!(applied, 1);
    let h = s.history_now(&json!({})).unwrap();
    let n = h["revisions"].as_array().unwrap().iter();
    assert_eq!(n.filter(|r| r["source"] == "plan").count(), 1, "{h}");
}
