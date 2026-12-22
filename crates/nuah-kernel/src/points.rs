// SPDX-License-Identifier: Apache-2.0
//! Asking an Extension point (doctrine EXT-01, EXT-03, RULE-03; ADR 0327, 0334, 0338, 0340, 0345): what its Providers may answer, how
//! several answers become one, and what happens when a Provider does not answer.
//!
//! The owner of the point states its purpose. The Core then checks every answer against it and combines them by rule: any rejection
//! rejects, needs add up, suggestions are joined, and two different changes to one field stop the work. Which plugin was installed first
//! never decides. A Provider that fails, is late or answers something else has not answered, which is not the same as agreeing.

use crate::error::{Category, Error, Result};
use crate::manifest::{CallPolicy, ExtensionPointDef, Manifest};
use crate::plugin::{OpFn, Tx};
use crate::resolver::{problem, Problem};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// What the answers of a point are for. Without one, answers are handed over as they come and only the point's `output` is checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Purpose {
    /// `{"pass": true}` or `{"reject": "<reason code>", "message": ".."}`. Passing grants nothing.
    Constraint,
    /// `{"needs": ["<name>", ..]}`: what else has to be there first.
    Requirement,
    /// A value of the point's `output`: something the asker decides with.
    Fact,
    /// `{"suggest": [..]}`, each of the point's `output`. Nobody has to follow it.
    Suggestion,
    /// `{"change": {..}}` of the point's `output`, which names every field that may change.
    Transformation,
    /// The chosen way of doing something.
    Strategy,
}
impl Purpose {
    /// Several Providers answer together.
    fn joins(self) -> bool {
        !matches!(self, Purpose::Fact | Purpose::Strategy)
    }
    /// Going on without an answer would let through what the point is there to stop.
    fn strict(self) -> bool {
        matches!(self, Purpose::Constraint | Purpose::Requirement)
    }
}

/// What happens when a Provider fails, is late or answers something the point does not allow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnFailure {
    /// The asker is refused, and what it did is undone unless it handles that.
    Stop,
    /// The work goes on; the answer says who failed.
    Report,
    /// The work goes on; only the log says it.
    Skip,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PointLimits {
    /// Milliseconds one Provider may take.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ms: Option<u64>,
    /// How many suggestions are kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub most: Option<usize>,
}
impl PointLimits {
    pub(crate) fn is_none(&self) -> bool {
        *self == PointLimits::default()
    }
}

/// The operator's word about a point, under `points` in the Profile.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PointChoice {
    /// One of the modes its owner allows.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_failure: Option<OnFailure>,
    /// Plugins that must be among the Providers; while one is not running, whoever asks the point is refused.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub needs: Vec<String>,
}

impl ExtensionPointDef {
    /// What holds when the operator chose nothing.
    pub fn failure(&self) -> OnFailure {
        self.on_failure
            .unwrap_or(match (self.purpose, self.policy) {
                (Some(Purpose::Suggestion), _) => OnFailure::Report,
                (Some(_), _) | (None, CallPolicy::Single) => OnFailure::Stop,
                (None, CallPolicy::First) => OnFailure::Skip,
                (None, CallPolicy::Many) => OnFailure::Report,
            })
    }
}

/// Problems in what the enabled plugins and the Profile say about points.
pub(crate) fn check(
    enabled: &BTreeMap<String, Manifest>,
    choices: &BTreeMap<String, PointChoice>,
    ps: &mut Vec<Problem>,
) {
    let mut known = BTreeMap::new();
    for (id, m) in enabled {
        for (name, d) in &m.defines.extension_points {
            known.insert(name, d);
            let mut bad = |what: &str| {
                ps.push(problem("bad_point", &[id], format!("{id}: {name} {what}")));
            };
            if d.limits.ms == Some(0) || d.limits.most == Some(0) {
                bad("leaves its providers nothing");
            }
            let Some(purpose) = d.purpose else { continue };
            if purpose.joins() != (d.policy == CallPolicy::Many) {
                bad(if purpose.joins() {
                    "joins the answers of all its providers, so its policy is `many`"
                } else {
                    "takes one answer, so its policy is `single` or `first`"
                });
            }
            if purpose.strict()
                && d.may
                    .iter()
                    .chain(&d.on_failure)
                    .any(|f| *f != OnFailure::Stop)
            {
                bad("checks something, so work never goes on when a provider fails");
            }
            if purpose == Purpose::Transformation && !d.output["properties"].is_object() {
                bad("changes something, so its `output` names the fields that may change");
            }
        }
    }
    for (name, c) in choices {
        let Some(d) = known.get(name) else {
            ps.push(problem(
                "unknown_point",
                &[],
                format!("the profile chooses for {name}, which no enabled plugin defines"),
            ));
            continue;
        };
        if c.on_failure
            .is_some_and(|f| f != d.failure() && !d.may.contains(&f))
        {
            ps.push(problem(
                "failure_not_allowed",
                &[],
                format!("the profile says what happens when a provider of {name} fails; the plugin that defines it does not allow that"),
            ));
        }
    }
}

fn failed(point: &str, provider: &str) -> Error {
    Error::reason(
        Category::Internal,
        "kernel.provider_failed",
        &format!("{point} could not be answered"),
    )
    .with_params(json!({"point": point, "provider": provider}))
}

/// Is this an answer the point allows?
fn valid(d: &ExtensionPointDef, v: &Value) -> std::result::Result<(), String> {
    let shape = |s: &Value, v: &Value| crate::schema::validate(s, v).map_err(|e| e.message);
    let only = |k: &str, inner: Value| json!({"type": "object", "additionalProperties": false, "required": [k], "properties": {k: inner}});
    let names = json!({"type": "string", "minLength": 1, "maxLength": 200});
    match d.purpose {
        Some(Purpose::Constraint) => {
            if *v == json!({"pass": true}) {
                return Ok(());
            }
            let mut s = only("reject", names);
            s["properties"]["message"] = json!({"type": "string", "maxLength": 1000});
            shape(&s, v)
        }
        Some(Purpose::Requirement) => {
            shape(&only("needs", json!({"type": "array", "items": names})), v)
        }
        Some(Purpose::Suggestion) => {
            shape(&only("suggest", json!({"type": "array"})), v)?;
            let all = v["suggest"].as_array().into_iter().flatten();
            for one in all.filter(|_| !d.output.is_null()) {
                shape(&d.output, one)?;
            }
            Ok(())
        }
        Some(Purpose::Transformation) => {
            shape(&only("change", json!({"type": "object"})), v)?;
            for (f, new) in v["change"].as_object().into_iter().flatten() {
                match d.output["properties"].get(f) {
                    None => return Err(format!("{f} may not be changed")),
                    Some(s) => shape(s, new)?,
                }
            }
            Ok(())
        }
        // from a point that tries several, null says "ask the next one"
        _ if d.output.is_null() || (v.is_null() && d.policy == CallPolicy::First) => Ok(()),
        _ => shape(&d.output, v),
    }
}

/// Make one answer out of several. The order of `all` is by priority and then by name, and matters only for what is shown first.
fn join(point: &str, d: &ExtensionPointDef, all: Vec<(String, Value)>) -> Result<Value> {
    Ok(match d.purpose {
        Some(Purpose::Constraint) => {
            let mut no: Vec<Value> = all
                .into_iter()
                .filter(|(_, v)| !v["reject"].is_null())
                .map(|(p, v)| {
                    let mut one = json!({"provider": p, "reason": v["reject"]});
                    if !v["message"].is_null() {
                        one["message"] = v["message"].clone();
                    }
                    one
                })
                .collect();
            no.sort_by_key(|v| (v["provider"].to_string(), v.to_string()));
            if !no.is_empty() {
                return Err(Error::reason(
                    Category::Conflict,
                    "kernel.rejected",
                    no.iter()
                        .find_map(|v| v["message"].as_str())
                        .unwrap_or("this is not allowed now"),
                )
                .with_params(json!({"point": point, "rejected": no})));
            }
            json!({"pass": true})
        }
        Some(Purpose::Requirement) => {
            let needs: BTreeSet<&str> = all
                .iter()
                .flat_map(|(_, v)| v["needs"].as_array().into_iter().flatten())
                .filter_map(Value::as_str)
                .collect();
            json!({ "needs": needs })
        }
        Some(Purpose::Suggestion) => {
            let mut out: Vec<&Value> = vec![];
            for one in all
                .iter()
                .flat_map(|(_, v)| v["suggest"].as_array().into_iter().flatten())
            {
                if out.len() < d.limits.most.unwrap_or(usize::MAX) && !out.contains(&one) {
                    out.push(one);
                }
            }
            json!({ "suggestions": out })
        }
        Some(Purpose::Transformation) => {
            let mut by: BTreeMap<String, (String, Value)> = BTreeMap::new();
            for (p, v) in all {
                for (f, new) in v["change"].as_object().into_iter().flatten() {
                    match by.get(f) {
                        Some((other, old)) if old != new => {
                            let mut two = [other.as_str(), p.as_str()];
                            two.sort_unstable();
                            return Err(Error::reason(
                                Category::Conflict,
                                "kernel.conflicting_changes",
                                &format!("two plugins want to change {f} to different values"),
                            )
                            .with_params(json!({"point": point, "field": f, "providers": two})));
                        }
                        _ => {
                            by.insert(f.clone(), (p.clone(), new.clone()));
                        }
                    }
                }
            }
            let change: Map<String, Value> = by.into_iter().map(|(f, (_, v))| (f, v)).collect();
            json!({ "change": change })
        }
        _ => Value::Null,
    })
}

impl Tx<'_> {
    /// Ask an Extension point this plugin requires, following what its owner and the operator said about it.
    pub fn extension_call(&mut self, point: &str, input: Value) -> Result<Value> {
        let allowed = self.inner.manifest(&self.plugin).is_some_and(|m| {
            m.requires.extension_points.iter().any(|p| {
                crate::manifest::point_requirement(p)
                    .map(|(n, _)| n)
                    .unwrap_or(p)
                    == point
            })
        });
        if !allowed {
            return Err(Error::internal(format!(
                "plugin {} did not declare it uses {point}",
                self.plugin
            )));
        }
        let def = self
            .inner
            .extension_def(point)
            .ok_or_else(|| Error::internal(format!("unknown extension point {point}")))?;
        crate::schema::validate(&def.input, &input)
            .map_err(|e| Error::internal(format!("{point}: {}", e.message)))?;
        if self.depth >= 8 {
            return Err(Error::internal(
                "extension points ask each other too deeply",
            ));
        }
        let providers = self.inner.providers_of(point);
        let choice = self.inner.plan.points.get(point);
        let there = |id: &String| providers.iter().any(|(p, _, _)| p == id);
        if let Some(gone) = choice.and_then(|c| c.needs.iter().find(|id| !there(id))) {
            return Err(Error::reason(
                Category::Unsupported,
                "kernel.protection_missing",
                &format!("{point} must be answered by {gone}, which is not running"),
            )
            .with_params(json!({"point": point, "provider": gone})));
        }
        let mode = choice
            .and_then(|c| c.on_failure)
            .unwrap_or_else(|| def.failure());
        let mut answers = vec![];
        let mut results = vec![];
        let mut lost = vec![];
        for (id, f, data) in providers {
            match self.ask_one(point, &def, &id, f, data, input.clone()) {
                Ok(v) if def.policy == CallPolicy::Many => {
                    if def.purpose.is_none() {
                        results.push(json!({"provider": id, "ok": true, "output": v}));
                    }
                    answers.push((id, v));
                }
                Ok(v) if v.is_null() && def.policy == CallPolicy::First => {}
                Ok(v) => return Ok(v),
                // the one chosen implementation speaks for itself
                Err(e) if def.policy == CallPolicy::Single => return Err(e),
                Err(e) => {
                    self.log(
                        crate::telemetry::Level::Warn,
                        "extension.failed",
                        json!({"point": point, "provider": id, "error": e.message}),
                    );
                    match mode {
                        OnFailure::Stop => return Err(failed(point, &id)),
                        OnFailure::Skip => {}
                        OnFailure::Report => {
                            results.push(json!({"provider": id, "ok": false, "error": e.message}));
                            lost.push(id);
                        }
                    }
                }
            }
        }
        if def.purpose.is_none() {
            return Ok(match def.policy {
                CallPolicy::Many => Value::Array(results),
                _ => Value::Null,
            });
        }
        let mut out = join(point, &def, answers)?;
        if !lost.is_empty() && out.is_object() {
            out["failed"] = json!(lost);
        }
        Ok(out)
    }

    /// One Provider, in a savepoint and a time of its own. What it wrote is undone unless its answer is one the point allows.
    fn ask_one(
        &mut self,
        point: &str,
        def: &ExtensionPointDef,
        id: &str,
        f: OpFn,
        data: Value,
        input: Value,
    ) -> Result<Value> {
        let caller = std::mem::replace(&mut self.plugin, id.into());
        let caller_data = std::mem::replace(&mut self.provide_data, data);
        self.depth += 1;
        let out = self.with_savepoint(|tx| {
            crate::budget::spend()?;
            let _own = crate::budget::open(crate::budget::Budget {
                ms: def.limits.ms,
                calls: None,
            });
            let v = f(tx, input)?;
            crate::budget::check()?;
            valid(def, &v).map_err(|e| {
                Error::internal(format!(
                    "{id} answered {point} with something it does not allow: {e}"
                ))
            })?;
            Ok(v)
        });
        self.depth -= 1;
        self.plugin = caller;
        self.provide_data = caller_data;
        out
    }
}
