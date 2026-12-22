// SPDX-License-Identifier: Apache-2.0
//! Decision tables (ADR 0325). Which case fits depends on what the cases say, never on which stands first, unless the table asks for
//! `match: first`. Two cases that both fit something, and something no case fits, are found while writing: a condition only changes its
//! answer at the values it names, so trying those, one value between each two and one beyond each end tries everything.

use crate::num::Num;
use crate::run::Val;
use crate::{Expr, Type};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Test {
    OneOf(Vec<Value>),
    Within {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gte: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        gt: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lte: Option<Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        lt: Option<Value>,
    },
}
impl Test {
    pub(crate) fn fits(&self, v: &Val, t: &Type) -> bool {
        let read = |o: &Value| Val::read(o, t);
        match self {
            Test::OneOf(all) => all.iter().any(|o| read(o).as_ref() == Some(v)),
            Test::Within { gte, gt, lte, lt } => {
                let holds = |bound: &Option<Value>, ok: fn(std::cmp::Ordering) -> bool| {
                    bound
                        .as_ref()
                        .is_none_or(|b| read(b).and_then(|b| v.order(&b)).is_some_and(ok))
                };
                holds(gte, |o| o.is_ge())
                    && holds(gt, |o| o.is_gt())
                    && holds(lte, |o| o.is_le())
                    && holds(lt, |o| o.is_lt())
            }
        }
    }
    fn names(&self) -> Vec<&Value> {
        match self {
            Test::OneOf(all) => all.iter().collect(),
            Test::Within { gte, gt, lte, lt } => [gte, gt, lte, lt].into_iter().flatten().collect(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Case {
    pub when: BTreeMap<String, Test>,
    pub then: Expr,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Table {
    #[serde(rename = "in")]
    pub given: BTreeMap<String, Type>,
    /// What each of them may be.
    pub shapes: BTreeMap<String, Value>,
    /// The schema of what it gives.
    pub out: Value,
    pub out_type: Type,
    /// The first case that fits is taken; otherwise at most one may fit.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub first: bool,
    pub cases: Vec<Case>,
    #[serde(default, rename = "else", skip_serializing_if = "Option::is_none")]
    pub otherwise: Option<Expr>,
}

/// More combinations than this are not tried, so such a table is refused.
const CELLS: usize = 20_000;

impl Table {
    pub(crate) fn fitting(&self, given: &BTreeMap<String, Val>) -> Vec<usize> {
        let fits = |c: &Case| {
            c.when
                .iter()
                .all(|(k, t)| given.get(k).is_some_and(|v| t.fits(v, &self.given[k])))
        };
        (0..self.cases.len())
            .filter(|i| fits(&self.cases[*i]))
            .collect()
    }

    /// What is wrong with the cases as a whole, and the number of the case it is about.
    pub(crate) fn gaps(&self) -> Result<(), (Option<usize>, String)> {
        let mut axes: Vec<(&String, Vec<(Val, String)>)> = vec![];
        for (k, t) in &self.given {
            let named = self
                .cases
                .iter()
                .filter_map(|c| c.when.get(k))
                .flat_map(Test::names);
            axes.push((k, worth_trying(t, named.collect(), &self.shapes[k])));
        }
        let cells = axes
            .iter()
            .try_fold(1usize, |n, (_, a)| n.checked_mul(a.len()))
            .filter(|n| *n <= CELLS)
            .ok_or((
                None,
                "has too many combinations to be checked; split it".to_string(),
            ))?;
        let mut used = vec![false; self.cases.len()];
        for cell in 0..cells {
            let (mut n, mut given, mut says) = (cell, BTreeMap::new(), vec![]);
            for (k, axis) in &axes {
                let (v, text) = &axis[n % axis.len()];
                n /= axis.len();
                given.insert((*k).clone(), v.clone());
                says.push(format!("{k} {text}"));
            }
            let fit = self.fitting(&given);
            if let Some(f) = fit.first() {
                used[*f] = true;
            }
            if fit.len() > 1 && !self.first {
                return Err((
                    Some(fit[1]),
                    format!(
                        "the cases {} and {} both fit {}",
                        fit[0] + 1,
                        fit[1] + 1,
                        says.join(", ")
                    ),
                ));
            }
            if fit.is_empty() && self.otherwise.is_none() {
                return Err((
                    None,
                    format!(
                        "no case fits {}; add one, or say what else holds with `else`",
                        says.join(", ")
                    ),
                ));
            }
        }
        match used.iter().position(|u| !u) {
            Some(n) => Err((
                Some(n),
                format!("the case {} never decides anything", n + 1),
            )),
            None => Ok(()),
        }
    }
}

fn worth_trying(t: &Type, named: Vec<&Value>, schema: &Value) -> Vec<(Val, String)> {
    let allowed = |v: &Value| nuah_kernel::schema::validate(schema, v).is_ok();
    let mut out: Vec<(Val, String)> = vec![];
    let mut add = |v: Value, text: String| {
        if allowed(&v) {
            if let Some(v) = Val::read(&v, t).filter(|v| !out.iter().any(|(o, _)| o == v)) {
                out.push((v, text));
            }
        }
    };
    if *t == Type::Bool {
        for b in [true, false] {
            add(json!(b), b.to_string());
        }
    } else if t.number() {
        let bounds = ["minimum", "maximum"].map(|k| schema[k].clone());
        let mut all: Vec<Num> = named
            .into_iter()
            .chain(&bounds)
            .chain(schema["enum"].as_array().into_iter().flatten())
            .filter_map(|v| {
                Val::read(v, t)
                    .or_else(|| Val::read(v, &Type::Whole))?
                    .num()
            })
            .collect();
        all.push(Num::whole(0));
        all.sort();
        all.dedup();
        let one = Num::whole(1);
        let (low, high) = (all[0], all[all.len() - 1]);
        let mut tries = vec![];
        tries.extend(one.neg().and_then(|m| low.add(m)));
        for (n, v) in all.iter().enumerate() {
            tries.push(*v);
            if let Some(next) = all.get(n + 1) {
                // a whole number has its next neighbour; a decimal has everything between
                tries.extend(match t {
                    Type::Decimal => v.between(*next),
                    _ => v.add(one),
                });
            }
        }
        tries.extend(high.add(one));
        for v in tries {
            if let Some(j) = Val::Num(v).write(t) {
                add(j, v.to_string());
            }
        }
    } else {
        for v in named
            .into_iter()
            .chain(schema["enum"].as_array().into_iter().flatten())
        {
            add(v.clone(), v.to_string());
        }
        if schema["enum"].is_null() && schema["const"].is_null() {
            // any text no case names; it stands for all of them, so its own shape does not matter
            out.push((
                Val::Text("\u{1}anything else".into()),
                "with any other text".into(),
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever the check says must be what trying every value says.
    #[test]
    fn gaps_and_overlaps_are_found_exactly_where_they_are() {
        let mut seed = 7u64;
        let mut any = |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        let mut seen = [0; 3];
        for _ in 0..4000 {
            let cases: Vec<Case> = (0..1 + any(4))
                .map(|_| {
                    let (a, b) = (any(12), any(12));
                    let end = |v: u64, on: bool| on.then(|| json!(v));
                    let test = match any(4) {
                        0 => Test::OneOf(vec![json!(a), json!(b)]),
                        _ => {
                            let (low, high, open) = (a.min(b), a.max(b), any(2) == 0);
                            let (from, to) = (any(3) > 0, any(3) > 0);
                            Test::Within {
                                gte: end(low, from && !open),
                                gt: end(low, from && open),
                                lt: end(high, to && open),
                                lte: end(high, to && !open),
                            }
                        }
                    };
                    let mut when = BTreeMap::from([("n".to_string(), test)]);
                    if any(2) == 0 {
                        when.insert("b".into(), Test::OneOf(vec![json!(any(2) == 0)]));
                    }
                    Case {
                        when,
                        then: Expr::Is(json!(true), Type::Bool),
                    }
                })
                .collect();
            let t = Table {
                given: [
                    ("n".to_string(), Type::Whole),
                    ("b".to_string(), Type::Bool),
                ]
                .into(),
                shapes: [
                    (
                        "n".to_string(),
                        json!({"type": "integer", "minimum": 1, "maximum": 10}),
                    ),
                    ("b".to_string(), json!({"type": "boolean"})),
                ]
                .into(),
                out: json!({"type": "boolean"}),
                out_type: Type::Bool,
                first: false,
                cases,
                otherwise: None,
            };
            let mut worst = 0;
            let mut used = vec![false; t.cases.len()];
            for n in 1..=10 {
                for b in [true, false] {
                    let given = [
                        ("n".to_string(), Val::Num(Num::whole(n))),
                        ("b".to_string(), Val::Bool(b)),
                    ]
                    .into();
                    let fit = t.fitting(&given);
                    fit.iter().for_each(|f| used[*f] = true);
                    if fit.len() != 1 {
                        worst = 1;
                    }
                }
            }
            if used.contains(&false) {
                worst = worst.max(2);
            }
            let ok = t.gaps().is_ok();
            assert_eq!(ok, worst == 0, "{:?}\n{:?}", t.gaps(), t.cases);
            seen[if ok { 0 } else { worst }] += 1;
        }
        assert!(seen.iter().all(|n| *n > 20), "{seen:?}");
    }
}
