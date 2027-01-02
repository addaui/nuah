// SPDX-License-Identifier: Apache-2.0
//! Accounts of `auth-password`: kept in the database, identified by an opaque subject that survives a rename ([ADR 0039]).
//!
//! [ADR 0039]: https://docs.addaui.com/nuah/adr/0039-accounts-belong-to-the-auth-plugin-and-live-in-the-database-faces-setup-and-console-are-plugins/

use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::Arc;

fn core() -> Core {
    // a seed that still says `name`, as every Profile saved before ADR 0089 does
    core_with(
        json!([{"username": "Root", "password_hash": AuthPassword::hash_password("first-password"), "roles": ["admin"]}]),
    )
}

/// The same instance with a clock the test moves.
fn core_at() -> (Core, Arc<FixedClock>) {
    let clock = FixedClock::at(1_800_000_000_000);
    let accounts = json!([{"username": "Root", "password_hash": AuthPassword::hash_password("first-password"), "roles": ["admin"]}]);
    (core_on(accounts, Arc::new(TestClock(clock.clone()))), clock)
}

fn core_with(accounts: Value) -> Core {
    core_on(accounts, Arc::new(StdClock))
}

fn core_on(accounts: Value, clock: Arc<dyn Plugin>) -> Core {
    let clock_id = clock.manifest().id;
    let mut p = Profile {
        name: "t".into(),
        ..Default::default()
    };
    p.enabled = [
        "@nuah/db-memory",
        "@nuah/auth-password",
        "@nuah/policy-roles",
        clock_id.as_str(),
        "@nuah/ids-random",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    p.settings.insert(
        "@nuah/auth-password".into(),
        json!({ "accounts": accounts }),
    );
    let list: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterMemory),
        Arc::new(AuthPassword),
        Arc::new(PolicyRoles),
        clock,
        Arc::new(StdIds),
    ];
    Core::start(&Distribution {
        name: "t".into(),
        catalog: Catalog(list),
        profile: p,
    })
    .unwrap_or_else(|e| panic!("{e:?}"))
}

fn anon() -> Identity {
    Identity::new("", "", &[])
}

fn sign_in(c: &Core, name: &str, pw: &str) -> Result<Value> {
    c.call_as(
        &anon(),
        "auth.sign_in",
        json!({"username": name, "password": pw}),
        None,
    )
    .map(|r| r.output)
}

fn as_who(c: &Core, who: &Value, op: &str, input: Value) -> Result<Value> {
    let who: Identity = serde_json::from_value(who.clone()).unwrap();
    c.call_as(&who, op, input, None).map(|r| r.output)
}

#[test]
fn the_subject_is_an_opaque_id_not_the_login_name_and_survives_a_rename() {
    let c = core();
    let root = sign_in(&c, "root", "first-password").unwrap()["who"].clone(); // names match without case
    let subject = root["subject"].as_str().unwrap().to_string();
    assert_ne!(subject.to_lowercase(), "root");

    as_who(
        &c,
        &root,
        "auth.account.update",
        json!({"subject": subject, "username": "boss"}),
    )
    .unwrap();
    assert!(
        sign_in(&c, "root", "first-password").is_err(),
        "the old name no longer signs in"
    );
    let again = sign_in(&c, "boss", "first-password").unwrap()["who"].clone();
    assert_eq!(
        again["subject"], root["subject"],
        "the same person keeps the same subject"
    );
}

#[test]
fn accounts_are_managed_by_the_people_allowed_to_and_the_last_admin_stays() {
    let c = core();
    let root = sign_in(&c, "Root", "first-password").unwrap()["who"].clone();
    let made = as_who(
        &c,
        &root,
        "auth.account.create",
        json!({"username": "sam", "password": "sam-secret-1", "roles": ["member"]}),
    )
    .unwrap();
    let sam = sign_in(&c, "sam", "sam-secret-1").unwrap()["who"].clone();
    assert_eq!(sam["subject"], made["subject"]);
    // a member may not manage accounts, and a taken name is a conflict
    assert!(as_who(&c, &sam, "auth.account.list", json!({})).is_err());
    let taken = as_who(
        &c,
        &root,
        "auth.account.create",
        json!({"username": "SAM", "password": "another-pass"}),
    )
    .unwrap_err();
    assert_eq!(taken.reason.as_deref(), Some("auth.username_taken"));
    // the only administrator cannot be disabled or demoted
    let root_subject = root["subject"].as_str().unwrap();
    for change in [json!({"disabled": true}), json!({"roles": ["member"]})] {
        let mut input = json!({"subject": root_subject});
        input
            .as_object_mut()
            .unwrap()
            .extend(change.as_object().unwrap().clone());
        assert_eq!(
            as_who(&c, &root, "auth.account.update", input)
                .unwrap_err()
                .reason
                .as_deref(),
            Some("auth.last_admin")
        );
    }
    // a disabled account cannot sign in, and a session it already holds stops working
    let token = sign_in(&c, "sam", "sam-secret-1").unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(c.authenticate(Some(&token)).is_ok());
    as_who(
        &c,
        &root,
        "auth.account.update",
        json!({"subject": made["subject"], "disabled": true}),
    )
    .unwrap();
    assert!(sign_in(&c, "sam", "sam-secret-1").is_err());
    assert!(c.authenticate(Some(&token)).is_err());
    // a new password replaces the old one
    as_who(
        &c,
        &root,
        "auth.account.set_password",
        json!({"subject": root_subject, "password": "second-password"}),
    )
    .unwrap();
    assert!(sign_in(&c, "root", "first-password").is_err());
    assert!(sign_in(&c, "root", "second-password").is_ok());
}

#[test]
fn a_seed_account_may_keep_the_subject_of_the_owner_so_what_they_made_stays_theirs() {
    let mut p = Profile {
        name: "t".into(),
        ..Default::default()
    };
    p.enabled = [
        "@nuah/db-memory",
        "@nuah/auth-password",
        "@nuah/policy-roles",
        "@nuah/clock-system",
        "@nuah/ids-random",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    p.settings.insert("@nuah/auth-password".into(), json!({"accounts": [{"username": "Sam", "subject": "owner", "password_hash": AuthPassword::hash_password("first-password"), "roles": ["member", "admin"]}]}));
    let list: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterMemory),
        Arc::new(AuthPassword),
        Arc::new(PolicyRoles),
        Arc::new(StdClock),
        Arc::new(StdIds),
    ];
    let c = Core::start(&Distribution {
        name: "t".into(),
        catalog: Catalog(list),
        profile: p,
    })
    .unwrap_or_else(|e| panic!("{e:?}"));
    let who = sign_in(&c, "sam", "first-password").unwrap()["who"].clone();
    assert_eq!(
        who["subject"], "owner",
        "the Owner of an instance without sign-in is this account"
    );
    // an account made later by the usual route still gets an opaque id, and cannot take an existing one
    let made = as_who(
        &c,
        &who,
        "auth.account.create",
        json!({"username": "Bea", "password": "another-password"}),
    )
    .unwrap();
    assert_ne!(made["subject"], "owner");
}

#[test]
fn a_person_changes_their_own_password_by_giving_the_current_one() {
    let c = core();
    let root = sign_in(&c, "Root", "first-password").unwrap()["who"].clone();
    as_who(
        &c,
        &root,
        "auth.account.create",
        json!({"username": "sam", "password": "sam-secret-1", "roles": ["member"]}),
    )
    .unwrap();
    let sam = sign_in(&c, "sam", "sam-secret-1").unwrap()["who"].clone();

    // a wrong current password changes nothing
    let wrong = as_who(
        &c,
        &sam,
        "auth.password.change",
        json!({"current": "not-the-password", "new": "sam-secret-2"}),
    )
    .unwrap_err();
    assert_eq!(wrong.reason.as_deref(), Some("auth.bad_credentials"));
    assert!(sign_in(&c, "sam", "sam-secret-1").is_ok());

    // a new password that is too short is refused before anything is checked
    assert!(as_who(
        &c,
        &sam,
        "auth.password.change",
        json!({"current": "sam-secret-1", "new": "short"})
    )
    .is_err());

    // the right current password changes it, and only theirs: the old one stops working, the new one works
    as_who(
        &c,
        &sam,
        "auth.password.change",
        json!({"current": "sam-secret-1", "new": "sam-secret-2"}),
    )
    .unwrap();
    assert!(sign_in(&c, "sam", "sam-secret-1").is_err());
    assert!(sign_in(&c, "sam", "sam-secret-2").is_ok());
    assert!(
        sign_in(&c, "Root", "first-password").is_ok(),
        "nobody else's password moved"
    );

    // someone who is not signed in cannot
    assert!(c
        .call_as(
            &anon(),
            "auth.password.change",
            json!({"current": "x", "new": "yyyyyyyy"}),
            None
        )
        .is_err());
}

#[test]
fn wrong_tries_at_the_current_password_have_a_limit_for_that_person_alone() {
    let (c, clock) = core_at();
    let root = sign_in(&c, "Root", "first-password").unwrap()["who"].clone();
    as_who(&c, &root, "auth.account.create", json!({"username": "sam", "password": "sam-secret-1"})).unwrap();
    let sam = sign_in(&c, "sam", "sam-secret-1").unwrap()["who"].clone();
    let change = |who: &Value, current: &str, new: &str| as_who(&c, who, "auth.password.change", json!({"current": current, "new": new}));
    let reason = |r: Result<Value>| r.unwrap_err().reason.unwrap_or_default();

    // a right one forgets the wrong ones before it
    for _ in 0..4 {
        assert_eq!(reason(change(&sam, "wrong", "sam-secret-2")), "auth.bad_credentials");
    }
    change(&sam, "sam-secret-1", "sam-secret-2").unwrap();

    // after five wrong ones even the right one waits, so a guesser is never told that a guess was right
    for _ in 0..5 {
        assert_eq!(reason(change(&sam, "wrong", "sam-secret-3")), "auth.bad_credentials");
    }
    let held = change(&sam, "sam-secret-2", "sam-secret-3").unwrap_err();
    assert_eq!((held.category, held.reason.as_deref()), (Category::Denied, Some("auth.too_many_attempts")));
    assert_eq!(held.params["retry_after"], 300);
    assert!(sign_in(&c, "sam", "sam-secret-2").is_ok(), "sam still signs in, and the password did not change");
    change(&root, "first-password", "second-password").unwrap();

    // trying while it waits does not make the wait longer
    clock.advance(299_000);
    assert_eq!(change(&sam, "wrong", "sam-secret-3").unwrap_err().params["retry_after"], 1);
    clock.advance(1_000);
    change(&sam, "sam-secret-2", "sam-secret-3").unwrap();
}

#[test]
fn guesses_made_at_the_same_time_count_one_by_one() {
    let (c, _) = core_at();
    let root = sign_in(&c, "Root", "first-password").unwrap()["who"].clone();
    let checked = std::thread::scope(|s| {
        let all: Vec<_> = (0..20)
            .map(|_| s.spawn(|| as_who(&c, &root, "auth.password.change", json!({"current": "wrong", "new": "second-password"})).unwrap_err().reason))
            .collect();
        all.into_iter().map(|t| t.join().unwrap()).filter(|r| r.as_deref() == Some("auth.bad_credentials")).count()
    });
    assert_eq!(checked, 5);
}

#[test]
fn a_limited_key_cannot_change_the_password_and_its_tries_do_not_count() {
    let (c, _) = core_at();
    let root = sign_in(&c, "Root", "first-password").unwrap()["who"].clone();
    let mut key = root.clone();
    key["limits"] = json!({"permissions": ["notes.read"]});
    for _ in 0..8 {
        let e = as_who(&c, &key, "auth.password.change", json!({"current": "first-password", "new": "second-password"})).unwrap_err();
        assert_eq!((e.category, e.reason.as_deref()), (Category::Denied, Some("auth.key_limited")));
    }
    as_who(&c, &root, "auth.password.change", json!({"current": "first-password", "new": "second-password"})).unwrap();
}

// ---- the username (ADR 0089) -------------------------------------------------------------------

#[test]
fn a_username_has_one_rule_when_it_is_made_or_changed() {
    let c = core();
    let root = sign_in(&c, "Root", "first-password").unwrap()["who"].clone();
    for bad in [
        "a",
        "has space",
        "way-too-long-way-too-long-way-too-long-way",
        "no@at",
        "émile",
    ] {
        let e = as_who(
            &c,
            &root,
            "auth.account.create",
            json!({"username": bad, "password": "long-enough-1"}),
        )
        .unwrap_err();
        assert_eq!(
            e.reason.as_deref(),
            Some("auth.bad_username"),
            "{bad:?} must be refused"
        );
    }
    let made = as_who(
        &c,
        &root,
        "auth.account.create",
        json!({"username": "Ana.B-1_2", "password": "long-enough-1"}),
    )
    .unwrap();
    // never case-sensitive, and the same rule when it is renamed
    assert!(sign_in(&c, "ana.b-1_2", "long-enough-1").is_ok());
    let e = as_who(
        &c,
        &root,
        "auth.account.update",
        json!({"subject": made["subject"], "username": "not valid"}),
    )
    .unwrap_err();
    assert_eq!(e.reason.as_deref(), Some("auth.bad_username"));
    // the list says `username`
    let list = as_who(&c, &root, "auth.account.list", json!({})).unwrap();
    assert!(list["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .all(|a| a["username"].is_string() && a.get("name").is_none()));
}

#[test]
fn every_account_operation_declares_what_it_returns() {
    // a Face's generated contract types the answers, and the Core checks each answer against its schema
    for p in [
        Arc::new(AuthPassword) as Arc<dyn Plugin>,
        Arc::new(AuthLocal),
        Arc::new(AuthOpen),
    ] {
        let m = p.manifest();
        for (op, decl) in &m.operations {
            assert!(
                !decl.output.is_null(),
                "{} {op} declares no output schema",
                m.id
            );
        }
    }
}

fn with_credential(c: &Core, credential: &str, op: &str, input: Value) -> Result<Value> {
    c.call(CallRequest {
        credential: Some(credential.into()),
        op: op.into(),
        input,
        key: None,
        contract: None,
    })
    .map(|r| r.output)
}

#[test]
fn an_api_key_acts_as_its_owner_until_it_is_revoked() {
    let c = core();
    let root = sign_in(&c, "root", "first-password").unwrap()["who"].clone();
    let made = as_who(&c, &root, "auth.keys.create", json!({"name": "my agent"})).unwrap();
    let key = made["key"].as_str().unwrap().to_string();
    assert!(key.starts_with("nuah_") && key.len() > 30, "{key}");
    // the key signs in as its owner, with the owner's rights
    assert_eq!(
        with_credential(&c, &key, "auth.who", json!({})).unwrap()["subject"],
        root["subject"]
    );
    assert!(
        with_credential(&c, &key, "auth.account.list", json!({})).is_ok(),
        "an admin's key can do what the admin can"
    );
    // the list names it and never shows it again
    let list = as_who(&c, &root, "auth.keys.list", json!({})).unwrap();
    assert_eq!(list["keys"][0]["name"], "my agent");
    assert_eq!(list["keys"][0]["id"], made["id"]);
    assert!(!list.to_string().contains(&key), "{list}");
    // revoked: it is nobody
    as_who(&c, &root, "auth.keys.revoke", json!({"id": made["id"]})).unwrap();
    assert_eq!(
        with_credential(&c, &key, "auth.who", json!({}))
            .unwrap_err()
            .category,
        Category::Unauthenticated
    );
    assert_eq!(
        as_who(&c, &root, "auth.keys.list", json!({})).unwrap()["keys"],
        json!([])
    );
}

#[test]
fn a_key_stops_with_its_account_and_only_its_owner_revokes_it() {
    let c = core();
    let root = sign_in(&c, "root", "first-password").unwrap()["who"].clone();
    let sam = as_who(
        &c,
        &root,
        "auth.account.create",
        json!({"username": "sam", "password": "sam-password-1", "roles": ["member"]}),
    )
    .unwrap()["subject"]
        .clone();
    let sam_who = sign_in(&c, "sam", "sam-password-1").unwrap()["who"].clone();
    let made = as_who(&c, &sam_who, "auth.keys.create", json!({"name": "laptop"})).unwrap();
    let key = made["key"].as_str().unwrap().to_string();
    // nobody else sees or revokes it
    assert_eq!(
        as_who(&c, &root, "auth.keys.list", json!({})).unwrap()["keys"],
        json!([])
    );
    assert!(as_who(&c, &root, "auth.keys.revoke", json!({"id": made["id"]})).is_err());
    assert!(with_credential(&c, &key, "auth.who", json!({})).is_ok());
    // a member's key cannot do what a member cannot
    assert_eq!(
        with_credential(&c, &key, "auth.account.list", json!({}))
            .unwrap_err()
            .category,
        Category::Denied
    );
    // a disabled account's keys stop at once
    as_who(
        &c,
        &root,
        "auth.account.update",
        json!({"subject": sam, "disabled": true}),
    )
    .unwrap();
    assert_eq!(
        with_credential(&c, &key, "auth.who", json!({}))
            .unwrap_err()
            .category,
        Category::Unauthenticated
    );
}

/// A plugin that keeps one Operation to itself: its Permission belongs to `plugin:@test/keeper` alone.
struct Keeper;
impl Plugin for Keeper {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": "@test/keeper", "version": "1.0.0", "namespaces": ["keeper"], "requires": {"capabilities": []},
            "permissions": {"keeper.own": {"description": "This plugin's own calls only", "default": ["plugin:@test/keeper"]},
                "keeper.use": {"description": "Ask the keeper", "default": ["admin"]}},
            "operations": {"keeper.secret": {"kind": "query", "permission": "keeper.own", "description": "What only the plugin may read"},
                "keeper.ask": {"kind": "outbound", "permission": "keeper.use", "description": "Reads it as the plugin itself"}}}))
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("keeper.secret", |_, _| Ok(json!({"secret": 7})));
        b.outbound("keeper.ask", |cx, _| {
            cx.call_as_self("keeper.secret", json!({}))
        });
    }
}

/// `plugin:<id>` is how a plugin calls as itself, so no account may hold it: neither a new one nor one that already has it.
#[test]
fn no_account_holds_a_plugins_own_role() {
    let hash = AuthPassword::hash_password("first-password");
    let mut p = Profile {
        name: "t".into(),
        ..Default::default()
    };
    p.enabled = [
        "@nuah/db-memory",
        "@nuah/auth-password",
        "@nuah/policy-roles",
        "@nuah/clock-system",
        "@nuah/ids-random",
        "@test/keeper",
    ]
    .map(String::from)
    .to_vec();
    // the seed stands for an account an earlier release let through
    p.settings.insert("@nuah/auth-password".into(), json!({"accounts": [{"username": "Root", "password_hash": hash, "roles": ["admin", "plugin:@test/keeper"]}]}));
    let list: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterMemory),
        Arc::new(AuthPassword),
        Arc::new(PolicyRoles),
        Arc::new(StdClock),
        Arc::new(StdIds),
        Arc::new(Keeper),
    ];
    let c = Core::start(&Distribution {
        name: "t".into(),
        catalog: Catalog(list),
        profile: p,
    })
    .unwrap_or_else(|e| panic!("{e:?}"));
    let token = sign_in(&c, "root", "first-password").unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();

    assert_eq!(
        c.authenticate(Some(&token)).unwrap().roles,
        ["admin"],
        "the role is dropped when the person is resolved"
    );
    assert_eq!(
        with_credential(&c, &token, "keeper.secret", json!({}))
            .unwrap_err()
            .category,
        Category::Denied
    );
    assert_eq!(
        with_credential(&c, &token, "keeper.ask", json!({})).unwrap()["secret"],
        7,
        "the plugin itself still may"
    );

    let made = json!({"username": "eve", "password": "long-enough", "roles": ["member", "plugin:@test/keeper"]});
    assert_eq!(
        with_credential(&c, &token, "auth.account.create", made)
            .unwrap_err()
            .reason
            .as_deref(),
        Some("auth.reserved_role")
    );
    let eve = with_credential(
        &c,
        &token,
        "auth.account.create",
        json!({"username": "eve", "password": "long-enough", "roles": ["member"]}),
    )
    .unwrap();
    let change = json!({"subject": eve["subject"], "roles": ["plugin:@test/keeper"]});
    assert_eq!(
        with_credential(&c, &token, "auth.account.update", change)
            .unwrap_err()
            .reason
            .as_deref(),
        Some("auth.reserved_role")
    );
}

/// The plugin as it was before its links were declared: the same work, version 2 of its data.
struct Earlier;
impl Plugin for Earlier {
    fn manifest(&self) -> Manifest {
        let mut v = serde_json::to_value(AuthPassword.manifest()).unwrap();
        v["data"] = json!({"schema": serde_json::from_str::<Value>(VERSION_2).unwrap()});
        serde_json::from_value(v).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        AuthPassword.bind(b);
        b.op("auth.account.create", |tx, mut account| {
            account["password_hash"] = json!(AuthPassword::hash_password(
                account["password"].as_str().unwrap(),
            ));
            let subject = seed_earlier_account(tx, &account)?;
            Ok(json!({"subject": subject}))
        });
    }
    fn fill(&self, s: &Value) -> Result<Option<PortImpl>> {
        AuthPassword.fill(s)
    }
    fn init_data(&self, tx: &mut Tx) -> Result<()> {
        for account in tx.settings()["accounts"].as_array().unwrap() {
            seed_earlier_account(tx, account)?;
        }
        Ok(())
    }
}

fn seed_earlier_account(tx: &mut Tx, account: &Value) -> Result<String> {
    let subject = tx.new_id();
    let username = account["username"].as_str().unwrap();
    tx.put("auth.accounts", &subject, json!({
        "username": username, "display": username, "password_hash": account["password_hash"],
        "roles": account["roles"], "disabled": false, "created_at": tx.now(),
    }), Expect::Absent)?;
    tx.put("auth.names", &username.to_lowercase(), json!({"subject": subject}), Expect::Absent)?;
    Ok(subject)
}

const VERSION_2: &str = r#"{"version": 2, "collections": {"auth.sessions": {"type": "object", "required": ["expires_at", "subject"], "properties": {"expires_at": {"type": "integer"}, "subject": {"type": "string"}}}, "auth.accounts": {"type": "object", "required": ["username", "display", "password_hash", "roles", "disabled", "created_at"], "properties": {"username": {"type": "string", "minLength": 1}, "display": {"type": "string"}, "password_hash": {"type": "string"}, "roles": {"type": "array", "items": {"type": "string"}}, "disabled": {"type": "boolean", "index": true}, "created_at": {"type": "integer"}}}, "auth.names": {"type": "object", "required": ["subject"], "properties": {"subject": {"type": "string"}}}, "auth.api_keys": {"type": "object", "required": ["id", "subject", "name", "created_at"], "properties": {"id": {"type": "string", "index": true}, "subject": {"type": "string", "index": true}, "name": {"type": "string"}, "created_at": {"type": "integer"}, "limits": {"type": "object"}, "expires_at": {"type": "integer"}}}}}"#;

fn kept(db: &std::path::Path, auth: Arc<dyn Plugin>) -> Core {
    let list: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterSqlite),
        auth,
        Arc::new(PolicyRoles),
        Arc::new(StdClock),
        Arc::new(StdIds),
        Arc::new(look::Look),
    ];
    let mut p = Profile {
        name: "t".into(),
        enabled: list.iter().map(|p| p.manifest().id).collect(),
        ..Default::default()
    };
    p.settings
        .insert("@nuah/db-sqlite".into(), json!({"path": db}));
    p.settings.insert("@nuah/auth-password".into(), json!({"accounts": [{"username": "root", "password_hash": AuthPassword::hash_password("first-password"), "roles": ["admin"]}]}));
    p.grants.insert("@t/look".into(), vec!["storage".into()]);
    Core::start(&Distribution {
        name: "t".into(),
        catalog: Catalog(list),
        profile: p,
    })
    .unwrap_or_else(|e| panic!("{e:?}"))
}
/// Tells what is stored, as the Console's storage page does.
mod look {
    use super::*;
    pub struct Look;
    impl Plugin for Look {
        fn manifest(&self) -> Manifest {
            serde_json::from_value(json!({"id": "@t/look", "version": "1.0.0", "namespaces": ["look"], "requires": {"capabilities": ["storage"]},
                "operations": {"look.sets": {"kind": "query", "public": true}}})).unwrap()
        }
        fn bind(&self, b: &mut Bindings) {
            b.op("look.sets", |tx, _| {
                Ok(json!({"sets": tx.storage()?.datasets()?}))
            });
        }
    }
}
fn coverage(c: &Core) -> Vec<(String, String)> {
    let v = c
        .call_as(&anon(), "look.sets", json!({}), None)
        .unwrap()
        .output;
    v["sets"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["collection"].as_str().unwrap().starts_with("auth."))
        .map(|s| {
            (
                s["collection"].as_str().unwrap().into(),
                s["coverage"].as_str().unwrap().into(),
            )
        })
        .collect()
}

/// Whoever is signed in stays so, keys go on working, and from then on a backup can show that nothing is missing from it.
#[test]
fn accounts_from_before_the_links_were_declared_are_brought_up_to_date() {
    let d = std::env::temp_dir().join(format!("nuah-accounts-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let db = d.join("a.db");
    let c = kept(&db, Arc::new(Earlier));
    let s = sign_in(&c, "root", "first-password").unwrap();
    let token = s["token"].as_str().unwrap().to_string();
    let key = as_who(&c, &s["who"], "auth.keys.create", json!({"name": "robot"})).unwrap()["key"]
        .as_str()
        .unwrap()
        .to_string();
    as_who(
        &c,
        &s["who"],
        "auth.account.create",
        json!({"username": "bob", "password": "another-password", "roles": ["member"]}),
    )
    .unwrap();
    assert!(
        coverage(&c).iter().all(|(_, is)| is == "not_stated"),
        "{:?}",
        coverage(&c)
    );
    drop(c);

    for _ in 0..2 {
        let c = kept(&db, Arc::new(AuthPassword));
        let all = coverage(&c);
        assert!(
            all.len() == 5 && all.iter().all(|(_, is)| is == "complete"),
            "{all:?}"
        );
        for credential in [&token, &key] {
            let who = with_credential(&c, credential, "auth.who", json!({})).unwrap();
            assert_eq!(who["subject"], s["who"]["subject"]);
        }
        let list = as_who(&c, &s["who"], "auth.account.list", json!({})).unwrap();
        assert_eq!(list["accounts"].as_array().unwrap().len(), 2, "{list}");
        // and new ones are made as before, each pointing at its account
        sign_in(&c, "bob", "another-password").unwrap();
        as_who(&c, &s["who"], "auth.keys.create", json!({"name": "second"})).unwrap();
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// Asks after somebody who is not there.
struct Asker;
impl Plugin for Asker {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": "@test/asker", "version": "1", "namespaces": ["asker"], "permissions": {"asker.use": {"default": ["admin"]}},
            "operations": {"asker.active": {"kind": "query", "permission": "asker.use"}}}))
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("asker.active", |tx, i| {
            Ok(json!({"active": tx.is_active(i["subject"].as_str().unwrap())?}))
        });
    }
}

#[test]
fn a_plugin_can_ask_whether_somebodys_account_is_still_open() {
    let start = |auth: Arc<dyn Plugin>, settings: Value| {
        let list: Vec<Arc<dyn Plugin>> = vec![
            Arc::new(AdapterMemory),
            auth.clone(),
            Arc::new(PolicyRoles),
            Arc::new(StdClock),
            Arc::new(StdIds),
            Arc::new(Asker),
        ];
        let mut p = Profile {
            name: "t".into(),
            enabled: list.iter().map(|p| p.manifest().id).collect(),
            ..Default::default()
        };
        p.settings.insert(auth.manifest().id, settings);
        Core::start(&Distribution {
            name: "t".into(),
            catalog: Catalog(list),
            profile: p,
        })
        .unwrap_or_else(|e| panic!("{e:?}"))
    };
    let c = start(
        Arc::new(AuthPassword),
        json!({"accounts": [{"username": "Root", "password_hash": AuthPassword::hash_password("first-password"), "roles": ["admin"]}]}),
    );
    let root = sign_in(&c, "root", "first-password").unwrap()["who"].clone();
    let active = |who: &str| {
        as_who(&c, &root, "asker.active", json!({"subject": who})).unwrap()["active"].clone()
    };
    let sam = as_who(
        &c,
        &root,
        "auth.account.create",
        json!({"username": "sam", "password": "a-made-up-one", "roles": ["member"]}),
    )
    .unwrap()["subject"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(active(&sam), true);
    as_who(
        &c,
        &root,
        "auth.account.update",
        json!({"subject": sam, "disabled": true}),
    )
    .unwrap();
    assert_eq!(active(&sam), false);
    assert_eq!(active("nobody"), false);
    assert_eq!(active(""), false);

    // a way to sign in that keeps no list of people says so, and does not guess
    struct NoList;
    impl Auth for NoList {
        fn name(&self) -> &str {
            "@test/no-list"
        }
        fn authenticate(&self, _: &dyn DbRead, _: &str, _: Millis) -> Result<Option<Identity>> {
            Ok(None)
        }
    }
    impl Plugin for NoList {
        fn manifest(&self) -> Manifest {
            serde_json::from_value(json!({"id": "@test/no-list", "version": "1", "fills": "auth"}))
                .unwrap()
        }
        fn fill(&self, _: &Value) -> Result<Option<PortImpl>> {
            Ok(Some(PortImpl::Auth(Arc::new(NoList))))
        }
    }
    // nor does an instance where nobody signs in: what people made while it had accounts is not shut for that
    for auth in [Arc::new(NoList) as Arc<dyn Plugin>, Arc::new(AuthLocal)] {
        let c = start(auth, json!({}));
        let me = json!(Identity::new("a", "a", &["admin"]));
        let got = as_who(&c, &me, "asker.active", json!({"subject": "sam"})).unwrap();
        assert_eq!(got["active"], Value::Null);
    }
}
