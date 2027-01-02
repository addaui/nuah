// SPDX-License-Identifier: Apache-2.0
//! Work done for a person who is not there (doctrine EXEC-02, ADR 0229, 0255): a schedule, a workflow, an agent's run. The person
//! gives one plugin a delegation for one purpose: these Operations, until this time. The plugin's service can then call exactly those,
//! as that person with the rights they have at that moment. Every call and every call inside it looks again whether the delegation
//! still stands. Work under a delegation can hand on a part of it, never more: no other Operation, and it ends no later.

use crate::core::{Core, Inner};
use crate::db::{Cond, DbRead, Doc, Expect, Millis, Query};
use crate::error::{Category, Error, Result};
use crate::plugin::Tx;
use crate::ports::{Identity, PLUGIN_ROLE};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::RefCell;

const DELEGATIONS: &str = "_delegations";
const VIA: &str = "delegation:";

/// What a person allows a plugin to do for them later.
#[derive(Debug, Clone)]
pub struct NewDelegation {
    /// What it is for, in words the person is shown.
    pub purpose: String,
    /// The Operations by name; no patterns.
    pub operations: Vec<String>,
    pub until: Millis,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Delegation {
    pub id: String,
    pub purpose: String,
    pub operations: Vec<String>,
    pub until: Millis,
}

/// One approval behind an Event: work a plugin did for a person who was away.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cause {
    /// The id of the delegation.
    pub approval: String,
    /// The plugin it was given to.
    pub plugin: String,
}

thread_local!(static CAUSES: RefCell<Vec<Cause>> = const { RefCell::new(vec![]) });

/// Puts back what was there before when the work ends.
pub(crate) struct Because(Vec<Cause>);
impl Drop for Because {
    fn drop(&mut self) {
        let before = std::mem::take(&mut self.0);
        CAUSES.with(|c| *c.borrow_mut() = before);
    }
}
/// The approvals the work on this thread runs under, nearest first; also where it goes on as a plugin itself.
pub(crate) fn causes() -> Vec<Cause> {
    CAUSES.with(|c| c.borrow().clone())
}
pub(crate) fn because(causes: Vec<Cause>) -> Because {
    Because(CAUSES.with(|c| std::mem::replace(&mut *c.borrow_mut(), causes)))
}

/// What shows that a person still stands behind a call.
#[derive(Clone, Copy)]
pub(crate) enum Proof<'a> {
    /// What they signed in with.
    Token(&'a str),
    /// The id of the delegation they gave.
    Delegation(&'a str),
}

fn ended() -> Error {
    Error::new(
        Category::Denied,
        "kernel.delegation_ended",
        "the person's approval for this work has ended",
    )
}

/// The delegation this Identity acts under, if it does; an API key is another way in and names none.
fn under(who: &Identity) -> Option<&str> {
    who.via.as_deref().and_then(|v| v.strip_prefix(VIA))
}

impl Inner {
    /// What an approval is given for: another owner, input or permission under the same name is another Operation.
    fn terms(&self, op: &str) -> Option<Value> {
        let owner = self.plan.ops.get(op)?;
        let d = self.op_decl(op)?;
        let text = json!([owner, d.kind, d.input, d.permission, d.resource]).to_string();
        Some(json!({"provider": owner, "terms": crate::pipeline::hash_value(&json!(text))}))
    }

    /// The delegation and those it is a part of, nearest first, if all of them still stand.
    fn standing(&self, r: &dyn DbRead, id: &str) -> Result<Vec<Doc>> {
        let found = r.get(DELEGATIONS, id)?.filter(|d| !d.deleted);
        let d = found
            .filter(|d| d.body["until"].as_i64().unwrap_or(0) > self.clock.now())
            .ok_or_else(ended)?;
        let above = match d.body["parent"].as_str() {
            Some(parent) => self.standing(r, parent)?,
            None => vec![],
        };
        Ok(std::iter::once(d).chain(above).collect())
    }

    /// Who stands behind a call right now, with the rights they have right now.
    pub(crate) fn prove(&self, r: &dyn DbRead, proof: Proof) -> Result<Identity> {
        let found = match proof {
            Proof::Token(token) => self.auth.authenticate(r, token, self.clock.now())?,
            Proof::Delegation(id) => {
                let d = self.standing(r, id)?;
                let subject = d[0].body["subject"].as_str().unwrap_or("");
                self.auth.person(r, subject)?.map(|who| Identity {
                    via: Some(format!("{VIA}{id}")),
                    ..who
                })
            }
        };
        found
            .map(Identity::without_plugin_roles)
            .ok_or_else(Error::unauthenticated)
    }
}

impl Tx<'_> {
    pub(crate) fn check_account_lifecycle(&self, subject: &str) -> Result<()> {
        self.inner.check_capability(&self.plugin, "account-lifecycle")?;
        let auth = self.inner.plan.ports.get("auth");
        let operator = self.who();
        if auth != Some(&self.plugin)
            || subject.is_empty()
            || operator.subject == subject
            || operator.via.is_some()
            || operator.limits.is_some()
            || operator.acting_for.is_some()
            || operator.roles.iter().any(|role| role.starts_with(PLUGIN_ROLE))
            || !operator.has_role("admin")
        {
            return Err(Error::denied("Account access lifecycle"));
        }
        Ok(())
    }

    /// Count another account's stored approvals without returning their purposes or Operations.
    pub fn account_approval_count(&self, subject: &str) -> Result<usize> {
        self.check_account_lifecycle(subject)?;
        let query = Query::new().eq("subject", subject).limit(200);
        let mut count = 0usize;
        let mut offset = 0;
        loop {
            let page = self.rd().query(DELEGATIONS, &query.clone().offset(offset))?;
            count = count.saturating_add(page.items.len());
            match page.next.filter(|next| *next > offset) {
                Some(next) => offset = next,
                None => return Ok(count),
            }
        }
    }

    /// Revoke the account's approvals through the active Auth Adapter. Descendants of
    /// these approvals lose standing as well. Keep the existing audit trail.
    pub fn revoke_account_approvals(&mut self, subject: &str) -> Result<usize> {
        self.check_account_lifecycle(subject)?;
        let query = Query::new().eq("subject", subject).limit(200);
        let mut count = 0usize;
        let now = self.now();
        loop {
            let page = self.rd().query(DELEGATIONS, &query)?;
            if page.items.is_empty() {
                return Ok(count);
            }
            for approval in page.items {
                self.wr()?.delete(DELEGATIONS, &approval.id, Expect::Rev(approval.rev), now)?;
                count += 1;
            }
        }
    }

    /// Keep the signed-in person's approval for work this plugin will do for them later; answers its id. Needs the capability
    /// `delegate`. An API key gives no standing approval, and work under a delegation can only pass on a part of it: another
    /// Operation is refused, and a later end is cut to its own.
    pub fn delegate(&mut self, mut new: NewDelegation) -> Result<String> {
        self.inner.check_capability(&self.plugin, "delegate")?;
        let who = self.who().clone();
        let parent = under(&who).map(String::from);
        let is_person = !who.subject.is_empty()
            && who.subject != "anonymous"
            && !who.subject.starts_with("listener:")
            && !who.roles.iter().any(|r| r.starts_with(PLUGIN_ROLE))
            && (who.via.is_none() || parent.is_some());
        if !is_person {
            return Err(Error::denied(
                "only a signed-in person can approve later work",
            ));
        }
        if new.purpose.trim().is_empty() {
            return Err(Error::invalid("purpose", "is required"));
        }
        if new.operations.is_empty() {
            return Err(Error::invalid("operations", "name at least one"));
        }
        if new.until <= self.now() {
            return Err(Error::invalid("until", "is in the past"));
        }
        let mut operations = serde_json::Map::new();
        for op in &new.operations {
            let terms = self
                .inner
                .terms(op)
                .ok_or_else(|| Error::not_found(&format!("operation {op}")))?;
            operations.insert(op.clone(), terms);
        }
        if let Some(id) = &parent {
            let whole = &self.inner.standing(self.rd(), id)?[0];
            let part = operations
                .iter()
                .all(|(op, terms)| whole.body["operations"].get(op) == Some(terms));
            if !part {
                return Err(Error::denied("more than the person approved"));
            }
            new.until = new.until.min(whole.body["until"].as_i64().unwrap_or(0));
        }
        let (id, now, plugin) = (self.inner.ids.new_id(), self.now(), self.plugin.clone());
        let body = json!({"plugin": plugin, "subject": who.subject, "purpose": new.purpose, "operations": operations,
            "until": new.until, "parent": parent, "created": now});
        self.wr()?
            .put(DELEGATIONS, &id, &plugin, body, Expect::Any, now)?;
        Ok(id)
    }

    fn own_delegation(&self, id: &str) -> Result<bool> {
        let d = self.rd().get(DELEGATIONS, id)?.filter(|d| !d.deleted);
        Ok(d.is_some_and(|d| {
            d.body["plugin"] == json!(self.plugin) && d.body["subject"] == json!(self.who().subject)
        }))
    }

    /// End an approval the person gave this plugin; true when there was one. What runs under it stops at its next call.
    pub fn revoke_delegation(&mut self, id: &str) -> Result<bool> {
        if !self.own_delegation(id)? {
            return Ok(false);
        }
        let now = self.now();
        Ok(self
            .wr()?
            .delete(DELEGATIONS, id, Expect::Any, now)?
            .is_some())
    }

    /// The approvals the person gave this plugin that have not ended.
    pub fn delegations(&self) -> Result<Vec<Delegation>> {
        let mut q = Query::new().limit(1000);
        for (field, value) in [("plugin", &self.plugin), ("subject", &self.who().subject)] {
            q.conds.push(Cond {
                field: field.into(),
                op: crate::db::Cmp::Eq,
                value: json!(value),
            });
        }
        let page = self.rd().query(DELEGATIONS, &q)?;
        let live = page
            .items
            .into_iter()
            .filter(|d| d.body["until"].as_i64().unwrap_or(0) > self.now());
        Ok(live
            .map(|d| Delegation {
                purpose: d.body["purpose"].as_str().unwrap_or("").into(),
                operations: d.body["operations"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(op, _)| op.clone())
                    .collect(),
                until: d.body["until"].as_i64().unwrap_or(0),
                id: d.id,
            })
            .collect())
    }
}

impl Core {
    /// For a plugin's service: call an Operation as the plugin itself, under its own purpose. Its own Operations, and those the
    /// operator granted by name.
    pub fn call_as_self(&self, op: &str, input: Value) -> Result<Value> {
        let plugin = self.service_of()?;
        self.inner.check_call(plugin, op)?;
        self.run_call(&Identity::plugin(plugin), op, input, None, None, None)
            .map(|r| r.output)
    }

    /// For a plugin's service: call an Operation for the person who gave this delegation.
    pub fn call_delegated(&self, delegation: &str, op: &str, input: Value) -> Result<Value> {
        let plugin = self.service_of()?;
        self.inner.check_capability(plugin, "delegate")?;
        let proof = Proof::Delegation(delegation);
        let (mut who, mut causes) = (None, vec![]);
        self.inner.db.read(&mut |r| {
            let line = self.inner.standing(r, delegation)?;
            let d = &line[0];
            if d.body["plugin"] != json!(plugin) {
                return Err(ended());
            }
            match d.body["operations"].get(op) {
                None => {
                    return Err(Error::denied(&format!(
                        "{op}: the person did not approve it"
                    )))
                }
                Some(terms) if Some(terms) != self.inner.terms(op).as_ref() => {
                    return Err(Error::new(
                        Category::Denied,
                        "kernel.delegation_changed",
                        format!("{op} is not what the person approved; ask them again"),
                    ));
                }
                Some(_) => {}
            }
            who = Some(self.inner.prove(r, proof)?);
            causes = line
                .iter()
                .map(|d| Cause {
                    approval: d.id.clone(),
                    plugin: d.body["plugin"].as_str().unwrap_or("").into(),
                })
                .collect();
            Ok(())
        })?;
        let who = who.ok_or_else(ended)?;
        // work that goes on under another approval is still caused by the one it came from
        let came_from = self::causes().into_iter().filter(|c| !causes.contains(c));
        let came_from: Vec<Cause> = came_from.collect();
        causes.extend(came_from);
        let _because = because(causes);
        self.call_nested(&who, op, input, None, None, Some(proof))
            .map(|r| r.output)
    }

    /// For what only the program running the Core does, never a plugin's service.
    pub(crate) fn host_only(&self) -> Result<()> {
        match &self.service {
            Some(plugin) => Err(Error::denied(&format!(
                "the service of {plugin} may not do this"
            ))),
            None => Ok(()),
        }
    }

    fn service_of(&self) -> Result<&str> {
        self.service
            .as_deref()
            .ok_or_else(|| Error::internal("only a plugin's service acts this way"))
    }
}
