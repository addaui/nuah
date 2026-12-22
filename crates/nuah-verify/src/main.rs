// SPDX-License-Identifier: Apache-2.0
//! `nuah-verify`: run cases on a Host, and hand out or judge a plugin writing task. It prints JSON; it exits 1 when something did not hold and
//! 2 when it was asked the wrong way.

use nuah_verify::authoring::{Attempt, Guidance, Task};
use nuah_verify::{run, Host, InProcess, NodeHost, OverHttp, Suite};
use serde_json::{json, Value};
use std::path::Path;

const USE: &str = "nuah-verify run <cases.verify.yaml> [core|http|node]
nuah-verify hand-out <task folder> <new folder> <full|starter|discovery> <starter package> [folder with documents]
nuah-verify judge <task folder> <folder of the writer> [attempt.json]
nuah-verify pilot <task folder>";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match go(&args) {
        Ok((v, good)) => {
            println!("{}", serde_json::to_string_pretty(&v).unwrap_or_default());
            std::process::exit(if good { 0 } else { 1 });
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    }
}

fn go(args: &[&str]) -> Result<(Value, bool), String> {
    match args {
        ["run", file, on @ ..] => {
            let host: &dyn Host = match on {
                [] | ["core"] => &InProcess,
                ["http"] => &OverHttp,
                ["node"] => &NodeHost::default(),
                _ => return Err(USE.into()),
            };
            let r = run(&Suite::read(Path::new(file))?, host);
            Ok((json!(r), r.passed()))
        }
        ["hand-out", task, to, how, starter, docs @ ..] if docs.len() < 2 => {
            let g: Guidance = serde_json::from_value(json!(how)).map_err(|_| USE.to_string())?;
            let docs = docs.first().map(Path::new);
            let v = Task::read(Path::new(task))?.hand_out(
                Path::new(to),
                g,
                docs,
                Path::new(starter),
            )?;
            Ok((v, true))
        }
        ["judge", task, work, by @ ..] if by.len() < 2 => {
            let attempt: Option<Attempt> = match by.first() {
                None => None,
                Some(f) => {
                    let text = std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}"))?;
                    Some(serde_json::from_str(&text).map_err(|e| format!("{f}: {e}"))?)
                }
            };
            let e = Task::read(Path::new(task))?.judge(Path::new(work), &InProcess, attempt)?;
            Ok((json!(e), e.correct))
        }
        ["pilot", task] => {
            let p = Task::read(Path::new(task))?.pilot(&InProcess)?;
            let good = p.values().all(|ok| *ok);
            Ok((json!({"judged_rightly": p}), good))
        }
        _ => Err(USE.into()),
    }
}
