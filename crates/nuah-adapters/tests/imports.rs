// SPDX-License-Identifier: Apache-2.0
//! Contracts apart from providers, and named imports the operator connects (doctrine BIND-01 to BIND-04).
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

fn closed(props: Value, required: Value) -> Value {
    json!({"type":"object","additionalProperties":false,"properties":props,"required":required})
}
fn text() -> Value {
    json!({"type":"string"})
}
/// The promise: read a document you own.
fn contract() -> Value {
    json!({"id":"@test/documents","version":"1.1.0","steward":"test","description":"Documents a person can read",
        "operations":{
            "make":{"kind":"command","description":"Make one","input":closed(json!({"title":text()}),json!(["title"])),"output":closed(json!({"id":text()}),json!(["id"])),
                "effects":{"changes":"Adds a document","recovery":"irreversible"}},
            "get":{"kind":"query","description":"Read one","input":closed(json!({"id":text()}),json!(["id"])),"output":closed(json!({"id":text(),"title":text()}),json!(["id","title"])),
                "reasons":{"missing":"There is no such document"}}},
        "events":{"created":{"description":"One was made","data":closed(json!({"id":text()}),json!(["id"]))}},
        "obligations":["Only its owner may read a document."],
        "cases":[{"name":"a document is its owner's","steps":[
            {"as":"ada","call":"make","input":{"title":"Plan"},"save":{"doc":"id"}},
            {"as":"ada","call":"get","input":{"id":{"$saved":"doc"}},"gives":{"title":"Plan"}},
            {"as":"bob","call":"get","input":{"id":{"$saved":"doc"}},"fails":["missing","denied","not_found"]}]}]})
}
/// Keeps the contract under names of its own. A `leaky` one has the right shape and shows everyone everything.
struct Store {
    name: &'static str,
    leaky: bool,
    change: fn(&mut Value),
}
impl Plugin for Store {
    fn manifest(&self) -> Manifest {
        let n = self.name;
        let c = contract();
        let at = |s: &str| format!("{n}.{s}");
        let mut m = json!({"id":format!("@test/{n}"),"version":"3.0.0","namespaces":[n],"requires":{"capabilities":["emit"]},
            "data":{"schema":{"version":1,"collections":{at("docs"):{"type":"object","properties":{"title":text(),"owner":text()}}}}},
            "events":{at("born"):c["events"]["created"]},
            "contracts":[c],
            "implements":[{"contract":"@test/documents","version":"1.1.0","operations":{"make":at("add"),"get":at("read")},"events":{"created":at("born")},"reasons":{"missing":at("gone")}}],
            "operations":{at("add"):c["operations"]["make"],at("read"):c["operations"]["get"]}});
        m["operations"][at("read")]["reasons"] = json!({at("gone"):"Gone"});
        (self.change)(&mut m);
        serde_json::from_value(m).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        let (n, leaky) = (self.name, self.leaky);
        b.op(&format!("{n}.add"), move |tx, i| {
            let subject = tx.who().subject.clone();
            let d = tx.create(
                &format!("{n}.docs"),
                json!({"title":i["title"],"owner":subject}),
            )?;
            tx.emit(
                &format!("{n}.born"),
                Audience::Subject { subject },
                json!({"id":d.id}),
            )?;
            Ok(json!({"id":d.id}))
        });
        b.op(&format!("{n}.read"), move |tx, i| {
            let me = tx.who().subject.clone();
            match tx
                .get(&format!("{n}.docs"), i["id"].as_str().unwrap())?
                .filter(|d| leaky || d.body["owner"] == json!(me))
            {
                Some(d) => Ok(json!({"id":d.id,"title":d.body["title"]})),
                None => Err(Error::not_found("document").with_reason(&format!("{n}.gone"))),
            }
        });
    }
}
#[derive(Clone, Default)]
struct Heard(Arc<Mutex<Vec<(String, Option<String>)>>>);
struct Reader {
    import: Value,
    heard: Heard,
}
impl Plugin for Reader {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id":"@test/reader","version":"1.0.0","namespaces":["reader"],"imports":{"documents":self.import},
            "listeners":[{"id":"reader.new","from":"documents","on":["created"],"handler":"reader.new"}],
            "operations":{"reader.make":{"kind":"command"},"reader.show":{"kind":"query"},"reader.wrong":{"kind":"query"}}})).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        let heard = self.heard.clone();
        b.listener("reader.new", move |_, d| {
            heard
                .0
                .lock()
                .unwrap()
                .push((d.event.kind.clone(), d.member.clone()));
            Ok(())
        });
        b.op("reader.make", |tx, i| {
            let by = tx.provider("documents");
            let made = tx.import("documents", "make", i)?;
            Ok(json!({"by":by,"id":made["id"]}))
        });
        b.op("reader.show", |tx, i| {
            tx.import_at(
                "documents",
                i["by"].as_str().unwrap(),
                "get",
                json!({"id":i["id"]}),
            )
        });
        b.op("reader.wrong", |tx, _| {
            tx.import("documents", "delete", json!({}))
        });
    }
}

fn import() -> Value {
    json!({"contract":"@test/documents","version":"^1.0","operations":["make","get"],"events":["created"]})
}
struct Setup {
    stores: Vec<Store>,
    import: Value,
    on: Vec<&'static str>,
    chosen: Vec<&'static str>,
}
fn store(name: &'static str) -> Store {
    Store {
        name,
        leaky: false,
        change: |_| {},
    }
}
fn setup(stores: Vec<Store>, chosen: &[&'static str]) -> Setup {
    let on = stores.iter().map(|s| s.name).collect();
    Setup {
        stores,
        import: import(),
        on,
        chosen: chosen.to_vec(),
    }
}
impl Setup {
    fn dist(self) -> (Distribution, Heard) {
        self.at(":memory:")
    }
    fn at(self, path: &str) -> (Distribution, Heard) {
        let heard = Heard::default();
        let mut plugins: Vec<Arc<dyn Plugin>> = vec![
            Arc::new(AdapterSqlite),
            Arc::new(PolicyRoles),
            Arc::new(StdIds),
            Arc::new(StdClock),
            Arc::new(AuthLocal),
            Arc::new(Reader {
                import: self.import,
                heard: heard.clone(),
            }),
        ];
        let mut profile = Profile {
            name: "i".into(),
            enabled: plugins.iter().map(|p| p.manifest().id).collect(),
            ..Default::default()
        };
        let mut reader = vec![];
        for s in self.stores {
            let (id, name) = (format!("@test/{}", s.name), s.name);
            if self.on.contains(&name) {
                profile.enabled.push(id.clone());
            }
            profile.grants.insert(id.clone(), vec!["emit".into()]);
            for g in [
                format!("call:{id}:{name}.add"),
                format!("call:{id}:{name}.read"),
                format!("event:{id}:{name}.born"),
            ] {
                reader.push(g);
            }
            plugins.push(Arc::new(s));
        }
        profile.grants.insert("@test/reader".into(), reader);
        profile
            .settings
            .insert("@nuah/db-sqlite".into(), json!({ "path": path }));
        if !self.chosen.is_empty() {
            let names = self.chosen.iter().map(|c| format!("@test/{c}")).collect();
            profile.imports.insert(
                "@test/reader".into(),
                [("documents".to_string(), names)].into(),
            );
        }
        (
            Distribution {
                name: "i".into(),
                catalog: Catalog(plugins),
                profile,
            },
            heard,
        )
    }
    fn problems(self) -> Vec<(String, String)> {
        Core::check(&self.dist().0)
            .into_iter()
            .map(|p| (p.code.to_string(), p.message))
            .collect()
    }
}
fn start(d: &Distribution) -> Core {
    Core::start(d).unwrap_or_else(|p| panic!("{p:#?}"))
}
fn ada() -> Identity {
    Identity::new("ada", "Ada", &["member"])
}
fn call(core: &Core, op: &str, input: Value) -> Result<Value> {
    core.call_as(&ada(), op, input, None).map(|r| r.output)
}

#[test]
fn the_only_provider_serves_the_import_under_the_contracts_names() {
    let (d, heard) = setup(vec![store("pages")], &[]).dist();
    let core = start(&d);
    let made = call(&core, "reader.make", json!({"title":"Plan"})).unwrap();
    assert_eq!(made["by"], "@test/pages");
    assert_eq!(call(&core, "reader.show", made).unwrap()["title"], "Plan");
    let e = call(
        &core,
        "reader.show",
        json!({"by":"@test/pages","id":"none"}),
    )
    .unwrap_err();
    assert_eq!(
        e.reason.as_deref(),
        Some("missing"),
        "the provider's own word is not shown"
    );
    assert!(
        call(&core, "reader.wrong", json!({})).is_err(),
        "only what was imported"
    );
    while core.drain_listeners().unwrap() > 0 {}
    assert_eq!(
        *heard.0.lock().unwrap(),
        [("pages.born".to_string(), Some("created".to_string()))]
    );
}
#[test]
fn two_providers_need_a_choice_and_the_order_never_makes_it() {
    for stores in [
        vec![store("pages"), store("wiki")],
        vec![store("wiki"), store("pages")],
    ] {
        let found = setup(stores, &[]).problems();
        assert_eq!(found[0].0, "import_choice", "{found:?}");
    }
    let core = start(
        &setup(vec![store("pages"), store("wiki")], &["wiki"])
            .dist()
            .0,
    );
    assert_eq!(
        call(&core, "reader.make", json!({"title":"x"})).unwrap()["by"],
        "@test/wiki"
    );
}
#[test]
fn a_new_default_never_answers_for_what_belongs_to_another() {
    let dir = std::env::temp_dir().join(format!("nuah-imports-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("data.db");
    let path = path.to_str().unwrap();
    let both = || vec![store("pages"), store("wiki")];
    let old = call(
        &start(&setup(both(), &["pages"]).at(path).0),
        "reader.make",
        json!({"title":"old"}),
    )
    .unwrap();
    let core = start(&setup(both(), &["wiki", "pages"]).at(path).0);
    assert_eq!(
        call(&core, "reader.make", json!({"title":"new"})).unwrap()["by"],
        "@test/wiki"
    );
    assert_eq!(
        call(&core, "reader.show", old.clone()).unwrap()["title"],
        "old"
    );
    drop(core);
    let core = start(&setup(both(), &["wiki"]).at(path).0);
    assert_eq!(
        call(&core, "reader.show", old)
            .unwrap_err()
            .reason
            .as_deref(),
        Some("kernel.import_unavailable")
    );
    drop(core);
    let _ = std::fs::remove_dir_all(&dir);
}
#[test]
fn a_choice_that_is_switched_off_is_not_replaced() {
    let mut s = setup(vec![store("pages"), store("wiki")], &["wiki", "pages"]);
    s.on = vec!["pages"];
    assert_eq!(s.problems()[0].0, "import_missing");
    let mut s = setup(vec![store("pages"), store("wiki")], &["wiki", "pages"]);
    s.on = vec!["pages"];
    s.import["optional"] = json!(true);
    let core = start(&s.dist().0);
    assert_eq!(
        call(&core, "reader.make", json!({"title":"x"}))
            .unwrap_err()
            .reason
            .as_deref(),
        Some("kernel.import_unavailable")
    );
}
#[test]
fn a_missing_or_older_provider_blocks_only_what_needs_it() {
    let missing = setup(vec![], &[]).problems();
    assert_eq!(
        missing.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(),
        ["import_missing"]
    );
    let mut newer = setup(vec![store("pages")], &[]);
    newer.import["version"] = json!("^2.0");
    let found = newer.problems();
    assert!(
        found
            .iter()
            .any(|p| p.0 == "import_missing" && p.1.contains("keeps version 1.1.0")),
        "{found:?}"
    );
    let mut optional = setup(vec![], &[]);
    optional.import["optional"] = json!(true);
    assert!(optional.problems().is_empty());
}
#[test]
fn an_optional_import_of_a_contract_says_who_cannot_serve_it() {
    let unfit = |s: Setup| {
        let d = s.dist().0;
        start(&d);
        let r = resolve_inert(&d.catalog.descriptors(), &d.profile);
        assert!(r.problems.is_empty(), "{:?}", r.problems);
        let u = r.imports["@test/reader"]["documents"].unfit.clone();
        assert_eq!(u.is_some(), !r.warnings.is_empty());
        u.map(|u| (u.plugin, u.why))
    };
    let optional = |chosen: &[&'static str]| {
        let mut s = setup(vec![store("pages")], chosen);
        s.import["optional"] = json!(true);
        s
    };
    assert_eq!(unfit(optional(&[])), None);
    let mut newer = optional(&[]);
    newer.import["version"] = json!("^2.0");
    assert_eq!(
        unfit(newer),
        Some(("@test/pages".into(), Misfit::WrongVersion))
    );
    let mut more = optional(&[]);
    more.import["operations"] = json!(["make", "get", "erase"]);
    assert_eq!(
        unfit(more),
        Some(("@test/pages".into(), Misfit::NotOffered))
    );
    // the operator's choice is switched off, and what is on beside it is not what they chose
    let mut off = setup(vec![store("pages"), store("wiki")], &["wiki"]);
    off.on = vec!["pages"];
    off.import["optional"] = json!(true);
    assert_eq!(unfit(off), None);
}
#[test]
fn an_import_can_name_one_plugin_and_a_twin_does_not_count() {
    let direct = json!({"plugin":"@test/pages","version":"^3","operations":["pages.read"],"events":["pages.born"]});
    let mut s = setup(vec![store("pages")], &[]);
    s.import = direct.clone();
    let found = s.problems();
    assert!(
        found
            .iter()
            .all(|p| p.0 != "import_missing" && p.0 != "import_choice"),
        "{found:?}"
    );
    let mut s = setup(vec![store("wiki")], &[]);
    s.import = direct;
    assert!(s.problems().iter().any(|p| p.0 == "import_missing"));
}
#[test]
fn an_import_still_needs_its_grants() {
    let (mut d, _) = setup(vec![store("pages")], &[]).dist();
    d.profile
        .grants
        .get_mut("@test/reader")
        .unwrap()
        .retain(|g| !g.ends_with("pages.add"));
    let found = Core::check(&d);
    assert_eq!(
        (found[0].code.as_str(), &found[0].details["grant"]),
        (
            "capability_not_granted",
            &json!("call:@test/pages:pages.add")
        )
    );
}
#[test]
fn a_provider_that_promises_something_else_is_refused() {
    let changes: [(fn(&mut Value), &str); 6] = [
        (
            |m| {
                m["operations"]["pages.read"]["input"]["properties"]["lang"] =
                    json!({"type":"string"})
            },
            "",
        ),
        (
            |m| m["operations"]["pages.read"]["input"]["required"] = json!(["id", "lang"]),
            "refuses an input",
        ),
        (
            |m| {
                m["operations"]["pages.read"]["output"]["properties"]["title"] =
                    json!({"type":["string","null"]})
            },
            "may answer",
        ),
        (
            |m| m["operations"]["pages.add"]["kind"] = json!("query"),
            "is a",
        ),
        (
            |m| m["operations"]["pages.add"]["effects"] = Value::Null,
            "other effects",
        ),
        (|m| m["implements"][0]["reasons"] = json!({}), "no reason"),
    ];
    for (change, what) in changes {
        let found = setup(
            vec![Store {
                name: "pages",
                leaky: false,
                change,
            }],
            &[],
        )
        .problems();
        if what.is_empty() {
            assert!(
                found.is_empty(),
                "taking more than promised is fine: {found:?}"
            );
        } else {
            assert!(
                found
                    .iter()
                    .any(|p| p.0 == "contract_not_kept" && p.1.contains(what)),
                "{what}: {found:?}"
            );
        }
    }
}
#[test]
fn one_contract_version_has_one_text() {
    let other = Store {
        name: "wiki",
        leaky: false,
        change: |m| m["contracts"][0]["description"] = json!("Something else"),
    };
    let found = setup(vec![store("pages"), other], &["pages"]).problems();
    assert!(
        found.iter().any(|p| p.0 == "contract_conflict"),
        "{found:?}"
    );
    let none = Store {
        name: "wiki",
        leaky: false,
        change: |m| m["contracts"] = json!([]),
    };
    assert!(setup(vec![none], &[])
        .problems()
        .iter()
        .any(|p| p.0 == "unknown_contract"));
}
#[test]
fn the_cases_catch_a_provider_with_the_right_shape_and_the_wrong_behaviour() {
    let c: Contract = serde_json::from_value(contract()).unwrap();
    let people: BTreeMap<String, Identity> = [
        ("ada".to_string(), ada()),
        ("bob".to_string(), Identity::new("bob", "Bob", &["member"])),
    ]
    .into();
    let leaky = Store {
        name: "wiki",
        leaky: true,
        change: |_| {},
    };
    let core = start(&setup(vec![store("pages"), leaky], &["pages"]).dist().0);
    assert_eq!(
        check_cases(&core, &c, "@test/pages", &people),
        Vec::<String>::new()
    );
    let wrong = check_cases(&core, &c, "@test/wiki", &people);
    assert!(
        wrong.len() == 1 && wrong[0].contains("step 3 (get): should be refused"),
        "{wrong:?}"
    );
}
#[test]
fn the_choice_is_kept_in_the_profile_file() {
    let (d, _) = setup(vec![store("pages"), store("wiki")], &["wiki", "pages"]).dist();
    let v = serde_json::to_value(&d.profile).unwrap();
    assert_eq!(
        v["imports"],
        json!({"@test/reader":{"documents":["@test/wiki","@test/pages"]}})
    );
    assert_eq!(
        nuah_kernel::setup::profile_from_json(&v).unwrap().imports,
        d.profile.imports
    );
}
