// SPDX-License-Identifier: Apache-2.0
//! What a measurement says, and when it says nothing. Kept apart from the measuring, so it can be tested without a load.

use serde::Serialize;

/// What counts as good enough. Set before anything is measured, and written into the evidence.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Goals {
    pub p99_ms: f64,
    /// Of the calls that were due, how many may fail.
    pub errors: f64,
    /// Of the calls that were due, how many must have been answered when the time was up.
    pub answered: f64,
}
impl Default for Goals {
    fn default() -> Self {
        Goals {
            p99_ms: 50.0,
            errors: 0.0,
            answered: 0.98,
        }
    }
}

/// One stretch of calls that were due at fixed times, whether or not earlier ones had been answered.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Stretch {
    pub what: &'static str,
    pub due_per_second: f64,
    pub seconds: f64,
    pub due: usize,
    /// Answered before the stretch was over.
    pub in_time: usize,
    pub failed: usize,
    /// From the moment a call was due, so waiting for a free connection counts.
    pub p50_ms: f64,
    pub p95_ms: f64,
    pub p99_ms: f64,
    pub max_ms: f64,
    /// Calls due and not answered, half way and at the end.
    pub waiting_half_way: usize,
    pub waiting_at_the_end: usize,
    pub server_cpu: f64,
    pub server_memory_mb: f64,
    pub generator_cpu: f64,
    pub is: &'static str,
}

/// `inconclusive` when the generator may have been what was slow: above half of what it reached against a program that does nothing.
pub fn judge(s: &Stretch, g: &Goals, generator_most: f64) -> &'static str {
    let share = |n: usize| n as f64 / s.due.max(1) as f64;
    if s.due == 0 || s.due_per_second > generator_most / 2.0 {
        "inconclusive"
    } else if s.p99_ms <= g.p99_ms && share(s.failed) <= g.errors && share(s.in_time) >= g.answered
    {
        "met"
    } else {
        "missed"
    }
}

/// `per_cent` of the sorted values are at or below the answer.
pub fn percentile(sorted: &[u64], per_cent: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let n = (per_cent / 100.0 * sorted.len() as f64).ceil() as usize;
    sorted[n.clamp(1, sorted.len()) - 1]
}

/// Raise the rate step by step until it misses, then ask the highest that met the goals again, `repeats` times; when it does not hold every
/// time, the one below is asked. Answers the highest that held and the next one that did not.
pub fn climb(
    rates: &[f64],
    repeats: usize,
    mut try_at: impl FnMut(f64, bool) -> &'static str,
) -> (Option<f64>, Option<(f64, &'static str)>) {
    let (mut met, mut stopped) = (vec![], None);
    for &r in rates {
        match try_at(r, false) {
            "met" => met.push(r),
            why => {
                stopped = Some((r, why));
                break;
            }
        }
    }
    while let Some(r) = met.pop() {
        match (0..repeats).map(|_| try_at(r, true)).find(|w| *w != "met") {
            None => return (Some(r), stopped),
            Some(why) => stopped = Some((r, why)),
        }
    }
    (None, stopped)
}
