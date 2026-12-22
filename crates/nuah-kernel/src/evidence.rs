// SPDX-License-Identifier: Apache-2.0
//! What was seen to run (ADR 0258): the stages of recent calls, without any of their content. It is kept in memory, it is bounded, and it
//! starts empty at every start. So what is missing here is unknown; it is never proof that nothing ran. The durable record of changes is
//! the change log, not this.

use crate::core::Inner;
use crate::db::Millis;
use crate::inspection::Sight;
use crate::manifest::Stage;
use crate::ports::Identity;
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::Mutex;

/// How many steps are kept.
const KEPT: usize = 4000;

#[derive(Debug, Clone, Serialize)]
pub(crate) struct Step {
    /// Its place in everything recorded since the start.
    pub n: u64,
    pub at: Millis,
    pub request: String,
    pub operation: String,
    pub stage: &'static str,
    pub plugin: String,
    pub handler: String,
    pub subject: String,
    /// How a call ended, on its last step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    /// On the last step: where the call's first step can be at the earliest.
    #[serde(skip)]
    pub from: Option<u64>,
}

pub(crate) struct Recorder {
    since: Millis,
    kept: Mutex<(u64, VecDeque<Step>)>,
}

impl Recorder {
    pub(crate) fn new(since: Millis) -> Self {
        Recorder {
            since,
            kept: Mutex::new((0, VecDeque::new())),
        }
    }
    fn with<R>(&self, f: impl FnOnce(&mut (u64, VecDeque<Step>)) -> R) -> R {
        f(&mut self.kept.lock().unwrap_or_else(|e| e.into_inner()))
    }
    pub(crate) fn next(&self) -> u64 {
        self.with(|k| k.0)
    }
    pub(crate) fn add(&self, mut step: Step) {
        self.with(|(next, steps)| {
            step.n = *next;
            *next += 1;
            if steps.len() == KEPT {
                steps.pop_front();
            }
            steps.push_back(step);
        })
    }
}

/// One thing that takes part in an Operation, in the order it does.
#[derive(Debug, Clone, Serialize)]
pub struct Contribution {
    pub operation: String,
    /// `before`, `around`, `handler`, `after` or `listener`.
    pub stage: &'static str,
    pub plugin: String,
    pub handler: String,
    pub may_refuse: bool,
    /// It may answer in place of the handler.
    pub may_answer: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub access: Option<crate::manifest::HookAccess>,
    /// The Event a Listener waits for.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    /// The operator said the Operation must not run without it.
    pub mandatory: bool,
    /// The Operation when this is taken away: it `goes_on`, it `stops`, or it is `gone`.
    pub without: &'static str,
}

fn stage_name(s: Stage) -> &'static str {
    match s {
        Stage::Before => "before",
        Stage::Around => "around",
        Stage::After => "after",
    }
}

impl Inner {
    /// What takes part in an Operation. A reader who sees only their own gets the handler.
    fn contributions(&self, op: &str, sight: Sight) -> Vec<Contribution> {
        let Some(owner) = self.plan.ops.get(op) else {
            return vec![];
        };
        let decl = &self.plan.active[owner].manifest.operations[op];
        let guards = |h: &crate::resolver::HookEntry| {
            let vetoes = h
                .targets
                .get(op)
                .is_some_and(|a| a.as_ref().is_none_or(|a| a.veto));
            let held = self
                .protections
                .get()
                .into_iter()
                .flatten()
                .filter(|(_, p)| {
                    !p.retired
                        && p.stage == h.stage
                        && p.providers.contains(&h.plugin)
                        && p.operations
                            .iter()
                            .any(|on| crate::resolver::hook_names(on, op))
                });
            let held: Vec<_> = held.filter(|_| vetoes).collect();
            // another accepted guard takes over
            let alone = held.iter().any(|(_, p)| {
                !self.plan.hooks_on(h.stage, op).iter().any(|other| {
                    other.plugin != h.plugin
                        && p.providers.contains(&other.plugin)
                        && other.targets[op].as_ref().is_none_or(|a| a.veto)
                })
            });
            (!held.is_empty(), alone)
        };
        let hooks = |stage: Stage| {
            let on = match sight {
                Sight::Own => vec![],
                // an Outbound Operation is only met before it
                Sight::Everything
                    if stage != Stage::Before && decl.kind == crate::OpKind::Outbound =>
                {
                    vec![]
                }
                Sight::Everything => self.plan.hooks_on(stage, op),
            };
            on.into_iter()
                .map(|h| {
                    let access = h.targets[op].clone();
                    let (mandatory, alone) = guards(h);
                    Contribution {
                        operation: op.into(),
                        stage: stage_name(stage),
                        plugin: h.plugin.clone(),
                        handler: h.handler.clone(),
                        may_refuse: access.as_ref().is_none_or(|a| a.veto),
                        may_answer: stage == Stage::Around
                            && access.as_ref().is_none_or(|a| a.answers),
                        access,
                        event: None,
                        mandatory,
                        without: if alone { "stops" } else { "goes_on" },
                    }
                })
                .collect::<Vec<_>>()
        };
        let mut out = hooks(Stage::Before);
        out.extend(hooks(Stage::Around));
        out.push(Contribution {
            operation: op.into(),
            stage: "handler",
            plugin: owner.clone(),
            handler: op.into(),
            may_refuse: true,
            may_answer: false,
            access: None,
            event: None,
            mandatory: false,
            without: "gone",
        });
        out.extend(hooks(Stage::After));
        if sight == Sight::Everything && decl.kind != crate::OpKind::Query {
            // where the owner did not say which Events it sends, any of them may come
            let events: Vec<&String> = match &decl.effects {
                Some(e) => e.events.iter().collect(),
                None => self
                    .plan
                    .events
                    .iter()
                    .filter(|(_, o)| *o == owner)
                    .map(|(e, _)| e)
                    .collect(),
            };
            for (id, a) in &self.plan.active {
                for l in &a.manifest.listeners {
                    for event in events
                        .iter()
                        .filter(|e| self.plan.may_hear(id, l, e).is_some())
                    {
                        out.push(Contribution {
                            operation: op.into(),
                            stage: "listener",
                            plugin: id.clone(),
                            handler: l.id.clone(),
                            may_refuse: false,
                            may_answer: false,
                            access: None,
                            event: Some(event.to_string()),
                            mandatory: false,
                            without: "goes_on",
                        });
                    }
                }
            }
        }
        out
    }

    fn sees(&self, who: &Identity, op: &str, sight: Sight) -> bool {
        self.plan.ops.contains_key(op) && (sight == Sight::Everything || self.offered(who, op))
    }

    /// Who takes part in an Operation, or where a plugin takes part in the Operations of others.
    pub(crate) fn influence(
        &self,
        who: &Identity,
        sight: Sight,
        operation: Option<&str>,
        plugin: Option<&str>,
    ) -> Vec<Contribution> {
        let on = |op: &&String| operation.is_none_or(|o| o == *op) && self.sees(who, op, sight);
        let ops = self.plan.ops.keys().filter(on);
        ops.flat_map(|op| self.contributions(op, sight))
            .filter(|c| {
                plugin
                    .is_none_or(|p| c.plugin == p && (operation.is_some() || c.stage != "handler"))
            })
            .collect()
    }

    /// The requests seen lately, newest first.
    pub(crate) fn recent(&self, who: &Identity, sight: Sight, most: usize) -> Value {
        self.evidence.with(|(next, steps)| {
            let ended = steps.iter().rev().filter(|s| {
                s.stage == "finished"
                    && (sight == Sight::Everything
                        || s.subject == who.subject && self.sees(who, &s.operation, sight))
            });
            let requests: Vec<Value> = ended
                .take(most)
                .map(|s| json!({"request": s.request, "operation": s.operation, "at": s.at, "outcome": s.outcome, "subject": s.subject}))
                .collect();
            json!({"evidence": "observed", "generation": self.generation, "since": self.evidence.since,
                "lost": *next - steps.len() as u64, "requests": requests})
        })
    }

    /// What was seen of one request, beside what could have taken part. What is not seen is `did_not_run` only when nothing can be missing.
    pub(crate) fn trace(&self, who: &Identity, sight: Sight, request: &str) -> Value {
        let (steps, oldest, lost) = self.evidence.with(|(next, steps)| {
            let of: Vec<Step> = steps
                .iter()
                .filter(|s| s.request == request)
                .cloned()
                .collect();
            let oldest = steps.front().map_or(*next, |s| s.n);
            (of, oldest, *next - steps.len() as u64)
        });
        let theirs = steps
            .first()
            .is_some_and(|s| s.subject != who.subject || s.subject.is_empty());
        let last = steps.iter().rev().find(|s| s.stage == "finished").cloned();
        if steps.is_empty() || sight == Sight::Own && theirs {
            return json!({"known": false, "evidence": "observed", "generation": self.generation, "since": self.evidence.since, "lost": lost, "complete": false,
                "operations": [], "steps": [], "note": "Nothing is kept about this request. That does not say that nothing ran."});
        }
        let complete = last
            .as_ref()
            .and_then(|s| s.from)
            .is_some_and(|from| from >= oldest);
        let steps: Vec<Step> = steps
            .into_iter()
            .filter(|s| {
                sight == Sight::Everything
                    || self.sees(who, &s.operation, sight)
                        && self.plan.ops.get(&s.operation) == Some(&s.plugin)
            })
            .collect();
        let mut ops: Vec<&String> = vec![];
        for s in &steps {
            if !ops.contains(&&s.operation) && self.plan.ops.contains_key(&s.operation) {
                ops.push(&s.operation);
            }
        }
        let operations: Vec<Value> = ops
            .into_iter()
            .map(|op| {
                let contributions: Vec<Value> = self
                    .contributions(op, sight)
                    .into_iter()
                    .map(|c| {
                        let mine: Vec<&str> = steps
                            .iter()
                            .filter(|s| s.operation == *op && s.plugin == c.plugin && s.handler == c.handler)
                            .filter_map(|s| said(c.stage, s.stage))
                            .collect();
                        let state = match mine.last() {
                            Some(s) => s,
                            None if complete && c.stage != "listener" => "did_not_run",
                            None => "unknown",
                        };
                        json!({"stage": c.stage, "plugin": c.plugin, "handler": c.handler, "event": c.event, "state": state,
                            "times": mine.iter().filter(|s| **s != "started").count()})
                    })
                    .collect();
                json!({"operation": op, "contributions": contributions})
            })
            .collect();
        json!({"known": true, "request": request, "evidence": "observed", "generation": self.generation, "since": self.evidence.since, "lost": lost,
            "complete": complete, "outcome": last.and_then(|s| s.outcome.clone()), "withheld": sight == Sight::Own,
            "operations": operations, "steps": steps})
    }
}

/// What a recorded stage says about a contribution of this kind.
fn said(contribution: &str, stage: &str) -> Option<&'static str> {
    Some(match (contribution, stage) {
        ("before", "before")
        | ("around", "continued")
        | ("handler", "handler_completed")
        | ("after", "after")
        | ("listener", "listener_delivered") => "ran",
        ("around", "answered") => "answered",
        ("before", "before_refused")
        | ("around", "around_refused" | "continuation_refused")
        | ("after", "after_refused") => "refused",
        ("before", "before_failed")
        | ("handler", "handler_failed")
        | ("after", "after_failed")
        | ("listener", "listener_failed") => "failed",
        ("handler", "handler_attempt") => "started",
        _ => return None,
    })
}
