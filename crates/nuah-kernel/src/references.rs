// SPDX-License-Identifier: Apache-2.0
//! References between documents (doctrine DATA-04; ADR 0244).
//!
//! A schema file says which fields point at another plugin's (or the plugin's own) documents:
//! `"x-ref": {"to": "files.files", "as": "retains"}`. The kernel keeps one record per edge in the same commit as the document, so
//! who still needs a document is known without asking a plugin, also when that plugin is switched off or gone. What a schema cannot
//! describe (a rich body) the plugin reads out itself ([`Plugin::references`](crate::plugin::Plugin::references)), and only for the
//! targets it declared in `x-extracts`.
//!
//! A reference never lets anyone read its target.

use crate::core::Inner;
use crate::db::*;
use crate::error::{Category, Error, Result};
use crate::plugin::Tx;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeSet;

/// What a reference means for its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefKind {
    /// The target stays as long as this document needs it (a page and its picture).
    Retains,
    /// This document belongs to the target and goes with it (a comment and its page).
    PartOf,
    /// A pointer that may lead nowhere; it holds nothing.
    Link,
    /// This document was worked out from the target: shown only to who may see the target, and thrown away with it.
    DerivedFrom,
}

/// One document pointing at another.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Reference {
    /// The target's Collection.
    pub to: String,
    pub id: String,
    #[serde(rename = "as")]
    pub kind: RefKind,
}
impl Reference {
    pub fn new(kind: RefKind, to: &str, id: &str) -> Self {
        Reference {
            to: to.into(),
            id: id.into(),
            kind,
        }
    }
    pub fn retains(to: &str, id: &str) -> Self {
        Self::new(RefKind::Retains, to, id)
    }
    pub fn link(to: &str, id: &str) -> Self {
        Self::new(RefKind::Link, to, id)
    }
}

/// A target a Collection may point at.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefDecl {
    pub to: String,
    #[serde(rename = "as")]
    pub kind: RefKind,
}

/// What the plugin reads out of a body itself: the version of its reading, and the targets it may name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Extracts {
    pub version: u64,
    pub refs: Vec<RefDecl>,
}

/// What a Collection holds, which decides who may ever delete it (ADR 0245).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lifecycle {
    /// What people made.
    UserContent,
    /// Originals several documents point at.
    Shared,
    Configuration,
    Preferences,
    /// Worked out from other documents; can be made again.
    Derived,
    Cache,
    /// Queues, sessions and progress the plugin needs to work.
    Operational,
    Credentials,
    Audit,
    /// Matters until the time in the field `x-expires` names.
    Temporary,
}
impl Lifecycle {
    /// May the Core ever delete it on its own, under the rules an administrator approved?
    pub fn disposable(self) -> bool {
        matches!(
            self,
            Lifecycle::Derived | Lifecycle::Cache | Lifecycle::Temporary
        )
    }
}

/// What a Collection schema says about the information itself, beside its shape.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Information {
    /// The targets named by `x-ref` fields.
    pub fields: BTreeSet<RefDecl>,
    pub extracts: Option<Extracts>,
    /// `"x-refs": "complete"`: every reference in the Collection is declared.
    pub complete: bool,
    pub lifecycle: Option<Lifecycle>,
    /// The Resource type that answers who may see a document, by its id.
    pub resource: Option<String>,
    /// The field with the time (milliseconds) after which a document no longer matters.
    pub expires: Option<String>,
    /// A document is kept at least this many days after its last change.
    pub keep_days: Option<u64>,
    /// How many documents may be in one state ([`Limit`](crate::quota::Limit)), from `x-most`.
    pub limits: Vec<crate::quota::Limit>,
}

impl Information {
    pub fn of(schema: &Value) -> std::result::Result<Information, String> {
        let mut out = Information::default();
        declared(schema, "", &mut out.fields)?;
        let word = |k: &str| schema.get(k).filter(|v| !v.is_null());
        if let Some(v) = word("x-extracts") {
            out.extracts =
                Some(serde_json::from_value(v.clone()).map_err(|e| format!("`x-extracts`: {e}"))?);
        }
        if let Some(v) = word("x-refs") {
            if v != "complete" {
                return Err("`x-refs` says \"complete\" or is left out".into());
            }
            out.complete = true;
        }
        if let Some(v) = word("x-lifecycle") {
            out.lifecycle =
                Some(serde_json::from_value(v.clone()).map_err(|e| format!("`x-lifecycle`: {e}"))?);
        }
        if let Some(v) = word("x-resource") {
            out.resource = Some(
                v.as_str()
                    .ok_or("`x-resource` names a resource type")?
                    .into(),
            );
        }
        if let Some(v) = word("x-expires") {
            let f = v.as_str().ok_or("`x-expires` names a field")?;
            if schema["properties"][f]["type"] != "integer" {
                return Err(format!(
                    "`x-expires` names {f}, which is not a whole-number field"
                ));
            }
            out.expires = Some(f.into());
        }
        if let Some(v) = word("x-keep-days") {
            out.keep_days = Some(v.as_u64().ok_or("`x-keep-days` is a whole number")?);
        }
        // the Resolver reports a mistake here under its own name
        out.limits = crate::quota::of(schema).unwrap_or_default();
        if out.lifecycle == Some(Lifecycle::Temporary) && out.expires.is_none() {
            return Err("a temporary Collection says when with `x-expires`".into());
        }
        Ok(out)
    }
    /// Every target the Collection may point at.
    pub fn targets(&self) -> BTreeSet<RefDecl> {
        let read = self.extracts.iter().flat_map(|e| e.refs.iter().cloned());
        self.fields.iter().cloned().chain(read).collect()
    }
    fn points(&self) -> bool {
        !self.fields.is_empty() || self.extracts.is_some()
    }
    pub(crate) fn made_from(&self) -> bool {
        self.targets()
            .iter()
            .any(|t| t.kind == RefKind::DerivedFrom)
    }
}

fn declared(
    schema: &Value,
    path: &str,
    out: &mut BTreeSet<RefDecl>,
) -> std::result::Result<(), String> {
    if !schema.is_object() || schema.get("removed") == Some(&Value::Bool(true)) {
        return Ok(());
    }
    if let Some(r) = schema.get("x-ref") {
        let d: RefDecl = serde_json::from_value(r.clone())
            .map_err(|e| format!("the reference at `{path}`: {e}"))?;
        let text = match &schema["type"] {
            Value::String(t) => t == "string",
            Value::Array(a) => {
                a.iter().any(|t| t == "string") && a.iter().all(|t| t == "string" || t == "null")
            }
            _ => false,
        };
        if !text {
            return Err(format!("the reference at `{path}` is not a text field"));
        }
        out.insert(d);
    }
    for (k, s) in schema["properties"].as_object().into_iter().flatten() {
        declared(s, &format!("{path}.{k}"), out)?;
    }
    for k in ["items", "additionalProperties"] {
        declared(&schema[k], &format!("{path}[]"), out)?;
    }
    for s in schema["oneOf"].as_array().into_iter().flatten() {
        declared(s, path, out)?;
    }
    Ok(())
}

/// The references `body` holds in the fields its schema marks.
fn in_fields(schema: &Value, body: &Value, out: &mut BTreeSet<Reference>) {
    if let (Some(r), Some(id)) = (schema.get("x-ref"), body.as_str()) {
        if let (Ok(d), false) = (serde_json::from_value::<RefDecl>(r.clone()), id.is_empty()) {
            out.insert(Reference::new(d.kind, &d.to, id));
        }
    }
    if let Some(o) = body.as_object() {
        for (k, v) in o {
            let s = match &schema["properties"][k] {
                Value::Null => &schema["additionalProperties"],
                s => s,
            };
            in_fields(s, v, out);
        }
    }
    for v in body.as_array().into_iter().flatten() {
        in_fields(&schema["items"], v, out);
    }
    for s in schema["oneOf"].as_array().into_iter().flatten() {
        if crate::schema::validate(s, body).is_ok() {
            in_fields(s, body, out);
        }
    }
}

// ---- the record ---------------------------------------------------------------------------------

/// The kernel's Collection of edges.
pub(crate) const EDGES: &str = "_refs";

fn key(collection: &str, id: &str) -> String {
    format!("{collection}/{id}")
}
fn split(key: &str) -> (String, String) {
    let (c, id) = key.split_once('/').unwrap_or((key, ""));
    (c.into(), id.into())
}
fn every(r: &dyn DbRead, collection: &str, q: Query) -> Result<Vec<Doc>> {
    let mut out = vec![];
    let mut q = q.limit(500);
    loop {
        let p = r.query(collection, &q)?;
        out.extend(p.items);
        match p.next {
            Some(n) => q = q.offset(n),
            None => return Ok(out),
        }
    }
}

/// What a document points at.
pub(crate) fn from(r: &dyn DbRead, collection: &str, id: &str) -> Result<BTreeSet<Reference>> {
    Ok(
        every(r, EDGES, Query::new().eq("from", key(collection, id)))?
            .into_iter()
            .filter_map(|d| {
                let (to, id) = split(d.body["to"].as_str()?);
                let kind = serde_json::from_value(d.body["as"].clone()).ok()?;
                Some(Reference { to, id, kind })
            })
            .collect(),
    )
}
/// Who points at a document: Collection, id and how. Only for the kernel; a person is told how many at most.
pub(crate) fn to(
    r: &dyn DbRead,
    collection: &str,
    id: &str,
) -> Result<Vec<(String, String, RefKind)>> {
    Ok(every(r, EDGES, Query::new().eq("to", key(collection, id)))?
        .into_iter()
        .filter_map(|d| {
            let (c, id) = split(d.body["from"].as_str()?);
            Some((c, id, serde_json::from_value(d.body["as"].clone()).ok()?))
        })
        .collect())
}
/// Record that a document points at exactly `now_at`.
pub(crate) fn set(
    w: &mut dyn DbWrite,
    collection: &str,
    id: &str,
    now_at: &BTreeSet<Reference>,
    now: Millis,
) -> Result<()> {
    let before = from(w, collection, id)?;
    let source = key(collection, id);
    let edge =
        |r: &Reference| crate::pipeline::hash_value(&json!([source, r.kind, key(&r.to, &r.id)]));
    for gone in before.difference(now_at) {
        w.delete(EDGES, &edge(gone), Expect::Any, now)?;
    }
    for new in now_at.difference(&before) {
        w.put(
            EDGES,
            &edge(new),
            "kernel",
            json!({"from": source, "from_in": collection, "to": key(&new.to, &new.id), "to_in": new.to, "as": new.kind}),
            Expect::Any,
            now,
        )?;
    }
    Ok(())
}

/// How far the edges of one Collection can be trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Coverage {
    /// Every reference is declared and recorded.
    Complete,
    /// The plugin never said that it declared them all.
    NotStated,
    /// The record is being made, or its making was interrupted.
    Rebuilding,
}
fn coverage_key(collection: &str) -> String {
    format!("refs:{collection}")
}
pub(crate) fn coverage(r: &dyn DbRead, collection: &str) -> Result<Coverage> {
    let d = r
        .get("_meta", &coverage_key(collection))?
        .filter(|d| !d.deleted);
    Ok(match d {
        Some(d) if d.body["complete"] != true => Coverage::Rebuilding,
        Some(d) if d.body["stated"] == true => Coverage::Complete,
        _ => Coverage::NotStated,
    })
}

impl Inner {
    /// What the schema of a Collection says about its information, whoever owns it.
    pub(crate) fn information(&self, collection: &str) -> Option<(&str, &Information)> {
        self.plan.active.iter().find_map(|(id, a)| {
            a.manifest
                .data
                .information
                .get(collection)
                .map(|i| (id.as_str(), i))
        })
    }
    /// The references in one body, read from its fields and by its plugin.
    pub(crate) fn references_in(
        &self,
        collection: &str,
        body: &Value,
    ) -> Result<BTreeSet<Reference>> {
        let mut out = BTreeSet::new();
        let Some((owner, info)) = self.information(collection).filter(|(_, i)| i.points()) else {
            return Ok(out);
        };
        let a = &self.plan.active[owner];
        if let Some(schema) = a.manifest.data.schemas.get(collection) {
            in_fields(schema, body, &mut out);
        }
        if let Some(e) = &info.extracts {
            for r in a.plugin.references(collection, body) {
                if !e.refs.iter().any(|d| d.to == r.to && d.kind == r.kind) {
                    return Err(Error::internal(format!(
                        "{owner} read a reference to {} out of {collection} that its `x-extracts` does not declare",
                        r.to
                    )));
                }
                out.insert(r);
            }
        }
        Ok(out)
    }

    /// May this Identity reach a document: it is there, and whoever answers for it says so. Nobody answering means no.
    pub(crate) fn reaches(
        &self,
        r: &dyn DbRead,
        who: &crate::ports::Identity,
        collection: &str,
        id: &str,
    ) -> Result<bool> {
        let Some(d) = r.get(collection, id)?.filter(|d| !d.deleted) else {
            return Ok(false);
        };
        let Some((owner, info)) = self.information(collection) else {
            return Ok(false);
        };
        if self.plan.active[owner]
            .manifest
            .data
            .per_subject
            .contains(collection)
        {
            return Ok(d.body["_subject"] == who.subject.as_str());
        }
        match &info.resource {
            Some(kind) => Ok(self.grant_for(r, who, kind, id)?.is_some()),
            None => Ok(false),
        }
    }

    /// Bring the edges of a plugin's Collections in line with what it declares now. Marked unfinished until it is done, so a start
    /// that stops half-way begins again and nothing is cleaned up on half a record.
    pub(crate) fn record_references(
        &self,
        plugin: &str,
        a: &crate::resolver::ActivePlugin,
    ) -> Result<()> {
        use crate::upgrade::BATCH;
        for ix in ["from", "to", "from_in", "to_in"] {
            self.db.ensure_index(&IndexSpec::on(EDGES, ix))?;
        }
        for (c, info) in &a.manifest.data.information {
            let read_as = crate::pipeline::hash_value(&json!([
                a.manifest.data.version,
                info.fields,
                info.extracts
            ]));
            let mark = |tx: &mut Tx, complete: bool| {
                let now = tx.now();
                let body = json!({"as": read_as, "complete": complete, "stated": info.complete});
                let w = tx.wr()?;
                let same = w
                    .get("_meta", &coverage_key(c))?
                    .is_some_and(|d| !d.deleted && d.body == body);
                if !same {
                    w.put("_meta", &coverage_key(c), "kernel", body, Expect::Any, now)?;
                }
                Ok(())
            };
            let mut known = false;
            self.db.read(&mut |r| {
                known = r.get("_meta", &coverage_key(c))?.is_some_and(|d| {
                    !d.deleted && d.body["as"] == read_as.as_str() && d.body["complete"] == true
                });
                Ok(())
            })?;
            if known {
                self.run_kernel(plugin, &mut |tx| mark(tx, true))?;
                continue;
            }
            self.run_kernel(plugin, &mut |tx| mark(tx, false))?;
            self.forget_references(plugin, c)?;
            let mut after = String::new();
            while info.points() {
                let mut batch: Vec<Doc> = vec![];
                self.db.read(&mut |r| {
                    batch = r
                        .scan(c, &after, BATCH)?
                        .into_iter()
                        .take_while(|d| &d.collection == c)
                        .collect();
                    Ok(())
                })?;
                let Some(last) = batch.last().map(|d| d.id.clone()) else {
                    break;
                };
                self.run_kernel(plugin, &mut |tx| {
                    let now = tx.now();
                    for d in batch.iter().filter(|d| !d.deleted) {
                        let refs = self.references_in(c, &d.body)?;
                        set(tx.wr()?, c, &d.id, &refs, now)?;
                    }
                    Ok(())
                })?;
                after = last;
            }
            self.run_kernel(plugin, &mut |tx| mark(tx, true))?;
        }
        Ok(())
    }

    /// Drop every edge that starts in a Collection.
    pub(crate) fn forget_references(&self, plugin: &str, collection: &str) -> Result<()> {
        loop {
            let mut left = 0;
            self.run_kernel(plugin, &mut |tx| {
                let now = tx.now();
                let w = tx.wr()?;
                let p = w.query(EDGES, &Query::new().eq("from_in", collection).limit(500))?;
                left = p.items.len();
                for d in p.items {
                    w.delete(EDGES, &d.id, Expect::Any, now)?;
                }
                Ok(())
            })?;
            if left == 0 {
                return Ok(());
            }
        }
    }

    /// A Collection has a new name: what pointed at it follows.
    pub(crate) fn retarget_references(&self, plugin: &str, old: &str, new: &str) -> Result<()> {
        loop {
            let mut left = 0;
            self.run_kernel(plugin, &mut |tx| {
                let now = tx.now();
                let w = tx.wr()?;
                let p = w.query(EDGES, &Query::new().eq("to_in", old).limit(200))?;
                left = p.items.len();
                for d in p.items {
                    let (from_in, from_id) = split(d.body["from"].as_str().unwrap_or(""));
                    let (_, id) = split(d.body["to"].as_str().unwrap_or(""));
                    let mut all = from(w, &from_in, &from_id)?;
                    if let Ok(kind) = serde_json::from_value(d.body["as"].clone()) {
                        all.remove(&Reference::new(kind, old, &id));
                        all.insert(Reference::new(kind, new, &id));
                    }
                    set(w, &from_in, &from_id, &all, now)?;
                }
                Ok(())
            })?;
            if left == 0 {
                return Ok(());
            }
        }
    }
}

/// The error for a target the caller cannot reach; the same whether it is missing or hidden.
pub(crate) fn out_of_reach(collection: &str) -> Error {
    Error::new(
        Category::NotFound,
        "kernel.reference_missing",
        format!("a document of {collection} this one points at does not exist"),
    )
    .with_reason("kernel.reference_missing")
}
