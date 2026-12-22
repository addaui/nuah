// SPDX-License-Identifier: Apache-2.0
//! One source for a plugin's declaration, and code generated from it (doctrine BUILD-02 to BUILD-04, RUNTIME-04).
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[rustfmt::skip]
#[path = "fixtures/shelf/generated.rs"]
mod shelf;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/shelf")
}

/// A plugin's folder that goes away with the test.
struct Folder(PathBuf);
impl Folder {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        let dir = std::env::temp_dir().join(format!("nuah-author-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (f, text) in files {
            let path = dir.join(f);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        Folder(dir)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn refused(name: &str, files: &[(&str, &str)]) -> String {
    nuah_author::build(&Folder::new(name, files).0)
        .expect_err(name)
        .join("\n")
}
const HEAD: &str = "manifest: 2\nid: \"@test/a\"\nversion: 1.0.0\nname: A\npublisher: test\ndescription: A\nnamespaces: [a]\n";

#[test]
fn yaml_and_json_give_the_same_manifest() {
    let yaml = format!("{HEAD}operations:\n  a.b:\n    kind: query\n    signed_in: true\n    description: 2026-12-22\n    input: {{ day: {{ is: text, default: 2026-12-22 }}, yes: bool? }}\n    output: {{ n: number }}\n");
    let json = r#"{"namespaces":["a"],"description":"A","name":"A","publisher":"test","version":"1.0.0","id":"@test/a","manifest":2,
        "operations":{"a.b":{"output":{"n":"number"},"input":{"yes":"bool?","day":{"default":"2026-12-22","is":"text"}},"description":"2026-12-22","signed_in":true,"kind":"query"}}}"#;
    let (y, j) = (
        Folder::new("same-y", &[("plugin.yaml", &yaml)]),
        Folder::new("same-j", &[("plugin.json", json)]),
    );
    let (y, j) = (
        nuah_author::build(&y.0).unwrap(),
        nuah_author::build(&j.0).unwrap(),
    );
    assert_eq!(y.json, j.json);
    assert_eq!(
        y.manifest.operations["a.b"].input,
        json!({"type":"object","additionalProperties":false,"required":["day"],
        "properties":{"day":{"type":"string","default":"2026-12-22"},"yes":{"type":"boolean"}}})
    );
}

#[test]
fn what_could_be_read_two_ways_is_refused_with_its_line() {
    for (name, tail, what) in [
        ("twice", "description: B\n", "plugin.yaml:8: \"description\" is written twice"),
        ("anchor", "settings: &x { a: text }\n", "plugin.yaml:8: anchors"),
        ("alias", "settings: *x\n", ""),
        ("merge", "settings:\n  <<: { a: text }\n", "plugin.yaml:9: merges"),
        ("tag", "settings: !!map { a: text }\n", "plugin.yaml:8: tags"),
        ("two", "---\nid: b\n", "one document"),
        ("empty", "settings:\n", "nothing is written"),
        ("key", "settings:\n  [a]: text\n", "a key is plain text"),
        ("unknown", "colour: red\n", "colour"),
        ("type", "operations:\n  a.b:\n    kind: query\n    description: x\n    input:\n      n: integer\n", "plugin.yaml:13: there is no type \"integer\""),
        ("rule", "operations:\n  a.b:\n    kind: query\n    description: x\n    input:\n      n: { is: text, maxx: 3 }\n", "plugin.yaml:13: \"maxx\" means nothing"),
        ("outside", "operations:\n  b.c:\n    kind: query\n    description: x\n", "plugin.yaml:9: the operation b.c is outside"),
    ] {
        let found = refused(name, &[("plugin.yaml", &format!("{HEAD}{tail}"))]);
        assert!(found.contains(what), "{name}: {found}");
    }
    assert!(
        refused("json-twice", &[("plugin.json", r#"{"id":"a","id":"b"}"#)])
            .contains("written twice")
    );
    assert!(refused("both", &[("plugin.yaml", HEAD), ("plugin.json", "{}")]).contains("both"));
    assert!(refused("none", &[("x", "")]).contains("no plugin.yaml"));
}

#[test]
fn includes_stay_inside_the_folder_and_never_collide() {
    let with = |f: &str| format!("{HEAD}include: [{f}]\n");
    for (name, f) in [
        ("up", "../a.yaml"),
        ("root", "/etc/hostname"),
        ("web", "https://a.example/b.yaml"),
    ] {
        refused(name, &[("plugin.yaml", &with(f))]);
    }
    assert!(refused(
        "cycle",
        &[
            ("plugin.yaml", &with("b.yaml")),
            ("b.yaml", "include: [plugin.yaml]\n")
        ]
    )
    .contains("includes itself"));
    let op = "operations:\n  a.b: { kind: query, description: x }\n";
    assert!(refused(
        "collide",
        &[
            ("plugin.yaml", &format!("{}{op}", with("b.yaml"))),
            ("b.yaml", op)
        ]
    )
    .contains("already has a.b"));
    let types = "types:\n  x: { fields: { y: y } }\n  y: x[]\n";
    assert!(
        refused("types", &[("plugin.yaml", &format!("{HEAD}{types}"))]).contains("contains itself")
    );
    #[cfg(unix)]
    {
        let secret = Folder::new("secret", &[("s.yaml", "description: secret\n")]);
        let dir = Folder::new("link", &[("plugin.yaml", &with("s.yaml"))]);
        std::os::unix::fs::symlink(secret.0.join("s.yaml"), dir.0.join("s.yaml")).unwrap();
        assert!(nuah_author::build(&dir.0).unwrap_err()[0].contains("leads out"));
    }
}

#[test]
fn a_name_that_is_not_declared_is_found() {
    let tail = "implements:\n  - { contract: \"@test/c\", version: 1.0.0, operations: { get: a.nothing } }\ncontracts:\n  - id: \"@test/c\"\n    version: 1.0.0\n    steward: test\n    description: C\n    operations:\n      get: { kind: query, description: x }\n";
    let found = refused("undeclared", &[("plugin.yaml", &format!("{HEAD}{tail}"))]);
    assert!(found.contains("nothing stands for get"), "{found}");
}

#[test]
fn the_generated_files_are_current() {
    let b = nuah_author::build(&fixture()).unwrap_or_else(|e| panic!("{}", e.join("\n")));
    for (file, text) in [
        ("manifest.json", b.json.clone()),
        (
            "generated.rs",
            nuah_author::rust::generate(&b.manifest, &[]).unwrap(),
        ),
        (
            "generated.ts",
            nuah_author::typescript::generate(&b.manifest, &[]).unwrap(),
        ),
    ] {
        let have = std::fs::read_to_string(fixture().join(file)).unwrap_or_default();
        assert!(have == text, "{file} is out of date");
    }
}

#[test]
fn a_client_has_only_what_was_imported() {
    let m = nuah_author::build(&fixture()).unwrap().manifest;
    for code in [
        nuah_author::rust::generate(&m, &[]).unwrap(),
        nuah_author::typescript::generate(&m, &[]).unwrap(),
    ] {
        assert!(
            code.contains("get") && !code.to_lowercase().contains("delete("),
            "{code}"
        );
    }
    let mut without = m.clone();
    without.contracts.clear();
    let e = nuah_author::rust::generate(&without, &[]).unwrap_err();
    assert!(e.contains("documents imports make"), "{e}");
    assert!(
        nuah_author::rust::generate(&without, &[m]).is_ok(),
        "the text may stand in another plugin"
    );
}

struct Documents;
impl Plugin for Documents {
    fn manifest(&self) -> Manifest {
        let own = nuah_author::build(&fixture()).unwrap().manifest;
        let c = serde_json::to_value(&own.contracts[0]).unwrap();
        let mut ops = json!({"docs.make":c["operations"]["make"],"docs.get":c["operations"]["get"],"docs.delete":c["operations"]["delete"]});
        ops["docs.get"]["reasons"] = json!({"docs.none":"None"});
        serde_json::from_value(json!({"id":"@test/docs","version":"1.0.0","namespaces":["docs"],"requires":{"capabilities":["emit"]},
            "data":{"schema":{"version":1,"collections":{"docs.items":{"type":"object","properties":{"title":{"type":"string"}}}}}},
            "events":{"docs.made":c["events"]["created"]},"operations":ops,
            "implements":[{"contract":"@test/documents","version":"1.0.0","operations":{"make":"docs.make","get":"docs.get","delete":"docs.delete"},
                "events":{"created":"docs.made"},"reasons":{"missing":"docs.none"}}]})).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("docs.make", |tx, i| {
            let d = tx.create("docs.items", json!({"title":i["title"]}))?;
            let subject = tx.who().subject.clone();
            tx.emit(
                "docs.made",
                Audience::Subject { subject },
                json!({"id":d.id}),
            )?;
            Ok(json!({"id":d.id}))
        });
        b.op("docs.get", |tx, i| {
            match tx.get("docs.items", i["id"].as_str().unwrap())? {
                Some(d) => Ok(json!({"id":d.id,"title":d.body["title"]})),
                None => Err(Error::not_found("document").with_reason("docs.none")),
            }
        });
        b.op("docs.delete", |_, _| Ok(json!({})));
    }
}

#[derive(Default)]
struct Shelf {
    heard: Mutex<Vec<Option<String>>>,
}
impl shelf::Handlers for Shelf {
    fn lend(&self, tx: &mut Tx<'_>, i: shelf::LendInput) -> Result<shelf::LendOutput> {
        assert_eq!(i.kind, shelf::LendInputKind::LongRead);
        assert_eq!(
            i.shape,
            shelf::LendInputShape::Round(shelf::LendInputShapeRound { r: 1.5 })
        );
        assert_eq!(i.price.amount, Decimal("0.1".into()));
        let mut documents = shelf::Documents(tx);
        let provider = documents.provider().unwrap();
        let made = documents.make(shelf::DocumentsMakeInput { title: i.title })?;
        let loan = shelf::LendOutputLoan {
            document: made.id,
            provider,
            days: Some(7),
            note: None,
            returned: None,
        };
        Ok(shelf::LendOutput {
            loan,
            due: i.due,
            size: i.size,
        })
    }
    fn r#type(&self, tx: &mut Tx<'_>, i: shelf::TypeInput) -> Result<shelf::TypeOutput> {
        let got = shelf::Documents(tx)
            .get_at(
                &i.loan.provider,
                shelf::DocumentsGetInput {
                    id: i.loan.document,
                },
            )
            .map_err(|e| match e.reason.as_deref() {
                Some("missing") => Error::not_found("document").with_reason(shelf::reasons::LOST),
                _ => e,
            })?;
        Ok(shelf::TypeOutput {
            title: got.title,
            tags: vec![],
            counts: Default::default(),
        })
    }
    fn on_new(&self, _: &mut Tx<'_>, d: &Delivery) -> Result<()> {
        self.heard.lock().unwrap().push(d.member.clone());
        Ok(())
    }
}
struct ShelfPlugin(Arc<Shelf>);
impl Plugin for ShelfPlugin {
    fn manifest(&self) -> Manifest {
        Manifest::parse(include_str!("fixtures/shelf/manifest.json")).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        shelf::bind(self.0.clone(), b)
    }
}

#[test]
fn typed_handlers_run_with_typed_clients() {
    let me = Arc::new(Shelf::default());
    let plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterSqlite),
        Arc::new(PolicyRoles),
        Arc::new(StdIds),
        Arc::new(StdClock),
        Arc::new(AuthLocal),
        Arc::new(Documents),
        Arc::new(ShelfPlugin(me.clone())),
    ];
    let mut profile = Profile {
        name: "a".into(),
        enabled: plugins.iter().map(|p| p.manifest().id).collect(),
        ..Default::default()
    };
    profile
        .settings
        .insert("@nuah/db-sqlite".into(), json!({"path":":memory:"}));
    profile
        .grants
        .insert("@test/docs".into(), vec!["emit".into()]);
    profile.grants.insert(
        "@test/shelf".into(),
        [
            "call:@test/docs:docs.make",
            "call:@test/docs:docs.get",
            "event:@test/docs:docs.made",
        ]
        .map(String::from)
        .into(),
    );
    let core = Core::start(&Distribution {
        name: "a".into(),
        catalog: Catalog(plugins),
        profile,
    })
    .unwrap_or_else(|p| panic!("{p:#?}"));
    let ada = Identity::new("ada", "Ada", &["member"]);
    let call = |op: &str, i: Value| core.call_as(&ada, op, i, None).map(|r| r.output);
    let input = json!({"title":"Plan","due":"2026-12-22","size":"18446744073709551615","kind":"long-read","price":{"amount":"0.1","currency":"EUR"},"shape":{"form":"round","r":1.5}});
    let lent = call("shelf.lend", input.clone()).unwrap();
    assert_eq!(
        (&lent["size"], &lent["due"], &lent["loan"]["note"]),
        (&input["size"], &input["due"], &Value::Null)
    );
    assert_eq!(
        call("shelf.type", json!({"loan":lent["loan"]})).unwrap()["title"],
        "Plan"
    );
    for returned in [
        json!({}),
        json!({"returned":null}),
        json!({"returned":"today"}),
    ] {
        let mut loan = lent["loan"].clone();
        loan.as_object_mut()
            .unwrap()
            .extend(returned.as_object().unwrap().clone());
        let typed: shelf::TypeInputLoan = serde_json::from_value(loan.clone()).unwrap();
        assert_eq!(
            serde_json::to_value(typed).unwrap(),
            loan,
            "left out and null stay apart"
        );
    }
    let mut gone = lent["loan"].clone();
    gone["document"] = json!("none");
    assert_eq!(
        call("shelf.type", json!({"loan":gone}))
            .unwrap_err()
            .reason
            .as_deref(),
        Some("shelf.lost")
    );
    while core.drain_listeners().unwrap() > 0 {}
    assert_eq!(*me.heard.lock().unwrap(), [Some("created".to_string())]);
}
