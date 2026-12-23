// SPDX-License-Identifier: Apache-2.0
//! `nuah-capacity <report.json>`: measure this build on this computer in about a minute, write the evidence, print the short of it.
//! `nuah-capacity sustained <report.json> <minutes> <calls per second>`: the product for a long while, flooded and killed again and again.
//! Use a release build; the report says when it is not one.

use nuah_capacity::{parts, sustained, whole};
use serde_json::json;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

struct Place(std::path::PathBuf);
impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.split_first() {
        Some((a, rest)) if a == whole::SERVE => whole::serve(rest),
        Some((a, [to, minutes, rate])) if a == "sustained" => {
            match (minutes.parse(), rate.parse()) {
                (Ok(m), Ok(r)) if m > 0.0 && r > 0.0 => long(to, m, r),
                _ => Err("the minutes and the calls per second are numbers above nothing".into()),
            }
        }
        Some((to, [])) => measure(to),
        _ => Err("nuah-capacity <report.json>\nnuah-capacity sustained <report.json> <minutes> <calls per second>".into()),
    };
    if let Err(e) = r {
        eprintln!("{e}");
        std::process::exit(1);
    }
}

fn long(to: &str, minutes: f64, per_second: f64) -> Result<(), String> {
    let place = Place(std::env::temp_dir().join(format!("nuah-capacity-{}", std::process::id())));
    std::fs::create_dir_all(&place.0).map_err(|e| e.to_string())?;
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    let plan = sustained::Plan::lasting(minutes, per_second);
    let v = sustained::run(program, &place.0, &plan)?;
    let report = json!({
        "report": 1, "version": env!("CARGO_PKG_VERSION"), "release_build": !cfg!(debug_assertions), "environment": nuah_verify::environment(),
        "topology": "one program with SQLite on disk; the calls come from another program on the same computer, so they share its processors",
        "sustained": v,
        "says_nothing_about": ["days of load", "another computer, database, mix or network", "a power cut: the program was killed, the computer was not"],
    });
    let text = |v: &serde_json::Value| serde_json::to_string_pretty(v).unwrap_or_default();
    std::fs::write(to, text(&report)).map_err(|e| e.to_string())?;
    println!("{}", text(&v["short"]));
    match v["short"]["held"] == true {
        true => Ok(()),
        false => Err("it did not hold; see the report".into()),
    }
}

fn measure(to: &str) -> Result<(), String> {
    let place = Place(std::env::temp_dir().join(format!("nuah-capacity-{}", std::process::id())));
    std::fs::create_dir_all(&place.0).map_err(|e| e.to_string())?;
    let load = || std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let before = load();
    let parts = parts::mechanisms(Duration::from_millis(300))?;
    let operations = parts::operations(&place.0, Duration::from_millis(800))?;
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    let product = whole::product(program, &place.0, &whole::Plan::default())?;
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    let report = json!({
        "report": 1, "at": at, "version": env!("CARGO_PKG_VERSION"), "release_build": !cfg!(debug_assertions),
        "environment": nuah_verify::environment(), "load_before": before.trim(),
        "topology": "one program with SQLite on disk; the calls come from another program on the same computer, so they share its processors",
        "kernel": parts, "operation": operations, "product": product,
        "says_nothing_about": ["how many people it serves", "another computer, database, mix or network", "hours of load: the longest stretch is seconds", "checking passwords, files and pages of a Face", "plugins other than the one measured", "a power cut: the program was killed, the computer was not"],
    });
    std::fs::write(
        to,
        serde_json::to_string_pretty(&report).unwrap_or_default(),
    )
    .map_err(|e| e.to_string())?;
    let mut short = report;
    if let Some(p) = short["product"].as_object_mut() {
        p.remove("stretches");
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&short).unwrap_or_default()
    );
    Ok(())
}
