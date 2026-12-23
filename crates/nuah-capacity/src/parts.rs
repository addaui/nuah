// SPDX-License-Identifier: Apache-2.0
//! The Kernel's parts one by one, and a whole Operation without a network.

use crate::judge::percentile;
use crate::load::{closed, Caller};
use crate::product::*;
use nuah_kernel::{Core, Manifest, Plugin};
use nuah_verify::{Direct, Person, Running};
use serde_json::{json, Value};
use std::path::Path;
use std::time::{Duration, Instant};

/// Many times one after the other, in microseconds. What is shorter than the clock can tell is timed a hundred at a time.
fn timed(length: Duration, mut f: impl FnMut()) -> Value {
    let once = {
        (0..20).for_each(|_| f());
        let t = Instant::now();
        (0..20).for_each(|_| f());
        t.elapsed() / 20
    };
    let batch = if once < Duration::from_micros(20) {
        100
    } else {
        1
    };
    let mut t = vec![];
    let end = Instant::now() + length;
    while Instant::now() < end || t.len() < 20 {
        let at = Instant::now();
        (0..batch).for_each(|_| f());
        t.push(at.elapsed().as_nanos() as u64 / batch);
    }
    t.sort_unstable();
    let us = |p| percentile(&t, p) as f64 / 1000.0;
    json!({"times": t.len() as u64 * batch, "timed_in_groups_of": batch, "p50_us": us(50.0), "p99_us": us(99.0)})
}
fn started(d: &nuah_kernel::Distribution) -> Result<Core, String> {
    Core::start(d).map_err(|p| {
        p.iter()
            .map(|p| p.message.as_str())
            .collect::<Vec<_>>()
            .join("; ")
    })
}
fn must(up: &dyn Running, ann: &Person, op: &str, input: &Value) -> Result<Value, String> {
    up.call(&call(ann, op, input))?
        .map(|r| r.output)
        .map_err(|e| e.message)
}

/// `each`: how long one part is measured.
pub fn mechanisms(each: Duration) -> Result<Value, String> {
    let token = token();
    let ann = &people(&token)["ann"];
    let d = distribution(None, &token, None, CALLS_AT_ONCE);
    let up = Direct(started(&d)?, None);
    let manifest = serde_json::to_string(&Notes.manifest()).map_err(|e| e.to_string())?;
    let shape = Notes.manifest().operations["notes.write"].input.clone();
    let input = json!({"text": "x".repeat(TEXT)});
    let op = |name: &'static str, input: Value| {
        must(&up, ann, name, &input)?;
        Ok::<_, String>(timed(each, || {
            let _ = std::hint::black_box(up.call(&call(ann, name, &input)));
        }))
    };
    let id = must(&up, ann, "notes.write", &input)?["id"].clone();
    let answer = json!({"items": (0..50).map(|n| json!({"id": n, "text": "x".repeat(TEXT)})).collect::<Vec<_>>()});
    let mut out = json!({
        "read a Manifest": timed(each, || { let _ = std::hint::black_box(serde_json::from_str::<Manifest>(&manifest)); }),
        "resolve a composition": timed(each, || { std::hint::black_box(Core::check_for_setup(&d)); }),
        "check an input against its schema": timed(each, || { let _ = std::hint::black_box(nuah_kernel::schema::validate(&shape, &input)); }),
        "dispatch an open Query that does nothing": op("notes.nothing", json!({}))?,
        "the same with sign-in and a Permission": op("notes.allowed", json!({}))?,
        "the same with a Hook before it": op("notes.hooked", json!({}))?,
        "read a record, in memory": op("notes.read", json!({ "id": id }))?,
        "write an answer of 50 records as JSON": timed(each, || { std::hint::black_box(answer.to_string()); }),
        "write a record and an Event, in memory": op("notes.write", input.clone())?,
    });
    // every Event of the writes above, and some more
    let had = up.0.drain_listeners().map_err(|e| e.message)?;
    (0..500).try_for_each(|_| must(&up, ann, "notes.write", &input).map(|_| ()))?;
    let t = Instant::now();
    let n = up.0.drain_listeners().map_err(|e| e.message)?;
    out["deliver an Event"] = json!({"times": n, "mean_us": t.elapsed().as_micros() as f64 / n.max(1) as f64, "delivered_before": had});
    Ok(out)
}

/// Whole Operations on SQLite, called in this program: every check, one transaction, the disk.
pub fn operations(dir: &Path, each: Duration) -> Result<Value, String> {
    let token = token();
    let ann = &people(&token)["ann"];
    let at = Instant::now();
    let core = started(&distribution(
        Some(&dir.join("operations.db")),
        &token,
        None,
        CALLS_AT_ONCE,
    ))?;
    let start_ms = at.elapsed().as_secs_f64() * 1000.0;
    let up = Direct(core, None);
    let mut ids = vec![];
    for _ in 0..NOTES {
        let (op, input) = write(&"x".repeat(TEXT));
        ids.push(
            must(&up, ann, op, &input)?["id"]
                .as_str()
                .unwrap_or("")
                .to_string(),
        );
    }
    let mut out = json!({"start_ms": start_ms});
    for (what, pick) in [("read", 0), ("write", 9), ("mixed", 10)] {
        let mut by = json!({});
        for callers in [1, 4, 16] {
            let ids = &ids;
            let list: Vec<Caller> = (0..callers)
                .map(|_| -> Caller {
                    let up = Direct(up.0.clone(), None);
                    Box::new(move |n| {
                        // 0 and 9 are the places of a read and a write in the mix
                        let (op, input) = mixed(if pick < 10 { n * 10 + pick } else { n }, ids);
                        must(&up, ann, op, &input).map(|_| ())
                    })
                })
                .collect();
            let (rate, t, failed) = closed(each, list);
            by[format!("{callers} at once")] = json!({"per_second": rate.round(), "p50_us": percentile(&t, 50.0), "p99_us": percentile(&t, 99.0), "failed": failed});
        }
        out[what] = by;
    }
    Ok(out)
}
