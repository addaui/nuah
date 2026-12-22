// SPDX-License-Identifier: Apache-2.0
//! The same cases on every Host: the Rust Core called directly, the same Core behind HTTP, and the Host written in JavaScript.

use nuah_verify::{run, Host, InProcess, NodeHost, OverHttp, Report, Status, Suite};
use std::collections::BTreeMap;
use std::path::Path;

fn suite() -> Suite {
    Suite::read(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance/portability.verify.yaml"),
    )
    .unwrap()
}
/// What cannot be tried here is said, and fails where it is required.
fn report(host: &dyn Host) -> Option<Report> {
    let r = run(&suite(), host);
    let gone: Vec<_> = r
        .results
        .iter()
        .filter(|r| r.status == Status::Unavailable)
        .collect();
    if !gone.is_empty() {
        assert!(std::env::var("NUAH_REQUIRE_ISOLATION").is_err(), "{gone:?}");
        eprintln!("NOT TESTED on {}: {}", r.target.name, gone[0].detail);
        return None;
    }
    Some(r)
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
fn the_core_called_directly() {
    if let Some(r) = report(&InProcess::default()) {
        all(&r, &[]);
        assert!(r.passed());
        assert_eq!(r.artifacts.len(), 5);
        assert!(r.artifacts.values().all(|a| a.starts_with("sha256:")));
    }
}

#[test]
fn the_core_over_http() {
    if let Some(r) = report(&OverHttp::default()) {
        all(&r, &[]);
    }
}

#[test]
fn a_host_written_in_another_language() {
    if let Some(r) = report(&NodeHost::default()) {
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
}

#[test]
fn a_host_that_withholds_transactions_refuses_the_plugin_that_needs_them() {
    let host = NodeHost::default().withholding(&["transactions@1"]);
    if let Some(r) = report(&host) {
        let of = |id: &str| r.results.iter().find(|x| x.id == id).unwrap();
        assert_eq!(of("allowed").status, Status::Unsupported);
        assert!(
            of("allowed").detail.contains("transactions@1"),
            "{}",
            of("allowed").detail
        );
    }
}
