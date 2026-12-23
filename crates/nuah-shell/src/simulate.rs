// SPDX-License-Identifier: Apache-2.0
//! Trying a change before anybody approves it (doctrine FACE-03, TEST-02; ADR 0354 to 0358). The same cases run on the configuration as it is
//! and as it would be, each in a process of its own that this program starts inside the boundary of [`nuah_worker::Boundary`]: no network, no
//! file of the instance, no environment. Where that boundary cannot be had, nothing is simulated.
//!
//! What is real there: the plugins, the Kernel, the policy, the grants. What is not: the data (what the cases make), the people, the secrets
//! and everything outside. The report says so, and calls nothing observed or rehearsed that was only simulated.

use crate::change::Change;
use crate::edit::ProfileStore;
use crate::ledger::{now, Actor};
use crate::Product;
use nuah_adapters::SqliteDb;
use nuah_kernel::setup::without_secrets;
use nuah_kernel::{
    guarantees, Category, Core, Distribution, Error, Net, NetRequest, NetResponse, PortImpl,
    Profile, Result, Runtime, Secrets,
};
use nuah_verify::{
    About, Answer, Call, Direct, Host, NoStart, Refusal, Reply, Report, Running, Setup, Status,
    Suite,
};
use nuah_worker::boundary::{libraries, Boundary, Limits, Room};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The hidden command this program runs itself with.
pub(crate) const INSIDE: &str = "simulate-inside";
const LONGEST: Duration = Duration::from_secs(120);

/// How close to the real thing a trial comes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
pub enum Level {
    /// Made-up data and people, nothing outside.
    #[default]
    Simulated,
    /// Beside the running instance, with its real calls.
    Shadow,
    /// Against test accounts at the services outside.
    Sandbox,
}

/// What the last simulation showed, and what it was about.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Simulation {
    pub at: u64,
    pub plan: String,
    pub program: String,
    /// The digest of the cases.
    pub cases: String,
    pub passed: bool,
    pub report: Value,
}

#[derive(Serialize, Deserialize)]
struct Order {
    profile: Profile,
    cases: String,
}
/// What the process inside tells.
#[derive(Serialize, Deserialize)]
struct Told {
    report: Report,
    outside: Vec<Attempt>,
}
/// Something wanted to reach a service outside.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Attempt {
    during: String,
    method: String,
    /// The service. The rest of the address can hold what is private, so it is not kept.
    to: String,
    /// `blocked`, `fake` or `replay`.
    was: String,
}

fn no(reason: &str, message: &str) -> Error {
    Error::reason(Category::Unsupported, reason, message)
}
fn cases(text: &str) -> Result<Suite> {
    let s = Suite::parse("cases", text, Path::new("/")).map_err(|e| Error::invalid("cases", &e))?;
    match s.packages.is_empty() {
        true => Ok(s),
        false => Err(Error::invalid(
            "cases",
            "a simulation runs the plugins of this instance: leave `packages` out",
        )),
    }
}

impl ProfileStore {
    /// Try a change out with `file`, and remember what came of it. The configuration, the database and the services stay as they are.
    pub fn simulate(
        &self,
        change: &Change,
        file: &Path,
        level: Level,
        who: &Actor,
    ) -> Result<Value> {
        if level != Level::Simulated {
            return Err(no("simulation.unsupported", "This Host only simulates. Running a change beside the real instance, or against test accounts outside, needs an isolation it does not have."));
        }
        let text = std::fs::read_to_string(file).map_err(|e| {
            Error::invalid("cases", &format!("cannot read {}: {e}", file.display()))
        })?;
        self.simulate_with(change, &text, who)
    }

    /// The same, with the cases themselves.
    pub fn simulate_with(&self, change: &Change, text: &str, who: &Actor) -> Result<Value> {
        // two processes with a gigabyte each: one at a time is enough for one computer
        let Ok(_one) = self.simulating.try_lock() else {
            return Err(Error::conflict(
                "simulation.busy",
                "Another simulation is still running. Try again when it is done.",
            ));
        };
        let suite = cases(text)?;
        let boundary = Boundary::check().map_err(|e| no("simulation.not_isolated", &e))?;
        let (plan, before, after) = self.both(change, who)?;
        let required = before.changes.simulated_with.is_some();
        let (then, would) = std::thread::scope(|s| {
            let a = s.spawn(|| self.apart(&boundary, before, text));
            (self.apart(&boundary, after, text), a.join())
        });
        let (would, then) = (
            then?,
            would.map_err(|_| {
                Error::internal("the simulation of today's configuration broke off")
            })??,
        );
        let compared: Vec<Value> = would
            .report
            .results
            .iter()
            .zip(&then.report.results)
            .map(|(a, b)| {
                json!({"id": a.id, "rule": a.rule, "promise": a.promise, "optional": a.optional, "is": verdict(b.status, a.status),
                    "now": b.status, "with_the_change": a.status, "why": a.detail})
            })
            .collect();
        let passed = would.report.passed();
        let mut gaps = would.report.gaps.clone();
        gaps.extend(boundary.gaps().iter().map(|g| g.to_string()));
        let report = json!({
            "format": 1, "level": "simulated", "plan": plan["plan"], "cases": suite.digest, "program": self.program_now(), "at": now(), "passed": passed,
            "scenarios": compared,
            "outside": {"now": then.outside, "with_the_change": would.outside,
                "answers": suite.outside.iter().map(|a| json!({"to": service(&a.url), "is": a.is, "reviewed": a.reviewed})).collect::<Vec<_>>()},
            "in_place_of": {"db": "an empty SQLite database, gone afterwards", "auth": "people made up for the cases, who are nobody's account",
                "net": "nothing, or the answers in the cases", "secrets": "made-up values", "telemetry": "nothing"},
            "says_nothing_about": gaps,
            "evidence": {"predicted": plan["impact"], "simulated": passed, "rehearsed": plan["rehearsal"], "observed": "unknown"},
            "isolation": "a process of its own for each side: no network, no files of the instance, no environment",
            "left_behind": "this report",
            "environment": would.report.environment,
        });
        let kept = Simulation {
            at: now(),
            plan: plan["plan"].as_str().unwrap_or_default().into(),
            program: self.program_now(),
            cases: suite.digest,
            passed,
            report: report.clone(),
        };
        // Only a required result can supersede an approval. An advisory trial
        // must leave no files behind other than its report.
        let _lock = if required {
            Some(self.lock_profile().map_err(Error::internal)?)
        } else {
            None
        };
        self.ledger
            .keep_simulation(&kept)
            .map_err(Error::internal)?;
        Ok(report)
    }

    /// The last simulation if it was of this plan and this program, and whether it ran the cases that count.
    pub(crate) fn simulation(&self, plan: &str, with: Option<&str>) -> (Option<Simulation>, bool) {
        let s = self.ledger.simulation().ok().flatten();
        let s = s.filter(|s| s.plan == plan && s.program == self.program_now());
        let good = s
            .as_ref()
            .is_some_and(|s| s.passed && with.is_none_or(|w| w == s.cases));
        (s, good)
    }

    /// Run the cases on one configuration.
    fn apart(&self, boundary: &Boundary, profile: Profile, cases: &str) -> Result<Told> {
        let profile = self.for_a_trial(profile)?;
        let program = std::env::current_exe()
            .map_err(|e| Error::internal(format!("this program does not find itself: {e}")))?;
        let mut shows = libraries(&program);
        shows.push((program, "/program/run".into()));
        let mut child = boundary
            .start(&Room {
                command: vec!["/program/run".into(), INSIDE.into()],
                shows,
                env: vec![],
                limits: Limits {
                    memory_mb: 1024,
                    files: 256,
                    scratch_mb: 64,
                    ..Limits::default()
                },
            })
            .map_err(|e| no("simulation.not_isolated", &e))?;
        let broke = |why: &str| Error::internal(format!("the simulation broke off: {why}"));
        let (out, err, into) = (child.stdout.take(), child.stderr.take(), child.stdin.take());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = out.map(|o| o.take(16 << 20).read_to_string(&mut s));
            let _ = tx.send(s);
        });
        let errors = std::thread::spawn(move || {
            let mut s = vec![];
            let _ = err.map(|e| e.take(4000).read_to_end(&mut s));
            String::from_utf8_lossy(&s).trim().to_string()
        });
        let order = json!(Order {
            profile,
            cases: cases.into()
        });
        let sent = into.map(|mut i| writeln!(i, "{order}"));
        let said = rx.recv_timeout(LONGEST);
        // it is over now, whatever it is doing
        let _ = child.kill();
        let _ = child.wait();
        let errors = errors.join().unwrap_or_default();
        let said = said.map_err(|_| broke("it took too long"))?;
        match said.lines().last().map(serde_json::from_str::<Told>) {
            Some(Ok(t)) => Ok(t),
            _ if !matches!(sent, Some(Ok(()))) => Err(broke("it did not listen")),
            _ => Err(broke(&errors)),
        }
    }

    /// The same choices, with nothing in them that must stay here.
    fn for_a_trial(&self, profile: Profile) -> Result<Profile> {
        let mut p = self.dist(profile).profile;
        let known = self.catalog.descriptors().manifests;
        let on = |id: &str| p.enabled.iter().any(|e| e == id);
        let apart: Vec<&str> = known
            .iter()
            .filter(|m| m.runtime == Runtime::Worker && on(&m.id))
            .map(|m| m.id.as_str())
            .collect();
        if !apart.is_empty() {
            return Err(no("simulation.unsupported", &format!("{} runs in a process of its own, and one of those cannot be started inside a simulation. Check it with its own cases instead.", apart.join(", "))));
        }
        p.settings = p
            .settings
            .iter()
            .filter_map(|(id, v)| {
                let m = known.iter().find(|m| m.id == *id)?;
                Some((id.clone(), without_secrets(v, &json!(m.settings_schema))))
            })
            .collect();
        Ok(p)
    }
}

fn verdict(now: Status, with: Status) -> &'static str {
    match (now, with) {
        (Status::Passed, Status::Passed) => "holds",
        (_, Status::Passed) => "holds_now",
        (Status::Passed, Status::Failed) => "regression",
        (_, Status::Failed) => "fails",
        _ => "not_shown",
    }
}

/// `https://a.example` of `https://user:pin@a.example/path?token=…`.
fn service(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return "?".into();
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    format!("{scheme}://{}", host.rsplit('@').next().unwrap_or_default())
}

// ---- inside the boundary ----

/// Read the order, run it, tell. Everything here is gone when it ends.
pub(crate) fn inside(product: &impl Product) -> std::result::Result<(), String> {
    let mut line = String::new();
    std::io::stdin()
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    let order: Order = serde_json::from_str(&line).map_err(|e| e.to_string())?;
    let suite = cases(&order.cases).map_err(|e| e.message)?;
    let trial = Trial {
        dist: Distribution {
            name: product.name().into(),
            catalog: product.catalog(),
            profile: order.profile,
        },
        seen: Default::default(),
        databases: Default::default(),
    };
    let report = nuah_verify::run(&suite, &trial);
    let outside = std::mem::take(&mut *lock(&trial.seen));
    println!("\n{}", json!(Told { report, outside }));
    Ok(())
}
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

struct Trial {
    dist: Distribution,
    seen: Arc<Mutex<Vec<Attempt>>>,
    databases: std::sync::atomic::AtomicU32,
}
impl Host for Trial {
    fn about(&self) -> About {
        About {
            name: "a simulation of this instance".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            guarantees: guarantees::OFFERED.map(String::from).into(),
            gaps: [
                "the instance's own data: every case starts with none",
                "many calls at once: a simulation makes one after the other",
                "the services plugins run beside their Operations: none was started",
                "what services outside really answer, and what plugins try there without the Host",
                "a database of another kind than SQLite",
            ]
            .map(String::from)
            .into(),
        }
    }
    fn start(&self, s: &Setup) -> std::result::Result<Box<dyn Running>, NoStart> {
        let n = self
            .databases
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let database = format!("/tmp/{n}.db");
        let db = SqliteDb::open(&database).map_err(|e| NoStart::Unavailable(e.message))?;
        let during = Arc::new(Mutex::new(String::new()));
        let outside = Outside {
            answers: s.outside.to_vec(),
            seen: self.seen.clone(),
            during: during.clone(),
        };
        let stand_ins = BTreeMap::from([
            ("db", PortImpl::Db(Arc::new(db))),
            ("auth", PortImpl::Auth(nuah_verify::made_up_auth(s.people))),
            ("net", PortImpl::Net(Arc::new(outside))),
            ("secrets", PortImpl::Secrets(Arc::new(MadeUp))),
        ]);
        let core = Core::start_on(&self.dist, stand_ins).map_err(NoStart::Refused)?;
        Ok(Box::new(Up {
            database,
            core: Direct(core, None),
            during,
        }))
    }
}

struct Up {
    database: String,
    core: Direct,
    during: Arc<Mutex<String>>,
}
impl Drop for Up {
    /// The room is small, and the next case needs it.
    fn drop(&mut self) {
        for end in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{end}", self.database));
        }
    }
}
impl Running for Up {
    fn call(&self, c: &Call) -> std::result::Result<std::result::Result<Reply, Refusal>, String> {
        *lock(&self.during) = c.op.into();
        let r = self.core.call(c)?;
        // Events arrive between two calls, so that a run is the same every time
        match self.core.0.drain_listeners() {
            Ok(_) => Ok(r),
            Err(e) => Err(format!("an Event could not be delivered: {}", e.message)),
        }
    }
}

/// Everything outside: the answers somebody reviewed, and a closed door.
struct Outside {
    answers: Vec<Answer>,
    seen: Arc<Mutex<Vec<Attempt>>>,
    during: Arc<Mutex<String>>,
}
impl Net for Outside {
    fn name(&self) -> &str {
        "simulation"
    }
    fn fetch(&self, r: &NetRequest) -> Result<NetResponse> {
        let known = self
            .answers
            .iter()
            .find(|a| a.method.eq_ignore_ascii_case(&r.method) && a.url == r.url);
        let was = known.map_or(json!("blocked"), |a| json!(a.is));
        lock(&self.seen).push(Attempt {
            during: lock(&self.during).clone(),
            method: r.method.clone(),
            to: service(&r.url),
            was: was.as_str().unwrap_or_default().into(),
        });
        let a = known.ok_or_else(|| {
            no(
                "simulation.blocked",
                &format!(
                    "a simulation reaches nothing outside, and the cases have no answer of {}",
                    service(&r.url)
                ),
            )
        })?;
        let mut body = match &a.body {
            Value::Null => vec![],
            Value::String(s) => s.clone().into_bytes(),
            v => v.to_string().into_bytes(),
        };
        let truncated = body.len() > r.max_bytes;
        body.truncate(r.max_bytes);
        Ok(NetResponse {
            status: a.status,
            url: r.url.clone(),
            headers: a
                .headers
                .iter()
                .map(|(k, v)| (k.to_lowercase(), v.clone()))
                .collect(),
            body,
            truncated,
        })
    }
}

/// Keeps nothing secret, because there is nothing secret here; it only behaves like something that does.
struct MadeUp;
impl Secrets for MadeUp {
    fn name(&self) -> &str {
        "simulation"
    }
    fn seal(&self, context: &str, value: &str) -> Result<String> {
        Ok(format!("{}:{context}{value}", context.len()))
    }
    fn open(&self, context: &str, sealed: &str) -> Result<String> {
        sealed
            .strip_prefix(&format!("{}:{context}", context.len()))
            .map(String::from)
            .ok_or_else(|| Error::internal("this was sealed for somebody else"))
    }
}
