// SPDX-License-Identifier: Apache-2.0
//! What a database that was read back from a backup shows (doctrine ADMIN-04; ADR 0361, 0363). Each thing is said apart: that the program
//! starts on it proves nothing about what people had in it, and what could not be checked is never called good.

use crate::cleanup::meta_with;
use crate::core::Inner;
use crate::db::*;
use crate::error::Result;
use crate::references::{coverage, Coverage, EDGES};
use crate::upgrade::{is_per_subject, strict, SchemaFile};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Proof {
    Proved,
    Failed,
    NotTested,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// `ownership`, `documents` or `references` here; the Host adds `file`, `secrets` and `start`.
    pub of: String,
    pub is: Proof,
    pub why: String,
}
impl Finding {
    pub fn new(of: &str, is: Proof, why: impl Into<String>) -> Self {
        Finding {
            of: of.into(),
            is,
            why: why.into(),
        }
    }
}

/// `3 in a.b, 1 in c.d`.
fn told(counts: &BTreeMap<String, u64>) -> String {
    counts
        .iter()
        .map(|(c, n)| format!("{n} in {c}"))
        .collect::<Vec<_>>()
        .join(", ")
}
fn listed(names: &BTreeSet<String>) -> String {
    names.iter().cloned().collect::<Vec<_>>().join(", ")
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
pub fn inspect(db: &dyn Db) -> Result<Vec<Finding>> {
    let mut out = vec![];
    db.read(&mut |r| {
        out = look(r)?;
        Ok(())
    })?;
    Ok(out)
}

fn look(r: &dyn DbRead) -> Result<Vec<Finding>> {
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
    let half_done: BTreeSet<String> = meta_with(r, "upgrade:")?
        .into_iter()
        .map(|(p, _)| p)
        .collect();

    let (mut stray, mut misfit, mut total) = (BTreeMap::new(), BTreeMap::new(), 0u64);
    let (mut unread, mut why) = (BTreeSet::new(), String::new());
    let (mut absent, mut lost_sources) = (BTreeMap::new(), BTreeMap::new());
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
                    *lost_sources.entry(place(from)).or_insert(0) += 1;
                } else if d.body["as"] == "retains" && !there(to)? {
                    *absent.entry(place(to)).or_insert(0) += 1;
                }
            }
            if d.collection.starts_with('_') {
                continue;
            }
            total += 1;
            if owners.get(&d.collection) != Some(&d.owner) {
                *stray.entry(d.collection.clone()).or_insert(0) += 1;
            }
            let Some((schema, per_subject)) = schemas.get(&d.collection) else {
                unread.insert(d.collection.clone());
                continue;
            };
            let mut body = d.body.clone();
            if *per_subject {
                if let Some(o) = body.as_object_mut() {
                    o.remove("_subject");
                }
            }
            if let Err(e) = crate::schema::validate(schema, &body) {
                if why.is_empty() {
                    why = format!(" (first: {}: {})", d.collection, e.message);
                }
                *misfit.entry(d.collection.clone()).or_insert(0) += 1;
            }
        }
    }

    let ownership = match stray.is_empty() {
        true => Finding::new(
            "ownership",
            Proof::Proved,
            "Every document belongs to the plugin that keeps its collection.",
        ),
        false => Finding::new(
            "ownership",
            Proof::Failed,
            format!(
                "Documents whose collection is not recorded as their plugin's: {}.",
                told(&stray)
            ),
        ),
    };
    let documents = if !misfit.is_empty() {
        Finding::new(
            "documents",
            Proof::Failed,
            format!(
                "Documents that do not fit the schema they were stored under: {}{why}.",
                told(&misfit)
            ),
        )
    } else if !half_done.is_empty() {
        Finding::new(
            "documents",
            Proof::NotTested,
            format!(
                "The backup was taken in the middle of bringing the data of {} up to date.",
                listed(&half_done)
            ),
        )
    } else if !unread.is_empty() {
        Finding::new(
            "documents",
            Proof::NotTested,
            format!("No schema is stored for {}.", listed(&unread)),
        )
    } else {
        Finding::new(
            "documents",
            Proof::Proved,
            format!("All {total} documents fit the schema they were stored under."),
        )
    };
    let mut unstated = BTreeSet::new();
    for c in owners.keys() {
        if coverage(r, c)? != Coverage::Complete {
            unstated.insert(c.clone());
        }
    }
    let references = if !absent.is_empty() || !lost_sources.is_empty() {
        let mut parts = vec![];
        if !absent.is_empty() {
            parts.push(format!(
                "Documents that others need are missing: {}.",
                told(&absent)
            ));
        }
        if !lost_sources.is_empty() {
            parts.push(format!(
                "Documents that pointed at others are missing: {}.",
                told(&lost_sources)
            ));
        }
        Finding::new("references", Proof::Failed, parts.join(" "))
    } else if !unstated.is_empty() {
        Finding::new("references", Proof::NotTested, format!("Nothing recorded is missing, but it was never stated that all references are declared for {}.", listed(&unstated)))
    } else {
        Finding::new(
            "references",
            Proof::Proved,
            "Everything a document needs is there.",
        )
    };
    Ok(vec![ownership, documents, references])
}

/// Can the secrets that people stored be opened with the key this instance has now? Their values go nowhere.
pub(crate) fn secrets(inner: &Inner) -> Result<Finding> {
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
    Ok(match (sealed.len(), shut) {
        (0, _) => Finding::new("secrets", Proof::Proved, "Nobody has stored a secret."),
        (n, 0) => Finding::new("secrets", Proof::Proved, format!("All {n} stored secrets open with the key this instance has now. The key is not in the backup: keep it too.")),
        (n, s) => Finding::new("secrets", Proof::Failed, format!("{s} of {n} stored secrets do not open with the key this instance has now. People would have to give them again.")),
    })
}
