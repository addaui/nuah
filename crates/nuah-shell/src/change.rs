// SPDX-License-Identifier: Apache-2.0
//! The one way to change an instance (doctrine PLAN-02 to PLAN-04, ADMIN-01 to ADMIN-04; ADR 0353, 0359, 0362, 0364). A change is worked
//! out against exactly one base and shown; a person approves that very plan; applying it checks again that nothing it was made from has
//! moved, and writes the Profile, its lock and a numbered revision. It runs from the next start. The console, the command line, setup and
//! an agent all come through here, so they get the same plan and the same refusals.

use crate::edit::{profile_text, write_profile, ProfileStore};
use crate::impact::{compare_profiles, disablement_impact, go_back};
use crate::ledger::{now, write_private, Actor, Approved, Generation, LastGood, Revision};
use crate::setup;
use nuah_kernel::lock::digest;
use nuah_kernel::setup::{catalog_info, profile_from_json, restore_profile};
use nuah_kernel::{
    resolve_inert, Approval, Category, ChangePolicy, Core, Error, Identity, Installed, Lock,
    LockedProgram, Origin, Problem, Profile, Result, ShellServices, Whose,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// How long a plan may wait, and how long an approval counts: whoever approved should still be entitled when it is applied.
const PLAN_LASTS: u64 = 24 * 60 * 60 * 1000;
const APPROVAL_LASTS: u64 = 15 * 60 * 1000;

/// What the program says about itself, for the lock.
#[derive(Clone, Default)]
pub struct Program {
    /// Scope of a plugin id -> the publisher this product approves for it.
    pub publishers: Vec<(String, String)>,
    pub facts: LockedProgram,
}

/// What somebody wants to change.
#[derive(Clone)]
pub enum Change {
    /// These choices, made from the Profile whose `base` was read. `first_account` names the plugin that gets its first administrator.
    Profile {
        profile: Box<Profile>,
        base: Option<String>,
        first_account: Option<String>,
    },
    /// Without this plugin and what needs it.
    Without(String),
    /// The choices of an earlier revision.
    GoBack { revision: u64, with_grants: bool },
    /// The program as it is installed now, where it is not what was reviewed.
    AcceptRelease,
}

/// Everything a plan was made from. If any of it moves, the plan is out of date.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Base {
    pub revision: u64,
    /// The last start when the plan was made.
    pub generation: u64,
    pub profile: String,
    pub lock: String,
    pub installed: String,
}

impl Base {
    fn moved(&self, now: &Base) -> Vec<String> {
        let mut out = vec![];
        if self.revision != now.revision || self.profile != now.profile {
            out.push(if self.revision == now.revision {
                "the configuration was edited since".into()
            } else {
                format!(
                    "the configuration is at revision {}, and this was made from revision {}",
                    now.revision, self.revision
                )
            });
        }
        if self.generation != now.generation {
            out.push("the instance was started again since".into());
        }
        if self.installed != now.installed {
            out.push("the program or one of its plugins is another one now".into());
        } else if self.lock != now.lock {
            out.push("the lock was changed since".into());
        }
        out
    }
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct RequiredEvidence {
    restore: Option<String>,
    simulation: Option<String>,
}

const NOT_SIMULATED: &str = "simulation_missing";

#[derive(Clone, Serialize, Deserialize)]
struct Plan {
    plan: String,
    at: u64,
    /// `profile`, `without`, `go_back` or `accept_release`.
    change: String,
    why: Vec<String>,
    base: Base,
    candidate: Profile,
    lock: Lock,
    initiator: Actor,
    first_account: Option<String>,
    recovered_from: Option<u64>,
    problems: Vec<Problem>,
    /// What was installed instead of what was reviewed, for `accept_release`.
    accepts: Vec<Problem>,
    impact: Value,
    // A persisted plan from before evidence binding must be proposed again.
    #[serde(default)]
    evidence: Option<RequiredEvidence>,
    /// The last tried backup, when there is one.
    #[serde(default)]
    rehearsal: Value,
    /// The last simulation, when it was of this plan.
    #[serde(default)]
    simulation: Value,
    widens_authority: bool,
    rule: Approval,
    approved: Option<Approved>,
}

impl Plan {
    /// What anyone allowed to look may see. The candidate itself holds secrets and stays with the Host.
    fn view(&self) -> Value {
        json!({
            "format": 1, "plan": self.plan, "state": if self.approved.is_some() { "approved" } else { "proposed" }, "ready": self.problems.is_empty(),
            "change": self.change, "why": self.why, "base": self.base, "at": self.at, "expires": self.at + PLAN_LASTS, "initiator": self.initiator,
            "approval": {"rule": self.rule, "by": self.approved}, "recovered_from": self.recovered_from, "problems": self.problems, "accepts": self.accepts,
            "impact": self.impact, "rehearsal": self.rehearsal, "simulation": self.simulation, "widens_authority": self.widens_authority,
            "activation": {"mode": "restart", "availability": "The instance stops answering while it restarts. Work under way is stopped."},
        })
    }
}

/// Where things stand on disk.
struct Now {
    base: Base,
    profile: Option<Profile>,
    lock: Lock,
}

/// One start, from [`ProfileStore::begin`] to its end.
pub struct Started {
    pub generation: u64,
    revision: u64,
    file: String,
    lock: Lock,
}

fn refused(reason: &str, message: &str) -> Error {
    Error::reason(Category::Denied, reason, message)
}
fn conflict(reason: &str, message: &str) -> Error {
    Error::conflict(reason, message)
}
fn said(problems: &[Problem]) -> String {
    problems
        .iter()
        .map(|p| p.message.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}
/// The Problems, as one refusal that carries them.
pub fn problems_error(problems: &[Problem]) -> Error {
    Error::reason(Category::Invalid, "change.problems", &said(problems))
        .with_params(json!({"problems": problems}))
}

/// Hidden values that had nothing to be put back from.
fn lost_secrets(shown: &Value, restored: &Value, at: String, out: &mut Vec<String>) {
    if shown.get("$secret") == Some(&Value::Bool(true)) {
        if restored.is_null() || restored == shown {
            out.push(at);
        }
        return;
    }
    if let Some(o) = shown.as_object() {
        for (k, v) in o {
            lost_secrets(
                v,
                &restored[k],
                if at.is_empty() {
                    k.clone()
                } else {
                    format!("{at}.{k}")
                },
                out,
            );
        }
    }
}

impl ProfileStore {
    fn lock_path(&self) -> std::path::PathBuf {
        self.path.with_extension("lock")
    }

    fn installed<R>(&self, f: impl FnOnce(&Installed) -> R) -> R {
        let catalog = self.catalog.descriptors();
        let origins = catalog
            .manifests
            .iter()
            .map(|m| {
                let approved = self
                    .program
                    .publishers
                    .iter()
                    .find(|(s, _)| s == m.scope())
                    .map(|(_, p)| p.clone());
                let publisher = approved
                    .or_else(|| (!m.publisher.is_empty()).then(|| m.publisher.clone()))
                    .unwrap_or_else(|| m.scope().to_string());
                let own = || Origin {
                    publisher,
                    source: format!("built into {}", self.product),
                };
                (
                    m.id.clone(),
                    self.packages.origin(&m.id).cloned().unwrap_or_else(own),
                )
            })
            .collect();
        f(&Installed {
            catalog: &catalog,
            origins,
            program: self.program.facts.clone(),
        })
    }

    /// Plugins that name a publisher this product does not approve for their scope. No plan accepts those.
    /// One name for the program and plugins that are installed now.
    pub(crate) fn program_now(&self) -> String {
        digest(&(self.catalog.descriptors().manifests, &self.program.facts))
    }
    fn unapproved(&self) -> Vec<Problem> {
        let mut out = vec![];
        for m in self.catalog.descriptors().manifests {
            if let Some((_, p)) = self
                .program
                .publishers
                .iter()
                .find(|(s, p)| s == m.scope() && !m.publisher.is_empty() && *p != m.publisher)
            {
                out.push(Problem {
                    code: "publisher_unapproved".into(),
                    message: format!(
                        "{} says it is published by {:?}, and only {p:?} may publish @{}",
                        m.id,
                        m.publisher,
                        m.scope()
                    ),
                    plugins: vec![m.id],
                    details: Value::Null,
                });
            }
        }
        out
    }

    fn read_lock(&self) -> std::result::Result<Option<Lock>, String> {
        let path = self.lock_path();
        match std::fs::read_to_string(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("cannot read {}: {e}", path.display())),
            Ok(t) => serde_json::from_str(&t)
                .map(Some)
                .map_err(|e| format!("{} is not a lock: {e}", path.display())),
        }
    }
    fn write_lock(&self, lock: &Lock) -> std::result::Result<(), String> {
        write_private(
            &self.lock_path(),
            &(serde_json::to_string_pretty(lock).unwrap_or_default() + "\n"),
        )
    }

    /// The lock for new choices, with the plugins that were reviewed staying as they were reviewed.
    fn relock(&self, p: &Profile, old: Option<&Lock>) -> Lock {
        let mut l = self.installed(|i| i.lock(p, old));
        if let Some(old) = old {
            l.plugins.extend(old.plugins.clone());
            l.program = old.program.clone();
        }
        l
    }

    /// Where things stand. With `write`, a change cut short is settled, and a file somebody edited becomes a revision of its own.
    fn now(&self, write: bool, source: &str, why: &[String]) -> std::result::Result<Now, String> {
        let text = match std::fs::read_to_string(&self.path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("cannot read {}: {e}", self.path.display())),
            Ok(t) => Some(t),
        };
        let profile = self.stored()?;
        let digest_now = match &text {
            Some(t) => self.ledger.digest_of(t, write)?,
            None => String::new(),
        };
        if write && text.is_some() {
            self.ledger.settle(&digest_now)?;
        }
        let last = self.ledger.last()?;
        let kept = match self.read_lock()? {
            Some(l) => Some(l),
            // the lock file was taken away: what was reviewed last still holds
            None => last.as_ref().map(|r| r.lock.clone()),
        };
        let mut revision = last.as_ref().map_or(0, |r| r.revision);
        let lock = match (&profile, &last) {
            (Some(_), Some(r)) if r.digest == digest_now => kept.unwrap_or_else(|| r.lock.clone()),
            (Some(p), _) => {
                let lock = self.relock(p, kept.as_ref());
                if write {
                    revision += 1;
                    self.write_lock(&lock)?;
                    self.ledger.intend(&Revision {
                        revision,
                        at: now(),
                        source: source.into(),
                        why: why.to_vec(),
                        initiator: if source == "file" {
                            Actor::operator()
                        } else {
                            Actor::host()
                        },
                        approved: None,
                        applied: None,
                        plan: None,
                        recovered_from: None,
                        digest: digest_now.clone(),
                        profile: nuah_kernel::change::shown(&self.catalog.descriptors(), p),
                        lock: lock.clone(),
                    })?;
                    self.ledger.settle(&digest_now)?;
                }
                lock
            }
            (None, _) => self.relock(&Profile::default(), kept.as_ref()),
        };
        let installed = self.program_now();
        Ok(Now {
            base: Base {
                revision,
                generation: self
                    .ledger
                    .generations()
                    .iter()
                    .map(|g| g.generation)
                    .max()
                    .unwrap_or(0),
                profile: digest_now,
                lock: digest(&lock),
                installed,
            },
            profile,
            lock,
        })
    }

    /// Names the Profile a draft is made from; a draft from another one is refused.
    pub fn base(&self) -> std::result::Result<String, String> {
        match std::fs::read_to_string(&self.path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(e) => Err(e.to_string()),
            Ok(t) => self
                .ledger
                .digest_of(&t, true)
                .or_else(|_| self.ledger.digest_of(&t, false)),
        }
    }

    // Unknown database providers are treated as durable. No database is opened
    // to decide whether planning needs recovery evidence.
    fn backup_window(&self, profile: &Profile) -> Option<u32> {
        profile.changes.rehearsed_within_days.or_else(|| {
            let persistent = self.catalog.descriptors().manifests.iter().any(|m| {
                m.fills.as_deref() == Some("db")
                    && profile.enabled.contains(&m.id)
                    && match m.id.as_str() {
                        "@nuah/db-memory" => false,
                        "@nuah/db-sqlite" => profile
                            .settings
                            .get(&m.id)
                            .and_then(|s| s.get("path"))
                            .is_some_and(|path| path != ":memory:"),
                        _ => true,
                    }
            });
            persistent.then_some(1)
        })
    }

    fn work_out(&self, change: &Change, who: &Actor, now_is: &Now) -> Result<Plan> {
        let catalog = self.catalog.descriptors();
        let before = now_is.profile.clone().unwrap_or_default();
        let policy = before.changes.clone();
        let (mut why, mut problems) = (vec![], vec![]);
        let (mut first_account, mut recovered_from) = (None, None);
        let (kind, mut candidate) = match change {
            Change::Profile {
                profile,
                base,
                first_account: first,
            } => {
                if base.as_deref() != Some(&now_is.base.profile) && now_is.profile.is_some() {
                    return Err(conflict("change.stale", "The configuration has changed since you read it. Read it again and make your change there."));
                }
                first_account = first.clone();
                ("profile", (**profile).clone())
            }
            Change::Without(plugin) => {
                let (p, impact) = disablement_impact(&catalog, &before, plugin);
                why.push(format!(
                    "without {}",
                    std::iter::once(plugin)
                        .chain(impact.dependants.iter().map(|d| &d.plugin))
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
                ("without", p)
            }
            Change::GoBack {
                revision,
                with_grants,
            } => {
                let r = self
                    .ledger
                    .revision(*revision)
                    .map_err(Error::internal)?
                    .ok_or_else(|| Error::not_found(&format!("revision {revision}")))?;
                let mut then = profile_from_json(&r.profile).map_err(Error::internal)?;
                let d = self.dist(then.clone());
                restore_profile(&mut then, &before, &d);
                for (id, shown) in r.profile["plugins"].as_object().into_iter().flatten() {
                    let mut lost = vec![];
                    lost_secrets(
                        &shown["settings"],
                        then.settings.get(id).unwrap_or(&Value::Null),
                        String::new(),
                        &mut lost,
                    );
                    if !lost.is_empty() && then.enabled.contains(id) {
                        problems.push(Problem { code: "secret_missing".into(), plugins: vec![id.clone()], message: format!("{id} had a secret in {} then. Secrets are not kept in the history: enter it again.", lost.join(", ")), details: Value::Null });
                    }
                }
                let (p, held) = go_back(&then, &before, *with_grants);
                why.push(format!(
                    "the choices of revision {revision}, with today's secrets"
                ));
                why.extend(held);
                recovered_from = Some(*revision);
                ("go_back", p)
            }
            Change::AcceptRelease => ("accept_release", before.clone()),
        };
        candidate.contract = None;
        let (b, c) = (self.dist(before.clone()), self.dist(candidate.clone()));
        candidate.contract = Some(Core::contract_for(&c));
        let impact = compare_profiles(&catalog, &b.profile, &c.profile);
        if let Some(plugin) = first_account
            .as_ref()
            .filter(|p| setup::has_accounts(&before, p))
        {
            problems.push(Problem {
                code: "first_account_already_initialized".into(),
                plugins: vec![plugin.clone()],
                message:
                    "The first administrator was already established. Read the configuration again."
                        .into(),
                details: Value::Null,
            });
        }
        problems.extend(Core::check_for_setup(&c));
        let (changed, notes) = self.installed(|i| i.check(&now_is.lock, policy.releases));
        let mut accepts = vec![];
        let lock = if matches!(change, Change::AcceptRelease) {
            why.extend(notes);
            accepts = changed;
            self.installed(|i| i.lock(&candidate, Some(&now_is.lock)))
        } else {
            // whoever changes the choices sees and accepts a package with other files in the same plan: it may need a right it did not
            let (files, others): (Vec<_>, Vec<_>) = changed.into_iter().partition(|p| {
                matches!(change, Change::Profile { .. })
                    && p.details["installed"]["artifact"].is_string()
            });
            problems.extend(others);
            let mut lock = self.relock(&candidate, Some(&now_is.lock));
            let new = self.installed(|i| i.lock(&candidate, Some(&now_is.lock)));
            for id in files.iter().flat_map(|p| &p.plugins) {
                if let Some(l) = new.plugins.get(id) {
                    lock.plugins.insert(id.clone(), l.clone());
                }
            }
            accepts = files;
            lock
        };
        problems.extend(
            self.packages
                .problems_for(&candidate.enabled, &self.catalog),
        );
        problems.extend(self.unapproved());
        // another version of the program may bring stored data up to date; what is planned to get out of trouble waits for no rehearsal
        let at_risk = impact.puts_data_at_risk() || matches!(change, Change::AcceptRelease);
        let window = self.backup_window(&before);
        let (rehearsal, lacking) = self.rehearsal(window);
        if let (Some(days), true, Some(lacking), None) = (window, at_risk, lacking, recovered_from)
        {
            problems.push(Problem {
                code: "restore_not_proved".into(),
                plugins: vec![],
                message: format!("This change puts stored data at risk. {} Use `backup` and `rehearse` on this instance with its current profile and program. The latest backup must pass every check. Maximum backup age in days: {days}.", lacking.why()),
                details: json!({"evidence": lacking}),
            });
        }
        // the same change to the same base has the same name, whoever asks and from wherever
        let id = digest(&(
            self.ledger.key(false).map_err(Error::internal)?,
            &now_is.base,
            kind,
            recovered_from,
            &first_account,
            &candidate,
            &lock,
        ));
        let plan = id.trim_start_matches("sha256:")[..32].to_string();
        // like a rehearsal: a way out of trouble does not wait for one
        let (simulation, held) = self.simulation(&plan, policy.simulated_with.as_deref());
        if let (Some(cases), false, None) = (&policy.simulated_with, held, recovered_from) {
            problems.push(Problem {
                code: NOT_SIMULATED.into(),
                plugins: vec![],
                message: format!("This instance asks for a simulation of every change with the reviewed cases {cases}, and there is none of this change that held. Make one with `simulate`."),
                details: Value::Null,
            });
        }
        Ok(Plan {
            plan,
            at: now(),
            change: kind.into(),
            why,
            base: now_is.base.clone(),
            widens_authority: impact.widens_authority() || !accepts.is_empty(),
            impact: json!(impact),
            evidence:Some(RequiredEvidence{
                restore: (at_risk && window.is_some() && recovered_from.is_none()).then(||digest(&rehearsal)),
                simulation:(policy.simulated_with.is_some() && recovered_from.is_none()).then(||digest(&simulation)),
            }),
            rehearsal: rehearsal.map_or(Value::Null, |r| crate::restore::shown(&r, lacking)),
            simulation: simulation.map_or(Value::Null, |s| json!({"at": s.at, "passed": s.passed, "cases": s.cases, "scenarios": s.report["scenarios"]})),
            candidate,
            lock,
            initiator: who.clone(),
            first_account,
            recovered_from,
            problems,
            accepts,
            rule: policy.approval,
            approved: None,
        })
    }

    /// A plan as anybody may see it, with the choices before and after it.
    pub(crate) fn both(&self, change: &Change, who: &Actor) -> Result<(Value, Profile, Profile)> {
        let now_is = self.now(false, "file", &[]).map_err(Error::internal)?;
        let plan = self.work_out(change, who, &now_is)?;
        let view = plan.view();
        Ok((view, now_is.profile.unwrap_or_default(), plan.candidate))
    }

    /// Work out a change without keeping or writing anything.
    pub fn preview(&self, change: &Change, who: &Actor) -> Result<Value> {
        let now_is = self.now(false, "file", &[]).map_err(Error::internal)?;
        Ok(self.work_out(change, who, &now_is)?.view())
    }

    /// Work out a change and keep the plan, so that a person can approve it. The configuration stays as it is.
    pub fn propose(&self, change: &Change, who: &Actor) -> Result<Value> {
        let _lock = self.lock_profile().map_err(Error::internal)?;
        self.tidy();
        let now_is = self.now(true, "file", &[]).map_err(Error::internal)?;
        let mut plan = self.work_out(change, who, &now_is)?;
        // whoever asked first stays the one who asked
        if let Ok(Some(known)) = self.ledger.plan::<Plan>(&plan.plan) {
            plan.initiator = known.initiator.clone();
            if plan.evidence == known.evidence
                && plan.problems.is_empty()
                && known.problems.is_empty()
            {
                return Ok(known.view());
            }
        }
        self.ledger
            .keep_plan(&plan.plan, &plan)
            .map_err(Error::internal)?;
        Ok(plan.view())
    }

    fn tidy(&self) {
        for id in self.ledger.plans() {
            if !matches!(self.ledger.plan::<Plan>(&id), Ok(Some(p)) if now().checked_sub(p.at).is_some_and(|age|age<PLAN_LASTS))
            {
                self.ledger.drop_plan(&id);
            }
        }
    }

    fn open_plan(&self, id: &str) -> Result<(Plan, Now)> {
        self.tidy();
        let plan: Plan = self
            .ledger
            .plan(id)
            .map_err(Error::internal)?
            .ok_or_else(|| {
                Error::reason(
                    Category::NotFound,
                    "change.unknown_plan",
                    "There is no such plan. It was applied, it ran out, or it never existed.",
                )
            })?;
        let now_is = self.now(true, "file", &[]).map_err(Error::internal)?;
        let moved = plan.base.moved(&now_is.base);
        if !moved.is_empty() {
            return Err(conflict(
                "change.stale",
                &format!(
                    "This plan is out of date: {}. Plan the change again.",
                    moved.join("; ")
                ),
            ));
        }
        if plan.problems.is_empty() {
            let stale = || {
                conflict("change.stale","The required recovery or simulation evidence changed or expired. Propose and approve the change again.")
            };
            let required = plan.evidence.as_ref().ok_or_else(stale)?;
            let policy = now_is
                .profile
                .as_ref()
                .map(|p| p.changes.clone())
                .unwrap_or_default();
            if let Some(expected) = &required.restore {
                let (r, lacking) =
                    self.rehearsal(now_is.profile.as_ref().and_then(|p| self.backup_window(p)));
                if lacking.is_some() || digest(&r) != *expected {
                    return Err(stale());
                }
            }
            if let Some(expected) = &required.simulation {
                let (s, valid) = self.simulation(id, policy.simulated_with.as_deref());
                if !valid || digest(&s) != *expected {
                    return Err(stale());
                }
            }
        }
        Ok((plan, now_is))
    }

    /// May this one approve that plan, under the rule in force now?
    fn may_approve(plan: &Plan, who: &Actor, policy: &ChangePolicy) -> Result<()> {
        if !who.in_person() {
            return Err(refused("change.not_a_person", "Only a person who is signed in can approve a change. A key or a plugin can propose it and, once approved, apply it."));
        }
        // An instance that does not start has nobody signed in to be the second person. So the operator may go back, and may accept the
        // program they installed; giving more rights on the way still takes somebody else.
        let way_back = who.by == "operator"
            && (plan.change == "accept_release"
                || plan.recovered_from.is_some() && !plan.widens_authority);
        let asked = [
            Some(&plan.initiator.subject),
            plan.initiator.acting_for.as_ref(),
        ];
        if policy.approval == Approval::AnotherPerson
            && plan.base.revision > 0
            && !way_back
            && asked.contains(&Some(&who.subject))
        {
            return Err(refused(
                "change.same_person",
                "Somebody other than the person who asked for this change has to approve it.",
            ));
        }
        Ok(())
    }

    /// Somebody with access to the machine agrees, or whoever the caller itself vouches for.
    pub fn approve_plan(&self, id: &str, who: &Actor) -> Result<Value> {
        self.approve_under(id, who, None)
    }
    fn approve_under(&self, id: &str, who: &Actor, under: Option<String>) -> Result<Value> {
        let _lock = self.lock_profile().map_err(Error::internal)?;
        let (mut plan, now_is) = self.open_plan(id)?;
        Self::may_approve(&plan, who, &now_is.profile.unwrap_or_default().changes)?;
        if !plan.problems.is_empty() {
            return Err(problems_error(&plan.problems));
        }
        plan.approved = Some(Approved {
            by: who.clone(),
            at: now(),
            under,
        });
        self.ledger.keep_plan(id, &plan).map_err(Error::internal)?;
        Ok(plan.view())
    }

    /// Could whoever approved do so now? Rights taken away since take the approval with them, also when that cannot be found out.
    fn still_approves(
        &self,
        a: &Approved,
        before: &Profile,
        caller: Option<&Identity>,
    ) -> Result<()> {
        let Some(permission) = &a.under else {
            return Ok(());
        };
        let whose = match caller {
            Some(c) if c.subject == a.by.subject => Whose::Caller(c),
            _ => Whose::Subject(&a.by.subject),
        };
        let running = self
            .observed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|(_, c)| c.clone());
        let may = match running {
            Some(core) => core.may_still(whose, permission),
            None => {
                let (dist, _) = crate::settings::read(self.dist(before.clone()));
                Core::may_still_in(&dist, whose, permission)
            }
        };
        let why = match may {
            Ok(true) => return Ok(()),
            Ok(false) => "Whoever approved this plan may no longer approve changes. Somebody else has to approve it.",
            Err(_) => "Whether the one who approved this plan may still do so cannot be found out here. Approve it again at the machine.",
        };
        Err(refused("change.needs_approval", why))
    }

    pub fn apply_plan(&self, id: &str, who: &Actor) -> Result<Value> {
        self.apply_as(id, who, None)
    }
    fn apply_as(&self, id: &str, who: &Actor, caller: Option<&Identity>) -> Result<Value> {
        let _lock = self.lock_profile().map_err(Error::internal)?;
        let (plan, now_is) = self.open_plan(id)?;
        let Some(approved) = plan.approved.clone() else {
            return Err(refused(
                "change.needs_approval",
                "A person has to approve this plan first.",
            ));
        };
        if now()
            .checked_sub(approved.at)
            .is_none_or(|age| age > APPROVAL_LASTS)
        {
            return Err(refused(
                "change.needs_approval",
                "The approval is more than 15 minutes old. Approve the plan again.",
            ));
        }
        let before = now_is.profile.clone().unwrap_or_default();
        Self::may_approve(&plan, &approved.by, &before.changes)?;
        self.still_approves(&approved, &before, caller)?;
        if plan
            .first_account
            .as_ref()
            .is_some_and(|p| setup::has_accounts(&before, p))
        {
            return Err(conflict(
                "change.stale",
                "The first administrator was already established.",
            ));
        }
        let problems = Core::check_for_setup(&self.dist(plan.candidate.clone()));
        if !problems.is_empty() || !plan.problems.is_empty() {
            return Err(problems_error(if problems.is_empty() {
                &plan.problems
            } else {
                &problems
            }));
        }
        let revision = self
            .commit(&now_is, plan.candidate, plan.lock, |r| {
                r.source = if plan.recovered_from.is_some() {
                    "recovery"
                } else if now_is.profile.is_none() {
                    "setup"
                } else {
                    "plan"
                }
                .into();
                r.why = plan.why.clone();
                r.initiator = plan.initiator.clone();
                r.approved = Some(approved);
                r.applied = Some(who.clone());
                r.plan = Some(plan.plan.clone());
                r.recovered_from = plan.recovered_from;
            })
            .map_err(Error::internal)?;
        self.ledger.drop_plan(id);
        self.saved.notify_one();
        Ok(json!({"applied": true, "revision": revision, "restart_required": true}))
    }

    /// Write the Profile, its lock and its revision. The Profile is replaced last but one; the revision counts only once it was.
    fn commit(
        &self,
        now_is: &Now,
        p: Profile,
        lock: Lock,
        say: impl FnOnce(&mut Revision),
    ) -> std::result::Result<u64, String> {
        if now_is.profile.is_some()
            && now_is.base.profile == self.ledger.digest_of(&profile_text(&p), true)?
            && now_is.lock == lock
        {
            return Ok(now_is.base.revision);
        }
        let mut r = Revision {
            revision: now_is.base.revision + 1,
            at: now(),
            source: String::new(),
            why: vec![],
            initiator: Actor::host(),
            approved: None,
            applied: None,
            plan: None,
            recovered_from: None,
            digest: self.ledger.digest_of(&profile_text(&p), true)?,
            profile: nuah_kernel::change::shown(&self.catalog.descriptors(), &p),
            lock: lock.clone(),
        };
        say(&mut r);
        self.ledger.intend(&r)?;
        self.write_lock(&lock)?;
        write_profile(&self.path, &p)
            .map_err(|e| format!("could not write {}: {e}", self.path.display()))?;
        self.ledger.settle(&r.digest)?;
        Ok(r.revision)
    }

    /// Somebody at the machine decides on the spot: setup, and the command line with `--yes`.
    pub fn change_now(&self, change: &Change) -> Result<Value> {
        let who = Actor::operator();
        let plan = self.propose(change, &who)?;
        let id = plan["plan"].as_str().unwrap_or_default();
        self.approve_plan(id, &who)
            .and_then(|_| self.apply_plan(id, &who))
            .inspect_err(|_| {
                // a plan somebody else made stays theirs
                if plan["initiator"] == json!(who) {
                    self.ledger.drop_plan(id)
                }
            })
    }

    /// Before a start: is the program the one that was reviewed? Accepted differences come back as notes.
    pub fn check_release(&self) -> std::result::Result<Vec<String>, Vec<Problem>> {
        let bad = |m: String| {
            vec![Problem {
                code: "bad_lock".into(),
                plugins: vec![],
                message: m,
                details: Value::Null,
            }]
        };
        let _lock = self.lock_profile().map_err(bad)?;
        let now_is = self.now(false, "file", &[]).map_err(bad)?;
        let profile = now_is.profile.unwrap_or_default();
        let releases = profile.changes.releases;
        let (mut problems, notes) = self.installed(|i| i.check(&now_is.lock, releases));
        problems.extend(self.unapproved());
        problems.extend(self.packages.problems_for(&profile.enabled, &self.catalog));
        if problems.is_empty() {
            Ok(notes)
        } else {
            Err(problems)
        }
    }

    /// A start begins. `notes` say what a new version of the program changed, in itself or in the file.
    pub fn begin(&self, notes: &[String]) -> std::result::Result<Started, String> {
        let _lock = self.lock_profile()?;
        let source = if notes.is_empty() { "file" } else { "release" };
        let mut now_is = self.now(true, source, notes)?;
        let p = now_is
            .profile
            .clone()
            .ok_or("there is no Profile to start")?;
        if !notes.is_empty() {
            let fresh = self.installed(|i| i.lock(&p, Some(&now_is.lock)));
            if fresh != now_is.lock {
                let contract = Core::contract_for(&self.dist(p.clone()));
                let mut p = p;
                p.contract = Some(contract);
                self.commit(&now_is, p, fresh, |r| {
                    r.source = "release".into();
                    r.why = notes.to_vec();
                })?;
                now_is = self.now(true, source, notes)?;
            }
        }
        let s = Started {
            generation: now_is.base.generation + 1,
            revision: now_is.base.revision,
            file: std::fs::read_to_string(&self.path).map_err(|e| e.to_string())?,
            lock: now_is.lock,
        };
        self.note(&s, "starting", vec![], None)?;
        Ok(s)
    }

    fn note(
        &self,
        s: &Started,
        state: &str,
        why: Vec<String>,
        contract: Option<String>,
    ) -> std::result::Result<(), String> {
        self.ledger.note(&Generation {
            generation: s.generation,
            revision: s.revision,
            at: now(),
            state: state.into(),
            why,
            contract,
        })
    }

    /// It answers: this file is one that works.
    pub fn ready(&self, s: &Started, core: &Core) -> std::result::Result<(), String> {
        *self.observed.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((s.generation, core.clone()));
        // an instance without a database has none to name
        if let Ok(id) = core.dataset() {
            self.ledger.keep_dataset(&id)?;
        }
        self.note(s, "ready", vec![], Some(core.contract_hash().into()))?;
        self.ledger.keep_last_good(&LastGood {
            revision: s.revision,
            file: s.file.clone(),
            lock: s.lock.clone(),
        })
    }
    pub fn stopped(&self, s: &Started) {
        *self.observed.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let _ = self.note(s, "stopped", vec![], None);
    }
    pub fn failed(&self, s: &Started, problems: &[Problem]) {
        *self.observed.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let _ = self.note(
            s,
            "failed",
            problems
                .iter()
                .map(|p| format!("{}: {}", p.code, p.message))
                .collect(),
            None,
        );
    }

    /// The program goes back to the last revision that worked, by itself, under the rule that revision holds: only for a change of the
    /// configuration, only so many times in a row, only to choices that still resolve, and never touching what people stored. The failed
    /// revision stays in the history. Err says why a person has to look.
    pub fn recover_by_itself(&self) -> std::result::Result<Value, String> {
        let _lock = self.lock_profile()?;
        let now_is = self.now(true, "file", &[])?;
        let good = self
            .ledger
            .last_good()?
            .ok_or("no earlier configuration is known to have worked")?;
        if self.ledger.digest_of(&good.file, true)? == now_is.base.profile {
            return Err("this configuration worked before, so going back would not help".into());
        }
        let current = self.ledger.last()?;
        if current.as_ref().is_some_and(|r| r.source == "release") {
            return Err("a new version of the program changed this, not a choice, so going back would not help".into());
        }
        let v = nuah_kernel::strict_json(&good.file).map_err(|e| e.to_string())?;
        let p = profile_from_json(&v)?;
        let ready = self
            .ledger
            .generations()
            .iter()
            .filter(|g| g.state == "ready" || g.state == "stopped")
            .map(|g| g.at)
            .max()
            .unwrap_or(0);
        let tried = self
            .ledger
            .revisions()
            .iter()
            .rev()
            .map_while(|n| self.ledger.revision(*n).ok().flatten())
            .take_while(|r| r.at > ready)
            .filter(|r| r.source == "recovery" && r.initiator.by == "host")
            .count();
        if tried as u32 >= p.changes.recovery_attempts {
            return Err(format!(
                "the program may go back by itself {} times in a row, and has",
                p.changes.recovery_attempts
            ));
        }
        let problems = Core::check_for_setup(&self.dist(p.clone()));
        if !problems.is_empty() {
            return Err(format!(
                "the last configuration that worked does not resolve any more: {}",
                said(&problems)
            ));
        }
        let lock = self.relock(&p, Some(&now_is.lock));
        let from = good.revision;
        let failed = now_is.base.revision;
        let revision = self.commit(&now_is, p, lock, |r| {
            r.source = "recovery".into();
            r.recovered_from = Some(from);
            r.why = vec![format!("revision {failed} did not start")];
        })?;
        Ok(json!({"revision": revision, "recovered_from": from, "failed": failed}))
    }

    /// The last revision that worked.
    pub fn last_good_revision(&self) -> Option<u64> {
        self.ledger.last_good().ok().flatten().map(|g| g.revision)
    }

    fn change_from(&self, v: &Value) -> Result<(Change, bool)> {
        let invalid = |m: &str| Error::invalid("change", m);
        let o = v
            .as_object()
            .ok_or_else(|| invalid("a change is an object"))?;
        let kinds: Vec<&str> = ["profile", "without", "go_back", "accept_release", "sign_in"]
            .into_iter()
            .filter(|k| o.contains_key(*k))
            .collect();
        let [kind] = kinds[..] else {
            return Err(invalid(
                "give one of profile, without, go_back, accept_release and sign_in",
            ));
        };
        Ok((
            match kind {
                "profile" => Change::Profile {
                    profile: Box::new(
                        self.draft(&v["profile"])
                            .map_err(|m| Error::invalid("profile", &m))?,
                    ),
                    base: v["base"].as_str().map(String::from),
                    first_account: None,
                },
                "without" => Change::Without(
                    v["without"]
                        .as_str()
                        .ok_or_else(|| invalid("without names a plugin"))?
                        .into(),
                ),
                "go_back" => Change::GoBack {
                    revision: v["go_back"]
                        .as_u64()
                        .ok_or_else(|| invalid("go_back is the number of a revision"))?,
                    with_grants: v["with_grants"] == true,
                },
                "accept_release" => Change::AcceptRelease,
                _ => {
                    let s = &v["sign_in"];
                    let answers = setup::Answers {
                        first_account: Some(setup::FirstAccount {
                            username: text(s, "username"),
                            password: text(s, "password"),
                            display: text(s, "display"),
                        }),
                        settings_password: s["settings_password"].as_str().map(String::from),
                    };
                    let before = self.stored().map_err(Error::internal)?.unwrap_or_default();
                    let base = self.base().map_err(Error::internal)?;
                    let (p, first, adopts) = setup::switch_sign_in(
                        &self.catalog.descriptors(),
                        &before,
                        s["plugin"].as_str().unwrap_or(""),
                        &answers,
                    )?;
                    return Ok((
                        Change::Profile {
                            profile: Box::new(p),
                            base: Some(base),
                            first_account: first,
                        },
                        adopts,
                    ));
                }
            },
            false,
        ))
    }

    /// The three things kept apart: what was chosen, what that resolves to, and what is seen (ADMIN-02).
    pub fn status_now(&self) -> std::result::Result<Value, String> {
        let now_is = self.now(false, "file", &[])?;
        let catalog = self.catalog.descriptors();
        let profile = now_is.profile.clone().unwrap_or_default();
        let r = resolve_inert(&catalog, &self.dist(profile.clone()).profile);
        let last = self.ledger.last()?;
        let edited = now_is.profile.is_some()
            && last
                .as_ref()
                .is_none_or(|l| l.digest != now_is.base.profile);
        let running = self
            .observed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let generations = self.ledger.generations();
        let seen = match &running {
            Some((n, _)) => generations.iter().find(|g| g.generation == *n),
            None => generations.last(),
        };
        let ran: Option<Revision> =
            seen.and_then(|g| self.ledger.revision(g.revision).ok().flatten());
        let health = running.as_ref().map(|(_, c)| c.health());
        let ran_plugins: Vec<&String> = ran
            .iter()
            .flat_map(|r| r.profile["plugins"].as_object().into_iter().flatten())
            .filter(|(_, e)| e["enabled"] == true)
            .map(|(id, _)| id)
            .collect();
        let plugins: BTreeMap<&String, Value> = catalog
            .manifests
            .iter()
            .map(|m| {
                let on = profile.enabled.contains(&m.id);
                let problem = r.problems.iter().find(|p| p.plugins.contains(&m.id));
                let resolved = if !on { "off" } else if problem.is_some() { "blocked" } else { "resolved" };
                let observed = match (&health, ran_plugins.contains(&&m.id)) {
                    (None, _) => "unknown",
                    (Some(_), false) => "not running",
                    // what gives no sign of its own is running as far as anyone knows, and not called healthy
                    (Some(h), true) => match h.checks.iter().find(|c| c.name == m.id) {
                        Some(c) if c.ok => "healthy",
                        Some(_) => "unhealthy",
                        None => "running",
                    },
                };
                (&m.id, json!({"chosen": if on { "on" } else { "off" }, "resolved": resolved, "observed": observed, "problem": problem.map(|p| &p.message)}))
            })
            .collect();
        let at = now();
        Ok(json!({
            "format": 1,
            "chosen": {"revision": now_is.base.revision, "base": now_is.base.profile, "edited_by_hand": edited, "at": last.as_ref().map(|r| r.at), "source": last.as_ref().map(|r| &r.source)},
            "resolved": {"contract": r.contract, "problems": r.problems, "warnings": r.warnings, "ports": r.ports, "suspended": r.suspended, "deferred": r.deferred, "worked_out_at": at},
            "observed": {
                "generation": seen.map(|g| g.generation), "revision": seen.map(|g| g.revision),
                // without a running Core this is only what was written down last
                "state": if running.is_some() { json!("running") } else { json!("unknown") }, "last_reported": seen.map(|g| json!({"state": g.state, "at": g.at, "why": g.why})),
                "health": health, "seen_at": running.is_some().then_some(at),
            },
            "waiting_for_restart": edited || running.is_some() && seen.is_some_and(|g| g.revision != now_is.base.revision),
            "plugins": plugins,
            "plans": self.ledger.plans().iter().filter_map(|id| self.ledger.plan::<Plan>(id).ok().flatten()).map(|p| json!({"plan": p.plan, "change": p.change, "initiator": p.initiator, "at": p.at, "approved": p.approved, "out_of_date": p.base.moved(&now_is.base)})).collect::<Vec<_>>(),
            "last_good": self.last_good_revision(),
            "recovery": profile.changes,
            "rehearsal": match self.rehearsal(self.backup_window(&profile)) {
                (Some(r), lacking) => crate::restore::shown(&r, lacking),
                _ => Value::Null,
            },
        }))
    }

    pub fn history_now(&self, input: &Value) -> Result<Value> {
        let get = |k: &str| -> Result<Option<Profile>> {
            let Some(n) = input[k].as_u64() else {
                return Ok(None);
            };
            let r = self
                .ledger
                .revision(n)
                .map_err(Error::internal)?
                .ok_or_else(|| Error::not_found(&format!("revision {n}")))?;
            profile_from_json(&r.profile)
                .map(Some)
                .map_err(Error::internal)
        };
        if let (Some(a), Some(b)) = (get("from")?, get("to")?) {
            let i = compare_profiles(
                &self.catalog.descriptors(),
                &self.dist(a).profile,
                &self.dist(b).profile,
            );
            return Ok(
                json!({"format": 1, "from": input["from"], "to": input["to"], "impact": i, "note": "Secret values are not kept, so a secret that was changed does not show here."}),
            );
        }
        let mut revisions: Vec<Value> = self
            .ledger
            .revisions()
            .into_iter()
            .rev()
            .take(100)
            .filter_map(|n| self.ledger.revision(n).ok().flatten())
            .map(|r| json!({"revision": r.revision, "at": r.at, "source": r.source, "why": r.why, "initiator": r.initiator, "approved": r.approved, "applied": r.applied, "recovered_from": r.recovered_from, "contract": r.lock.contract}))
            .collect();
        revisions.sort_by_key(|r| std::cmp::Reverse(r["revision"].as_u64()));
        let mut generations = self.ledger.generations();
        generations.reverse();
        generations.truncate(100);
        Ok(json!({"format": 1, "revisions": revisions, "generations": generations}))
    }
}

fn text(v: &Value, k: &str) -> String {
    v[k].as_str().unwrap_or("").into()
}

impl ShellServices for ProfileStore {
    fn state(&self) -> std::result::Result<Value, String> {
        let base = self.base()?;
        let (profile, load_error, exists) = match self.stored() {
            Ok(Some(p)) => (p, None, true),
            Ok(None) => (self.starting_point.clone(), None, false),
            Err(e) => (self.starting_point.clone(), Some(e), true),
        };
        let dist = self.dist(profile);
        let mut body = catalog_info(&dist);
        let catalog = self.catalog.descriptors();
        let r = resolve_inert(&catalog, &dist.profile);
        body["suspended"] = json!(r.suspended);
        body["problems"] = json!(r.problems);
        body["warnings"] = json!(r.warnings);
        body["path"] = json!(self.path.display().to_string());
        body["file_exists"] = json!(exists);
        body["load_error"] = json!(load_error);
        body["reach_default"] = json!(self.default_reach());
        body["base"] = json!(base);
        body["missing"] = json!(setup::missing(&catalog, &dist.profile));
        body["notice"] = json!(self
            .notice
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone());
        Ok(body)
    }
    fn check(&self, draft: &Value) -> std::result::Result<Vec<Problem>, String> {
        Ok(Core::check_for_setup(&self.dist(self.draft(draft)?)))
    }
    fn plan(&self, change: &Value, who: &Identity) -> Result<Value> {
        let (change, adopts) = self.change_from(change)?;
        let mut v = self.propose(&change, &who.into())?;
        v["adopts_owner"] = json!(adopts);
        Ok(v)
    }
    fn preview(&self, change: &Value, who: &Identity) -> Result<Value> {
        let (change, adopts) = self.change_from(change)?;
        let mut v = ProfileStore::preview(self, &change, &who.into())?;
        // nothing was kept, so there is nothing that could be approved
        if let Some(o) = v.as_object_mut() {
            o.remove("plan");
            o.remove("expires");
        }
        v["state"] = json!("preview");
        v["adopts_owner"] = json!(adopts);
        Ok(v)
    }
    fn composition(&self, of: &Value) -> Result<nuah_kernel::ArchitectureSnapshot> {
        let mut revision = None;
        let profile = if let Some(n) = of["revision"].as_u64() {
            revision = Some(n);
            let r = self
                .ledger
                .revision(n)
                .map_err(Error::internal)?
                .ok_or_else(|| Error::not_found(&format!("revision {n}")))?;
            profile_from_json(&r.profile).map_err(Error::internal)?
        } else if of.as_object().is_none_or(|o| o.is_empty()) {
            self.stored().map_err(Error::internal)?.unwrap_or_default()
        } else {
            let (change, _) = self.change_from(of)?;
            let now_is = self.now(false, "file", &[]).map_err(Error::internal)?;
            self.work_out(&change, &Actor::host(), &now_is)?.candidate
        };
        Ok(nuah_kernel::composition(
            &self.catalog.descriptors(),
            &self.dist(profile).profile,
            revision,
            now() as i64,
        ))
    }
    fn simulate(&self, change: &Value, cases: &str, who: &Identity) -> Result<Value> {
        let (change, _) = self.change_from(change)?;
        self.simulate_with(&change, cases, &who.into())
    }
    fn show(&self, plan: &str) -> Result<Value> {
        let _lock = self.lock_profile().map_err(Error::internal)?;
        Ok(self.open_plan(plan)?.0.view())
    }
    fn approve(&self, plan: &str, who: &Identity, permission: &str) -> Result<Value> {
        self.approve_under(plan, &who.into(), Some(permission.into()))
    }
    fn apply(&self, plan: &str, who: &Identity) -> Result<Value> {
        self.apply_as(plan, &who.into(), Some(who))
    }
    fn status(&self) -> Result<Value> {
        self.status_now().map_err(Error::internal)
    }
    fn history(&self, input: &Value) -> Result<Value> {
        self.history_now(input)
    }
    fn restart(&self) {
        self.set_notice(None);
        self.restart.notify_one();
    }
}
