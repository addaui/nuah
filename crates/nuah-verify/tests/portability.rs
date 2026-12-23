// SPDX-License-Identifier: Apache-2.0
//! The same cases on every Host: the Rust Core called directly, the same Core behind HTTP, and the Host written in JavaScript.

use nuah_verify::{run, Database, Host, InProcess, NodeHost, OverHttp, Report, Status, Suite};
use std::collections::BTreeMap;
use std::path::Path;

fn suite() -> Suite {
    Suite::read(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/portability.verify.yaml"),
    )
    .unwrap()
}
/// What cannot be tried here fails, and says why.
fn report(host: &dyn Host) -> Report {
    let r = run(&suite(), host);
    let gone = r.results.iter().find(|r| r.status == Status::Unavailable);
    assert!(gone.is_none(), "{}: {gone:?}", r.target.name);
    r
}
fn all(r: &Report, but: &[(&str, Status)]) {
    let but: BTreeMap<_, _> = but.iter().copied().collect();
    let odd: Vec<_> = r
        .results
        .iter()
        .filter(|x| x.status != but.get(x.id.as_str()).copied().unwrap_or(Status::Passed))
        .map(|x| format!("{} {:?} {}", x.id, x.status, x.detail))
        .collect();
    assert!(odd.is_empty(), "{}:\n{}", r.target.name, odd.join("\n"));
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "plugins are isolated on Linux only"
)]
fn the_core_called_directly() {
    let r = report(&InProcess::default());
    all(&r, &[]);
    assert!(r.passed());
    assert_eq!(r.artifacts.len(), 8);
    assert!(r.artifacts.values().all(|a| a.starts_with("sha256:")));
}

/// The same with the data in a file, as an instance has it.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "plugins are isolated on Linux only"
)]
fn the_core_over_http_on_a_database_file() {
    let r = report(&OverHttp::on(Database::File));
    all(&r, &[]);
    assert!(!r.gaps.iter().any(|g| g.contains("memory")), "{:?}", r.gaps);
}

/// Run with `NUAH_TEST_PG_URL=postgres://… cargo test -- --include-ignored`.
#[test]
#[ignore = "needs a PostgreSQL server for tests"]
fn the_core_over_http_on_postgresql() {
    let url = std::env::var("NUAH_TEST_PG_URL").expect("set NUAH_TEST_PG_URL");
    let r = report(&OverHttp::on(Database::Postgres(url)));
    all(&r, &[]);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "plugins are isolated on Linux only"
)]
fn the_core_over_http() {
    let r = report(&OverHttp::default());
    all(&r, &[]);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "plugins are isolated on Linux only"
)]
fn a_host_written_in_another_language() {
    let r = report(&NodeHost::default());
    // what it does not offer it refuses before the start, and that is no pass
    all(
        &r,
        &[
            ("reaction", Status::Unsupported),
            ("isolation", Status::Unsupported),
        ],
    );
    assert!(!r.passed());
    assert!(r.gaps.iter().any(|g| g.contains("isolat")), "{:?}", r.gaps);
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "plugins are isolated on Linux only"
)]
fn a_host_that_withholds_transactions_refuses_the_plugin_that_needs_them() {
    let host = NodeHost::default().withholding(&["transactions@1"]);
    let r = report(&host);
    let of = |id: &str| r.results.iter().find(|x| x.id == id).unwrap();
    assert_eq!(of("allowed").status, Status::Unsupported);
    assert!(
        of("allowed").detail.contains("transactions@1"),
        "{}",
        of("allowed").detail
    );
}

/// What a Host does not act on it says, and never leaves out.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "plugins are isolated on Linux only"
)]
fn a_host_refuses_an_import_it_would_only_half_understand() {
    let d = std::env::temp_dir().join(format!("nuah-half-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let from = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/packages/greeter");
    nuah_worker::copy(&from, &d.join("greeter")).unwrap();
    let file = d.join("greeter/plugin.json");
    let text = std::fs::read_to_string(&file).unwrap();
    let mut m: serde_json::Value = serde_json::from_str(&text).unwrap();
    m["imports"]["books"]["optional"] = serde_json::json!(true);
    std::fs::write(&file, m.to_string()).unwrap();
    let cases = "verify: 1\nname: half\npackages: {greeter: greeter}\npeople: {ada: [member]}\ncompositions: {alone: {packages: [greeter]}}\nscenarios:\n  - {id: half, rule: RUNTIME-01, promise: It says what it does not know, in: alone, refused_start: {code: unsupported_declaration, plugin: \"@proof/greeter\"}}\n";
    let r = run(
        &Suite::parse("half", cases, &d).unwrap(),
        &NodeHost::default(),
    );
    std::fs::remove_dir_all(&d).unwrap();
    assert!(r.passed(), "{:?}", r.results);
}
