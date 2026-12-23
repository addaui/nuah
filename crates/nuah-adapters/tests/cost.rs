// SPDX-License-Identifier: Apache-2.0
//! What a large backup costs in time, memory and disk, on each database (DATA-06). Not a check: run one by hand, by itself, in release:
//! `cargo test --release -p nuah-adapters --test cost sqlite -- --ignored --nocapture`. `NUAH_COST_DOCS` sets how many documents.
#[path = "common/pg.rs"]
mod pg;
use nuah_adapters::transfer::{export_backup, import_verified, verify};
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::json;
use std::io::{BufReader, BufWriter, Write};
use std::time::Instant;

/// The most memory this program held so far, in MiB; 0 where the system does not say.
fn peak() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            let line = s.lines().find(|l| l.starts_with("VmHWM:"))?.to_string();
            line.split_whitespace().nth(1)?.parse::<u64>().ok()
        })
        .map_or(0, |kb| kb / 1024)
}
fn cost(from: &dyn Db, to: &dyn Db) {
    let docs: usize = std::env::var("NUAH_COST_DOCS")
        .ok()
        .and_then(|n| n.parse().ok())
        .unwrap_or(200_000);
    for start in (0..docs).step_by(5000) {
        from.write(&mut |w| {
            for i in start..(start + 5000).min(docs) {
                let body = json!({"n": i, "text": format!("{i:08} ").repeat(110)});
                w.put("c", &format!("d{i:09}"), "t", body, Expect::Any, 7)?;
            }
            Ok(())
        })
        .unwrap();
    }
    let file = std::env::temp_dir().join(format!("nuah-cost-{}", std::process::id()));
    let step = |what: &str, t: Instant| {
        println!(
            "{what}: {:.1} s, at most {} MiB of memory so far",
            t.elapsed().as_secs_f64(),
            peak()
        );
    };
    println!("before: at most {} MiB", peak());
    let t = Instant::now();
    let mut out = BufWriter::new(std::fs::File::create(&file).unwrap());
    let b = export_backup(from, &mut out).unwrap();
    out.flush().unwrap();
    step("write the backup", t);
    let read = || BufReader::new(std::fs::File::open(&file).unwrap());
    let t = Instant::now();
    assert_eq!(verify(&mut read()).unwrap(), b);
    step("read it through", t);
    let t = Instant::now();
    let done = import_verified(to, &mut read(), &b);
    step("put it back and compare", t);
    let size = std::fs::metadata(&file).unwrap().len() / 1024 / 1024;
    std::fs::remove_file(&file).unwrap();
    println!("{} documents, {size} MiB", b.docs);
    assert_eq!(done.unwrap().docs, docs as u64);
}

#[test]
#[ignore = "a measurement, run by hand"]
fn sqlite() {
    let d = std::env::temp_dir().join(format!("nuah-cost-db-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let open = |n: &str| SqliteDb::open(&d.join(n).to_string_lossy()).unwrap();
    cost(&open("from"), &open("to"));
    std::fs::remove_dir_all(&d).unwrap();
}
#[test]
#[ignore = "a measurement, run by hand against a PostgreSQL server"]
fn postgres() {
    let (a, b) = (pg::Schema::new(), pg::Schema::new());
    cost(&a.open(1).unwrap(), &b.open(1).unwrap());
}
