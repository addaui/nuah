// SPDX-License-Identifier: Apache-2.0
//! `verify.yaml` (doctrine BUILD-04, TEST-01; ADR 0267): what must hold, written before and apart from the code. A step says who calls what
//! and which result is expected; `forbidden` holds what must not have happened. Nothing in it is read by the runtime.

use nuah_kernel::Category;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const FORMAT: u32 = 1;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Suite {
    pub verify: u32,
    pub name: String,
    /// Short name -> folder of a plugin package, beside this file.
    #[serde(default)]
    pub packages: BTreeMap<String, PathBuf>,
    /// Made-up people and their Roles. No real person is ever named here.
    #[serde(default)]
    pub people: BTreeMap<String, Vec<String>>,
    pub compositions: BTreeMap<String, Composition>,
    pub scenarios: Vec<Scenario>,
    /// What services outside answer in a simulation. Nothing else is answered.
    #[serde(default)]
    pub outside: Vec<Answer>,
    /// The digest of the file, and where its relative paths start.
    #[serde(skip)]
    pub digest: String,
    #[serde(skip)]
    pub dir: PathBuf,
}

/// One answer of a service outside, instead of the service.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    pub method: String,
    pub url: String,
    pub is: Origin,
    /// Who looked at it and when, or what it was cleaned of. It is part of the evidence.
    pub reviewed: String,
    pub status: u16,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: Value,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// Somebody wrote what the service would say.
    Fake,
    /// The service said it once, and what was private was taken out.
    Replay,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Composition {
    pub packages: Vec<String>,
    pub grants: BTreeMap<String, Vec<String>>,
    pub settings: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub id: String,
    /// The doctrine rule or requirement it is about.
    pub rule: String,
    pub promise: String,
    #[serde(rename = "in")]
    pub composition: String,
    /// Guarantees without which it says nothing about a Host.
    #[serde(default)]
    pub needs: Vec<String>,
    /// Its result does not decide the whole.
    #[serde(default)]
    pub optional: bool,
    /// Why it is left out for now.
    #[serde(default)]
    pub skip: Option<String>,
    #[serde(default)]
    pub steps: Vec<Step>,
    /// Looked at afterwards: what the steps must not have done.
    #[serde(default)]
    pub forbidden: Vec<Step>,
    /// The composition must be refused before anything starts.
    #[serde(default)]
    pub refused_start: Option<RefusedStart>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RefusedStart {
    #[serde(default)]
    pub code: Option<String>,
    #[serde(default)]
    pub plugin: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// One of `people`; nobody when it is left out.
    #[serde(default, rename = "as")]
    pub who: Option<String>,
    pub call: String,
    #[serde(default)]
    pub input: Option<Value>,
    /// The caller's key for doing it once.
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub contract: Option<String>,
    pub expect: Expect,
    /// Name -> pointer into the output, for `{"$kept": name}` in later steps.
    #[serde(default)]
    pub keep: BTreeMap<String, String>,
    /// Ask again until it is as expected, for this long: for what happens a moment later.
    #[serde(default)]
    pub within_ms: Option<u64>,
    /// An answer after this many milliseconds is too late.
    #[serde(default)]
    pub at_most_ms: Option<u64>,
}

/// Exactly one of `output`, `has` and `refused`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    /// Exactly this.
    #[serde(default, deserialize_with = "given")]
    pub output: Option<Value>,
    /// At least these fields.
    #[serde(default)]
    pub has: Option<Map<String, Value>>,
    #[serde(default)]
    pub refused: Option<Category>,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub replayed: Option<bool>,
}
fn given<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(d).map(Some)
}

impl Suite {
    pub fn read(file: &Path) -> Result<Suite, String> {
        let text = std::fs::read_to_string(file).map_err(|e| format!("{}: {e}", file.display()))?;
        let dir = file.parent().unwrap_or(Path::new("."));
        Suite::parse(&file.to_string_lossy(), &text, dir)
    }
    pub fn parse(file: &str, text: &str, dir: &Path) -> Result<Suite, String> {
        let (v, _) = nuah_author::source::parse(file, text)?;
        let mut s: Suite = serde_json::from_value(v.clone()).map_err(|e| format!("{file}: {e}"))?;
        s.digest = nuah_kernel::lock::digest(&v);
        s.dir = dir.into();
        match s.wrong() {
            Some(w) => Err(format!("{file}: {w}")),
            None => Ok(s),
        }
    }

    /// Why it could not show what it says, if it could not.
    fn wrong(&self) -> Option<String> {
        if self.verify != FORMAT {
            return Some(format!(
                "it has format {}, and this reads format {FORMAT}",
                self.verify
            ));
        }
        if self.scenarios.is_empty() {
            return Some("there is no scenario".into());
        }
        if let Some(a) = self.outside.iter().find(|a| a.reviewed.trim().is_empty()) {
            return Some(format!("nobody reviewed what {} answers", a.url));
        }
        let missing = self
            .compositions
            .values()
            .flat_map(|c| &c.packages)
            .find(|p| !self.packages.contains_key(*p));
        if let Some(p) = missing {
            return Some(format!("there is no package {p}"));
        }
        let mut ids = BTreeSet::new();
        for s in &self.scenarios {
            let at = |w: String| Some(format!("scenario {}: {w}", s.id));
            if !ids.insert(&s.id) {
                return at("it is there twice".into());
            }
            if !self.compositions.contains_key(&s.composition) {
                return at(format!("there is no composition {}", s.composition));
            }
            if s.refused_start.is_some() == !s.steps.is_empty() {
                return at(
                    "it shows nothing: it needs steps or `refused_start`, and not both".into(),
                );
            }
            let mut kept = BTreeSet::new();
            for st in s.steps.iter().chain(&s.forbidden) {
                if let Some(who) = st.who.as_ref().filter(|w| !self.people.contains_key(*w)) {
                    return at(format!("{who} is not among the people"));
                }
                let e = &st.expect;
                let said = [e.output.is_some(), e.has.is_some(), e.refused.is_some()];
                if said.iter().filter(|s| **s).count() != 1
                    || (e.reason.is_some() && e.refused.is_none())
                {
                    return at(format!(
                        "{}: expect takes one of output, has and refused",
                        st.call
                    ));
                }
                let mut asked = vec![];
                for v in st
                    .input
                    .iter()
                    .chain(&e.output)
                    .chain(e.has.iter().flat_map(|m| m.values()))
                {
                    wanted(v, &mut asked);
                }
                if let Some(n) = asked.into_iter().find(|n| !kept.contains(n)) {
                    return at(format!("{}: nothing was kept as {n} before", st.call));
                }
                kept.extend(st.keep.keys().cloned());
            }
        }
        None
    }
}

fn kept_name(v: &Value) -> Option<&str> {
    let o = v.as_object().filter(|o| o.len() == 1)?;
    o.get("$kept")?.as_str()
}
fn wanted(v: &Value, out: &mut Vec<String>) {
    if let Some(n) = kept_name(v) {
        return out.push(n.into());
    }
    match v {
        Value::Object(o) => o.values().for_each(|v| wanted(v, out)),
        Value::Array(a) => a.iter().for_each(|v| wanted(v, out)),
        _ => {}
    }
}
/// `v` with everything that was kept in its place.
pub(crate) fn filled(v: &Value, kept: &BTreeMap<String, Value>) -> Value {
    if let Some(n) = kept_name(v) {
        return kept.get(n).cloned().unwrap_or(Value::Null);
    }
    match v {
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, v)| (k.clone(), filled(v, kept)))
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(|v| filled(v, kept)).collect()),
        v => v.clone(),
    }
}
