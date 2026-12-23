// SPDX-License-Identifier: Apache-2.0
//! That the measuring itself can be believed (TEST-03; ADR 0272 to 0275). No number of this computer is a goal here.

use nuah_capacity::judge::{climb, judge, percentile, Goals, Stretch};
use nuah_capacity::load::{open, Caller};
use nuah_capacity::{parts, sustained, whole};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn dir(name: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("nuah-capacity-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}
fn good() -> Stretch {
    Stretch {
        due_per_second: 100.0,
        due: 1000,
        in_time: 1000,
        p99_ms: 5.0,
        ..Default::default()
    }
}

#[test]
fn percentiles_are_of_real_values() {
    let v: Vec<u64> = (1..=100).collect();
    assert_eq!(
        [50.0, 99.0, 100.0].map(|p| percentile(&v, p)),
        [50, 99, 100]
    );
    assert_eq!((percentile(&[7], 1.0), percentile(&[], 99.0)), (7, 0));
}

#[test]
fn a_tired_generator_says_nothing_about_the_server() {
    let g = Goals::default();
    assert_eq!(judge(&good(), &g, 1000.0), "met");
    assert_eq!(judge(&good(), &g, 150.0), "inconclusive");
    // also when it looks bad: it may be the generator that was late
    let slow = Stretch {
        p99_ms: 900.0,
        ..good()
    };
    assert_eq!(
        (judge(&slow, &g, 1000.0), judge(&slow, &g, 150.0)),
        ("missed", "inconclusive")
    );
    let one_failed = Stretch {
        failed: 1,
        in_time: 999,
        ..good()
    };
    let behind = Stretch {
        in_time: 900,
        ..good()
    };
    assert_eq!(
        (judge(&one_failed, &g, 1000.0), judge(&behind, &g, 1000.0)),
        ("missed", "missed")
    );
    assert_eq!(judge(&Stretch::default(), &g, 1000.0), "inconclusive");
}

#[test]
fn a_peak_that_does_not_last_is_not_the_answer() {
    // 400 is met once and does not hold; 200 does
    let (held, next) = climb(&[100.0, 200.0, 400.0, 800.0], 2, |r, again| {
        if r > 400.0 || again && r > 200.0 {
            "missed"
        } else {
            "met"
        }
    });
    assert_eq!((held, next), (Some(200.0), Some((400.0, "missed"))));
    let (held, next) = climb(&[100.0], 2, |_, _| "inconclusive");
    assert_eq!((held, next), (None, Some((100.0, "inconclusive"))));
}

/// One caller and a call that takes 20 ms, due every 10: a run that waited for answers would call that 20 ms.
#[test]
fn waiting_in_line_counts() {
    let slow: Vec<Caller> = vec![Box::new(|_| {
        std::thread::sleep(Duration::from_millis(20));
        Ok(())
    })];
    let s = open(
        "test",
        100.0,
        Duration::from_millis(500),
        slow,
        std::process::id(),
    );
    assert_eq!((s.due, s.failed), (50, 0));
    assert!(s.p99_ms > 300.0, "{s:?}");
    assert!(
        s.waiting_half_way > 5 && s.waiting_at_the_end > s.waiting_half_way,
        "{s:?}"
    );
    assert!((s.in_time as f64) < 0.6 * s.due as f64);
}

#[test]
fn every_part_is_measured_apart() {
    let d = dir("parts");
    let k = parts::mechanisms(Duration::from_millis(5)).unwrap();
    assert_eq!(k.as_object().unwrap().len(), 10, "{k:#}");
    // longer than a disk on a shared computer may pause, or there is nothing to count
    let o = parts::operations(&d.0, Duration::from_millis(600)).unwrap();
    for what in ["read", "write", "mixed"] {
        for (_, r) in o[what].as_object().unwrap() {
            assert!(
                r["failed"] == 0 && r["per_second"].as_f64().unwrap() > 0.0,
                "{o:#}"
            );
        }
    }
}

/// The whole run, short and slow: what it says must hang together, and what was answered must outlive a crash.
#[test]
fn the_product_is_loaded_killed_and_started_again() {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock();
    let d = dir("whole");
    let plan = whole::Plan {
        goals: Goals {
            p99_ms: 2000.0,
            errors: 0.0,
            answered: 0.5,
        },
        rates: vec![20.0, 40.0],
        step: Duration::from_millis(400),
        sustained: Duration::from_millis(400),
        repeats: 1,
        connections: 8,
    };
    let v = whole::product(env!("CARGO_BIN_EXE_nuah-capacity").into(), &d.0, &plan).unwrap();
    assert_eq!(v["highest_that_held_per_second"], 40.0, "{v:#}");
    assert!(
        v["next"].is_null(),
        "nothing was missed, so nothing is claimed: {v:#}"
    );
    let k = &v["killed_while_writing"];
    assert!(
        k["answered_writes"].as_u64().unwrap() > 0 && k["lost"] == 0,
        "{k}"
    );
    assert!(
        !v["second_program_on_the_database"]
            .as_str()
            .unwrap()
            .is_empty(),
        "{v:#}"
    );
}

#[test]
fn a_slow_drift_is_told_from_a_single_bad_moment() {
    let flat = [5.0, 5.2, 5.1, 40.0, 5.0, 5.1, 5.2, 5.0, 5.1];
    assert!(
        (sustained::drift(&flat) - 1.0).abs() < 0.1,
        "{}",
        sustained::drift(&flat)
    );
    let grows = [5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0, 13.0];
    assert_eq!(sustained::drift(&grows), 2.0);
    assert_eq!(sustained::drift(&[]), 1.0);
}

/// Hours in small: steady work, a flood of more callers than there are places, a kill in the middle of writing, and again.
#[test]
fn it_goes_on_for_a_while_is_flooded_and_killed_and_loses_nothing() {
    let d = dir("sustained");
    let plan = sustained::Plan {
        goals: Goals {
            p99_ms: 2000.0,
            errors: 0.0,
            answered: 0.5,
        },
        per_second: 40.0,
        steady: Duration::from_millis(500),
        flood: Duration::from_millis(500),
        callers: 24,
        calls_at_once: 4,
        lives: 2,
        rounds: 2,
        // no more than the places there are: after a pause of the computer the steady work would be turned away, which is right but no failure
        connections: 4,
    };
    let v = sustained::run(env!("CARGO_BIN_EXE_nuah-capacity").into(), &d.0, &plan).unwrap();
    let s = &v["short"];
    assert_eq!(
        (
            v["rounds"].as_array().unwrap().len(),
            v["lives"].as_array().unwrap().len()
        ),
        (4, 2),
        "{v:#}"
    );
    assert_eq!(
        (&s["lost"], &s["failed"], &s["steady_missed"]),
        (&0.into(), &0.into(), &0.into()),
        "{v:#}"
    );
    assert!(
        s["turned_away"].as_u64().unwrap() > 0 && s["answered_in_floods"].as_u64().unwrap() > 0,
        "{s:#}"
    );
    assert!(
        s["longest_until_well_ms"].as_f64().is_some()
            && s["longest_start_after_a_kill_ms"].as_f64().unwrap() > 0.0,
        "{s:#}"
    );
    assert_eq!(s["alive_while_flooded"], true, "{s:#}");
}
