// SPDX-License-Identifier: Apache-2.0
//! A backup counts only once it was read back (DATA-06, ADMIN-04; ADR 0361, 0363): the file is whole, what is in it fits together, and
//! the program starts on it, each said apart, in a place where nothing real is touched.
mod common;
#[path = "common/library.rs"]
mod library;
use common::*;
use library::*;
use nuah_adapters::*;
use nuah_kernel::rehearsal::{inspect, Finding, Proof};
use nuah_kernel::*;
use serde_json::json;
use std::io::BufReader;
use std::sync::Arc;

fn plugins() -> Vec<Arc<dyn Plugin>> {
    vec![Arc::new(images()), Arc::new(pages()), Arc::new(journal())]
}
fn filled() -> Arc<dyn Db> {
    let db = fresh();
    let core =
        start_on(&db, &FixedClock::at(1000), plugins(), &[]).unwrap_or_else(|p| panic!("{p:#?}"));
    let me = Identity::new("ada", "Ada", &["member"]);
    put(&core, &me, "image.items", "i1", json!({"owner": "ada"})).unwrap();
    put(
        &core,
        &me,
        "page.items",
        "p1",
        json!({"owner": "ada", "title": "T", "cover": "i1"}),
    )
    .unwrap();
    put(&core, &me, "journal.entries", "j1", json!({"text": "x"})).unwrap();
    db
}
fn backup(db: &Arc<dyn Db>) -> String {
    let mut out = vec![];
    export(&**db, &mut out).unwrap();
    String::from_utf8(out).unwrap()
}
fn read(text: &str) -> Result<transfer::Backup> {
    verify(&mut BufReader::new(text.as_bytes()))
}
fn restored(text: &str) -> Arc<dyn Db> {
    let db = fresh();
    import(&*db, &mut BufReader::new(text.as_bytes())).unwrap();
    db
}
fn of<'a>(f: &'a [Finding], what: &str) -> &'a Finding {
    f.iter()
        .find(|x| x.of == what)
        .unwrap_or_else(|| panic!("nothing about {what}: {f:?}"))
}
/// The same backup without the lines `drop` picks, written as a whole file again.
fn without(db: &Arc<dyn Db>, drop: impl Fn(&Doc) -> bool) -> Arc<dyn Db> {
    let all = restored(&backup(db));
    let less = fresh();
    let mut docs = vec![];
    all.read(&mut |r| {
        docs = r.scan("", "", 10_000)?;
        Ok(())
    })
    .unwrap();
    less.write(&mut |w| {
        docs.iter()
            .filter(|d| !drop(d))
            .try_for_each(|d| w.restore(d.clone()))
    })
    .unwrap();
    less
}

#[test]
fn a_whole_file_says_what_it_holds() {
    let text = backup(&filled());
    let b = read(&text).unwrap();
    assert_eq!(
        (b.collections["image.items"], b.collections["page.items"]),
        (1, 1)
    );
    assert_eq!(b.sha256.len(), 64);
    assert_eq!(b.docs, b.collections.values().sum::<u64>());
}

#[test]
fn a_file_that_was_cut_short_changed_or_added_to_is_refused() {
    let text = backup(&filled());
    let lines: Vec<&str> = text.lines().collect();
    let short = lines[..lines.len() - 1].join("\n") + "\n";
    let gone = [&lines[..2], &lines[3..]].concat().join("\n") + "\n";
    for bad in [
        short,
        gone,
        text.replace("\"title\":\"T\"", "\"title\":\"U\""),
        text.clone() + lines[1] + "\n",
    ] {
        assert_eq!(read(&bad).unwrap_err().category, Category::Invalid);
        assert!(import(&*fresh(), &mut BufReader::new(bad.as_bytes())).is_err());
    }
}

#[test]
fn what_an_earlier_version_wrote_can_still_be_brought_in_but_proves_nothing() {
    let text = backup(&filled());
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    lines.pop();
    lines[0] = json!({"nuah_export": 1, "latest_change": 0}).to_string();
    let old = lines.join("\n") + "\n";
    assert!(import(&*fresh(), &mut BufReader::new(old.as_bytes())).is_ok());
    assert!(read(&old).unwrap_err().message.contains("earlier version"));
}

#[test]
fn a_good_backup_fits_together_after_it_was_read_back() {
    let f = inspect(&*restored(&backup(&filled()))).unwrap();
    for what in ["ownership", "documents", "references"] {
        assert_eq!(of(&f, what).is, Proof::Proved, "{f:?}");
    }
}

#[test]
fn a_backup_without_the_pictures_is_found_out() {
    let less = without(&filled(), |d| d.collection == "image.items");
    let f = inspect(&*less).unwrap();
    let r = of(&f, "references");
    assert!(
        r.is == Proof::Failed && r.why.contains("image.items"),
        "{r:?}"
    );
    let f = inspect(&*without(&filled(), |d| d.collection == "page.items")).unwrap();
    assert_eq!(
        of(&f, "references").is,
        Proof::Failed,
        "the page that held the picture is gone"
    );
}

#[test]
fn documents_that_do_not_fit_their_schema_or_have_no_owner_are_found_out() {
    let db = filled();
    db.write(&mut |w| {
        w.put(
            "journal.entries",
            "j2",
            "@test/journal",
            json!({"text": 7}),
            Expect::Any,
            1,
        )
        .map(|_| ())
    })
    .unwrap();
    let f = inspect(&*db).unwrap();
    assert!(
        of(&f, "documents").is == Proof::Failed
            && of(&f, "documents").why.contains("journal.entries")
    );
    db.write(&mut |w| {
        w.put("stray.items", "s", "@test/stray", json!({}), Expect::Any, 1)
            .map(|_| ())
    })
    .unwrap();
    assert_eq!(of(&inspect(&*db).unwrap(), "ownership").is, Proof::Failed);
}

#[test]
fn what_nobody_stated_is_not_called_proved() {
    let db = fresh();
    let mut quiet = journal();
    quiet.schema["collections"]["journal.entries"]
        .as_object_mut()
        .unwrap()
        .remove("x-refs");
    start_on(
        &db,
        &FixedClock::at(1),
        vec![Arc::new(images()), Arc::new(quiet)],
        &[],
    )
    .unwrap();
    let f = inspect(&*db).unwrap();
    assert!(
        of(&f, "references").is == Proof::NotTested
            && of(&f, "references").why.contains("journal.entries"),
        "{f:?}"
    );
}

#[test]
fn the_rehearsal_starts_the_program_on_the_copy_and_leaves_the_real_one_alone() {
    let real = filled();
    let before = backup(&real);
    let seen = Default::default();
    let clock = FixedClock::at(5000);
    let mut cat = catalog(&clock, &seen);
    cat.0.push(Arc::new(Shared(real.clone())));
    let mut on = vec![
        "@test/db".to_string(),
        "@nuah/auth-local".into(),
        "@nuah/policy-roles".into(),
        "@nuah/clock-fixed".into(),
        "@nuah/ids-sequential".into(),
    ];
    for p in plugins() {
        on.push(p.manifest().id);
        cat.0.push(p);
    }
    let dist = Distribution {
        name: "test".into(),
        catalog: cat,
        profile: profile(&on.iter().map(String::as_str).collect::<Vec<_>>()),
    };
    let copy = restored(&before);
    let core = Core::rehearse(&dist, copy.clone()).unwrap_or_else(|p| panic!("{p:#?}"));
    let me = Identity::new("ada", "Ada", &["member"]);
    assert_eq!(get(&core, &me, "page.items", "p1")["title"], "T");
    put(
        &core,
        &me,
        "journal.entries",
        "only-here",
        json!({"text": "y"}),
    )
    .unwrap();
    let content = |t: &str| {
        t.lines()
            .skip(1)
            .filter(|l| l.starts_with("{\"doc\""))
            .map(String::from)
            .collect::<Vec<_>>()
    };
    assert_eq!(content(&backup(&real)), content(&before));
    let live = Core::database(&dist).unwrap();
    assert_eq!(
        content(&backup(&live)),
        content(&before),
        "the instance's own database, as it is, nothing prepared"
    );
}
