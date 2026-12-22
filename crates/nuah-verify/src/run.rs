// SPDX-License-Identifier: Apache-2.0
//! Runs a suite on a Host, every scenario on a composition started for it alone, and keeps what was seen (doctrine TEST-02, ADR 0271).
//! Not shown is never a pass: what was skipped, is not offered or could not be tried here stays apart from what held and what did not.

use crate::host::{Call, Host, NoStart, Person, Refusal, Reply, Running, Setup};
use crate::suite::{filled, Expect, Scenario, Step, Suite};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Passed,
    Failed,
    /// The suite leaves it out for now.
    Skipped,
    /// The Host does not offer what it needs.
    Unsupported,
    /// It could not be tried on this computer.
    Unavailable,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Outcome {
    pub id: String,
    pub rule: String,
    pub promise: String,
    pub status: Status,
    #[serde(default)]
    pub optional: bool,
    /// What was seen instead, or why it was not tried.
    pub detail: String,
    pub ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct About {
    pub name: String,
    pub version: String,
    pub guarantees: Vec<String>,
    /// What a pass on this Host does not say.
    #[serde(default)]
    pub gaps: Vec<String>,
}

/// What happened, and with what. It says nothing about other plugins, another Host or live data.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub report: u32,
    pub suite: String,
    /// The digest of the cases.
    pub cases: String,
    pub target: About,
    /// Plugin -> the digest of its files.
    pub artifacts: BTreeMap<String, String>,
    /// Milliseconds since 1970.
    pub at: i64,
    pub environment: Value,
    pub gaps: Vec<String>,
    pub results: Vec<Outcome>,
}

impl Report {
    /// Everything that matters was tried and held.
    pub fn passed(&self) -> bool {
        self.results.iter().any(|r| r.status == Status::Passed)
            && self
                .results
                .iter()
                .all(|r| r.optional || r.status == Status::Passed)
    }
    /// Why this report no longer speaks for these cases and plugins.
    pub fn stale(&self, suite: &Suite, artifacts: &BTreeMap<String, String>) -> Vec<String> {
        let mut out = vec![];
        if self.cases != suite.digest {
            out.push("the cases were changed since".into());
        }
        let names = self.artifacts.keys().chain(artifacts.keys());
        for n in names.collect::<std::collections::BTreeSet<_>>() {
            if self.artifacts.get(n) != artifacts.get(n) {
                out.push(format!("{n} is not the one it was made with"));
            }
        }
        out
    }
}

pub fn environment() -> Value {
    json!({"os": std::env::consts::OS, "arch": std::env::consts::ARCH,
        "processors": std::thread::available_parallelism().map_or(0, |n| n.get())})
}

pub fn run(suite: &Suite, host: &dyn Host) -> Report {
    let target = host.about();
    let mut artifacts = BTreeMap::new();
    for dir in suite.packages.values() {
        let known = nuah_worker::Package::read(&suite.dir.join(dir));
        // one that cannot be read shows in the scenarios that use it
        if let Ok(p) = known {
            artifacts.insert(p.manifest.id, p.manifest.artifact.unwrap_or_default());
        }
    }
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    let results = suite
        .scenarios
        .iter()
        .map(|s| {
            let began = Instant::now();
            let (status, detail) = scenario(suite, s, host, &target);
            Outcome {
                id: s.id.clone(),
                rule: s.rule.clone(),
                promise: s.promise.clone(),
                status,
                optional: s.optional,
                detail,
                ms: began.elapsed().as_millis() as u64,
            }
        })
        .collect();
    Report {
        report: 1,
        suite: suite.name.clone(),
        cases: suite.digest.clone(),
        gaps: target.gaps.clone(),
        target,
        artifacts,
        at,
        environment: environment(),
        results,
    }
}

fn scenario(suite: &Suite, s: &Scenario, host: &dyn Host, about: &About) -> (Status, String) {
    if let Some(why) = &s.skip {
        return (Status::Skipped, why.clone());
    }
    if let Some(g) = s.needs.iter().find(|g| !about.guarantees.contains(g)) {
        return (
            Status::Unsupported,
            format!("{} does not offer {g}", about.name),
        );
    }
    let people: BTreeMap<String, Person> = suite
        .people
        .iter()
        .map(|(n, roles)| {
            let token = nuah_adapters::RandomIds;
            let token = nuah_kernel::Ids::new_id(&token);
            (
                n.clone(),
                Person {
                    token,
                    roles: roles.clone(),
                },
            )
        })
        .collect();
    let c = &suite.compositions[&s.composition];
    let started = host.start(&Setup {
        name: &s.composition,
        composition: c,
        packages: c
            .packages
            .iter()
            .map(|p| suite.dir.join(&suite.packages[p]))
            .collect(),
        people: &people,
        outside: &suite.outside,
    });
    let up = match (started, &s.refused_start) {
        (Err(NoStart::Unavailable(why)), _) => return (Status::Unavailable, why),
        (Err(NoStart::Refused(ps)), Some(want)) => {
            let hit = ps.iter().any(|p| {
                want.code.as_ref().is_none_or(|c| *c == p.code)
                    && want.plugin.as_ref().is_none_or(|w| p.plugins.contains(w))
            });
            return match hit {
                true => (Status::Passed, String::new()),
                false => (
                    Status::Failed,
                    format!("it was refused, but for: {}", told(&ps)),
                ),
            };
        }
        (Err(NoStart::Refused(ps)), None) => {
            let lacking = ps.iter().any(|p| p.code == "unsupported_guarantee");
            let status = if lacking {
                Status::Unsupported
            } else {
                Status::Failed
            };
            return (status, format!("it did not start: {}", told(&ps)));
        }
        (Ok(_), Some(_)) => return (Status::Failed, "it started".into()),
        (Ok(up), None) => up,
    };
    let mut kept = BTreeMap::new();
    let named = |what: &'static str| move |(n, st)| (what, n, st);
    let steps = s.steps.iter().enumerate().map(named("step"));
    for (what, n, st) in steps.chain(s.forbidden.iter().enumerate().map(named("forbidden"))) {
        let who = st
            .who
            .as_ref()
            .and_then(|w| Some((w.as_str(), people.get(w)?)));
        if let Err(why) = step(st, who, &*up, &mut kept) {
            return (
                Status::Failed,
                format!("{what} {} ({}): {why}", n + 1, st.call),
            );
        }
    }
    (Status::Passed, String::new())
}

fn told(ps: &[nuah_kernel::Problem]) -> String {
    let all: Vec<_> = ps
        .iter()
        .map(|p| format!("{}: {}", p.code, p.message))
        .collect();
    all.join("; ")
}

fn step(
    st: &Step,
    who: Option<(&str, &Person)>,
    up: &dyn Running,
    kept: &mut BTreeMap<String, Value>,
) -> Result<(), String> {
    let input = filled(st.input.as_ref().unwrap_or(&json!({})), kept);
    let until = Instant::now() + Duration::from_millis(st.within_ms.unwrap_or(0));
    loop {
        let began = Instant::now();
        let got = up.call(&Call {
            who,
            op: &st.call,
            input: &input,
            key: st.key.as_deref(),
            contract: st.contract.as_deref(),
        })?;
        let took = began.elapsed().as_millis() as u64;
        if let Some(most) = st.at_most_ms.filter(|m| took > *m) {
            return Err(format!(
                "it took {took} ms, and at most {most} were expected"
            ));
        }
        match compare(&st.expect, &got, kept) {
            Ok(()) => {
                if let Ok(r) = got {
                    for (name, at) in &st.keep {
                        let v = r
                            .output
                            .pointer(at)
                            .ok_or_else(|| format!("there is no {at} to keep in {}", r.output))?;
                        kept.insert(name.clone(), v.clone());
                    }
                }
                return Ok(());
            }
            Err(why) if Instant::now() >= until => return Err(why),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn compare(
    e: &Expect,
    got: &Result<Reply, Refusal>,
    kept: &BTreeMap<String, Value>,
) -> Result<(), String> {
    match (got, e.refused) {
        (Err(r), Some(want)) => {
            if r.category != want
                || e.reason
                    .as_ref()
                    .is_some_and(|w| Some(w) != r.reason.as_ref())
            {
                let reason = e.reason.as_deref().unwrap_or("any reason");
                return Err(format!(
                    "expected to be refused as {want:?} for {reason}, but it was {r:?}"
                ));
            }
            Ok(())
        }
        (Err(r), None) => Err(format!("it was refused: {r:?}")),
        (Ok(r), Some(want)) => Err(format!(
            "expected to be refused as {want:?}, but it answered {}",
            r.output
        )),
        (Ok(r), None) => {
            if let Some(want) = &e.output {
                let want = filled(want, kept);
                if want != r.output {
                    return Err(format!("expected {want}, but it answered {}", r.output));
                }
            }
            for (k, want) in e.has.iter().flatten() {
                let want = filled(want, kept);
                if r.output.get(k) != Some(&want) {
                    return Err(format!(
                        "expected {k} to be {want}, but it answered {}",
                        r.output
                    ));
                }
            }
            match e.replayed.filter(|w| *w != r.replayed) {
                Some(w) => Err(format!("expected replayed to be {w}")),
                None => Ok(()),
            }
        }
    }
}
