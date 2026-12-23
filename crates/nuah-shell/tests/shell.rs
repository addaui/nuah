// SPDX-License-Identifier: Apache-2.0
//! What the host offers plugins and operators (ADR 0041): the console changes the identity file through the
//! `shell` capability, and a locked-out operator can set a password from the command line.

use nuah_adapters::*;
use nuah_kernel::*;
use nuah_shell::change::Change;
use nuah_shell::edit::{write_profile, ProfileStore};
use nuah_shell::setup::{fill, missing, review, switch_sign_in, Answers, FirstAccount};
use serde_json::{json, Value};
use std::sync::Arc;

fn catalog() -> Catalog {
    let list: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterMemory),
        Arc::new(AuthPassword),
        Arc::new(PolicyRoles),
        Arc::new(StdClock),
        Arc::new(StdIds),
        Arc::new(nuah_http::Http::new()),
        Arc::new(nuah_console::Console),
    ];
    Catalog(list)
}

fn profile(grant_host: bool) -> Profile {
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
        "@nuah/http",
        "@nuah/console",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    p.settings.insert("@nuah/auth-password".into(), json!({"accounts": [{"username": "root", "password_hash": AuthPassword::hash_password("first-password"), "roles": ["admin"]}]}));
    p.settings
        .insert("@nuah/http".into(), json!({"listen": "127.0.0.1:0"}));
    p.grants.insert("@nuah/http".into(), vec!["serve".into()]);
    if grant_host {
        p.grants
            .insert("@nuah/console".into(), vec!["shell".into()]);
    }
    p
}

fn dir(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("nuah-shell-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn start(p: &Profile) -> Core {
    Core::start(&Distribution {
        name: "t".into(),
        catalog: catalog(),
        profile: p.clone(),
    })
    .unwrap_or_else(|e| panic!("{e:?}"))
}

fn sign_in(c: &Core, name: &str, pw: &str) -> Result<Identity> {
    let out = c
        .call_as(
            &Identity::new("", "", &[]),
            "auth.sign_in",
            json!({"username": name, "password": pw}),
            None,
        )?
        .output;
    Ok(serde_json::from_value(out["who"].clone()).unwrap())
}

#[test]
fn the_console_reads_and_changes_the_identity_file_and_asks_for_a_restart() {
    let d = dir("console");
    let path = d.join("t.json");
    let p = profile(true);
    write_profile(&path, &p).unwrap();
    let store = Arc::new(ProfileStore::new("t", catalog(), p.clone(), path.clone()));
    let core = start(&p);
    core.attach_shell(store.clone());
    let root = sign_in(&core, "root", "first-password").unwrap();

    // reading shows the catalog and hides the account hashes
    let got = core
        .call_as(&root, "console.profile.get", json!({}), None)
        .unwrap()
        .output;
    assert!(got["plugins"]
        .as_array()
        .unwrap()
        .iter()
        .any(|x| x["id"] == "@nuah/console"));
    assert!(
        !got.to_string().contains("$argon2"),
        "a password hash never reaches the browser"
    );

    // a draft that changes a setting, with the hidden secret sent back as it came, is saved and the old file is kept
    let mut draft = got["profile"].clone();
    draft["plugins"]["@nuah/auth-password"]["settings"]["session_hours"] = json!(5);
    let call = |who: &Identity, op: &str, input: Value| {
        core.call_as(who, op, input, None).map(|r| r.output)
    };
    let plan = call(
        &root,
        "console.change.plan",
        json!({"profile": draft, "base": got["base"]}),
    )
    .unwrap();
    assert_eq!(
        (&plan["ready"], &plan["state"]),
        (&json!(true), &json!("proposed")),
        "{plan}"
    );
    let id = json!({"plan": plan["plan"]});
    let e = call(&root, "console.change.apply", id.clone()).unwrap_err();
    assert_eq!(e.reason.as_deref(), Some("console.needs_approval"));
    // a key acts for a person; it is not that person deciding
    let agent = Identity {
        via: Some("key-1".into()),
        ..root.clone()
    };
    let e = call(&agent, "console.change.approve", id.clone()).unwrap_err();
    assert_eq!(e.reason.as_deref(), Some("console.not_a_person"));
    call(&root, "console.change.approve", id.clone()).unwrap();
    let saved = call(&agent, "console.change.apply", id.clone()).unwrap();
    assert_eq!(saved["restart_required"], true);
    // one approval, one change
    assert_eq!(
        call(&root, "console.change.apply", id)
            .unwrap_err()
            .reason
            .as_deref(),
        Some("console.unknown_plan")
    );
    let now: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        now["plugins"]["@nuah/auth-password"]["settings"]["session_hours"],
        5
    );
    assert!(
        now["plugins"]["@nuah/auth-password"]["settings"]["accounts"][0]["password_hash"]
            .as_str()
            .unwrap()
            .starts_with("$argon2"),
        "the secret the draft did not retype is kept"
    );
    let lock = std::fs::read_to_string(path.with_extension("lock")).unwrap();
    assert!(
        lock.contains("@nuah/http")
            && !lock.contains("$argon2")
            && !lock.contains("first-password")
    );
    assert!(now["contract"].is_string(), "the contract lock is written");

    // a draft that does not resolve writes nothing
    let before = std::fs::read_to_string(&path).unwrap();
    let mut bad = got["profile"].clone();
    bad["plugins"]["@test/no-such-plugin"] = json!({"enabled": true});
    // a draft made from what was there before is refused, whatever it holds: somebody's change would be lost
    let e = call(
        &root,
        "console.change.plan",
        json!({"profile": bad, "base": got["base"]}),
    )
    .unwrap_err();
    assert_eq!(e.reason.as_deref(), Some("console.stale"));
    let base = call(&root, "console.profile.get", json!({})).unwrap()["base"].clone();
    let plan = call(
        &root,
        "console.change.plan",
        json!({"profile": bad, "base": base}),
    )
    .unwrap();
    assert_eq!(plan["ready"], false);
    assert!(!plan["impact"]["introduced"].as_array().unwrap().is_empty());
    let e = call(
        &root,
        "console.change.approve",
        json!({"plan": plan["plan"]}),
    )
    .unwrap_err();
    assert_eq!(e.reason.as_deref(), Some("console.problems"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

    // check reports the same Problems without writing
    let c = core
        .call_as(
            &root,
            "console.profile.check",
            json!({"profile": bad}),
            None,
        )
        .unwrap()
        .output;
    assert!(!c["problems"].as_array().unwrap().is_empty());

    // restart is a request the host loop waits for
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    core.call_as(&root, "console.restart", json!({}), None)
        .unwrap();
    rt.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(2), store.restart.notified())
            .await
            .expect("the host was asked to restart")
    });

    // only administrators may
    core.call_as(
        &root,
        "auth.account.create",
        json!({"username": "sam", "password": "sam-secret-1", "roles": ["member"]}),
        None,
    )
    .unwrap();
    let sam = sign_in(&core, "sam", "sam-secret-1").unwrap();
    assert_eq!(
        core.call_as(&sam, "console.profile.get", json!({}), None)
            .unwrap_err()
            .category,
        Category::Denied
    );
    let _ = std::fs::remove_dir_all(d);
}

#[test]
fn the_console_needs_the_host_capability_granted_and_a_host_that_offers_it() {
    // not granted: the Resolver names the plugin, so the instance does not start half-trusted
    let problems = Core::check(&Distribution {
        name: "t".into(),
        catalog: catalog(),
        profile: profile(false),
    });
    assert!(
        problems.iter().any(|x| x.code == "capability_not_granted"
            && x.plugins == ["@nuah/console"]
            && x.message.contains("shell")),
        "{problems:?}"
    );
    // granted, but the program running the Core attached no services (an embedding that is not the host): a clear reason, nothing written
    let core = start(&profile(true));
    let root = sign_in(&core, "root", "first-password").unwrap();
    for (op, input) in [
        ("console.profile.get", json!({})),
        ("console.change.plan", json!({"profile": {}})),
        ("console.restart", json!({})),
    ] {
        let e = core.call_as(&root, op, input, None).unwrap_err();
        assert_eq!(e.reason.as_deref(), Some("console.no_shell"), "{op}");
    }
}

#[test]
fn a_locked_out_operator_can_set_a_password_from_the_command_line() {
    let core = start(&profile(true));
    assert!(sign_in(&core, "root", "wrong").is_err());
    nuah_shell::reset_password(&core, "ROOT", "a-new-password").unwrap();
    assert!(sign_in(&core, "root", "first-password").is_err());
    assert!(sign_in(&core, "root", "a-new-password").is_ok());
    assert!(
        nuah_shell::reset_password(&core, "nobody", "a-new-password")
            .unwrap_err()
            .contains("no account")
    );
}

#[test]
fn the_identity_file_is_nuah_json_unless_one_is_named() {
    let d = dir("identity");
    assert_eq!(
        nuah_shell::identity_path(None, Some(d.clone())),
        d.join("nuah.json")
    );
    assert_eq!(
        nuah_shell::identity_path(Some("x.json".into()), Some(d.clone())),
        std::path::PathBuf::from("x.json")
    );
}

#[test]
fn a_draft_is_checked_against_the_address_the_instance_listens_on_so_setup_and_console_see_what_start_would(
) {
    // the program listens off loopback (a container): a draft with local sign-in is a Problem now, not at the next start
    let d = dir("reach");
    let mut local = profile(false);
    local.enabled.retain(|e| e != "@nuah/auth-password");
    local.enabled.push("@nuah/auth-local".into());
    local.settings.remove("@nuah/auth-password");
    let mut cat = catalog().0;
    cat.push(Arc::new(AuthLocal));
    let store = ProfileStore::new("t", Catalog(cat), local.clone(), d.join("t.json"));
    assert!(
        store
            .check(&serde_json::to_value(&local).unwrap())
            .unwrap()
            .iter()
            .all(|p| p.code != "exceeds_reach"),
        "nothing says it is reachable yet"
    );

    store.set_default_reach(Some(Reach::of_listen("0.0.0.0:3000")));
    let draft = serde_json::to_value(&local).unwrap();
    assert!(
        store
            .check(&draft)
            .unwrap()
            .iter()
            .any(|p| p.code == "exceeds_reach"),
        "setup must see the problem before saving"
    );

    // the operator accepts it: the same draft goes through, and nothing is forbidden
    let mut accepted = draft.clone();
    accepted["accepted_risks"] = json!(["@nuah/auth-local"]);
    assert!(store
        .check(&accepted)
        .unwrap()
        .iter()
        .all(|p| p.code != "exceeds_reach"));
    assert_eq!(Reach::of_listen("127.0.0.1:3000"), Reach::ThisComputer);
    assert_eq!(Reach::of_listen("[::1]:3000"), Reach::ThisComputer);
    assert_eq!(Reach::of_listen("192.168.1.8:3000"), Reach::Network);
}

// ---- a password the person picks in the wizard for the settings area (ADR 0088) ---------------------

#[test]
fn a_settings_password_is_asked_for_hashed_and_stored_where_the_plugin_says() {
    let mut cat = catalog().0;
    cat.push(Arc::new(AuthOpen));
    let cat = Catalog(cat).descriptors();
    let mut p = profile(false);
    p.enabled.retain(|e| e != "@nuah/auth-password");
    p.settings.remove("@nuah/auth-password");
    p.enabled.push("@nuah/auth-open".into());

    // the plugin names the setting that holds the hash; nothing is stored yet
    let m = missing(&cat, &p);
    assert_eq!(
        (
            m.len(),
            m[0].input,
            m[0].plugin.as_str(),
            m[0].setting.as_str()
        ),
        (
            1,
            "settings_password",
            "@nuah/auth-open",
            "admin_password_hash"
        )
    );

    // too short is a Problem and changes nothing; an answer for another question does not fill this one
    let with = |pw: &str| Answers {
        settings_password: Some(pw.into()),
        ..Default::default()
    };
    let before = p.clone();
    assert_eq!(
        review(&cat, &p, &with("short"))[0].code,
        "settings_password_missing"
    );
    let other = Answers {
        first_account: Some(FirstAccount {
            username: "sam".into(),
            password: "long enough pw".into(),
            display: String::new(),
        }),
        ..Default::default()
    };
    assert!(fill(&cat, &mut p, &other, &["admin"], None).is_err());
    assert_eq!(
        serde_json::to_value(&p).unwrap(),
        serde_json::to_value(&before).unwrap()
    );

    // long enough is stored as a hash and never as the password
    assert_eq!(
        fill(&cat, &mut p, &with("long enough pw"), &["admin"], None).unwrap(),
        None
    );
    let stored = p.settings["@nuah/auth-open"]["admin_password_hash"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(stored.starts_with("$argon2") && !stored.contains("long enough pw"));
    // what is protected already is not asked for and not replaced
    assert!(missing(&cat, &p).is_empty());
    fill(&cat, &mut p, &with("another password"), &["admin"], None).unwrap();
    assert_eq!(p.settings["@nuah/auth-open"]["admin_password_hash"], stored);

    // a plugin that does not ask, or one that is off, needs nothing
    assert!(missing(&cat, &profile(false)).is_empty());
}

fn first(name: &str) -> Answers {
    Answers {
        first_account: Some(FirstAccount {
            username: name.into(),
            password: "long enough pw".into(),
            display: String::new(),
        }),
        ..Default::default()
    }
}

#[test]
fn switching_from_no_sign_in_makes_the_first_administrator_the_owner_so_nothing_is_lost() {
    let mut cat = catalog().0;
    cat.push(Arc::new(AuthOpen));
    cat.push(Arc::new(AuthLocal));
    let cat = Catalog(cat).descriptors();
    let mut p = profile(false);
    p.enabled.retain(|e| e != "@nuah/auth-password");
    p.settings.remove("@nuah/auth-password");
    p.enabled.push("@nuah/auth-open".into());
    p.bindings.insert("auth".into(), "@nuah/auth-open".into());
    let (q, who, adopts) = switch_sign_in(&cat, &p, "@nuah/auth-password", &first("Sam")).unwrap();
    assert!(adopts && who.as_deref() == Some("@nuah/auth-password"));
    assert!(
        !q.enabled.contains(&"@nuah/auth-open".to_string())
            && q.enabled.contains(&"@nuah/auth-password".to_string())
    );
    let a = &q.settings["@nuah/auth-password"]["accounts"][0];
    assert_eq!(
        (&a["username"], &a["subject"], &a["roles"]),
        (&json!("Sam"), &json!("owner"), &json!(["member", "admin"]))
    );
    assert!(
        !q.bindings.contains_key("auth"),
        "the old choice of Adapter goes"
    );
    assert!(
        q.enabled.contains(&"@nuah/db-memory".to_string()),
        "nothing else changes"
    );

    // an instance that has accounts is not given another first administrator
    let mut had = profile(false);
    had.enabled.retain(|e| e != "@nuah/auth-password");
    had.enabled.push("@nuah/auth-local".into());
    let (q, who, adopts) =
        switch_sign_in(&cat, &had, "@nuah/auth-password", &first("Eve")).unwrap();
    assert!(!adopts && who.is_none());
    assert_eq!(
        q.settings["@nuah/auth-password"],
        had.settings["@nuah/auth-password"]
    );

    // the answers must do, and only a way of signing in can be chosen
    let e = switch_sign_in(&cat, &p, "@nuah/auth-password", &Answers::default()).unwrap_err();
    assert_eq!(e.reason.as_deref(), Some("change.first_account"));
    assert!(switch_sign_in(&cat, &p, "@nuah/db-memory", &first("Sam")).is_err());
    assert!(switch_sign_in(&cat, &p, "@nuah/auth-local", &Answers::default()).is_ok());
}

/// A plugin with nothing but an id and the plugins it requires.
struct Bare(&'static str, &'static [&'static str]);
impl Plugin for Bare {
    fn manifest(&self) -> Manifest {
        let ns = self.0.trim_start_matches("@t/");
        serde_json::from_value(json!({"id": self.0, "version": "1.0.0", "namespaces": [ns], "requires": {"plugins": self.1}})).unwrap()
    }
}

#[test]
fn starting_without_a_plugin_also_leaves_out_the_plugins_that_need_it() {
    let mut list = catalog().0;
    list.push(Arc::new(Bare("@t/base", &[])));
    list.push(Arc::new(Bare("@t/mid", &["@t/base"])));
    list.push(Arc::new(Bare("@t/top", &["@t/mid"])));
    list.push(Arc::new(Bare("@t/free", &[])));
    let mut p = profile(false);
    p.enabled
        .extend(["@t/base", "@t/mid", "@t/top", "@t/free"].map(String::from));
    let (q, removed) = nuah_shell::edit::without(&Catalog(list), &p, "@t/base");
    assert_eq!(removed, vec!["@t/mid".to_string(), "@t/top".to_string()]);
    assert!(!q
        .enabled
        .iter()
        .any(|x| x.starts_with("@t/") && x != "@t/free"));
    assert!(q.enabled.contains(&"@t/free".to_string()));
}

/// A plugin that is only its Manifest.
struct RawM(Value);
impl Plugin for RawM {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(self.0.clone()).unwrap()
    }
}

#[test]
fn switching_off_the_plugin_that_defines_a_point_takes_out_the_plugins_that_need_it() {
    let mut list = catalog().0;
    list.push(Arc::new(RawM(json!({"id": "@t/editor", "version": "1.0.0", "namespaces": ["ed"],
        "defines": {"extension_points": {"ed.element": {"policy": "many", "version": "1.0.0", "input": {}}}}}))));
    list.push(Arc::new(RawM(json!({"id": "@t/el", "version": "1.0.0", "namespaces": ["el"], "requires": {"extension_points": ["ed.element@^1"]}}))));
    let mut p = profile(false);
    p.enabled.extend(["@t/editor", "@t/el"].map(String::from));
    let (q, removed) = nuah_shell::edit::without(&Catalog(list), &p, "@t/editor");
    assert_eq!(removed, vec!["@t/el".to_string()]);
    assert!(!q.enabled.contains(&"@t/el".to_string()));
}

#[test]
fn schema_check_prints_every_problem_and_says_whether_it_passes() {
    let old = json!({"version": 1, "collections": {"t.a": {"type": "object", "properties": {"a": {"type": "string"}, "b": {"type": "string"}}}}});
    let ok = json!({"version": 2, "collections": {"t.a": {"type": "object", "properties": {"c": {"type": "string", "renamed_from": ["a"]}, "b": {"type": "string"}}}}});
    let (text, pass) = nuah_shell::schema_check(&old, &ok);
    assert!(pass, "{text}");
    assert!(
        text.contains("t.a") && text.contains("rename a → c"),
        "{text}"
    );
    let bad = json!({"version": 2, "collections": {"t.a": {"type": "object", "properties": {"b": {"type": "integer"}, "x": {"type": "string", "renamed_from": ["q"]}, "q": {"type": "string"}}}}});
    let (text, pass) = nuah_shell::schema_check(&old, &bad);
    assert!(!pass);
    for want in ["field_missing", "t.a › a", "type_changed", "name_reused"] {
        assert!(text.contains(want), "{want} missing from:\n{text}");
    }
    let (text, pass) = nuah_shell::schema_check(&old, &json!({"collections": {}}));
    assert!(!pass && text.contains("version"), "{text}");
}

#[test]
fn moving_to_a_successor_is_saved_so_every_editor_of_the_profile_sees_it() {
    let mut list = catalog().0;
    list.push(Arc::new(RawM(
        json!({"id": "@t/new", "version": "1.0.0", "namespaces": ["new"], "replaces": ["@t/old"]}),
    )));
    let cat = Catalog(list);
    let mut p = profile(false);
    p.enabled.push("@t/old".into());
    p.settings.insert("@t/old".into(), json!({"keep": true}));
    let d = dir("successor");
    let path = d.join("nuah.json");
    write_profile(&path, &p).unwrap();
    let moved = nuah_shell::edit::move_to_successors(&cat, &path, &[]).unwrap();
    assert_eq!(moved, vec![("@t/old".to_string(), "@t/new".to_string())]);
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let text = saved.to_string();
    assert!(
        text.contains("@t/new") && !text.contains("@t/old"),
        "{text}"
    );
    // nothing to move: the file is left as it is
    let before = std::fs::read_to_string(&path).unwrap();
    assert!(nuah_shell::edit::move_to_successors(&cat, &path, &[])
        .unwrap()
        .is_empty());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
}

#[test]
fn the_components_a_distribution_is_built_from_are_read_from_its_lock() {
    let lock = r#"
[[package]]
name = "nuah-kernel"
version = "0.16.1"
source = "git+https://github.com/addaui/nuah?tag=v0.16.1#6dc85cd77a3f29503aef8fa7d8eab2bc96925460"

[[package]]
name = "nuah-prefs"
version = "0.9.0"
source = "git+https://github.com/addaui/nuah-plugins?tag=v0.9.0#278da7c4d88e0000000000000000000000000000"

[[package]]
name = "serde"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;
    let c = nuah_shell::components_from_lock(
        lock,
        &[
            ("Nuah", "nuah-kernel"),
            ("Nuah plugins", "nuah-prefs"),
            ("Missing", "nuah-nothing"),
        ],
    );
    assert_eq!(
        c,
        json!([
            {"name": "Nuah", "version": "v0.16.1", "commit": "6dc85cd77a3f29503aef8fa7d8eab2bc96925460"},
            {"name": "Nuah plugins", "version": "v0.9.0", "commit": "278da7c4d88e0000000000000000000000000000"},
        ])
    );
    // a path dependency (a local checkout) has no tag or commit: it says so
    let local = "[[package]]\nname = \"nuah-kernel\"\nversion = \"0.16.1\"\n";
    assert_eq!(
        nuah_shell::components_from_lock(local, &[("Nuah", "nuah-kernel")]),
        json!([{"name": "Nuah", "version": "0.16.1", "commit": null}])
    );
}

#[test]
fn what_an_instance_is_built_from_is_shown_to_signed_in_people_only() {
    let c = start(&profile(true));
    c.set_about(json!({"name": "madar", "version": "0.3.0", "commit": "abc123", "components": []}));
    let who = Identity::new("u1", "Ann", &["member"]);
    assert_eq!(c.describe(&who)["about"]["commit"], "abc123");
    assert!(
        c.describe_public().get("about").is_none(),
        "a stranger does not learn the exact build"
    );
}

#[test]
fn a_saved_profile_is_brought_up_to_what_the_product_needs_and_the_earlier_file_is_kept() {
    let p = profile(false);
    let d = dir("upgrade");
    let path = d.join("nuah.json");
    write_profile(&path, &p).unwrap();
    let before = std::fs::read_to_string(&path).unwrap();
    let notes = nuah_shell::edit::upgrade_saved(&path, &mut |p| {
        p.enabled.push("@t/needed".into());
        vec!["@t/needed is now enabled".into()]
    })
    .unwrap();
    assert_eq!(notes, ["@t/needed is now enabled"]);
    assert!(std::fs::read_to_string(&path)
        .unwrap()
        .contains("@t/needed"));
    let mut backup = path.as_os_str().to_owned();
    backup.push(".before-upgrade");
    assert_eq!(
        std::fs::read_to_string(std::path::PathBuf::from(backup)).unwrap(),
        before,
        "the earlier file is kept as it was"
    );
    // nothing to do: the file is not touched
    let now = std::fs::read_to_string(&path).unwrap();
    assert!(nuah_shell::edit::upgrade_saved(&path, &mut |_| vec![])
        .unwrap()
        .is_empty());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), now);
}

#[test]
fn two_setups_at_once_never_make_two_first_administrators() {
    let d = dir("initialization");
    let mut start = profile(true);
    start.settings.remove("@nuah/auth-password");
    let store = ProfileStore::new("t", catalog(), start.clone(), d.join("profile.json"));
    let base = store.base().unwrap();
    let try_with = |name: &str| {
        let mut p = start.clone();
        let who = fill(
            &store.catalog.descriptors(),
            &mut p,
            &first(name),
            &["admin"],
            None,
        )
        .unwrap();
        store.change_now(&Change::Profile {
            profile: Box::new(p),
            base: Some(base.clone()),
            first_account: who,
        })
    };
    let out = std::thread::scope(|s| {
        let (a, b) = (
            s.spawn(|| try_with("first")),
            s.spawn(|| try_with("second")),
        );
        [a.join().unwrap(), b.join().unwrap()]
    });
    assert_eq!(out.iter().filter(|r| r.is_ok()).count(), 1, "{out:?}");
    assert_eq!(
        out.iter()
            .find_map(|r| r.as_ref().err())
            .unwrap()
            .reason
            .as_deref(),
        Some("change.stale")
    );
    let p = store.stored().unwrap().unwrap();
    assert_eq!(
        p.settings["@nuah/auth-password"]["accounts"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    // reading it again does not help either: there is an administrator now
    let e = store
        .change_now(&Change::Profile {
            profile: Box::new(p),
            base: Some(store.base().unwrap()),
            first_account: Some("@nuah/auth-password".into()),
        })
        .unwrap_err();
    assert_eq!(
        e.params["problems"][0]["code"],
        "first_account_already_initialized"
    );
    std::fs::remove_dir_all(d).unwrap();
}

#[test]
fn an_approval_ends_when_the_one_who_gave_it_may_no_longer_approve() {
    let d = dir("withdrawn");
    let path = d.join("t.json");
    let mut p = profile(true);
    p.changes.approval = Approval::AnotherPerson;
    write_profile(&path, &p).unwrap();
    let store = Arc::new(ProfileStore::new("t", catalog(), p.clone(), path.clone()));
    let run = store.begin(&[]).unwrap();
    let core = start(&p);
    core.attach_shell(store.clone());
    store.ready(&run, &core).unwrap();
    let root = sign_in(&core, "root", "first-password").unwrap();
    let call = |who: &Identity, op: &str, input: Value| {
        core.call_as(who, op, input, None).map(|r| r.output)
    };
    let ben = call(
        &root,
        "auth.account.create",
        json!({"username": "ben", "password": "second-password", "roles": ["admin"]}),
    )
    .unwrap()["subject"]
        .clone();
    let who = sign_in(&core, "ben", "second-password").unwrap();
    let planned = || {
        let got = call(&root, "console.profile.get", json!({})).unwrap();
        let mut draft = got["profile"].clone();
        draft["plugins"]["@nuah/auth-password"]["settings"]["session_hours"] = json!(5);
        let plan = call(
            &root,
            "console.change.plan",
            json!({"profile": draft, "base": got["base"]}),
        )
        .unwrap();
        let id = json!({"plan": plan["plan"]});
        call(&who, "console.change.approve", id.clone()).unwrap();
        id
    };
    let before = std::fs::read_to_string(&path).unwrap();
    let id = planned();
    let operator = nuah_shell::ledger::Actor::operator();
    for (change, back) in [
        (json!({"roles": ["member"]}), json!({"roles": ["admin"]})),
        (json!({"disabled": true}), json!({"disabled": false})),
    ] {
        let update = |mut v: Value| {
            v["subject"] = ben.clone();
            call(&root, "auth.account.update", v).unwrap();
        };
        update(change);
        // whoever applies it, from the Console or at the machine
        let e = call(&root, "console.change.apply", id.clone()).unwrap_err();
        assert_eq!(e.reason.as_deref(), Some("console.needs_approval"), "{e:?}");
        let e = store
            .apply_plan(id["plan"].as_str().unwrap(), &operator)
            .unwrap_err();
        assert_eq!(e.reason.as_deref(), Some("change.needs_approval"), "{e:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
        update(back);
    }
    call(&root, "console.change.apply", id).unwrap();
    assert_ne!(std::fs::read_to_string(&path).unwrap(), before);
}
