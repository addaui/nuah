// SPDX-License-Identifier: Apache-2.0
//! Deleting safely (doctrine DATA-04, DATA-05; ADR 0245, 0246, 0247).
//!
//! What may be deleted is decided here and nowhere else: what other documents still need stays, whatever plugin holds it and whether
//! it runs or not; so does what is on hold or must be kept for a time. A cleanup is planned first, shows what it would delete without
//! showing any content, and looks at every document again, in the same transaction, when it runs. A plugin says what its Collections
//! hold, but only an administrator can let that become *more* disposable than it was.

use crate::core::{Core, Inner};
use crate::db::*;
use crate::error::{Category, Error, Result};
use crate::plugin::{Handle, Tx};
use crate::references::{self as refs, Coverage, Information, Lifecycle, RefKind};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

const HOLDS: &str = "_holds";
const PLANS: &str = "_cleanups";
const RULES: &str = "_cleanup_rules";
/// How many documents one cleanup deletes at most.
pub const CLEANUP_MOST: usize = 500;
/// How long a preview may be used.
pub const CLEANUP_VALID: Millis = 15 * 60 * 1000;
const DAY: Millis = 86_400_000;

type Named = (String, String);

/// Why a document may not be deleted now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Blocker {
    /// `kernel.still_used`, `kernel.on_hold` or `kernel.kept`.
    pub reason: &'static str,
    pub message: String,
}
impl Blocker {
    pub(crate) fn error(&self) -> Error {
        Error::new(Category::Conflict, self.reason, self.message.clone()).with_reason(self.reason)
    }
}

/// One Collection as an administrator sees it: what it holds and who looks after it, never its content.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Dataset {
    pub collection: String,
    pub owner: String,
    /// `running`, or `away` when the plugin is switched off or gone. Its data stays either way.
    pub steward: &'static str,
    /// The lifecycle in force; none when the plugin never said, which counts as what people made.
    pub lifecycle: Option<Lifecycle>,
    /// A more disposable lifecycle the plugin asks for, waiting for an administrator.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asks_for: Option<Lifecycle>,
    pub keep_days: u64,
    pub documents: u64,
    pub coverage: Coverage,
    pub on_hold: bool,
    /// An approved rule lets the Core clean it up by itself.
    pub automatic: bool,
}

/// What stops working and what stays when a plugin is removed. Removing never deletes.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Removal {
    pub plugin: String,
    /// Plugins that cannot run without it.
    pub stops: Vec<String>,
    /// Plugins that run with less.
    pub loses: Vec<String>,
    /// The data that stays, unreadable until a plugin looks after it again.
    pub keeps: Vec<Dataset>,
    /// How many references from other plugins' documents point at its data, by Collection.
    pub points_here: BTreeMap<String, u64>,
    /// How many references its own data keeps to other plugins' documents, by Collection. They go on holding.
    pub points_to: BTreeMap<String, u64>,
}

/// What a cleanup looks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Waste {
    /// What says itself that it no longer matters: expired, or made from something that is gone.
    Disposable,
    /// Originals nothing keeps any more, and parts of a document that is gone. A person has to ask for it.
    Unused,
    /// Everything a plugin that is away left behind.
    All,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub what: Waste,
    #[serde(default)]
    pub collection: Option<String>,
    #[serde(default)]
    pub plugin: Option<String>,
    /// A person takes the risk that a plugin which never said what it points at needs one of these. Never for a rule.
    #[serde(default)]
    pub accept_unknown: bool,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Candidate {
    pub collection: String,
    pub id: String,
    pub rev: u64,
    pub bytes: u64,
}
/// A preview of a cleanup. It names documents, never what is in them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Cleanup {
    #[serde(default)]
    pub id: String,
    pub scope: Scope,
    pub by: String,
    pub at: Millis,
    pub until: Millis,
    pub candidates: Vec<Candidate>,
    /// How many looked like waste and stay, by reason.
    pub stays: BTreeMap<String, u64>,
    /// Collections whose references are not (all) known.
    pub unknown: Vec<String>,
    /// The size of the candidates; the database file itself may shrink later or not at all.
    pub bytes: u64,
    /// There is more than one cleanup may delete.
    pub more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<Done>,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Done {
    pub by: String,
    pub at: Millis,
    pub deleted: u64,
    pub bytes: u64,
}

fn meta(r: &dyn DbRead, key: &str) -> Result<Option<Value>> {
    Ok(r.get("_meta", key)?.filter(|d| !d.deleted).map(|d| d.body))
}
/// Every stored Collection and the plugin that owns it.
fn collections(r: &dyn DbRead) -> Result<Vec<Named>> {
    Ok(meta_with(r, "collection:")?
        .into_iter()
        .map(|(c, b)| (c, b["owner"].as_str().unwrap_or("").into()))
        .collect())
}
/// What the kernel keeps under names that start with `prefix`: the rest of the name, and the value.
pub(crate) fn meta_with(r: &dyn DbRead, prefix: &str) -> Result<Vec<(String, Value)>> {
    let mut out = vec![];
    let mut after = prefix.to_string();
    loop {
        let batch = r.scan("_meta", &after, 200)?;
        let Some(last) = batch.last() else {
            return Ok(out);
        };
        after = last.id.clone();
        let mut past = last.collection != "_meta";
        for d in batch {
            match d.id.strip_prefix(prefix) {
                Some(c) if d.collection == "_meta" => {
                    if !d.deleted {
                        out.push((c.into(), d.body));
                    }
                }
                _ => past = true,
            }
        }
        if past {
            return Ok(out);
        }
    }
}
fn class_key(collection: &str) -> String {
    format!("class:{collection}")
}
/// The lifecycle and keep time in force.
fn in_force(r: &dyn DbRead, collection: &str) -> Result<(Option<Lifecycle>, u64)> {
    let b = meta(r, &class_key(collection))?.unwrap_or_default();
    Ok((
        serde_json::from_value(b["lifecycle"].clone()).unwrap_or(None),
        b["keep_days"].as_u64().unwrap_or(0),
    ))
}
fn on_hold(r: &dyn DbRead, collection: &str, id: Option<&str>) -> Result<bool> {
    let live = |on: String| -> Result<bool> {
        let q = Query::new().eq("on", on).eq("released_at", Value::Null);
        Ok(r.count(HOLDS, &q.conds)? > 0)
    };
    Ok(live(collection.into())?
        || match id {
            Some(id) => live(format!("{collection}/{id}"))?,
            None => false,
        })
}
fn size(d: &Doc) -> u64 {
    d.body.to_string().len() as u64
}
fn stale() -> Error {
    Tx::stale("kernel.plan_stale", "what this cleanup would delete")
}

impl Inner {
    /// Everything that stops `id` from being deleted now. `together` are the documents that go in the same step: a ring of documents
    /// that only hold each other is not held.
    pub(crate) fn blockers(
        &self,
        r: &dyn DbRead,
        collection: &str,
        id: &str,
        together: &BTreeSet<Named>,
        now: Millis,
    ) -> Result<Vec<Blocker>> {
        let mut out = vec![];
        let users = refs::to(r, collection, id)?
            .into_iter()
            .filter(|(c, i, k)| {
                *k == RefKind::Retains && !together.contains(&(c.clone(), i.clone()))
            })
            .count();
        if users > 0 {
            out.push(Blocker {
                reason: "kernel.still_used",
                message: format!("{users} other document(s) still use this one"),
            });
        }
        if on_hold(r, collection, Some(id))? {
            out.push(Blocker {
                reason: "kernel.on_hold",
                message: "an administrator put this on hold".into(),
            });
        }
        let (_, days) = in_force(r, collection)?;
        if days > 0 {
            let changed = r.get(collection, id)?.map_or(now, |d| d.changed_at);
            if changed.saturating_add((days as i64).saturating_mul(DAY)) > now {
                out.push(Blocker {
                    reason: "kernel.kept",
                    message: format!("this is kept for {days} days after its last change"),
                });
            }
        }
        Ok(out)
    }

    /// A document and what goes with it: the parts of it and what was made from it, as far as `plugin` owns them.
    pub(crate) fn goes_with(
        &self,
        r: &dyn DbRead,
        plugin: &str,
        collection: &str,
        id: &str,
    ) -> Result<BTreeSet<Named>> {
        let mut all = BTreeSet::from([(collection.to_string(), id.to_string())]);
        let mut next = vec![(collection.to_string(), id.to_string())];
        while let Some((c, i)) = next.pop() {
            for (from, fid, kind) in refs::to(r, &c, &i)? {
                let own = self.information(&from).is_some_and(|(o, _)| o == plugin);
                if own
                    && matches!(kind, RefKind::PartOf | RefKind::DerivedFrom)
                    && all.insert((from.clone(), fid.clone()))
                {
                    next.push((from, fid));
                }
            }
        }
        Ok(all)
    }

    /// Record what a plugin's Collections hold. A Collection that already held something keeps its stricter lifecycle and its longer
    /// keep time until an administrator accepts the change: a new version cannot turn people's originals into waste.
    pub(crate) fn record_lifecycles(&self, plugin: &str, new: &BTreeSet<String>) -> Result<()> {
        let data = &self.plan.active[plugin].manifest.data;
        self.run_kernel(plugin, &mut |tx| {
            let now = tx.now();
            for (c, info) in &data.information {
                let wants = (info.lifecycle, info.keep_days.unwrap_or(0));
                // a renamed Collection brings what was in force under its old name
                let old = data.schemas[c]["renamed_from"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|n| n.as_str());
                let mut before = meta(tx.rd(), &class_key(c))?.map(|_| in_force(tx.rd(), c));
                for name in old {
                    if before.is_none() && meta(tx.rd(), &class_key(name))?.is_some() {
                        before = Some(in_force(tx.rd(), name));
                    }
                }
                let before = before.transpose()?;
                let first = before.is_none() && new.contains(c);
                let was = before.unwrap_or((None, 0));
                let weaker = wants.0.is_some_and(Lifecycle::disposable)
                    && !was.0.is_some_and(Lifecycle::disposable);
                let class = if weaker && !first { was.0 } else { wants.0 };
                let days = if first { wants.1 } else { wants.1.max(was.1) };
                let body = json!({"lifecycle": class, "keep_days": days});
                if meta(tx.rd(), &class_key(c))?.as_ref() != Some(&body) {
                    tx.wr()?
                        .put("_meta", &class_key(c), "kernel", body, Expect::Any, now)?;
                }
            }
            Ok(())
        })
    }

    /// Hand over the data of a plugin that is away to the one an administrator approved, before anything else touches it.
    pub(crate) fn hand_over(&self) -> Result<()> {
        for (id, a) in &self.plan.active {
            self.run_kernel(id, &mut |tx| {
                let now = tx.now();
                let key = format!("transfer:{id}");
                let Some(t) = meta(tx.rd(), &key)? else {
                    return Ok(());
                };
                let from = t["from"].as_str().unwrap_or("").to_string();
                let refuse = |why: String| {
                    Err(Error::internal(format!(
                        "{id} cannot take over the data of {from}: {why}"
                    )))
                };
                if self.plan.active.contains_key(&from) {
                    return refuse(format!("{from} is running"));
                }
                if meta(tx.rd(), &format!("version:{id}"))?.is_some_and(|b| b["version"] != 0) {
                    return refuse("it has data of its own".into());
                }
                let (Some(version), Some(stored), Some(file)) = (
                    meta(tx.rd(), &format!("version:{from}"))?,
                    meta(tx.rd(), &format!("schema:{from}"))?,
                    &a.manifest.data.schema,
                ) else {
                    return refuse("one of them has no schema file".into());
                };
                let read =
                    |v: &Value| crate::upgrade::SchemaFile::parse(v).map_err(Error::internal);
                if let Err(ps) = crate::upgrade::plan(id, &read(&stored["file"])?, &read(file)?) {
                    let why: Vec<String> = ps.iter().map(|p| p.message()).collect();
                    return refuse(why.join("; "));
                }
                let theirs: Vec<Named> = collections(tx.rd())?;
                let w = tx.wr()?;
                for (c, _) in theirs.iter().filter(|(_, o)| *o == from) {
                    w.put(
                        "_meta",
                        &format!("collection:{c}"),
                        "kernel",
                        json!({"owner": id}),
                        Expect::Any,
                        now,
                    )?;
                }
                for (k, body) in [("version", version), ("schema", stored)] {
                    w.put(
                        "_meta",
                        &format!("{k}:{id}"),
                        "kernel",
                        body,
                        Expect::Any,
                        now,
                    )?;
                    w.delete("_meta", &format!("{k}:{from}"), Expect::Any, now)?;
                }
                w.delete("_meta", &key, Expect::Any, now)?;
                Ok(())
            })?;
        }
        Ok(())
    }

    /// What the owner of a Collection says about it, from its last stored schema when it is away.
    fn said(&self, r: &dyn DbRead, collection: &str, owner: &str) -> Result<Information> {
        if let Some((_, i)) = self.information(collection) {
            return Ok(i.clone());
        }
        let stored = meta(r, &format!("schema:{owner}"))?.unwrap_or_default();
        Ok(Information::of(&stored["file"]["collections"][collection]).unwrap_or_default())
    }

    /// Does this document still count as the waste a scope looks for?
    fn is_waste(
        &self,
        r: &dyn DbRead,
        what: Waste,
        info: &Information,
        class: Option<Lifecycle>,
        d: &Doc,
        now: Millis,
    ) -> Result<bool> {
        let gone = |kind: RefKind| -> Result<bool> {
            for s in refs::from(r, &d.collection, &d.id)? {
                if s.kind == kind && r.get(&s.to, &s.id)?.is_none_or(|t| t.deleted) {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        match what {
            Waste::All => Ok(true),
            Waste::Disposable => {
                if !class.is_some_and(Lifecycle::disposable) {
                    return Ok(false);
                }
                let until = info.expires.as_ref().and_then(|f| d.body[f].as_i64());
                Ok(until.is_some_and(|t| t <= now) || gone(RefKind::DerivedFrom)?)
            }
            Waste::Unused => {
                let loose = class == Some(Lifecycle::Shared)
                    && !refs::to(r, &d.collection, &d.id)?
                        .iter()
                        .any(|(_, _, k)| *k == RefKind::Retains);
                Ok(loose || gone(RefKind::PartOf)?)
            }
        }
    }

    fn unknown(&self, r: &dyn DbRead) -> Result<Vec<String>> {
        let mut out = vec![];
        for (c, _) in collections(r)? {
            if refs::coverage(r, &c)? != Coverage::Complete {
                out.push(c);
            }
        }
        Ok(out)
    }

    fn look(&self, r: &dyn DbRead, scope: Scope, by: &str, now: Millis) -> Result<Cleanup> {
        let all = collections(r)?;
        if let Some(c) = &scope.collection {
            if !all.iter().any(|(x, _)| x == c) {
                return Err(Error::not_found("collection"));
            }
        }
        if scope.what != Waste::Disposable && scope.collection.is_none() && scope.plugin.is_none() {
            return Err(Error::invalid(
                "collection",
                "say which collection or which plugin",
            ));
        }
        let mut out = Cleanup {
            id: String::new(),
            by: by.into(),
            at: now,
            until: now + CLEANUP_VALID,
            candidates: vec![],
            stays: BTreeMap::new(),
            unknown: self.unknown(r)?,
            bytes: 0,
            more: false,
            done: None,
            scope,
        };
        let scope = &out.scope;
        let mut found: Vec<Candidate> = vec![];
        'all: for (c, owner) in all {
            if scope.collection.as_ref().is_some_and(|x| *x != c)
                || scope.plugin.as_ref().is_some_and(|x| *x != owner)
            {
                continue;
            }
            if scope.what == Waste::All && self.plan.active.contains_key(&owner) {
                return Err(Error::conflict(
                    "kernel.steward_running",
                    &format!("{owner} is running and looks after {c} itself"),
                ));
            }
            let info = self.said(r, &c, &owner)?;
            let (class, _) = in_force(r, &c)?;
            let mut after = String::new();
            loop {
                let batch = r.scan(&c, &after, 200)?;
                let mut last = None;
                for d in batch.into_iter().take_while(|d| d.collection == c) {
                    last = Some(d.id.clone());
                    if d.deleted || !self.is_waste(r, scope.what, &info, class, &d, now)? {
                        continue;
                    }
                    if found.len() == CLEANUP_MOST {
                        out.more = true;
                        break 'all;
                    }
                    found.push(Candidate {
                        bytes: size(&d),
                        rev: d.rev,
                        id: d.id,
                        collection: d.collection,
                    });
                }
                match last {
                    Some(l) => after = l,
                    None => break,
                }
            }
        }
        if !out.unknown.is_empty() && !(scope.accept_unknown && scope.what != Waste::Disposable) {
            if !found.is_empty() {
                out.stays
                    .insert("kernel.unknown_references".into(), found.len() as u64);
            }
            return Ok(out);
        }
        // one that must stay may hold others of the same step, so look again until nothing changes
        loop {
            let together: BTreeSet<Named> = found
                .iter()
                .map(|c| (c.collection.clone(), c.id.clone()))
                .collect();
            let mut kept = vec![];
            for c in &found {
                match self
                    .blockers(r, &c.collection, &c.id, &together, now)?
                    .first()
                {
                    Some(b) => *out.stays.entry(b.reason.into()).or_default() += 1,
                    None => kept.push(c.clone()),
                }
            }
            let settled = kept.len() == found.len();
            found = kept;
            if settled {
                break;
            }
        }
        out.bytes = found.iter().map(|c| c.bytes).sum();
        out.candidates = found;
        Ok(out)
    }
}

/// The storage as an administrator's plugin reaches it, with the capability `storage`. Every method works in the caller's
/// transaction and says nothing about what documents contain.
pub struct Storage<'t, 'a> {
    tx: &'t mut Tx<'a>,
}

impl<'a> Tx<'a> {
    /// Inspect and clean up storage across plugins. Needs the capability `storage`.
    pub fn storage(&mut self) -> Result<Storage<'_, 'a>> {
        self.inner.check_capability(&self.plugin, "storage")?;
        Ok(Storage { tx: self })
    }
}

impl Storage<'_, '_> {
    fn dataset(&self, collection: String, owner: String) -> Result<Dataset> {
        let (r, inner) = (self.tx.rd(), self.tx.inner);
        let (lifecycle, keep_days) = in_force(r, &collection)?;
        let wants = inner.said(r, &collection, &owner)?.lifecycle;
        Ok(Dataset {
            steward: if inner.plan.active.contains_key(&owner) {
                "running"
            } else {
                "away"
            },
            lifecycle,
            asks_for: wants.filter(|w| Some(*w) != lifecycle),
            keep_days,
            documents: r.count(&collection, &[])?,
            coverage: refs::coverage(r, &collection)?,
            on_hold: on_hold(r, &collection, None)?,
            automatic: r.get(RULES, &collection)?.is_some_and(|d| !d.deleted),
            collection,
            owner,
        })
    }
    /// Every stored Collection, also those whose plugin is gone.
    pub fn datasets(&self) -> Result<Vec<Dataset>> {
        collections(self.tx.rd())?
            .into_iter()
            .map(|(c, o)| self.dataset(c, o))
            .collect()
    }
    /// What removing a plugin would stop, keep and leave held.
    pub fn removal(&self, plugin: &str) -> Result<Removal> {
        let (r, active) = (self.tx.rd(), &self.tx.inner.plan.active);
        let (mut stops, mut loses) = (BTreeSet::new(), BTreeSet::new());
        let gone = active.get(plugin).map(|a| &a.manifest);
        for (id, a) in active.iter().filter(|(id, _)| *id != plugin) {
            let m = &a.manifest;
            let reads = gone.is_some_and(|g| {
                g.data
                    .collections
                    .iter()
                    .any(|c| m.data.reads.contains_key(c))
                    || m.requires.extension_points.iter().any(|p| {
                        let n =
                            crate::manifest::point_requirement(p).map_or(p.as_str(), |(n, _)| n);
                        g.defines.extension_points.contains_key(n)
                    })
            });
            let asked = crate::resolver::asks(m, active.values().map(|a| &a.manifest));
            let mut asked = asked.iter().filter(|a| a.of.as_deref() == Some(plugin));
            if reads
                || m.requires.plugins.iter().any(|p| p == plugin)
                || asked.clone().any(|a| !a.optional)
            {
                stops.insert(id.clone());
            } else if asked.next().is_some() {
                loses.insert(id.clone());
            }
        }
        let all = collections(r)?;
        let own: BTreeSet<&str> = all
            .iter()
            .filter(|(_, o)| o == plugin)
            .map(|(c, _)| c.as_str())
            .collect();
        let count = |mine: &str, other: &str| -> Result<BTreeMap<String, u64>> {
            let mut n = BTreeMap::new();
            for c in &own {
                for (o, _) in all.iter().filter(|(o, _)| !own.contains(o.as_str())) {
                    let q = Query::new().eq(mine, *c).eq(other, o.as_str());
                    let k = r.count(refs::EDGES, &q.conds)?;
                    if k > 0 {
                        *n.entry(o.clone()).or_default() += k;
                    }
                }
            }
            Ok(n)
        };
        Ok(Removal {
            plugin: plugin.into(),
            points_here: count("to_in", "from_in")?,
            points_to: count("from_in", "to_in")?,
            keeps: all
                .iter()
                .filter(|(_, o)| o == plugin)
                .map(|(c, o)| self.dataset(c.clone(), o.clone()))
                .collect::<Result<_>>()?,
            stops: stops.into_iter().collect(),
            loses: loses.into_iter().collect(),
        })
    }
    /// Look for waste and keep the answer as a plan. Nothing is deleted.
    pub fn plan(&mut self, scope: Scope) -> Result<Cleanup> {
        let (now, by) = (self.tx.now(), self.tx.who.subject.clone());
        let mut plan = self.tx.inner.look(self.tx.rd(), scope, &by, now)?;
        plan.id = self.tx.new_id();
        self.keep(&plan)?;
        Ok(plan)
    }
    fn keep(&mut self, plan: &Cleanup) -> Result<()> {
        let now = self.tx.now();
        let body = serde_json::to_value(plan).map_err(|e| Error::internal(e.to_string()))?;
        self.tx
            .wr()?
            .put(PLANS, &plan.id, "kernel", body, Expect::Any, now)?;
        Ok(())
    }
    /// Delete exactly what a plan named, or nothing: every document is looked at again first (its state, who uses it, holds, keep
    /// times, lifecycle). Running a finished plan again answers what it did.
    pub fn run(&mut self, id: &str) -> Result<Done> {
        let now = self.tx.now();
        let doc = self.tx.rd().get(PLANS, id)?.filter(|d| !d.deleted);
        let body = doc.ok_or_else(|| Error::not_found("cleanup"))?.body;
        let mut plan: Cleanup =
            serde_json::from_value(body).map_err(|e| Error::internal(e.to_string()))?;
        if let Some(done) = plan.done {
            return Ok(done);
        }
        if now > plan.until {
            return Err(stale());
        }
        let (r, inner) = (self.tx.rd(), self.tx.inner);
        let unknown = inner.unknown(r)?;
        if !unknown.is_empty() && unknown != plan.unknown {
            return Err(stale());
        }
        let owners: BTreeMap<String, String> = collections(r)?.into_iter().collect();
        let together: BTreeSet<Named> = plan
            .candidates
            .iter()
            .map(|c| (c.collection.clone(), c.id.clone()))
            .collect();
        let mut bytes = 0;
        for c in &plan.candidates {
            let d = r.get(&c.collection, &c.id)?;
            let d = d
                .filter(|d| !d.deleted && d.rev == c.rev)
                .ok_or_else(stale)?;
            let owner = owners.get(&c.collection).ok_or_else(stale)?;
            let away = !inner.plan.active.contains_key(owner);
            let info = inner.said(r, &c.collection, owner)?;
            let (class, _) = in_force(r, &c.collection)?;
            if (plan.scope.what == Waste::All && !away)
                || !inner.is_waste(r, plan.scope.what, &info, class, &d, now)?
                || !inner
                    .blockers(r, &c.collection, &c.id, &together, now)?
                    .is_empty()
            {
                return Err(stale());
            }
            bytes += size(&d);
        }
        for c in &plan.candidates {
            self.tx.finish_delete(&c.collection, &c.id)?;
        }
        let done = Done {
            by: self.tx.who.subject.clone(),
            at: now,
            deleted: plan.candidates.len() as u64,
            bytes,
        };
        plan.done = Some(done.clone());
        self.keep(&plan)?;
        Ok(done)
    }
    /// Keep a document, or a whole Collection, whatever a plugin or a cleanup wants. Answers the hold's id.
    pub fn hold(&mut self, collection: &str, id: Option<&str>, reason: &str) -> Result<String> {
        let (now, by, hold) = (self.tx.now(), self.tx.who.subject.clone(), self.tx.new_id());
        let there = match id {
            Some(i) => self.tx.rd().get(collection, i)?.is_some_and(|d| !d.deleted),
            None => meta(self.tx.rd(), &format!("collection:{collection}"))?.is_some(),
        };
        if !there {
            return Err(Error::not_found("document"));
        }
        let on = id.map_or(collection.to_string(), |i| format!("{collection}/{i}"));
        let body = json!({"on": on, "reason": reason, "by": by, "at": now, "released_at": null});
        self.tx
            .wr()?
            .put(HOLDS, &hold, "kernel", body, Expect::Absent, now)?;
        Ok(hold)
    }
    /// End a hold. That it was there stays on record.
    pub fn release(&mut self, hold: &str) -> Result<()> {
        let (now, by) = (self.tx.now(), self.tx.who.subject.clone());
        let d = self.tx.rd().get(HOLDS, hold)?.filter(|d| !d.deleted);
        let mut body = d.ok_or_else(|| Error::not_found("hold"))?.body;
        body["released_at"] = json!(now);
        body["released_by"] = json!(by);
        self.tx
            .wr()?
            .put(HOLDS, hold, "kernel", body, Expect::Any, now)?;
        Ok(())
    }
    /// The holds that count now.
    pub fn holds(&self) -> Result<Vec<Value>> {
        let q = Query::new().eq("released_at", Value::Null).limit(500);
        Ok(self
            .tx
            .rd()
            .query(HOLDS, &q)?
            .items
            .into_iter()
            .map(|d| {
                let b = d.body;
                json!({"hold": d.id, "on": b["on"], "reason": b["reason"], "by": b["by"], "at": b["at"]})
            })
            .collect())
    }
    /// Let the Core clean up a Collection by itself, or stop it. Only for what is disposable.
    pub fn rule(&mut self, collection: &str, on: bool) -> Result<()> {
        let (now, by) = (self.tx.now(), self.tx.who.subject.clone());
        if !on {
            self.tx.wr()?.delete(RULES, collection, Expect::Any, now)?;
            return Ok(());
        }
        if !in_force(self.tx.rd(), collection)?
            .0
            .is_some_and(Lifecycle::disposable)
        {
            return Err(Error::invalid(
                "collection",
                "holds more than caches, derived or temporary data",
            ));
        }
        self.tx.wr()?.put(
            RULES,
            collection,
            "kernel",
            json!({"by": by}),
            Expect::Any,
            now,
        )?;
        Ok(())
    }
    /// Accept the lifecycle and keep time a plugin asks for now.
    pub fn accept_lifecycle(&mut self, collection: &str) -> Result<()> {
        let (now, by) = (self.tx.now(), self.tx.who.subject.clone());
        let Some((_, i)) = self.tx.inner.information(collection) else {
            return Err(Error::not_found("collection"));
        };
        let body = json!({"lifecycle": i.lifecycle, "keep_days": i.keep_days.unwrap_or(0), "accepted_by": by});
        self.tx.wr()?.put(
            "_meta",
            &class_key(collection),
            "kernel",
            body,
            Expect::Any,
            now,
        )?;
        Ok(())
    }
    /// Let another plugin take over the data of one that is away, at the next start. Its grants and people's secrets do not move, and
    /// the start is refused when its schema cannot carry the data.
    pub fn approve_transfer(&mut self, from: &str, to: &str) -> Result<()> {
        let (now, by) = (self.tx.now(), self.tx.who.subject.clone());
        if self.tx.inner.plan.active.contains_key(from) {
            return Err(Error::conflict(
                "kernel.steward_running",
                &format!("{from} is running and looks after its data itself"),
            ));
        }
        if !collections(self.tx.rd())?.iter().any(|(_, o)| o == from) {
            return Err(Error::not_found("data"));
        }
        let body = json!({"from": from, "by": by});
        self.tx.wr()?.put(
            "_meta",
            &format!("transfer:{to}"),
            "kernel",
            body,
            Expect::Any,
            now,
        )?;
        Ok(())
    }
}

impl Core {
    /// Clean up what an approved rule covers; answers how many documents went. Part of the Core's own upkeep.
    pub fn clean_up(&self) -> Result<u64> {
        let inner = &*self.inner;
        let mut rules = vec![];
        inner.db.read(&mut |r| {
            rules = r.query(RULES, &Query::new().limit(500))?.items;
            Ok(())
        })?;
        let mut deleted = 0;
        for rule in rules {
            let who = crate::ports::Identity::new("kernel", "kernel", &[]);
            let mut committed = None;
            let mut n = 0;
            inner.db.write(&mut |w| {
                (committed, n) = (None, 0);
                // the rule may have been withdrawn since
                if w.get(RULES, &rule.id)?.is_none_or(|d| d.deleted) {
                    return Ok(());
                }
                let (now, request) = (inner.clock.now(), inner.ids.new_id());
                let (mut events, mut docs) = (vec![], vec![]);
                {
                    let mut tx = Tx {
                        inner,
                        plugin: String::new(),
                        who: &who,
                        request: &request,
                        h: Handle::W(&mut *w),
                        events: &mut events,
                        docs: &mut docs,
                        signals: vec![],
                        depth: 0,
                        secrets: Default::default(),
                        provide_data: Value::Null,
                        system: true,
                    };
                    let mut s = Storage { tx: &mut tx };
                    let scope = Scope {
                        what: Waste::Disposable,
                        collection: Some(rule.id.clone()),
                        plugin: None,
                        accept_unknown: false,
                    };
                    if inner
                        .look(s.tx.rd(), scope.clone(), "kernel", now)?
                        .candidates
                        .is_empty()
                    {
                        return Ok(());
                    }
                    let plan = s.plan(scope)?;
                    n = s.run(&plan.id)?.deleted;
                }
                committed = Some(w.append_change(ChangeRecord {
                    seq: 0,
                    at: now,
                    actor: who.subject.clone(),
                    request,
                    correlation: None,
                    via: None,
                    acting_for: None,
                    operation: "kernel.clean_up".into(),
                    docs,
                    events,
                })?);
                Ok(())
            })?;
            if let Some(seq) = committed {
                inner.wake.send_replace(seq);
            }
            deleted += n;
        }
        Ok(deleted)
    }
}
