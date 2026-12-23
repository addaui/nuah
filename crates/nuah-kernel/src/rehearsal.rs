// SPDX-License-Identifier: Apache-2.0
//! What is stored, as the database itself says it (doctrine ADMIN-04; ADR 0361, 0363): facts and counts. What they prove about a backup
//! is said by the Host.

use crate::cleanup::meta_with;
use crate::core::Inner;
use crate::db::*;
use crate::error::Result;
use crate::references::{coverage, Coverage, EDGES};
use crate::upgrade::{is_per_subject, strict, SchemaFile};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// What was found by reading everything. The counts are by collection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stored {
    pub documents: u64,
    /// Documents whose collection is not recorded as their plugin's.
    pub stray: BTreeMap<String, u64>,
    /// Documents that do not fit the schema they were stored under, and the first of them: its collection, and why.
    pub misfit: BTreeMap<String, u64>,
    pub first_misfit: Option<(String, String)>,
    /// Plugins whose data was being brought up to date.
    pub half_done: BTreeSet<String>,
    /// Collections with documents and no stored schema.
    pub unread: BTreeSet<String>,
    /// Documents that others need and that are not there.
    pub missing: BTreeMap<String, u64>,
    /// Documents that pointed at others and are not there.
    pub lost_sources: BTreeMap<String, u64>,
    /// Collections of which nobody stated that every reference is declared.
    pub unstated: BTreeSet<String>,
}
/// The secrets people stored: how many, and how many of them do not open with the key this instance has now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoredSecrets {
    pub all: u64,
    pub shut: u64,
}

const DATASET: &str = "dataset";

/// The name this database was given, `None` before a Host gave it one. A database put back from a backup has the name of the one that was
/// backed up; another database in the same place has another name.
pub fn dataset(db: &dyn Db) -> Result<Option<String>> {
    let mut out = None;
    db.read(&mut |r| {
        out = r
            .get("_meta", DATASET)?
            .filter(|d| !d.deleted)
            .and_then(|d| d.body["id"].as_str().map(String::from));
        Ok(())
    })?;
    Ok(out)
}
/// Answer the name of this database, and call it `new` when it has none.
pub(crate) fn name_dataset(db: &dyn Db, new: &str, now: i64) -> Result<String> {
    if let Some(known) = dataset(db)? {
        return Ok(known);
    }
    db.write(&mut |w| {
        w.put(
            "_meta",
            DATASET,
            "kernel",
            serde_json::json!({ "id": new }),
            Expect::Absent,
            now,
        )?;
        Ok(())
    })?;
    Ok(new.into())
}

/// Look through everything stored. Reads only, and only what the database itself says: no plugin is asked.
pub fn inspect(db: &dyn Db) -> Result<Stored> {
    let mut out = Stored::default();
    db.read(&mut |r| {
        out = look(r)?;
        Ok(())
    })?;
    Ok(out)
}

fn look(r: &dyn DbRead) -> Result<Stored> {
    let owners: BTreeMap<String, String> = meta_with(r, "collection:")?
        .into_iter()
        .filter_map(|(c, b)| Some((c, b["owner"].as_str()?.to_string())))
        .collect();
    let mut schemas: BTreeMap<String, (Value, bool)> = BTreeMap::new();
    for (_, b) in meta_with(r, "schema:")? {
        if let Ok(f) = SchemaFile::parse(&b["file"]) {
            for (c, s) in &f.collections {
                schemas.insert(c.clone(), (strict(s), is_per_subject(s)));
            }
        }
    }
    let mut out = Stored {
        half_done: meta_with(r, "upgrade:")?
            .into_iter()
            .map(|(p, _)| p)
            .collect(),
        ..Default::default()
    };
    let there = |key: &str| -> Result<bool> {
        let (c, id) = key.split_once('/').unwrap_or((key, ""));
        Ok(r.get(c, id)?.is_some_and(|d| !d.deleted))
    };
    let place = |key: &str| key.split('/').next().unwrap_or("").to_string();
    let (mut c, mut i) = (String::new(), String::new());
    loop {
        let page = r.scan(&c, &i, 500)?;
        let Some(last) = page.last() else { break };
        (c, i) = (last.collection.clone(), last.id.clone());
        for d in page.iter().filter(|d| !d.deleted) {
            if d.collection == EDGES {
                let (from, to) = (
                    d.body["from"].as_str().unwrap_or(""),
                    d.body["to"].as_str().unwrap_or(""),
                );
                if !there(from)? {
                    *out.lost_sources.entry(place(from)).or_insert(0) += 1;
                } else if d.body["as"] == "retains" && !there(to)? {
                    *out.missing.entry(place(to)).or_insert(0) += 1;
                }
            }
            if d.collection.starts_with('_') {
                continue;
            }
            out.documents += 1;
            if owners.get(&d.collection) != Some(&d.owner) {
                *out.stray.entry(d.collection.clone()).or_insert(0) += 1;
            }
            let Some((schema, per_subject)) = schemas.get(&d.collection) else {
                out.unread.insert(d.collection.clone());
                continue;
            };
            let mut body = d.body.clone();
            if *per_subject {
                if let Some(o) = body.as_object_mut() {
                    o.remove("_subject");
                }
            }
            if let Err(e) = crate::schema::validate(schema, &body) {
                out.first_misfit
                    .get_or_insert_with(|| (d.collection.clone(), e.message));
                *out.misfit.entry(d.collection.clone()).or_insert(0) += 1;
            }
        }
    }

    for c in owners.keys() {
        if coverage(r, c)? != Coverage::Complete {
            out.unstated.insert(c.clone());
        }
    }
    Ok(out)
}

/// Can the secrets that people stored be opened with the key this instance has now? Their values go nowhere.
pub(crate) fn secrets(inner: &Inner) -> Result<StoredSecrets> {
    let mut sealed: Vec<(String, String)> = vec![];
    inner.db.read(&mut |r| {
        sealed.clear();
        let mut after = String::new();
        loop {
            let page = r.scan(crate::plugin::SECRETS, &after, 500)?;
            let Some(last) = page.last() else {
                return Ok(());
            };
            after = last.id.clone();
            let past = last.collection != crate::plugin::SECRETS;
            sealed.extend(
                page.into_iter()
                    .filter(|d| d.collection == crate::plugin::SECRETS && !d.deleted)
                    .map(|d| (d.id, d.body["sealed"].as_str().unwrap_or("").to_string())),
            );
            if past {
                return Ok(());
            }
        }
    })?;
    let shut = sealed
        .iter()
        .filter(|(id, s)| inner.vault.open(id, s).is_err())
        .count();
    Ok(StoredSecrets {
        all: sealed.len() as u64,
        shut: shut as u64,
    })
}
