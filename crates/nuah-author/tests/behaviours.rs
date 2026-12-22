// SPDX-License-Identifier: Apache-2.0
//! Reusable Behaviours (doctrine DATA-03, DATA-06; ADR 0307, 0310 to 0315): chosen one by one, expanded into ordinary declarations,
//! run by a library with the plugin's own rights and no more.
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/marks")
}
fn source() -> String {
    std::fs::read_to_string(fixture().join("plugin.yaml")).unwrap()
}
fn build(name: &str, yaml: &str) -> std::result::Result<nuah_author::Built, String> {
    let dir = std::env::temp_dir().join(format!("nuah-behaviours-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("plugin.yaml"), yaml).unwrap();
    let b = nuah_author::build(&dir).map_err(|e| e.join("\n"));
    let _ = std::fs::remove_dir_all(&dir);
    b
}

struct Marks {
    manifest: Manifest,
    behaviours: String,
}
impl Plugin for Marks {
    fn manifest(&self) -> Manifest {
        self.manifest.clone()
    }
    fn bind(&self, b: &mut Bindings) {
        nuah_behaviours::bind(b, &self.behaviours);
    }
}
fn start(built: nuah_author::Built) -> (Core, Arc<FixedClock>) {
    let clock = FixedClock::at(1_000_000);
    let plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterSqlite),
        Arc::new(PolicyRoles),
        Arc::new(TestIds),
        Arc::new(TestClock(clock.clone())),
        Arc::new(AuthLocal),
        Arc::new(Marks {
            manifest: built.manifest,
            behaviours: built.behaviours.unwrap(),
        }),
    ];
    let mut profile = Profile {
        name: "b".into(),
        enabled: plugins.iter().map(|p| p.manifest().id).collect(),
        ..Default::default()
    };
    profile
        .settings
        .insert("@nuah/db-sqlite".into(), json!({"path": ":memory:"}));
    let core = Core::start(&Distribution {
        name: "b".into(),
        catalog: Catalog(plugins),
        profile,
    })
    .unwrap_or_else(|p| panic!("{p:#?}"));
    (core, clock)
}
fn marks() -> (Core, Arc<FixedClock>) {
    start(nuah_author::build(&fixture()).unwrap_or_else(|e| panic!("{}", e.join("\n"))))
}
fn call(core: &Core, who: &str, op: &str, i: Value) -> Result<Value> {
    core.call_as(&Identity::new(who, who, &["member"]), op, i, None)
        .map(|r| r.output)
}
fn add(core: &Core, who: &str, title: &str) -> Value {
    call(
        core,
        who,
        "marks.create",
        json!({"title": title, "url": format!("https://x.example/{title}"), "note": "private"}),
    )
    .unwrap()
}
fn titles(v: &Value) -> Vec<&str> {
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["title"].as_str().unwrap())
        .collect()
}

#[test]
fn the_short_form_becomes_an_ordinary_manifest_that_says_where_each_part_came_from() {
    let b = nuah_author::build(&fixture()).unwrap_or_else(|e| panic!("{}", e.join("\n")));
    let made = b.behaviours.clone().unwrap();
    for (file, text) in [("manifest.json", &b.json), ("behaviours.json", &made)] {
        let path = fixture().join(file);
        if std::env::var("NUAH_WRITE").is_ok() {
            std::fs::write(&path, text).unwrap();
        }
        assert!(
            std::fs::read_to_string(path).unwrap_or_default() == **text,
            "{file} is out of date"
        );
    }
    assert!(
        !b.json.contains("behaviours"),
        "the kernel never sees the short form"
    );
    let made: Value = serde_json::from_str(&made).unwrap();
    for op in b.manifest.operations.keys() {
        let from = made["made"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["path"] == format!("operations/{op}"))
            .unwrap_or_else(|| panic!("{op}"));
        assert!(
            from["at"].as_str().unwrap().starts_with("plugin.yaml:"),
            "{from}"
        );
    }
    assert!(b
        .manifest
        .operations
        .keys()
        .all(|o| !o.contains("purge") && !o.contains("delete")));
}

#[test]
fn only_what_was_chosen_is_there() {
    let some = source().replace(
        "[create, read, list, edit, trash, restore, recent, export, import]",
        "[create, read]",
    );
    let b = build("some", &some).unwrap();
    assert_eq!(
        b.manifest.operations.keys().collect::<Vec<_>>(),
        ["marks.create", "marks.get"]
    );
    assert!(!b.json.contains("trashed_at"));
}

#[test]
fn what_does_not_fit_together_is_refused_with_its_place() {
    let s = source();
    for (name, from, to, what) in [
        ("restore", "[create, read, list, edit, trash, restore, recent, export, import]", "[create, restore]", "restore needs trash"),
        ("purge", "restore, recent, export", "restore, recent, purge, export", "there is no behaviour \"purge\""),
        ("version", "  version: 1\n  resources", "  version: 7\n  resources", "version 7"),
        ("source", "\"@nuah/behaviours\"", "\"@else/behaviours\"", "@else/behaviours"),
        ("shared", "        per_subject: true\n", "", "per_subject"),
        ("wildcard", "view: [title, url, tags]", "view: [\"*\"]", "no field \"*\""),
        ("owner", "input: [title, url, tags, note]", "input: [title, url, _subject]", "no field \"_subject\""),
        ("missing", "input: [title, url, tags, note]", "input: [title]", "url is required"),
        ("secret", "note: { type: string }", "note: { type: string, x-secret: true }", ""),
        ("clash", "behaviours:\n", "operations:\n  marks.edit: { kind: command, permission: marks.write, description: Mine, effects: { changes: x, recovery: irreversible } }\nbehaviours:\n", "marks.edit"),
        ("taken", "note: { type: string }", "note: { type: string }\n          trashed_at: { type: string }", "trashed_at"),
    ] {
        assert!(s.contains(from), "{name}");
        match build(name, &s.replace(from, to)) {
            Err(e) => assert!(e.contains(what) && e.contains("plugin.yaml:"), "{name}: {e}"),
            Ok(_) => assert_eq!(name, "secret", "{name} was accepted"),
        }
    }
    let e = build(
        "shown",
        &s.replace(
            "tags: { type: array",
            "x: { type: string }\n          tags: { x-secret: true, type: array",
        ),
    )
    .unwrap_err();
    assert!(e.contains("tags is a secret"), "{e}");
}

#[test]
fn an_own_handler_takes_the_place_of_one_behaviour_only_when_it_says_so_and_keeps_its_promises() {
    let own = |permission: &str| {
        source()
            .replace("behaviours:\n", &format!("operations:\n  marks.edit:\n    kind: command\n    {permission}\n    description: Mine\n    effects: {{ changes: Changes a link, recovery: irreversible }}\n    input: {{ id: text, rev: int32, title: text? }}\nbehaviours:\n"))
            .replace("      title: title\n", "      title: title\n      replace: [edit]\n")
    };
    let b = build("own", &own("permission: marks.write")).unwrap();
    assert_eq!(b.manifest.operations["marks.edit"].description, "Mine");
    let made: Value = serde_json::from_str(b.behaviours.as_ref().unwrap()).unwrap();
    assert!(!made["resources"]["marks"]["use"]
        .as_array()
        .unwrap()
        .contains(&json!("edit")));
    let e = build("open", &own("permission: marks.read")).unwrap_err();
    assert!(e.contains("marks.write"), "{e}");
}

#[test]
fn a_link_lives_through_create_read_edit_trash_and_restore() {
    let (core, clock) = marks();
    let a = add(&core, "ann", "one");
    assert_eq!(a["title"], "one");
    assert!(
        a.get("note").is_none(),
        "the note may be written but is not in the view"
    );
    let got = call(&core, "ann", "marks.get", json!({"id": a["id"]})).unwrap();
    assert_eq!(got, a);
    assert_eq!(
        call(&core, "bob", "marks.get", json!({"id": a["id"]}))
            .unwrap_err()
            .category,
        Category::NotFound
    );
    let b = call(
        &core,
        "ann",
        "marks.edit",
        json!({"id": a["id"], "rev": a["rev"], "title": "uno"}),
    )
    .unwrap();
    assert_eq!((&b["title"], &b["url"]), (&json!("uno"), &a["url"]));
    let e = call(
        &core,
        "ann",
        "marks.edit",
        json!({"id": a["id"], "rev": a["rev"], "title": "late"}),
    )
    .unwrap_err();
    assert_eq!(e.category, Category::Conflict);
    clock.advance(1);
    call(&core, "ann", "marks.trash", json!({"id": a["id"]})).unwrap();
    assert!(titles(&call(&core, "ann", "marks.list", json!({})).unwrap()).is_empty());
    assert_eq!(
        titles(&call(&core, "ann", "marks.list", json!({"trashed": true})).unwrap()),
        ["uno"]
    );
    let e = call(
        &core,
        "ann",
        "marks.edit",
        json!({"id": a["id"], "rev": 3, "title": "x"}),
    )
    .unwrap_err();
    assert_eq!(e.reason.as_deref(), Some("marks.trashed"));
    assert!(call(&core, "bob", "marks.restore", json!({"id": a["id"]})).is_err());
    let r = call(&core, "ann", "marks.restore", json!({"id": a["id"]})).unwrap();
    assert_eq!((&r["id"], &r["title"]), (&a["id"], &json!("uno")));
    assert_eq!(
        titles(&call(&core, "ann", "marks.list", json!({})).unwrap()),
        ["uno"]
    );
}

#[test]
fn recent_shows_five_titles_of_your_own_and_nothing_private() {
    let (core, clock) = marks();
    let all: Vec<Value> = (0..7)
        .map(|n| {
            clock.advance(1);
            add(&core, "ann", &format!("n{n}"))
        })
        .collect();
    add(&core, "bob", "bobs");
    call(&core, "ann", "marks.trash", json!({"id": all[6]["id"]})).unwrap();
    let r = call(&core, "ann", "marks.recent", json!({})).unwrap();
    assert_eq!(titles(&r), ["n5", "n4", "n3", "n2", "n1"]);
    assert_eq!(
        r["items"][0],
        json!({"title": "n5", "ref": {"to": "marks.items", "id": all[5]["id"]}})
    );
    assert!(!r.to_string().contains("private"));
}

#[test]
fn lists_come_in_pages() {
    let (core, clock) = marks();
    for n in 0..5 {
        clock.advance(1);
        add(&core, "ann", &format!("n{n}"));
    }
    let one = call(&core, "ann", "marks.list", json!({"limit": 2})).unwrap();
    assert_eq!(titles(&one), ["n4", "n3"]);
    let two = call(
        &core,
        "ann",
        "marks.list",
        json!({"limit": 2, "after": one["next"]}),
    )
    .unwrap();
    assert_eq!(titles(&two), ["n2", "n1"]);
    assert!(call(&core, "ann", "marks.list", json!({"limit": 101})).is_err());
}

fn file(rows: Value) -> Value {
    json!({"format": "marks/1", "items": rows})
}
fn row(n: &str) -> Value {
    json!({"title": n, "url": format!("https://x.example/{n}"), "tags": ["t"]})
}

#[test]
fn an_import_is_previewed_and_then_does_exactly_that() {
    let (core, _) = marks();
    add(&core, "ann", "have");
    let f = file(json!([row("have"), row("new"), row("new")]));
    let p = call(
        &core,
        "ann",
        "marks.import.preview",
        json!({"file": f, "duplicates": "skip"}),
    )
    .unwrap();
    assert_eq!(
        (&p["adds"], &p["duplicates"], &p["wrong"]),
        (&json!(1), &json!(2), &json!([]))
    );
    assert_eq!(
        titles(&call(&core, "ann", "marks.list", json!({})).unwrap()),
        ["have"],
        "a preview writes nothing"
    );
    let done = call(
        &core,
        "ann",
        "marks.import",
        json!({"file": f, "duplicates": "skip", "preview": p["preview"]}),
    )
    .unwrap();
    assert_eq!(done, json!({"added": 1, "skipped": 2}));
    let e = call(
        &core,
        "ann",
        "marks.import",
        json!({"file": f, "duplicates": "skip", "preview": p["preview"]}),
    )
    .unwrap_err();
    assert_eq!(
        e.reason.as_deref(),
        Some("marks.preview_changed"),
        "the same again is another import: everything is there now"
    );
    assert_eq!(
        call(&core, "ann", "marks.list", json!({})).unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn an_import_that_is_not_the_one_previewed_is_refused_whole() {
    let (core, _) = marks();
    let f = file(json!([row("a"), row("b")]));
    let p = call(
        &core,
        "ann",
        "marks.import.preview",
        json!({"file": f, "duplicates": "skip"}),
    )
    .unwrap();
    let with = |file: &Value, duplicates: &str, who: &str| {
        call(
            &core,
            who,
            "marks.import",
            json!({"file": file, "duplicates": duplicates, "preview": p["preview"]}),
        )
        .unwrap_err()
    };
    let changed = file(json!([row("a"), row("c")]));
    for e in [
        with(&changed, "skip", "ann"),
        with(&f, "refuse", "ann"),
        with(&f, "skip", "bob"),
    ] {
        assert_eq!(e.reason.as_deref(), Some("marks.preview_changed"));
    }
    add(&core, "ann", "a"); // now one is a duplicate, which the preview did not say
    assert_eq!(
        with(&f, "skip", "ann").reason.as_deref(),
        Some("marks.preview_changed")
    );
    assert_eq!(
        call(&core, "ann", "marks.list", json!({})).unwrap()["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn a_wrong_row_an_injected_owner_and_a_file_too_big_bring_nothing_in() {
    let (core, _) = marks();
    let mut owned = row("b");
    owned["_subject"] = json!("bob");
    let mut noted = row("c");
    noted["note"] = json!("not part of the format");
    let f = file(json!([row("a"), owned, noted, {"title": ""}]));
    let p = call(
        &core,
        "ann",
        "marks.import.preview",
        json!({"file": f, "duplicates": "skip"}),
    )
    .unwrap();
    assert_eq!(
        p["wrong"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w["row"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [2, 3, 4]
    );
    let e = call(
        &core,
        "ann",
        "marks.import",
        json!({"file": f, "duplicates": "skip", "preview": p["preview"]}),
    )
    .unwrap_err();
    assert_eq!(e.reason.as_deref(), Some("marks.rows_wrong"));
    assert!(titles(&call(&core, "ann", "marks.list", json!({})).unwrap()).is_empty());
    let big = file(json!((0..501)
        .map(|n| row(&n.to_string()))
        .collect::<Vec<_>>()));
    assert_eq!(
        call(
            &core,
            "ann",
            "marks.import.preview",
            json!({"file": big, "duplicates": "skip"})
        )
        .unwrap_err()
        .category,
        Category::Invalid
    );
    let heavy = file(json!([{"title": "x", "url": "u", "tags": ["y".repeat(1_100_000)]}]));
    assert_eq!(
        call(
            &core,
            "ann",
            "marks.import.preview",
            json!({"file": heavy, "duplicates": "skip"})
        )
        .unwrap_err()
        .category,
        Category::Invalid
    );
    let other = json!({"format": "marks/2", "items": []});
    assert!(call(
        &core,
        "ann",
        "marks.import.preview",
        json!({"file": other, "duplicates": "skip"})
    )
    .is_err());
}

#[test]
fn an_export_holds_the_chosen_fields_and_stays_one_moment() {
    let (core, clock) = marks();
    for n in 0..120 {
        clock.advance(1);
        add(&core, "ann", &format!("n{n:03}"));
    }
    add(&core, "bob", "bobs");
    let gone = add(&core, "ann", "gone");
    call(&core, "ann", "marks.trash", json!({"id": gone["id"]})).unwrap();
    let one = call(&core, "ann", "marks.export", json!({})).unwrap();
    assert_eq!(
        (
            &one["file"]["format"],
            one["file"]["items"].as_array().unwrap().len(),
            &one["total"]
        ),
        (&json!("marks/1"), 100, &json!(120))
    );
    let text = one.to_string();
    assert!(
        !text.contains("private")
            && !text.contains("bobs")
            && !text.contains("gone")
            && !text.contains("_subject")
    );
    assert_eq!(
        one["file"]["items"][0]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["title", "url"],
        "no id, no rev, nothing the format does not name"
    );
    let two = call(&core, "ann", "marks.export", json!({"after": one["next"]})).unwrap();
    assert_eq!(
        (two["file"]["items"].as_array().unwrap().len(), &two["next"]),
        (20, &Value::Null)
    );
    let viewer = Identity::new("ann", "ann", &[]);
    assert_eq!(
        core.call_as(&viewer, "marks.export", json!({"after": one["next"]}), None)
            .unwrap_err()
            .category,
        Category::Denied,
        "a right that was taken away stops the next page"
    );
    add(&core, "ann", "later");
    let e = call(&core, "ann", "marks.export", json!({"after": one["next"]})).unwrap_err();
    assert_eq!(e.reason.as_deref(), Some("marks.export_changed"));
    // what went out comes in again somewhere else, with new ids
    let p = call(
        &core,
        "cem",
        "marks.import.preview",
        json!({"file": two["file"], "duplicates": "refuse"}),
    )
    .unwrap();
    assert_eq!(
        call(
            &core,
            "cem",
            "marks.import",
            json!({"file": two["file"], "duplicates": "refuse", "preview": p["preview"]})
        )
        .unwrap()["added"],
        20
    );
}

#[test]
fn a_new_private_field_reaches_the_edit_form_and_nothing_else() {
    let s = source();
    let more = s
        .replace(
            "note: { type: string }",
            "note: { type: string }\n          mood: { type: string }",
        )
        .replace(
            "input: [title, url, tags, note]",
            "input: [title, url, tags, note, mood]",
        );
    let (a, b) = (
        build("before", &s).unwrap().manifest,
        build("after", &more).unwrap().manifest,
    );
    let changed: Vec<&String> = b
        .operations
        .iter()
        .filter(|(n, d)| json!(d) != json!(a.operations[*n]))
        .map(|(n, _)| n)
        .collect();
    assert_eq!(changed, ["marks.create", "marks.edit"]);
    for n in changed {
        assert_eq!(a.operations[n].output, b.operations[n].output);
    }
    assert_eq!(
        (a.data.searches, json!(a.events)),
        (b.data.searches, json!(b.events))
    );
}
