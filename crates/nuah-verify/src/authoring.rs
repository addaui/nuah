// SPDX-License-Identifier: Apache-2.0
//! How well somebody, or a model, writes a plugin (doctrine TEST-04; ADR 0276 to 0278). A task is pinned with its brief, the cases that are
//! given, the cases that are not, right solutions and wrong ones somebody reviewed. The judge reads all that from its own folder and takes
//! only two things from the writer: the package and the writer's cases. It starts no model; who ran one says so in [`Attempt`].

use crate::host::Host;
use crate::run::{run, Report, Status};
use crate::suite::Suite;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskFile {
    task: u32,
    id: String,
    kind: Kind,
    budget: Budget,
    brief: String,
    public: String,
    held_out: String,
    harmless: Vec<String>,
    faulty: BTreeMap<String, Fault>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    EmptyProduct,
    Maintenance,
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Budget {
    pub attempts: u32,
    pub minutes: f64,
}
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fault {
    /// What is wrong. Variants with the same name are one fault.
    fault: String,
    reviewed: String,
}

/// What the writer is given to learn from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Guidance {
    /// All documents.
    Full,
    /// One small working package.
    Starter,
    /// A list of what there is; the writer opens what it needs.
    Discovery,
}

/// Who wrote a submission, with what, told by whoever ran it. Nothing here is checked.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attempt {
    pub number: u32,
    /// The exact version, not a family.
    pub model: String,
    pub tools: Vec<String>,
    pub guidance: Guidance,
    pub context_tokens: u64,
    pub written_tokens: u64,
    pub minutes: f64,
    pub cost_usd: f64,
}

/// What the writer's own cases are worth.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Cases {
    /// They accept every right solution. Without that, finding faults says nothing.
    pub valid: bool,
    pub why: String,
    pub found: BTreeSet<String>,
    pub missed: BTreeSet<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Evaluation {
    pub evaluation: u32,
    pub task: String,
    /// The digest of the whole task, with what is held out.
    pub task_digest: String,
    pub judge: String,
    pub budget: Budget,
    pub package: Option<String>,
    /// It holds every given and held-out case.
    pub correct: bool,
    pub given: Report,
    pub held_out: Report,
    pub cases: Cases,
    #[serde(default)]
    pub attempt: Option<Attempt>,
}
impl Evaluation {
    /// The held-out cases it does not hold: what the writer did not find out alone.
    pub fn independent_failures(&self) -> Vec<&str> {
        let bad = |r: &&crate::run::Outcome| r.status != Status::Passed;
        self.held_out
            .results
            .iter()
            .filter(bad)
            .map(|r| r.id.as_str())
            .collect()
    }
}

/// A folder that is gone afterwards.
struct Place(PathBuf);
impl Place {
    fn new() -> Result<Place, String> {
        let id = nuah_kernel::Ids::new_id(&nuah_adapters::RandomIds);
        let p = std::env::temp_dir().join(format!("nuah-judge-{id}"));
        std::fs::create_dir_all(&p).map_err(|e| e.to_string())?;
        Ok(Place(p))
    }
}
impl Drop for Place {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const MOST: u64 = 4 << 20;
/// Plain files only, and not without end: what is copied was written by somebody unknown.
fn copy(from: &Path, to: &Path) -> Result<(), String> {
    let at = |e: std::io::Error| format!("{}: {e}", from.display());
    std::fs::create_dir_all(to).map_err(at)?;
    for e in std::fs::read_dir(from).map_err(at)? {
        let e = e.map_err(at)?;
        let (kind, to) = (e.file_type().map_err(at)?, to.join(e.file_name()));
        if kind.is_dir() {
            copy(&e.path(), &to)?;
        } else if kind.is_file() && e.metadata().map_err(at)?.len() <= MOST {
            std::fs::copy(e.path(), to).map_err(at)?;
        } else {
            return Err(format!(
                "{} is no plain file of a sensible size",
                e.path().display()
            ));
        }
    }
    Ok(())
}
fn files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let p = e.map_err(|e| e.to_string())?.path();
        match p.is_dir() {
            true => out.extend(files(&p)?),
            false => out.push(p),
        }
    }
    out.sort();
    Ok(out)
}

pub struct Task {
    dir: PathBuf,
    file: TaskFile,
    digest: String,
}
impl Task {
    pub fn read(dir: &Path) -> Result<Task, String> {
        let path = dir.join("task.yaml");
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let (v, _) = nuah_author::source::parse("task.yaml", &text)?;
        let file: TaskFile = serde_json::from_value(v).map_err(|e| format!("task.yaml: {e}"))?;
        let mut all = BTreeMap::new();
        for f in files(dir)? {
            let bytes = std::fs::read(&f).map_err(|e| e.to_string())?;
            let name = f
                .strip_prefix(dir)
                .unwrap_or(&f)
                .to_string_lossy()
                .to_string();
            all.insert(name, String::from_utf8_lossy(&bytes).to_string());
        }
        let digest = nuah_kernel::lock::digest(&all);
        if file.task != 1 || file.harmless.is_empty() || file.faulty.is_empty() {
            return Err(
                "task.yaml: a task has format 1, a harmless variant and a faulty one".into(),
            );
        }
        if file.faulty.values().any(|f| f.reviewed.trim().is_empty()) {
            return Err("task.yaml: a faulty variant nobody reviewed proves nothing".into());
        }
        let t = Task {
            dir: dir.into(),
            file,
            digest,
        };
        t.suite(&t.file.public, dir)?;
        t.suite(&t.file.held_out, dir)?;
        Ok(t)
    }
    pub fn id(&self) -> &str {
        &self.file.id
    }

    /// Cases about `package` in `dir`, and about nothing else on this computer.
    fn suite(&self, text: &str, dir: &Path) -> Result<Suite, String> {
        let s = Suite::parse("cases.verify.yaml", text, dir)?;
        match s.packages.values().all(|p| p == Path::new("package")) {
            true => Ok(s),
            false => Err("cases.verify.yaml: the only package is `package`".into()),
        }
    }

    /// Write what a writer gets into a new folder, and say how much there is to read. What is held out is not in it.
    pub fn hand_out(
        &self,
        to: &Path,
        g: Guidance,
        documents: Option<&Path>,
        starter: &Path,
    ) -> Result<Value, String> {
        std::fs::create_dir(to).map_err(|e| format!("{}: {e}", to.display()))?;
        let put =
            |name: &str, text: &str| std::fs::write(to.join(name), text).map_err(|e| e.to_string());
        put("BRIEF.txt", &self.file.brief)?;
        put("public.verify.yaml", &self.file.public)?;
        if self.file.kind == Kind::Maintenance {
            copy(&self.dir.join("start"), &to.join("package"))?;
        }
        let docs = || documents.ok_or("this guidance needs the folder with the documents");
        let there = match g {
            Guidance::Full => {
                copy(docs()?, &to.join("guidance"))?;
                "guidance"
            }
            Guidance::Starter => {
                copy(starter, &to.join("guidance"))?;
                "guidance"
            }
            Guidance::Discovery => {
                copy(docs()?, &to.join("library"))?;
                std::fs::create_dir(to.join("guidance")).map_err(|e| e.to_string())?;
                let mut list = String::from("Open only what you need, in `library`:\n");
                for f in files(&to.join("library"))? {
                    let text = std::fs::read_to_string(&f).unwrap_or_default();
                    let title = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
                    let name = f.strip_prefix(to).unwrap_or(&f);
                    list += &format!(
                        "{} ({} bytes): {}\n",
                        name.display(),
                        text.len(),
                        title.trim_start_matches('#').trim()
                    );
                }
                put("guidance/index.txt", &list)?;
                "guidance"
            }
        };
        let size = |dir: &str| -> Result<Value, String> {
            let (mut bytes, mut words) = (0, 0);
            let list = if to.join(dir).is_dir() {
                files(&to.join(dir))?
            } else {
                vec![]
            };
            for f in &list {
                let t = std::fs::read_to_string(f).unwrap_or_default();
                bytes += t.len();
                words += t.split_whitespace().count();
            }
            Ok(json!({"files": list.len(), "bytes": bytes, "words": words}))
        };
        Ok(
            json!({"task": self.file.id, "task_digest": self.digest, "kind": self.file.kind, "budget": self.file.budget, "condition": g,
            "read_at_once": size(there)?, "opened_on_demand": size("library")?, "brief_words": self.file.brief.split_whitespace().count()}),
        )
    }

    /// A solution of the task: the reference, with what the variant changes laid over it.
    fn solution(&self, name: &str) -> Result<Place, String> {
        let p = Place::new()?;
        copy(&self.dir.join("solutions/reference"), &p.0.join("package"))?;
        if name != "reference" {
            copy(&self.dir.join("solutions").join(name), &p.0.join("package"))?;
        }
        Ok(p)
    }

    /// Judge what is in `work`: its `package`, and its `cases.verify.yaml` when there is one. Nothing else in it is looked at.
    pub fn judge(
        &self,
        work: &Path,
        host: &dyn Host,
        attempt: Option<Attempt>,
    ) -> Result<Evaluation, String> {
        let p = Place::new()?;
        // a link could lead to the solutions
        let own = |name: &str| std::fs::symlink_metadata(work.join(name)).ok();
        if own("package").is_some_and(|m| m.is_dir()) {
            copy(&work.join("package"), &p.0.join("package"))?;
        }
        let theirs = own("cases.verify.yaml").filter(|m| m.is_file() && m.len() <= MOST);
        let given = run(&self.suite(&self.file.public, &p.0)?, host);
        let held_out = run(&self.suite(&self.file.held_out, &p.0)?, host);
        let unable = |r: &Report| r.results.iter().any(|o| o.status == Status::Unavailable);
        if unable(&given) || unable(&held_out) {
            return Err("it cannot be judged on this computer: plugins cannot be isolated, or their language is missing".into());
        }
        let text =
            theirs.and_then(|_| std::fs::read_to_string(work.join("cases.verify.yaml")).ok());
        let cases = match text {
            Some(text) => self.worth(&text, host)?,
            None => Cases {
                why: "there are none".into(),
                ..Default::default()
            },
        };
        Ok(Evaluation {
            evaluation: 1,
            task: self.file.id.clone(),
            task_digest: self.digest.clone(),
            judge: env!("CARGO_PKG_VERSION").into(),
            budget: self.file.budget,
            package: given.artifacts.values().next().cloned(),
            correct: given.passed() && held_out.passed(),
            given,
            held_out,
            cases,
            attempt,
        })
    }

    /// Run somebody's cases on solutions known to be right and known to be wrong.
    fn worth(&self, text: &str, host: &dyn Host) -> Result<Cases, String> {
        let bad = |why: String| {
            Ok(Cases {
                why,
                ..Default::default()
            })
        };
        let mut c = Cases::default();
        for name in
            std::iter::once("reference").chain(self.file.harmless.iter().map(String::as_str))
        {
            let p = self.solution(name)?;
            let r = match self.suite(text, &p.0) {
                Ok(s) => run(&s, host),
                Err(e) => return bad(e),
            };
            if !r.passed() {
                let which: Vec<_> = r
                    .results
                    .iter()
                    .filter(|o| o.status != Status::Passed)
                    .map(|o| o.id.as_str())
                    .collect();
                return bad(format!(
                    "they refuse a right solution ({name}): {}",
                    which.join(", ")
                ));
            }
        }
        c.valid = true;
        for (name, f) in &self.file.faulty {
            let p = self.solution(name)?;
            let r = run(&self.suite(text, &p.0)?, host);
            if r.results.iter().any(|o| o.status == Status::Failed) {
                c.found.insert(f.fault.clone());
            }
        }
        c.missed = self
            .file
            .faulty
            .values()
            .map(|f| f.fault.clone())
            .filter(|f| !c.found.contains(f))
            .collect();
        Ok(c)
    }

    /// Whether the judge itself can be believed: it accepts every right solution and refuses every wrong one. What it says, by variant.
    pub fn pilot(&self, host: &dyn Host) -> Result<BTreeMap<String, bool>, String> {
        let right = std::iter::once("reference".to_string()).chain(self.file.harmless.clone());
        let mut out = BTreeMap::new();
        for (name, is_right) in right
            .map(|n| (n, true))
            .chain(self.file.faulty.keys().map(|n| (n.clone(), false)))
        {
            let e = self.judge(&self.solution(&name)?.0, host, None)?;
            out.insert(name, e.correct == is_right);
        }
        Ok(out)
    }
}

/// All tries of one writer at one task, under one condition.
pub fn sum_up(tries: &[Evaluation]) -> Result<Value, String> {
    let first = tries.first().ok_or("there is no attempt")?;
    let mut told = vec![];
    for (n, t) in tries.iter().enumerate() {
        let a = t
            .attempt
            .as_ref()
            .ok_or("an attempt does not say who made it")?;
        let same = first
            .attempt
            .as_ref()
            .is_some_and(|f| f.model == a.model && f.guidance == a.guidance && f.tools == a.tools);
        if t.task_digest != first.task_digest || !same || a.number as usize != n + 1 {
            return Err("these are not the attempts of one writer at one task, in order".into());
        }
        told.push(a);
    }
    let spent = |n: usize| told[..=n].iter().map(|a| a.minutes).sum::<f64>();
    let in_budget =
        |n: usize| n < first.budget.attempts as usize && spent(n) <= first.budget.minutes;
    let correct = tries.iter().position(|t| t.correct);
    Ok(json!({
        "task": first.task, "task_digest": first.task_digest, "model": told[0].model, "tools": told[0].tools, "guidance": told[0].guidance,
        "attempts": tries.len(), "first_correct": correct.filter(|n| in_budget(*n)).map(|n| n + 1),
        "correct_after_the_budget": correct.is_some_and(|n| !in_budget(n)),
        "context_tokens": told.iter().map(|a| a.context_tokens).sum::<u64>(), "written_tokens": told.iter().map(|a| a.written_tokens).sum::<u64>(),
        "minutes": spent(told.len() - 1), "cost_usd": told.iter().map(|a| a.cost_usd).sum::<f64>(),
        "independent_failures": tries.iter().map(|t| t.independent_failures()).collect::<Vec<_>>(),
        "faults_found_by_its_cases": tries.last().map(|t| &t.cases),
        "says": "one writer at one task; other models, tasks and days can end differently",
    }))
}
