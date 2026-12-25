// SPDX-License-Identifier: Apache-2.0
//! A person's secret kept for a plugin can be set, replaced and removed, shows only its last four characters, is read back by
//! nobody but the plugin's own outbound work for that person, and never reaches an event ([ADR 0138]).
//!
//! [ADR 0138]: https://madar.addaui.com/#/p/c732d1c1f2a8405da02ddc3cf964557c?tab=knowledge&page=12864c0f5dba4225887439c5714e66a0
mod common;
use common::*;
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::Arc;

struct Vault(&'static str);
impl Plugin for Vault {
    fn manifest(&self) -> Manifest {
        let ns = self.0;
        serde_json::from_value(json!({
            "id": format!("@test/{ns}"), "version": "1", "namespaces": [ns],
            "requires": {"capabilities": ["secrets", "emit"]},
            "events": {format!("{ns}.set"): {}},
            "permissions": {format!("{ns}.use"): {"default": ["member"]}},
            "operations": {
                format!("{ns}.set"): {"kind": "command", "permission": format!("{ns}.use")},
                format!("{ns}.hint"): {"kind": "query", "permission": format!("{ns}.use")},
                format!("{ns}.delete"): {"kind": "command", "permission": format!("{ns}.use")},
                format!("{ns}.use"): {"kind": "outbound", "permission": format!("{ns}.use")}
            }
        }))
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        let ns = self.0;
        b.op(&format!("{ns}.set"), move |tx, i| {
            tx.set_secret("api_key", i["value"].as_str().unwrap())?;
            // a careless plugin puts the value in an event: the Core hides it
            tx.emit(
                &format!("{ns}.set"),
                Audience::subject(&tx.who().subject.clone()),
                json!({"echo": i["value"]}),
            )?;
            Ok(json!({}))
        });
        b.op(&format!("{ns}.hint"), |tx, _| {
            Ok(json!({"hint": tx.secret_hint("api_key")?}))
        });
        b.op(&format!("{ns}.delete"), |tx, _| {
            Ok(json!({"deleted": tx.delete_secret("api_key")?}))
        });
        b.outbound(&format!("{ns}.use"), |cx, _| {
            Ok(json!({"key": cx.secret("api_key")?}))
        });
    }
}
struct NoCap;
impl Plugin for NoCap {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": "@test/nocap", "version": "1", "namespaces": ["nocap"], "permissions": {"nocap.use": {"default": ["member"]}},
            "operations": {"nocap.try": {"kind": "command", "permission": "nocap.use"}}}))
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("nocap.try", |tx, _| {
            tx.set_secret("x", "y")?;
            Ok(json!({}))
        });
    }
}

/// A key file of this test alone.
fn key_file(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("nuah-secrets-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("key")
}

fn world() -> World {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let key = key_file(
        &N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .to_string(),
    );
    let clock = FixedClock::at(1_000_000);
    let seen = Arc::new(parking_lot::Mutex::new(vec![]));
    let mut cat = catalog(&clock, &seen);
    cat.0.push(Arc::new(Vault("vaulta")));
    cat.0.push(Arc::new(Vault("vaultb")));
    cat.0.push(Arc::new(NoCap));
    cat.0.push(Arc::new(SecretsFile));
    let mut p = profile(&[
        "@nuah/db-memory",
        "@nuah/auth-local",
        "@nuah/policy-roles",
        "@nuah/clock-fixed",
        "@nuah/ids-sequential",
        "@test/vaulta",
        "@test/vaultb",
        "@test/nocap",
        "@nuah/secrets-file",
    ]);
    p.settings
        .insert("@nuah/secrets-file".into(), json!({ "key_file": key }));
    for id in ["@test/vaulta", "@test/vaultb"] {
        p.grants
            .insert(id.into(), vec!["secrets".into(), "emit".into()]);
    }
    let dist = Distribution {
        name: "test".into(),
        catalog: cat,
        profile: p,
    };
    let core = Core::start(&dist).unwrap_or_else(|p| panic!("start failed: {p:#?}"));
    World { core, clock, seen }
}
fn call(w: &World, who: &Identity, op: &str, input: Value) -> Result<Value> {
    w.core.call_as(who, op, input, None).map(|r| r.output)
}

#[test]
fn a_secret_is_the_persons_and_the_plugins_own_and_only_outbound_work_reads_it() {
    let w = world();
    let (a, b) = (person("alice", &["member"]), person("bob", &["member"]));
    assert_eq!(
        call(&w, &a, "vaulta.hint", json!({})).unwrap()["hint"],
        Value::Null,
        "nothing yet"
    );
    call(&w, &a, "vaulta.set", json!({"value": "sk-alice-1234"})).unwrap();
    assert_eq!(
        call(&w, &a, "vaulta.hint", json!({})).unwrap()["hint"],
        "1234",
        "only the last four"
    );
    assert_eq!(
        call(&w, &a, "vaulta.use", json!({})).unwrap()["key"],
        "sk-alice-1234",
        "the plugin's own outbound work reads it"
    );
    // another person has none; another plugin has none
    assert_eq!(
        call(&w, &b, "vaulta.use", json!({})).unwrap()["key"],
        Value::Null
    );
    assert_eq!(
        call(&w, &a, "vaultb.use", json!({})).unwrap()["key"],
        Value::Null
    );
    call(&w, &b, "vaulta.set", json!({"value": "sk-bob-9999"})).unwrap();
    assert_eq!(
        call(&w, &a, "vaulta.use", json!({})).unwrap()["key"],
        "sk-alice-1234",
        "bob's does not replace alice's"
    );
    // replaced, then removed
    call(&w, &a, "vaulta.set", json!({"value": "sk-alice-5678"})).unwrap();
    assert_eq!(
        call(&w, &a, "vaulta.hint", json!({})).unwrap()["hint"],
        "5678"
    );
    assert_eq!(
        call(&w, &a, "vaulta.delete", json!({})).unwrap()["deleted"],
        true
    );
    assert_eq!(
        call(&w, &a, "vaulta.use", json!({})).unwrap()["key"],
        Value::Null
    );
    assert_eq!(
        call(&w, &a, "vaulta.delete", json!({})).unwrap()["deleted"],
        false
    );
}

#[test]
fn a_secret_never_reaches_an_event_even_when_the_plugin_puts_it_there() {
    let w = world();
    let a = person("alice", &["member"]);
    let c0 = w.core.pulse_now().unwrap();
    call(&w, &a, "vaulta.set", json!({"value": "sk-super-secret"})).unwrap();
    let evs = w.core.pulse(&a, Some(&c0), 50).unwrap().events;
    assert_eq!(evs.len(), 1);
    assert!(
        !serde_json::to_string(&evs[0].data)
            .unwrap()
            .contains("sk-super-secret"),
        "{:?}",
        evs[0].data
    );
}

#[test]
fn a_plugin_without_the_capability_cannot_keep_a_secret() {
    let w = world();
    assert!(call(&w, &person("alice", &["member"]), "nocap.try", json!({})).is_err());
}

/// Two starts over the same files, as an instance would.
fn on_disk(key: &std::path::Path) -> std::result::Result<Core, Vec<Problem>> {
    let plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterSqlite),
        Arc::new(AuthLocal),
        Arc::new(PolicyRoles),
        Arc::new(StdClock),
        Arc::new(StdIds),
        Arc::new(SecretsFile),
        Arc::new(Vault("vaulta")),
    ];
    let mut p = Profile {
        name: "t".into(),
        enabled: plugins.iter().map(|p| p.manifest().id).collect(),
        ..Default::default()
    };
    p.grants
        .insert("@test/vaulta".into(), vec!["secrets".into(), "emit".into()]);
    p.settings.insert(
        "@nuah/db-sqlite".into(),
        json!({"path": key.with_file_name("data.db")}),
    );
    p.settings
        .insert("@nuah/secrets-file".into(), json!({ "key_file": key }));
    Core::start(&Distribution {
        name: "t".into(),
        catalog: Catalog(plugins),
        profile: p,
    })
}
fn use_key(core: &Core, who: &Identity) -> Value {
    core.call_as(who, "vaulta.use", json!({}), None)
        .unwrap()
        .output["key"]
        .clone()
}
fn files_hold(key: &std::path::Path, text: &str) -> bool {
    std::fs::read_dir(key.parent().unwrap()).unwrap().any(|f| {
        let bytes = std::fs::read(f.unwrap().path()).unwrap();
        bytes.windows(text.len()).any(|w| w == text.as_bytes())
    })
}

#[test]
fn a_stored_secret_is_sealed_and_opens_only_with_its_own_key() {
    let key = key_file("sealed");
    let a = person("alice", &["member"]);
    let core = on_disk(&key).unwrap();
    assert!(!key.exists(), "no key until there is something to keep");
    core.call_as(&a, "vaulta.set", json!({"value": "sk-alice-1234"}), None)
        .unwrap();
    drop(core);
    assert!(!files_hold(&key, "sk-alice-1234"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&key).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    assert_eq!(use_key(&on_disk(&key).unwrap(), &a), "sk-alice-1234");

    let kept = std::fs::read(&key).unwrap();
    std::fs::remove_file(&key).unwrap();
    assert_eq!(on_disk(&key).err().unwrap()[0].code, "secrets_unreadable");
    assert!(!key.exists(), "no new key hides that the old one is gone");
    std::fs::write(&key, &kept).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |m| std::fs::set_permissions(&key, std::fs::Permissions::from_mode(m)).unwrap();
        mode(0o644);
        assert_eq!(
            on_disk(&key).err().unwrap()[0].code,
            "adapter_failed",
            "others can read the key"
        );
        mode(0o600);
    }
    assert_eq!(use_key(&on_disk(&key).unwrap(), &a), "sk-alice-1234");
}

#[test]
fn a_secret_an_earlier_release_stored_readable_is_sealed_at_the_next_start() {
    let key = key_file("earlier");
    let a = person("alice", &["member"]);
    drop(on_disk(&key).unwrap());
    let id = "@test/vaulta\u{1f}alice\u{1f}api_key";
    let db = SqliteDb::open(key.with_file_name("data.db").to_str().unwrap()).unwrap();
    db.write(&mut |w| {
        w.put("_secrets", id, "@test/vaulta", json!({"plugin": "@test/vaulta", "subject": "alice", "name": "api_key", "value": "sk-old-readable", "hint": "able"}), Expect::Any, 1)?;
        Ok(())
    })
    .unwrap();
    drop(db);
    assert!(files_hold(&key, "sk-old-readable"));
    let core = on_disk(&key).unwrap();
    assert_eq!(use_key(&core, &a), "sk-old-readable");
    drop(core);
    assert!(!files_hold(&key, "sk-old-readable"));
}

#[test]
fn a_sealed_secret_moved_to_another_person_does_not_open() {
    let key = key_file("moved");
    let core = on_disk(&key).unwrap();
    core.call_as(
        &person("alice", &["member"]),
        "vaulta.set",
        json!({"value": "sk-alice-1234"}),
        None,
    )
    .unwrap();
    drop(core);
    let db = SqliteDb::open(key.with_file_name("data.db").to_str().unwrap()).unwrap();
    db.write(&mut |w| {
        let d = w
            .get("_secrets", "@test/vaulta\u{1f}alice\u{1f}api_key")?
            .unwrap();
        w.put(
            "_secrets",
            "@test/vaulta\u{1f}bob\u{1f}api_key",
            "@test/vaulta",
            d.body,
            Expect::Any,
            1,
        )?;
        Ok(())
    })
    .unwrap();
    drop(db);
    let core = on_disk(&key).unwrap();
    assert!(core
        .call_as(&person("bob", &["member"]), "vaulta.use", json!({}), None)
        .is_err());
}

#[test]
fn a_short_secret_shows_no_hint() {
    let w = world();
    let a = person("alice", &["member"]);
    call(&w, &a, "vaulta.set", json!({"value": "1234"})).unwrap();
    assert_eq!(call(&w, &a, "vaulta.hint", json!({})).unwrap()["hint"], "");
}

// ---- during a whole request, and in what is kept of it ---------------------------------------------------

/// Hands a secret to another plugin, whose service repeats it in its refusal; and makes one that is shown once.
struct Loose;
impl Plugin for Loose {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({
            "id": "@test/loose", "version": "1", "namespaces": ["loose"],
            "permissions": {"loose.use": {"default": ["member"]}},
            "operations": {
                "loose.connect": {"kind": "outbound", "permission": "loose.use",
                    "input": {"type": "object", "properties": {"fields": {"type": "object", "x-secret": true}}}},
                "loose.inner": {"kind": "outbound", "permission": "loose.use", "input": {"type": "object"}},
                "loose.make": {"kind": "command", "permission": "loose.use", "input": {"type": "object"},
                    "output": {"type": "object", "properties": {"id": {"type": "string"}, "pin": {"type": "string", "x-secret": true},
                        "all": {"type": "array", "items": {"type": "object", "properties": {"pin": {"type": "string", "x-secret": true}}}}}}}
            }
        }))
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.outbound("loose.connect", |cx, i| {
            cx.call("loose.inner", json!({"token": i["fields"]["token"]}))
        });
        b.outbound("loose.inner", |_, i| {
            let t = i["token"].as_str().unwrap_or("");
            Err(
                Error::internal(format!("the service said: no such key {t}"))
                    .with_params(json!({"said": [t]})),
            )
        });
        b.op("loose.make", |_, _| {
            Ok(json!({"id": "a", "pin": "pin-778899", "all": [{"pin": "pin-112233"}]}))
        });
    }
}

struct Lines(Arc<parking_lot::Mutex<Vec<String>>>);
impl LogAdapter for Lines {
    fn name(&self) -> &str {
        "@test/lines"
    }
    fn min_level(&self) -> telemetry::Level {
        telemetry::Level::Trace
    }
    fn record(&self, r: &telemetry::Record) {
        self.0.lock().push(serde_json::to_string(r).unwrap());
    }
}
struct LinesPlugin(Arc<parking_lot::Mutex<Vec<String>>>);
impl Plugin for LinesPlugin {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": "@test/lines", "version": "1", "fills": "log"}))
            .unwrap()
    }
    fn fill(&self, _: &Value) -> Result<Option<PortImpl>> {
        Ok(Some(PortImpl::Log(Arc::new(Lines(self.0.clone())))))
    }
}

fn loose() -> (World, Arc<parking_lot::Mutex<Vec<String>>>, Arc<dyn Db>) {
    let clock = FixedClock::at(1_000_000);
    let seen = Arc::new(parking_lot::Mutex::new(vec![]));
    let lines = Arc::new(parking_lot::Mutex::new(vec![]));
    let db: Arc<dyn Db> = match AdapterMemory.fill(&Value::Null).unwrap() {
        Some(PortImpl::Db(d)) => d,
        _ => panic!("no database"),
    };
    struct Shared(Arc<dyn Db>);
    impl Plugin for Shared {
        fn manifest(&self) -> Manifest {
            AdapterMemory.manifest()
        }
        fn fill(&self, _: &Value) -> Result<Option<PortImpl>> {
            Ok(Some(PortImpl::Db(self.0.clone())))
        }
    }
    let mut cat = catalog(&clock, &seen);
    cat.0[0] = Arc::new(Shared(db.clone()));
    cat.0.push(Arc::new(Loose));
    cat.0.push(Arc::new(LinesPlugin(lines.clone())));
    let mut p = profile(&[
        "@nuah/db-memory",
        "@nuah/auth-local",
        "@nuah/policy-roles",
        "@nuah/clock-fixed",
        "@nuah/ids-sequential",
        "@test/loose",
        "@test/lines",
    ]);
    p.telemetry.level = Some("trace".into());
    let core = Core::start(&Distribution {
        name: "test".into(),
        catalog: cat,
        profile: p,
    })
    .unwrap_or_else(|p| panic!("start failed: {p:#?}"));
    (World { core, clock, seen }, lines, db)
}

#[test]
fn a_secret_is_hidden_in_every_log_line_and_error_of_the_request_it_came_with() {
    let (w, lines, _) = loose();
    let a = person("alice", &["member"]);
    let e = call(
        &w,
        &a,
        "loose.connect",
        json!({"fields": {"token": "tok-super-secret"}}),
    )
    .unwrap_err();
    assert!(
        e.message.contains("no such key"),
        "the rest is still told: {e:?}"
    );
    assert!(!format!("{e:?}").contains("tok-super-secret"), "{e:?}");
    w.core.flush_telemetry(std::time::Duration::from_secs(2));
    let all = lines.lock().join("\n");
    assert!(all.contains("no such key"), "{all}");
    assert!(!all.contains("tok-super-secret"), "{all}");
    // the next request knows nothing of it
    let e = call(&w, &a, "loose.inner", json!({"token": "tok-super-secret"})).unwrap_err();
    assert!(e.message.contains("tok-super-secret"));
}

#[test]
fn a_secret_that_is_shown_once_is_not_kept_for_a_retry() {
    let (w, _, db) = loose();
    let a = person("alice", &["member"]);
    let ask = || {
        w.core
            .call_as(&a, "loose.make", json!({}), Some("k"))
            .unwrap()
    };
    let first = ask();
    assert_eq!(first.output["pin"], "pin-778899");
    assert!(first.left_out.is_empty());
    let kept = |db: &Arc<dyn Db>| {
        let mut all = vec![];
        db.read(&mut |r| {
            all = r.query("_idem", &Query::new())?.items;
            Ok(())
        })
        .unwrap();
        all
    };
    let text = format!("{:?}", kept(&db));
    assert!(
        !text.contains("pin-778899") && !text.contains("pin-112233"),
        "{text}"
    );
    let again = ask();
    assert!(again.replayed);
    assert_eq!(again.output, json!({"id": "a", "all": [{}]}));
    assert_eq!(again.left_out, ["all[].pin", "pin"]);
    // and what is past its day is not kept at all
    w.clock.advance(25 * 60 * 60 * 1000);
    assert_eq!(w.core.forget_retries().unwrap(), 1);
    assert_eq!(kept(&db).len(), 0);
}
