// SPDX-License-Identifier: Apache-2.0
//! The Postgres Adapter against a real server (see `common/pg.rs`).
#[path = "common/pg.rs"]
mod pg;
use nuah_adapters::*;
use nuah_kernel::*;
use pg::Schema;
use serde_json::json;
use std::sync::atomic::Ordering;

#[test]
#[ignore = "needs a PostgreSQL server"]
fn postgres_conforms() {
    let s = Schema::new();
    conformance::run(&s.open(4).unwrap());
}

#[test]
#[ignore = "needs a PostgreSQL server"]
fn postgres_conforms_with_reads_on_the_writer_connection() {
    let s = Schema::new();
    conformance::run(&s.open(0).unwrap());
}

#[test]
#[ignore = "needs a PostgreSQL server"]
fn postgres_gives_the_answers_the_port_defines() {
    for seed in 1..=4u64 {
        let s = Schema::new();
        conformance::differential(&MemoryDb::new(), &s.open(2).unwrap(), seed);
    }
}

#[test]
#[ignore = "needs a PostgreSQL server"]
fn a_second_process_on_the_same_database_is_refused_and_the_lock_goes_with_the_first() {
    let s = Schema::new();
    let first = s.open(1).unwrap();
    let e = s.open(1).err().expect("must refuse");
    assert!(e.message.contains("another Nuah process"), "{}", e.message);
    // a different schema is a different database as far as Nuah is concerned
    let other = Schema::new();
    drop(other.open(1).unwrap());
    drop(first);
    s.open(1)
        .expect("the lock is released when the Adapter is dropped");
}

#[test]
#[ignore = "needs a PostgreSQL server"]
fn data_survives_a_restart_and_goes_round_to_other_adapters() {
    let s = Schema::new();
    let a = MemoryDb::new();
    a.write(&mut |w| {
        for i in 0..700 {
            w.put(
                "c",
                &format!("d{i:04}"),
                "t",
                json!({"i": i, "t": [i, "x"]}),
                Expect::Any,
                1,
            )?;
        }
        w.delete("c", "d0003", Expect::Any, 2)?;
        for i in 0..5 {
            w.append_change(ChangeRecord {
                seq: 0,
                at: i,
                actor: "a".into(),
                request: "r".into(),
                correlation: None,
                via: None,
                acting_for: None,
                operation: "op".into(),
                docs: vec![],
                events: vec![],
            })?;
        }
        w.prune_changes(2)
    })
    .unwrap();
    {
        let pg = s.open(2).unwrap();
        let mut buf = vec![];
        export(&a, &mut buf).unwrap();
        import(&pg, &mut std::io::BufReader::new(&buf[..])).unwrap();
    }
    let pg = s.open(2).unwrap();
    // the same moment, so that the two differ only in what they hold
    use transfer::measure;
    assert_eq!(measure(&pg, 1).unwrap(), measure(&a, 1).unwrap());
    pg.write(&mut |w| {
        w.append_change(ChangeRecord {
            seq: 0,
            at: 0,
            actor: "a".into(),
            request: "r".into(),
            correlation: None,
            via: None,
            acting_for: None,
            operation: "o".into(),
            docs: vec![],
            events: vec![],
        })
        .map(|n| assert_eq!(n, 6))
    })
    .unwrap();
}

#[test]
#[ignore = "needs a PostgreSQL server"]
fn a_database_from_a_newer_layout_is_refused() {
    let s = Schema::new();
    drop(s.open(1).unwrap());
    let mut c = postgres::Client::connect(&pg::url(), postgres::NoTls).unwrap();
    c.batch_execute(&format!(
        "UPDATE {}.nuah_state SET value=99 WHERE key='layout'",
        s.0
    ))
    .unwrap();
    let e = s.open(1).err().expect("must refuse");
    assert!(
        e.message.contains("99") && e.message.contains("newer"),
        "{}",
        e.message
    );
}

#[test]
#[ignore = "needs a PostgreSQL server"]
fn unique_indexes_survive_a_restart_and_keep_refusing_without_poisoning_the_transaction() {
    let s = Schema::new();
    {
        let pg = s.open(1).unwrap();
        pg.ensure_index(&IndexSpec::on("u", "email").unique())
            .unwrap();
    }
    let pg = s.open(1).unwrap();
    pg.write(&mut |w| {
        w.put("u", "a", "t", json!({"email": "x"}), Expect::Any, 1)?;
        let e = w
            .put("u", "b", "t", json!({"email": "x"}), Expect::Any, 1)
            .unwrap_err();
        assert_eq!(e.reason.as_deref(), Some("kernel.unique"));
        // the transaction is still usable
        w.put("u", "c", "t", json!({"email": "y"}), Expect::Any, 1)?;
        Ok(())
    })
    .unwrap();
}

#[test]
#[ignore = "needs a PostgreSQL server"]
fn text_jsonb_cannot_hold_is_refused_without_poisoning_the_transaction() {
    let s = Schema::new();
    let pg = s.open(1).unwrap();
    pg.write(&mut |w| {
        let e = w
            .put("c", "a", "t", json!({"s": "x\u{0}y"}), Expect::Any, 1)
            .unwrap_err();
        assert_eq!(e.category, Category::Invalid);
        w.put("c", "b", "t", json!({"s": "fine"}), Expect::Any, 1)?;
        Ok(())
    })
    .unwrap();
}

/// Another process's schema being dropped while this one tidies its indexes must not fail the tidy-up: only this
/// schema's indexes are looked at.
#[test]
#[ignore = "needs a PostgreSQL server"]
fn retain_indexes_is_not_disturbed_by_other_schemas_being_dropped() {
    let mine = Schema::new();
    let db = mine.open(0).unwrap();
    db.ensure_index(&IndexSpec::on("rx", "a").unique()).unwrap();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let churn = {
        let stop = stop.clone();
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let other = Schema::new();
                let o = other.open(0).unwrap();
                for f in ["a", "b", "c", "d"] {
                    o.ensure_index(&IndexSpec::on("rx", f).unique()).unwrap();
                }
                drop(o);
                drop(other);
            }
        })
    };
    let mut errors = vec![];
    for _ in 0..300 {
        if let Err(e) = db.retain_indexes("rx", &[IndexSpec::on("rx", "a").unique()]) {
            errors.push(e.message);
        }
    }
    stop.store(true, Ordering::SeqCst);
    churn.join().unwrap();
    assert!(
        errors.is_empty(),
        "{} of 300 failed: {:?}",
        errors.len(),
        errors.first()
    );
}
