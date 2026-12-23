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
    assert_eq!(r.artifacts.len(), 5);
    assert!(r.artifacts.values().all(|a| a.starts_with("sha256:")));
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
