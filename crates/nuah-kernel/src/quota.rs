// SPDX-License-Identifier: Apache-2.0
//! How many documents of a Collection may be in one state (doctrine RULE-03, ADR 0323). The Collection's schema says it once, in
//! `x-most`, and the Core counts in the transaction of every write that brings a document into that state: a new one, a changed one, a
//! restored one or an imported one. A plugin cannot forget it, and two writes cannot both take the last place.
//!
//! What is already there when a limit is lowered stays and can be changed; nothing enters until there is room again. A backup read back
//! into an empty database is not counted: it is what was there.

use crate::db::*;
use crate::error::{Category, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limit {
    /// What a refusal and the plugin call it.
    pub name: String,
    /// Each different value of these fields is counted by itself. In a Collection kept per person, each person is too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub per: Vec<String>,
    /// Only documents with exactly these values are counted; `null` means the field is missing or empty.
    #[serde(default, rename = "where", skip_serializing_if = "BTreeMap::is_empty")]
    pub state: BTreeMap<String, Value>,
    pub most: Most,
}

/// The number itself, or the plugin's setting that holds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Most {
    Number(u64),
    Setting(SettingOr),
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingOr {
    pub setting: String,
    /// Holds while the operator chose nothing.
    #[serde(rename = "else")]
    pub otherwise: u64,
}

/// The limits a Collection schema states.
pub(crate) fn of(schema: &Value) -> std::result::Result<Vec<Limit>, String> {
    let Some(v) = schema.get("x-most") else {
        return Ok(vec![]);
    };
    // read one by one, so a mistake is named instead of "did not match any variant"
    let mut all: Vec<Limit> = vec![];
    for one in v.as_array().ok_or("`x-most` is a list of limits")? {
        let limit: Limit =
            serde_json::from_value(one.clone()).map_err(|e| format!("`x-most`: {one}: {e}"))?;
        for f in limit.per.iter().chain(limit.state.keys()) {
            if schema["properties"].get(f).is_none() {
                return Err(format!(
                    "`x-most`: {} names the field {f}, which the Collection does not have",
                    limit.name
                ));
            }
        }
        if all.iter().any(|l| l.name == limit.name) {
            return Err(format!("`x-most` states {} twice", limit.name));
        }
        all.push(limit);
    }
    Ok(all)
}

impl Limit {
    fn covers(&self, body: &Value) -> bool {
        self.state.iter().all(|(f, v)| {
            matches(
                body,
                &Cond {
                    field: f.clone(),
                    op: Cmp::Eq,
                    value: v.clone(),
                },
            )
        })
    }
    fn number(&self, settings: Option<&Value>) -> Result<u64> {
        match &self.most {
            Most::Number(n) => Ok(*n),
            Most::Setting(s) => match settings.map(|v| &v[&s.setting]) {
                None | Some(Value::Null) => Ok(s.otherwise),
                Some(v) => v.as_u64().ok_or_else(|| {
                    Error::internal(format!(
                        "the setting {} is not a whole number, so the limit {} is not known",
                        s.setting, self.name
                    ))
                }),
            },
        }
    }
}

/// Refuse a write that brings a document into a state that is full. `body` is the document as it will be stored, `person` the reserved
/// field of a Collection kept per person.
pub(crate) fn check(
    db: &dyn DbRead,
    collection: &str,
    limits: &[Limit],
    before: Option<&Value>,
    body: &Value,
    person: Option<&str>,
    settings: Option<&Value>,
) -> Result<()> {
    for l in limits.iter().filter(|l| l.covers(body)) {
        let fields = || l.per.iter().map(String::as_str).chain(person);
        let same = |old: &Value| {
            fields()
                .all(|f| old.get(f).unwrap_or(&Value::Null) == body.get(f).unwrap_or(&Value::Null))
        };
        if before.is_some_and(|old| l.covers(old) && same(old)) {
            continue;
        }
        let eq = |f: &str, v: &Value| Cond {
            field: f.into(),
            op: Cmp::Eq,
            value: v.clone(),
        };
        let conds: Vec<Cond> = l
            .state
            .iter()
            .map(|(f, v)| eq(f, v))
            .chain(fields().map(|f| eq(f, body.get(f).unwrap_or(&Value::Null))))
            .collect();
        let most = l.number(settings)?;
        if db.count(collection, &conds)? >= most {
            return Err(Error::reason(
                Category::Conflict,
                "kernel.limit_reached",
                &format!("the limit {} is reached", l.name),
            )
            .with_params(json!({"limit": l.name, "most": most})));
        }
    }
    Ok(())
}
