// SPDX-License-Identifier: Apache-2.0
//! Makes calls and times them. In an open run a call is due at its time, whether or not the ones before were answered; in a closed run each
//! caller waits for its answer first, which hides a queue and is only good to see what the server can do at most.

use crate::judge::{percentile, Stretch};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub type Caller<'a> = Box<dyn FnMut(usize) -> Result<(), String> + Send + 'a>;

/// Processor seconds and memory in megabytes a program has used, or nothing where the system does not tell.
pub fn used(pid: u32) -> (f64, f64) {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    // the name may hold spaces; it ends at the last bracket
    let after: Vec<&str> = stat
        .rsplit(')')
        .next()
        .unwrap_or("")
        .split_whitespace()
        .collect();
    let ticks = |n: usize| -> f64 { after.get(n).and_then(|t| t.parse().ok()).unwrap_or(0.0) };
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    let kb: f64 = status
        .lines()
        .find_map(|l| l.strip_prefix("VmRSS:"))
        .and_then(|l| l.split_whitespace().next()?.parse().ok())
        .unwrap_or(0.0);
    ((ticks(11) + ticks(12)) / 100.0, kb / 1024.0)
}
fn ms(us: u64) -> f64 {
    us as f64 / 1000.0
}

pub fn open(
    what: &'static str,
    rate: f64,
    length: Duration,
    callers: Vec<Caller>,
    server: u32,
) -> Stretch {
    let due = (rate * length.as_secs_f64()) as usize;
    let (next, done) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let (failed, in_time) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let took = Mutex::new(Vec::with_capacity(due));
    let half = AtomicUsize::new(0);
    let own = std::process::id();
    let (cpu, mine) = (used(server).0, used(own).0);
    let began = Instant::now();
    std::thread::scope(|s| {
        for mut c in callers {
            let (next, done, failed, in_time, took) = (&next, &done, &failed, &in_time, &took);
            s.spawn(move || {
                let mut own = vec![];
                loop {
                    let n = next.fetch_add(1, Ordering::Relaxed);
                    if n >= due {
                        break;
                    }
                    let at = Duration::from_secs_f64(n as f64 / rate);
                    if let Some(wait) = at.checked_sub(began.elapsed()) {
                        std::thread::sleep(wait);
                    }
                    let ok = c(n).is_ok();
                    let now = began.elapsed();
                    own.push(now.saturating_sub(at).as_micros() as u64);
                    if !ok {
                        failed.fetch_add(1, Ordering::Relaxed);
                    } else if now <= length {
                        in_time.fetch_add(1, Ordering::Relaxed);
                    }
                    done.fetch_add(1, Ordering::Relaxed);
                }
                took.lock().unwrap_or_else(|e| e.into_inner()).extend(own);
            });
        }
        std::thread::sleep(length / 2);
        half.store(
            (due / 2).saturating_sub(done.load(Ordering::Relaxed)),
            Ordering::Relaxed,
        );
    });
    let whole = began.elapsed().as_secs_f64();
    let (cpu_after, memory) = used(server);
    let mut t = took.into_inner().unwrap_or_else(|e| e.into_inner());
    t.sort_unstable();
    let (failed, in_time) = (failed.into_inner(), in_time.into_inner());
    Stretch {
        what,
        due_per_second: rate,
        seconds: length.as_secs_f64(),
        due,
        in_time,
        failed,
        p50_ms: ms(percentile(&t, 50.0)),
        p95_ms: ms(percentile(&t, 95.0)),
        p99_ms: ms(percentile(&t, 99.0)),
        max_ms: ms(t.last().copied().unwrap_or(0)),
        waiting_half_way: half.into_inner(),
        waiting_at_the_end: due.saturating_sub(in_time + failed),
        server_cpu: (cpu_after - cpu) / whole,
        server_memory_mb: memory,
        generator_cpu: (used(own).0 - mine) / whole,
        is: "",
    }
}

/// Answers per second with every caller waiting for its answer, and how long the calls took in microseconds, sorted.
pub fn closed(length: Duration, callers: Vec<Caller>) -> (f64, Vec<u64>, usize) {
    let over = AtomicBool::new(false);
    let failed = AtomicUsize::new(0);
    let took = Mutex::new(vec![]);
    let began = Instant::now();
    std::thread::scope(|s| {
        for (k, mut c) in callers.into_iter().enumerate() {
            let (over, failed, took) = (&over, &failed, &took);
            s.spawn(move || {
                let mut own = vec![];
                let mut n = k * 1_000_003;
                while !over.load(Ordering::Relaxed) {
                    let at = Instant::now();
                    if c(n).is_err() {
                        failed.fetch_add(1, Ordering::Relaxed);
                    }
                    own.push(at.elapsed().as_micros() as u64);
                    n += 1;
                }
                took.lock().unwrap_or_else(|e| e.into_inner()).extend(own);
            });
        }
        std::thread::sleep(length);
        over.store(true, Ordering::Relaxed);
    });
    let mut t = took.into_inner().unwrap_or_else(|e| e.into_inner());
    t.sort_unstable();
    (
        t.len() as f64 / began.elapsed().as_secs_f64(),
        t,
        failed.into_inner(),
    )
}
