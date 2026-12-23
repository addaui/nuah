// SPDX-License-Identifier: Apache-2.0
//! A registry is a folder of signed releases (doctrine BUILD-02, BIND-03, PLAN-02): what is on offer can be read without running any of it,
//! and counts only when the publisher this product approved signed exactly these files under exactly this name.

use nuah_worker::release::{make_key, public_key, publish, Approved, Registry};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn dir(name: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("nuah-registry-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}
fn package(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/packages")
        .join(name)
}
fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
    }
}
/// The shelf as another version.
fn shelf(d: &Dir, version: &str) -> PathBuf {
    let to = d.0.join(format!("shelf-{version}"));
    copy(&package("shelf"), &to);
    let f = to.join("plugin.json");
    let text = std::fs::read_to_string(&f).unwrap();
    std::fs::write(&f, text.replacen("\"1.0.0\"", &format!("{version:?}"), 1)).unwrap();
    to
}
fn registry(at: &Path, key: &str) -> Registry {
    Registry {
        name: "proof".into(),
        folder: at.into(),
        publishers: BTreeMap::from([(
            "proof".to_string(),
            Approved {
                publisher: "proof".into(),
                key: key.into(),
            },
        )]),
    }
}

#[test]
fn what_is_published_is_found_with_its_exact_files_and_nothing_runs() {
    let d = dir("found");
    let key = make_key().unwrap();
    let at = d.0.join("registry");
    for v in ["1.0.0", "1.2.0", "1.10.0"] {
        publish(&shelf(&d, v), &key, &at).unwrap();
    }
    publish(&package("greeter"), &key, &at).unwrap();
    let (offers, wrong) = registry(&at, &public_key(&key).unwrap()).offers();
    assert!(wrong.is_empty(), "{wrong:?}");
    let said: Vec<_> = offers
        .iter()
        .map(|o| format!("{} {}", o.release.id, o.release.version))
        .collect();
    assert_eq!(
        said,
        [
            "@proof/greeter 1.0.0",
            "@proof/shelf 1.10.0",
            "@proof/shelf 1.2.0",
            "@proof/shelf 1.0.0"
        ],
        "by name, the newest first, as versions and not as text"
    );
    assert_eq!(
        offers[0].package.manifest.artifact,
        Some(offers[0].release.artifact.clone())
    );
    // a version is published once
    let again = publish(&shelf(&d, "1.2.0"), &key, &at).unwrap_err();
    assert!(again.contains("already"), "{again}");
}

#[test]
fn only_what_the_approved_publisher_signed_is_offered() {
    let d = dir("signed");
    let (key, other) = (make_key().unwrap(), make_key().unwrap());
    let at = d.0.join("registry");
    publish(&package("shelf"), &key, &at).unwrap();
    let right = registry(&at, &public_key(&key).unwrap());
    let refused = |r: &Registry, why: &str| {
        let (offers, wrong) = r.offers();
        assert!(offers.is_empty(), "{why}: it was offered");
        assert!(wrong.iter().any(|w| w.contains(why)), "{why}: {wrong:?}");
    };
    refused(&registry(&at, &public_key(&other).unwrap()), "signature");

    let mut nobody = registry(&at, &public_key(&key).unwrap());
    nobody.publishers.clear();
    refused(&nobody, "nobody is approved");

    // one byte of the code
    let place = at.join("@proof/shelf/1.0.0");
    let main = place.join("package/main.mjs");
    let code = std::fs::read(&main).unwrap();
    std::fs::write(&main, [&code[..], b" "].concat()).unwrap();
    refused(&right, "not the files");
    std::fs::write(&main, &code).unwrap();
    assert_eq!(right.offers().0.len(), 1);

    // a file more
    std::fs::write(place.join("package/extra.mjs"), "").unwrap();
    refused(&right, "not the files");
    std::fs::remove_file(place.join("package/extra.mjs")).unwrap();

    // the record says something else than was signed
    let record = place.join("release.json");
    let text = std::fs::read_to_string(&record).unwrap();
    std::fs::write(&record, text.replace("1.0.0", "1.0.1")).unwrap();
    refused(&right, "signature");
    std::fs::write(&record, &text).unwrap();

    // a right release in another place is not that version, and not another plugin
    std::fs::rename(&place, at.join("@proof/shelf/2.0.0")).unwrap();
    refused(&right, "stands under");
}

#[cfg(unix)]
#[test]
fn a_registry_cannot_lead_out_of_its_folder() {
    let d = dir("links");
    let key = make_key().unwrap();
    let at = d.0.join("registry");
    publish(&package("shelf"), &key, &at).unwrap();
    let outside = d.0.join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::rename(at.join("@proof/shelf"), outside.join("shelf")).unwrap();
    std::os::unix::fs::symlink(outside.join("shelf"), at.join("@proof/shelf")).unwrap();
    let (offers, wrong) = registry(&at, &public_key(&key).unwrap()).offers();
    assert!(
        offers.is_empty() && wrong.iter().any(|w| w.contains("link")),
        "{wrong:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_key_file_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let d = dir("key");
    let f = d.0.join("key");
    let public = nuah_worker::release::new_key_file(&f).unwrap();
    assert_eq!(f.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(
        public_key(&std::fs::read_to_string(&f).unwrap()).unwrap(),
        public
    );
    assert!(
        nuah_worker::release::new_key_file(&f).is_err(),
        "never over an existing key"
    );
}
