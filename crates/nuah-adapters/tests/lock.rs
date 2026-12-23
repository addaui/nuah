// SPDX-License-Identifier: Apache-2.0
//! The lock, from declarations alone (PLAN-01).

use nuah_kernel::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn manifest(id: &str, extra: Value) -> Manifest {
    let ns = id.rsplit('/').next().unwrap();
    let mut m = json!({"id": id, "version": "1.0.0", "name": ns, "namespaces": [ns]});
    for (k, v) in extra.as_object().unwrap() {
        m[k] = v.clone();
    }
    serde_json::from_value(m).unwrap()
}
fn catalog(extra: Value) -> DescriptorCatalog {
    DescriptorCatalog {
        manifests: vec![
            manifest("@t/notes", extra),
            manifest(
                "@t/mail",
                json!({"requires": {"plugins": ["@t/notes"]}, "settings_schema": {"type": "object", "properties": {"key": {"type": "string", "x-secret": true}, "from": {"type": "string"}}}}),
            ),
        ],
        source: DeclarationSource::Descriptor,
    }
}
fn installed<'a>(c: &'a DescriptorCatalog, publisher: &str, source: &str) -> Installed<'a> {
    let o = Origin {
        publisher: publisher.into(),
        source: source.into(),
    };
    Installed {
        catalog: c,
        origins: c
            .manifests
            .iter()
            .map(|m| (m.id.clone(), o.clone()))
            .collect(),
        program: LockedProgram::default(),
    }
}
fn profile() -> Profile {
    Profile {
        name: "t".into(),
        enabled: vec!["@t/notes".into()],
        settings: BTreeMap::from([("@t/mail".to_string(), json!({"key": "s3cret", "from": "a"}))]),
        ..Default::default()
    }
}
fn codes(c: (Vec<Problem>, Vec<String>)) -> Vec<String> {
    c.0.into_iter().map(|p| p.code).collect()
}

#[test]
fn the_lock_names_every_plugin_on_or_off_and_holds_no_setting_secret_or_grant() {
    let c = catalog(json!({}));
    let mut p = profile();
    p.grants
        .insert("@t/notes".into(), vec!["net:secret-host".into()]);
    let l = installed(&c, "tee", "git").lock(&p, None);
    assert_eq!(
        l.plugins.keys().collect::<Vec<_>>(),
        ["@t/mail", "@t/notes"]
    );
    let text = serde_json::to_string(&l).unwrap();
    assert!(
        !text.contains("s3cret") && !text.contains("secret-host"),
        "{text}"
    );
    // the same choices give the same lock; other grants give the same lock too
    p.grants.clear();
    assert_eq!(installed(&c, "tee", "git").lock(&p, None), l);
    // a plugin the Profile no longer mentions keeps its name reserved
    let after = installed(&c, "tee", "git").lock(
        &Profile {
            name: "t".into(),
            ..Default::default()
        },
        Some(&l),
    );
    assert!(after.plugins.contains_key("@t/mail"));
}

#[test]
fn another_publisher_or_source_never_takes_a_known_name_even_while_it_is_off() {
    let c = catalog(json!({}));
    let l = installed(&c, "tee", "git").lock(&profile(), None);
    for (publisher, source) in [("mallory", "git"), ("tee", "elsewhere")] {
        for r in [Releases::Newer, Releases::Reviewed, Releases::Any] {
            let (p, _) = installed(&c, publisher, source).check(&l, r);
            assert!(
                p.iter().all(|p| p.code == "publisher_changed") && p.len() == 2,
                "{p:?}"
            );
        }
    }
}

#[test]
fn changed_content_under_the_same_version_is_refused_and_a_newer_version_follows_the_rule() {
    let was = catalog(json!({}));
    let l = installed(&was, "tee", "git").lock(&profile(), None);
    let check = |extra: Value, r| {
        let c = catalog(extra);
        codes(installed(&c, "tee", "git").check(&l, r))
    };
    assert!(check(json!({}), Releases::Reviewed).is_empty());
    let same = json!({"description": "does more now"});
    assert_eq!(check(same.clone(), Releases::Newer), ["artifact_changed"]);
    assert!(check(same, Releases::Any).is_empty());
    assert!(check(json!({"version": "1.1.0"}), Releases::Newer).is_empty());
    assert_eq!(
        check(json!({"version": "1.1.0"}), Releases::Reviewed),
        ["artifact_changed"]
    );
    assert_eq!(
        check(json!({"version": "0.9.0"}), Releases::Newer),
        ["artifact_changed"],
        "an older one is not newer"
    );
}

#[test]
fn a_program_with_another_digest_is_refused_unless_it_is_newer_or_the_same_commit() {
    let c = catalog(json!({}));
    let program = |v: Option<&str>, commit: Option<&str>, d: &str| LockedProgram {
        name: "t".into(),
        version: v.map(Into::into),
        commit: commit.map(Into::into),
        digest: Some(d.into()),
    };
    let with = |p| Installed {
        program: p,
        ..installed(&c, "tee", "git")
    };
    let l = with(program(Some("1.0.0"), Some("abc"), "1")).lock(&profile(), None);
    let check = |p, r| codes(with(p).check(&l, r));
    assert!(check(program(Some("1.1.0"), Some("def"), "2"), Releases::Newer).is_empty());
    assert!(check(program(Some("1.0.0"), Some("abc"), "2"), Releases::Newer).is_empty());
    assert_eq!(
        check(program(Some("1.0.0"), Some("def"), "2"), Releases::Newer),
        ["program_changed"]
    );
    assert_eq!(
        check(program(Some("1.1.0"), Some("def"), "2"), Releases::Reviewed),
        ["program_changed"]
    );
}
