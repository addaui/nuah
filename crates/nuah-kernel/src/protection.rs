// SPDX-License-Identifier: Apache-2.0
//! Mandatory protections (doctrine EXT-03, ADR 0337): the operator says which Operations must not run without a guard, and which
//! plugins may be that guard. The requirement belongs to the instance, not to the guard. It is recorded in the database too, so a guard
//! that is switched off, a restart or an older Profile leaves it standing, and the work it guards stops until an accepted guard runs.

use crate::db::Expect;
use crate::error::Result;
use crate::manifest::Stage;
use crate::resolver::{hook_names, Plan, Problem};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

/// One requirement, by its name in the Profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Protection {
    /// Raised with every change. Of the Profile's entry and the recorded one, the higher revision holds.
    pub revision: u32,
    /// The Operations that must not run unguarded: a name, `notes.*` or `*`.
    pub operations: Vec<String>,
    pub stage: Stage,
    /// The plugins accepted as the guard. One of them must have a Hook there that can stop the work.
    pub providers: Vec<String>,
    /// Ends the protection. Leaving the entry out does not.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retired: bool,
}

/// An Operation that does not run, because no accepted guard does.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Suspended {
    pub protection: String,
    pub operation: String,
    pub providers: Vec<String>,
}

pub type Protections = BTreeMap<String, Protection>;

pub(crate) fn check(all: &Protections, ps: &mut Vec<Problem>) {
    for (name, p) in all {
        if p.operations.is_empty() || p.providers.is_empty() || p.revision == 0 {
            ps.push(refused(
                "bad_protection",
                name,
                "needs a revision from 1, at least one operation and at least one provider",
            ));
        }
    }
}

fn refused(code: &str, name: &str, message: &str) -> Problem {
    Problem {
        code: code.into(),
        plugins: vec![],
        message: format!("the protection {name} {message}"),
        details: json!({ "protection": name }),
    }
}

/// What holds: for each name the entry with the higher revision.
pub(crate) fn merge(
    recorded: Protections,
    profile: &Protections,
) -> std::result::Result<Protections, Vec<Problem>> {
    let (mut out, mut ps) = (recorded, vec![]);
    for (name, new) in profile {
        match out.get(name) {
            Some(old) if old.revision == new.revision && old != new => {
                ps.push(refused(
                    "protection_changed",
                    name,
                    "is not what was recorded; raise its revision to change it",
                ));
            }
            Some(old) if old.revision >= new.revision => {}
            _ => {
                out.insert(name.clone(), new.clone());
            }
        }
    }
    if ps.is_empty() {
        Ok(out)
    } else {
        Err(ps)
    }
}

pub(crate) fn suspended(plan: &Plan, all: &Protections) -> Vec<Suspended> {
    let mut out = vec![];
    for (name, p) in all.iter().filter(|(_, p)| !p.retired) {
        for op in plan
            .ops
            .keys()
            .filter(|op| p.operations.iter().any(|on| hook_names(on, op)))
        {
            let guarded = plan.hooks.iter().any(|h| {
                h.stage == p.stage
                    && p.providers.contains(&h.plugin)
                    && h.targets
                        .get(op)
                        .is_some_and(|a| a.as_ref().is_none_or(|a| a.veto))
            });
            if !guarded {
                out.push(Suspended {
                    protection: name.clone(),
                    operation: op.clone(),
                    providers: p.providers.clone(),
                });
            }
        }
    }
    out
}

const KEY: &str = "protections";

pub(crate) fn recorded(db: &dyn crate::db::Db) -> Result<Protections> {
    let mut out = Protections::new();
    db.read(&mut |r| {
        if let Some(d) = r.get("_meta", KEY)?.filter(|d| !d.deleted) {
            // an entry this release cannot read must not pass for no protection
            out = serde_json::from_value(d.body).map_err(|e| {
                crate::error::Error::internal(format!(
                    "the recorded protections cannot be read: {e}"
                ))
            })?;
        }
        Ok(())
    })?;
    Ok(out)
}

pub(crate) fn record(db: &dyn crate::db::Db, all: &Protections, now: i64) -> Result<()> {
    let body: Value = json!(all);
    db.write(&mut |w| {
        w.put("_meta", KEY, "kernel", body.clone(), Expect::Any, now)?;
        Ok(())
    })
    .map(|_| ())
}
