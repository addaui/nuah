// SPDX-License-Identifier: Apache-2.0
//! The product for a long while (TEST-03): steady work, a flood of more callers than the server has places for, calm again, and every so
//! often killed in the middle of writing. It asks what a short run cannot: whether it slows down or grows, and whether it always comes back.

use crate::judge::{judge, percentile, Goals};
use crate::load::{open, used};
use crate::product::*;
use crate::whole::{ask, generator_most, Server};
use nuah_verify::{Link, Person};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct Plan {
    pub goals: Goals,
    /// The steady work, which it must be able to do: well below what held in the short run.
    pub per_second: f64,
    pub steady: Duration,
    pub flood: Duration,
    /// Callers in a flood, each asking again as soon as it hears something.
    pub callers: usize,
    pub calls_at_once: usize,
    /// How often it is killed and started again, and the rounds of steady work and flood between.
    pub lives: usize,
    pub rounds: usize,
    pub connections: usize,
}
impl Plan {
    /// About `minutes` long.
    pub fn lasting(minutes: f64, per_second: f64) -> Plan {
        let (steady, flood, lives) = (Duration::from_secs(20), Duration::from_secs(5), 4);
        // a second goes by until it is well again
        let round = (steady + flood).as_secs_f64() + 1.0;
        Plan {
            goals: Goals::default(),
            per_second,
            steady,
            flood,
            callers: 600,
            calls_at_once: CALLS_AT_ONCE,
            lives,
            rounds: ((minutes * 60.0 / round / lives as f64).round() as usize).max(3),
            connections: 64,
        }
    }
}

/// How the middle of the last third compares with the middle of the first: 1 is no change. One bad moment does not move it.
pub fn drift(all: &[f64]) -> f64 {
    let n = all.len().div_ceil(3);
    let middle = |part: &[f64]| {
        let mut p = part.to_vec();
        p.sort_by(f64::total_cmp);
        p.get(p.len() / 2).copied().unwrap_or(0.0)
    };
    match middle(&all[..n]) {
        first if first > 0.0 => middle(&all[all.len() - n..]) / first,
        _ => 1.0,
    }
}

/// Whether the server says it lives, and how long that took.
fn alive(port: u16) -> Option<f64> {
    let at = Instant::now();
    let mut c = TcpStream::connect(("127.0.0.1", port)).ok()?;
    c.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    c.write_all(b"GET /readyz HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
        .ok()?;
    let mut said = String::new();
    c.read_to_string(&mut said).ok()?;
    said.starts_with("HTTP/1.1 200")
        .then(|| at.elapsed().as_secs_f64() * 1000.0)
}

#[derive(Default)]
struct Flood {
    answered: Vec<u64>,
    turned_away: Vec<u64>,
    failed: Vec<String>,
    /// How long it took to say it lives, each time it was asked; nothing when it did not.
    alive: Vec<Option<f64>>,
}
fn flood(port: u16, plan: &Plan, ann: &Person, ids: &[String]) -> Flood {
    let over = AtomicBool::new(false);
    let all = Mutex::new(Flood::default());
    std::thread::scope(|s| {
        for k in 0..plan.callers {
            let (over, all) = (&over, &all);
            s.spawn(move || {
                let (link, mut own, mut n) = (Link::new(port), Flood::default(), k * 1_000_003);
                while !over.load(SeqCst) {
                    let ((op, input), at) = (mixed(n, ids), Instant::now());
                    let said = link.call(&call(ann, op, &input));
                    let us = at.elapsed().as_micros() as u64;
                    match said {
                        Ok(Ok(_)) => own.answered.push(us),
                        Ok(Err(e)) if e.reason.as_deref() == Some("link.busy") => {
                            own.turned_away.push(us);
                            // it was told a second; nobody that asks sooner may bring the server down
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        Ok(Err(e)) => own.failed.push(e.message),
                        Err(e) => own.failed.push(e),
                    }
                    n += 1;
                }
                let mut a = all.lock().unwrap_or_else(|e| e.into_inner());
                a.answered.extend(own.answered);
                a.turned_away.extend(own.turned_away);
                a.failed.extend(own.failed);
            });
        }
        let end = Instant::now() + plan.flood;
        let mut seen = vec![];
        while Instant::now() < end {
            std::thread::sleep(plan.flood / 10);
            seen.push(alive(port));
        }
        over.store(true, SeqCst);
        all.lock().unwrap_or_else(|e| e.into_inner()).alive = seen;
    });
    let mut f = all.into_inner().unwrap_or_else(|e| e.into_inner());
    f.answered.sort_unstable();
    f.turned_away.sort_unstable();
    f
}

fn megabytes(db: &Path) -> f64 {
    let size = |end: &str| {
        let mut p = db.as_os_str().to_owned();
        p.push(end);
        std::fs::metadata(PathBuf::from(p)).map_or(0, |m| m.len())
    };
    (size("") + size("-wal")) as f64 / 1_048_576.0
}

/// `program`: this very program, which serves when it is started with [`crate::whole::SERVE`].
pub fn run(program: PathBuf, dir: &Path, plan: &Plan) -> Result<Value, String> {
    let (db, token) = (dir.join("sustained.db"), token());
    let ann = &people(&token)["ann"];
    let start = || Server::start(&program, &db, &token, plan.calls_at_once);
    let count = |port| -> Result<u64, String> {
        let v = ask(&Link::new(port), ann, "notes.count", &json!({}))?;
        v["n"].as_u64().ok_or("no number of notes".into())
    };
    let mut server = start()?;
    let (began, text, mut ids) = (Instant::now(), "x".repeat(TEXT), vec![]);
    let link = Link::new(server.port);
    for _ in 0..NOTES {
        let (op, input) = write(&text);
        let v = ask(&link, ann, op, &input)?;
        ids.push(v["id"].as_str().unwrap_or("").to_string());
    }
    drop(link);
    let most = generator_most(
        plan.connections,
        ann,
        plan.steady.min(Duration::from_secs(2)),
    )?;
    let steady = |server: &Server, what, rate: f64, length| {
        let callers = server.callers(plan.connections, ann, &ids);
        let mut s = open(what, rate, length, callers, server.child.id());
        s.is = judge(&s, &plan.goals, most);
        s
    };
    steady(
        &server,
        "warming up",
        plan.per_second / 2.0,
        plan.steady / 4,
    );

    let (mut rounds, mut lives) = (vec![], vec![]);
    let (mut p99, mut grown, mut why) = (vec![], vec![], vec![]);
    let (mut lost, mut failed, mut missed, mut unclear) = (0u64, 0usize, 0usize, 0usize);
    let (mut away, mut answered_in_floods) = (0usize, 0usize);
    let (mut until_well, mut up_again) = (0f64, 0f64);
    let (mut never_well, mut lived) = (false, true);
    for life in 0..plan.lives {
        let mut memory = vec![];
        for round in 0..plan.rounds {
            let s = steady(&server, "steady", plan.per_second, plan.steady);
            memory.push(s.server_memory_mb);
            p99.push(s.p99_ms);
            failed += s.failed;
            missed += usize::from(s.is == "missed");
            unclear += usize::from(s.is == "inconclusive");
            let f = flood(server.port, plan, ann, &ids);
            let (at, mut well) = (Instant::now(), None);
            while well.is_none() && at.elapsed() < Duration::from_secs(20) {
                let s = steady(
                    &server,
                    "calm",
                    plan.per_second / 2.0,
                    Duration::from_millis(250),
                );
                well = (s.is == "met").then(|| at.elapsed().as_secs_f64() * 1000.0);
            }
            never_well |= well.is_none();
            until_well = until_well.max(well.unwrap_or(0.0));
            failed += f.failed.len();
            why.extend(f.failed.iter().take(3).cloned());
            away += f.turned_away.len();
            answered_in_floods += f.answered.len();
            lived &= f.alive.iter().all(|a| a.is_some());
            let ms = |v: &[u64], p| percentile(v, p) as f64 / 1000.0;
            rounds.push(json!({"life": life, "round": round, "after_s": began.elapsed().as_secs(), "steady": s, "database_mb": megabytes(&db),
                "flood": {"answered": f.answered.len(), "answered_per_second": (f.answered.len() as f64 / plan.flood.as_secs_f64()).round(), "answered_p50_ms": ms(&f.answered, 50.0), "answered_p99_ms": ms(&f.answered, 99.0),
                    "turned_away": f.turned_away.len(), "turned_away_p99_ms": ms(&f.turned_away, 99.0), "failed": f.failed.len(),
                    "slowest_sign_of_life_ms": f.alive.iter().flatten().copied().fold(0.0, f64::max), "memory_mb": used(server.child.id()).1},
                "well_again_after_ms": well}));
        }
        grown.push(drift(&memory));
        // killed in the middle of writing: what was answered must be there
        let (before, port, answered) = (count(server.port)?, server.port, AtomicU64::new(0));
        std::thread::scope(|s| {
            for _ in 0..8 {
                let (answered, text) = (&answered, &text);
                s.spawn(move || {
                    let (link, (op, input)) = (Link::new(port), write(text));
                    while ask(&link, ann, op, &input).is_ok() {
                        answered.fetch_add(1, SeqCst);
                    }
                });
            }
            std::thread::sleep(Duration::from_millis(300));
            let _ = server.child.kill();
            let _ = server.child.wait();
        });
        server = start()?;
        let (there, answered) = (count(server.port)?, answered.into_inner());
        let gone = (before + answered).saturating_sub(there);
        lost += gone;
        up_again = up_again.max(server.ready_ms);
        lives.push(json!({"life": life, "answered_writes": answered, "lost": gone, "notes": there, "database_mb": megabytes(&db), "answers_again_after_ms": server.ready_ms, "memory_mb": memory}));
    }
    why.dedup();
    let good = lost == 0 && failed == 0 && missed == 0 && unclear == 0 && lived && !never_well;
    Ok(json!({
        "goals": plan.goals, "steady_per_second": plan.per_second, "steady_s": plan.steady.as_secs_f64(), "flood_s": plan.flood.as_secs_f64(),
        "callers_in_a_flood": plan.callers, "calls_at_once": plan.calls_at_once, "connections": plan.connections, "generator_reaches_per_second": most.round(),
        "short": {
            "held": good, "lasted_s": began.elapsed().as_secs(), "steady_missed": missed, "steady_inconclusive": unclear, "failed": failed, "why": why, "lost": lost,
            "worst_steady_p99_ms": p99.iter().copied().fold(0.0, f64::max), "steady_p99_last_third_to_first": drift(&p99), "memory_last_third_to_first": grown,
            "answered_in_floods": answered_in_floods, "turned_away": away, "alive_while_flooded": lived, "longest_until_well_ms": (!never_well).then_some(until_well),
            "longest_start_after_a_kill_ms": up_again,
        },
        "lives": lives, "rounds": rounds,
    }))
}
