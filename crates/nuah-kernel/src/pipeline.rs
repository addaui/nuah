// SPDX-License-Identifier: Apache-2.0
//! The call pipeline: authenticate, validate, authorize with the resource, replay check, hooks,
//! handler, change record, commit. One transaction per Command; Queries read one snapshot.

use crate::core::{Core, Inner};
use crate::db::*;
use crate::declaration::Retry;
use crate::error::{Category, Error, Result};
use crate::manifest::*;
use crate::plugin::*;
use crate::ports::*;
use crate::schema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::panic::{catch_unwind, AssertUnwindSafe};

/// How long a remembered idempotency key is kept.
const IDEMPOTENCY_TTL_MS: i64 = 24 * 60 * 60 * 1000;
/// Change records kept for Pulse resume.
pub const CHANGE_RETENTION: usize = 10_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallRequest {
    /// A session or token; absent for public Operations and single-user setups.
    #[serde(default)]
    pub credential: Option<String>,
    pub op: String,
    #[serde(default)]
    pub input: Value,
    /// Makes a retry of a Command safe.
    #[serde(default)]
    pub key: Option<String>,
    /// The contract hash the Face was built for; a mismatch is `incompatible`.
    #[serde(default)]
    pub contract: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CallResponse {
    pub output: Value,
    /// True when this is the remembered result of an earlier call with the same key.
    pub replayed: bool,
    /// What a remembered result lacks because it was secret and is never kept (`links[].pin`). The first answer had it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<String>,
}

/// What a call came in with, and whether this is that call or one made inside it.
#[derive(Clone, Copy)]
pub(crate) struct Credential<'a> {
    proof: crate::delegation::Proof<'a>,
    outer: bool,
}

thread_local!(
    /// How many outbound Operations are running inside each other on this thread.
    pub(crate) static DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) }
);

impl Core {
    /// Find out who a credential belongs to.
    pub fn authenticate(&self, credential: Option<&str>) -> Result<Identity> {
        let inner = &self.inner;
        let mut found = None;
        if let Some(c) = credential {
            let now = inner.clock.now();
            inner.db.read(&mut |r| {
                found = inner.auth.authenticate(r, c, now)?;
                Ok(())
            })?;
        }
        found
            .or_else(|| {
                if credential.is_none() {
                    inner.auth.implicit()
                } else {
                    None
                }
            })
            .map(Identity::without_plugin_roles)
            .ok_or_else(Error::unauthenticated)
    }

    /// The whole story of one call from outside.
    pub fn call(&self, req: CallRequest) -> Result<CallResponse> {
        self.call_with(req, None)
    }

    /// Like `call`, with the caller's own id for the action this call belongs to (ADR 0130). It is kept in the change
    /// record and in the Pulse Events the call made, and handed to the calls an outbound Operation makes.
    pub fn call_with(&self, req: CallRequest, correlation: Option<&str>) -> Result<CallResponse> {
        if self
            .inner
            .draining
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return Err(Error::new(
                Category::Internal,
                "kernel.draining",
                "the service is stopping; try again in a moment",
            )
            .with_reason("kernel.draining"));
        }
        if let Some(h) = &req.contract {
            if h != self.contract_hash() {
                return Err(Error::new(
                    Category::Incompatible,
                    "kernel.incompatible",
                    "this Face was built for a different contract; reload it",
                )
                .with_params(json!({"expected": self.contract_hash(), "got": h})));
            }
        }
        let decl = self
            .inner
            .op_decl(&req.op)
            .ok_or_else(|| Error::not_found(&format!("operation {}", req.op)))?;
        let who = if decl.public {
            Identity {
                subject: "anonymous".into(),
                display: "anonymous".into(),
                roles: vec![],
                via: None,
                limits: None,
                acting_for: None,
            }
        } else {
            self.authenticate(req.credential.as_deref())?
        };
        // A key limited to some permissions may call only Operations that need one of them; the work such an Operation does
        // inside (its own calls) runs as the person and is not limited again (ADR 0132).
        check_key_permission(&who, decl)?;
        let credential = if decl.public {
            None
        } else {
            req.credential.as_deref().map(|token| Credential {
                proof: crate::delegation::Proof::Token(token),
                outer: true,
            })
        };
        self.run_call(
            &who,
            &req.op,
            req.input,
            req.key.as_deref(),
            correlation,
            credential,
        )
    }

    /// Run an Operation as an Identity the caller already trusts (in-process Faces, tests, Listeners).
    /// Every call is counted, timed, logged and (when a trace Adapter is on) traced; none of that can fail it.
    pub fn call_as(
        &self,
        who: &Identity,
        op: &str,
        input: Value,
        key: Option<&str>,
    ) -> Result<CallResponse> {
        self.call_as_with(who, op, input, key, None)
    }

    /// `call_as` with a correlation id (ADR 0130).
    pub fn call_as_with(
        &self,
        who: &Identity,
        op: &str,
        input: Value,
        key: Option<&str>,
        correlation: Option<&str>,
    ) -> Result<CallResponse> {
        if let Some(plugin) = &self.service {
            // a service holds the Core, not everyone's rights: for a person it needs their delegation (ADR 0229)
            let own = Identity::plugin(plugin);
            if (&who.subject, &who.roles) != (&own.subject, &own.roles) {
                return Err(Error::denied(
                    "a plugin's service acts as itself or under a person's delegation",
                ));
            }
            self.inner.check_call(plugin, op)?;
        }
        self.run_call(who, op, input, key, correlation, None)
    }

    /// The call an outbound Operation makes for the person it works for. The person is looked up again each time, so work that
    /// goes on after they signed out, or after their account or key ended, is refused. A key's own limit is checked at the
    /// front door only (ADR 0132).
    pub(crate) fn call_nested(
        &self,
        who: &Identity,
        op: &str,
        input: Value,
        key: Option<&str>,
        correlation: Option<&str>,
        proof: Option<crate::delegation::Proof>,
    ) -> Result<CallResponse> {
        let credential = proof.map(|proof| Credential {
            proof,
            outer: false,
        });
        self.run_call(who, op, input, key, correlation, credential)
    }

    pub(crate) fn run_call(
        &self,
        who: &Identity,
        op: &str,
        input: Value,
        key: Option<&str>,
        correlation: Option<&str>,
        credential: Option<Credential>,
    ) -> Result<CallResponse> {
        let _running = InFlight::enter(&self.inner);
        let _heard = crate::hush::open();
        crate::budget::spend()?;
        let kind = self.inner.op_decl(op).map(|d| d.kind);
        if let Some(d) = self.inner.op_decl(op) {
            crate::hush::note_marked(&d.input, &input);
        }
        let whole = &self.inner.plan.limits;
        let _whole = crate::budget::open(match kind {
            Some(OpKind::Outbound) => whole.outbound,
            _ => whole.transaction,
        });
        let started = std::time::Instant::now();
        let first = self.inner.evidence.next();
        let start_ms = self.inner.clock.now();
        let mut request = String::new();
        let mut res =
            self.call_as_inner(who, op, input, key, correlation, credential, &mut request);
        // An internal error carries the request id as its reference, so what the caller is told to quote finds the log line.
        if let Err(e) = &mut res {
            crate::hush::error(e);
            if e.category == Category::Internal && !request.is_empty() {
                match &mut e.params {
                    Value::Null => e.params = json!({"ref": request}),
                    Value::Object(o) => {
                        o.entry("ref").or_insert(json!(request));
                    }
                    _ => {}
                }
            }
        }
        if res.is_err() && !request.is_empty() {
            if let Some(owner) = self.inner.plan.ops.get(op) {
                self.inner
                    .saw(&request, op, "refused", owner, op, &who.subject);
            }
        }
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        let outcome = match &res {
            Ok(_) => "ok".to_string(),
            Err(e) => serde_json::to_value(e.category)
                .ok()
                .and_then(|v| v.as_str().map(String::from))
                .unwrap_or_else(|| "error".into()),
        };
        if let Some(owner) = self.inner.plan.ops.get(op).filter(|_| !request.is_empty()) {
            self.inner.evidence.add(crate::evidence::Step {
                n: 0,
                at: self.inner.clock.now(),
                request: request.clone(),
                operation: op.into(),
                stage: "finished",
                plugin: owner.clone(),
                handler: op.into(),
                subject: who.subject.clone(),
                outcome: Some(outcome.clone()),
                from: Some(first),
            });
        }
        let m = &self.inner.telemetry.metrics;
        m.inc(
            "nuah_operations_total",
            &[("operation", op), ("outcome", &outcome)],
            1.0,
        );
        m.observe("nuah_operation_duration_ms", &[("operation", op)], ms);
        let req = if request.is_empty() {
            None
        } else {
            Some(request.as_str())
        };
        match &res {
            Ok(_) => self.log(
                crate::telemetry::Level::Debug,
                "nuah.kernel",
                "operation.ok",
                json!({"operation": op, "ms": ms, "request": req, "correlation": correlation}),
            ),
            Err(e) if e.category == Category::Internal => self.log_error(
                crate::telemetry::Level::Error,
                "nuah.kernel",
                "operation.failed",
                json!({"operation": op, "ms": ms}),
                e,
                req,
            ),
            Err(e) => self.log_error(
                crate::telemetry::Level::Debug,
                "nuah.kernel",
                "operation.refused",
                json!({"operation": op, "ms": ms}),
                e,
                req,
            ),
        }
        if self.inner.telemetry.wants_spans()
            && req.is_some_and(|r| self.inner.telemetry.sampled(r))
        {
            let r = request.clone();
            self.inner.telemetry.span(crate::telemetry::Span {
                trace: r.clone(),
                id: r,
                name: op.into(),
                target: "nuah.kernel".into(),
                start: start_ms,
                duration_ms: ms,
                ok: res.is_ok(),
                attributes: json!({"outcome": outcome}),
            });
        }
        res
    }

    fn call_as_inner(
        &self,
        who: &Identity,
        op: &str,
        input: Value,
        key: Option<&str>,
        correlation: Option<&str>,
        credential: Option<Credential>,
        request_out: &mut String,
    ) -> Result<CallResponse> {
        let inner = &*self.inner;
        let decl = inner
            .op_decl(op)
            .ok_or_else(|| Error::not_found(&format!("operation {op}")))?;
        let request = inner.ids.new_id();
        *request_out = request.clone();
        let input = if input.is_null() { json!({}) } else { input };
        let fresh_identity = |read: &dyn DbRead| -> Result<Identity> {
            let Some(credential) = credential else {
                return Ok(who.clone());
            };
            let fresh = inner.prove(read, credential.proof)?;
            if fresh.subject != who.subject || fresh.via != who.via {
                return Err(Error::unauthenticated());
            }
            if credential.outer {
                check_key_permission(&fresh, decl)?;
            }
            Ok(fresh)
        };
        let owner = &inner.plan.ops[op];
        // A retry belongs to the caller who made the first attempt. Visitors who are not signed in cannot be told
        // apart, so nothing is remembered for them. Outside work that may be done twice is simply done again.
        let again = decl.kind == OpKind::Outbound
            && decl
                .effects
                .as_ref()
                .is_some_and(|e| e.retry == Retry::Safe);
        let retry = key.filter(|_| !decl.public && !again).map(|k| Retried {
            id: idem_id(&who.subject, op, k),
            input: hash_value(&input),
            contract: hash_value(&json!([
                owner,
                inner.plan.active[owner].manifest.version,
                decl
            ])),
        });
        match decl.kind {
            OpKind::Query => {
                let mut out: Option<Value> = None;
                inner.db.read(&mut |r| {
                    let current = fresh_identity(r)?;
                    let who = &current;
                    let (mut events, mut docs) = (vec![], vec![]);
                    let mut tx = Tx {
                        inner,
                        plugin: String::new(),
                        who,
                        request: &request,
                        h: Handle::R(r),
                        events: &mut events,
                        docs: &mut docs,
                        signals: vec![],
                        depth: 0,
                        secrets: Default::default(),
                        provide_data: Value::Null,
                        system: false,
                    };
                    let answer = guarded(|| inner.execute(&mut tx, op, input.clone()))?;
                    crate::budget::check()?;
                    out = Some(answer);
                    Ok(())
                })?;
                Ok(CallResponse {
                    output: out.unwrap_or(Value::Null),
                    replayed: false,
                    left_out: vec![],
                })
            }
            OpKind::Outbound => {
                // The front door is the same as a Query's: input, permission, resource and `before` hooks, in a short read.
                let (mut prepared, mut before) = (None, None);
                inner.db.read(&mut |r| {
                    let current = fresh_identity(r)?;
                    let who = &current;
                    let (mut events, mut docs) = (vec![], vec![]);
                    let mut tx = Tx {
                        inner,
                        plugin: String::new(),
                        who,
                        request: &request,
                        h: Handle::R(r),
                        events: &mut events,
                        docs: &mut docs,
                        signals: vec![],
                        depth: 0,
                        secrets: Default::default(),
                        provide_data: Value::Null,
                        system: false,
                    };
                    if let Some(retry) = &retry {
                        // may they, first: whoever may not is not told that it was done
                        schema::validate(&decl.input, &input)?;
                        inner.authorize(&tx, decl, &input)?;
                        if let Some(d) = retry.found(r, who, inner.clock.now())? {
                            before = Some(inner.earlier(&d, &retry.id)?);
                            return Ok(());
                        }
                    }
                    prepared = Some((
                        guarded(|| inner.prepare_outbound(&mut tx, op, input.clone()))?,
                        current,
                    ));
                    Ok(())
                })?;
                if let Some(before) = before {
                    return before;
                }
                let (input, current) =
                    prepared.ok_or_else(|| Error::internal("no Outbound preparation"))?;
                let who = &current;
                // Then no transaction at all while the handler runs.
                let owner = inner
                    .plan
                    .ops
                    .get(op)
                    .cloned()
                    .ok_or_else(|| Error::not_found(&format!("operation {op}")))?;
                let f = inner.plan.active[&owner].bindings.outbound[op].clone();
                if DEPTH.with(|d| d.get()) >= 8 {
                    return Err(Error::internal("operations call each other too deeply"));
                }
                // Written down before it starts: after a crash the record is all that is known of it.
                let mut _at_work = None;
                if let Some(retry) = &retry {
                    _at_work = Some(AtWork::enter(inner, &retry.id)?);
                    let mut before = None;
                    inner.db.write(&mut |w| {
                        let now = inner.clock.now();
                        before = None;
                        if let Some(d) = retry.found(&*w, who, now)? {
                            before = Some(d);
                            return Ok(());
                        }
                        w.put(
                            "_idem",
                            &retry.id,
                            "kernel",
                            retry.record(who, now, json!({"state": "begun"})),
                            Expect::Any,
                            now,
                        )?;
                        Ok(())
                    })?;
                    if let Some(d) = before {
                        // another call with this key got here between the look and the claim
                        _at_work = None;
                        return inner.earlier(&d, &retry.id)?;
                    }
                }
                DEPTH.with(|d| d.set(d.get() + 1));
                let saw = |stage| inner.saw(&request, op, stage, &owner, op, &who.subject);
                saw("handler_attempt");
                let _own = crate::budget::open(decl.limits.budget());
                let out = guarded(|| {
                    f(
                        &mut Outbound {
                            core: self,
                            plugin: owner.clone(),
                            who,
                            request: &request,
                            correlation,
                            credential: credential.map(|c| c.proof),
                        },
                        input,
                    )
                });
                DEPTH.with(|d| d.set(d.get() - 1));
                saw(match &out {
                    Ok(_) => "handler_completed",
                    Err(_) => "handler_failed",
                });
                let out = out.and_then(|out| {
                    if !decl.output.is_null() {
                        schema::validate(&decl.output, &out).map_err(|e| {
                            Error::internal(format!(
                                "{op} returned something its manifest does not allow: {}",
                                e.message
                            ))
                        })?;
                    }
                    inner.check_size(decl, &out)?;
                    crate::hush::note_marked(&decl.output, &out);
                    Ok(out)
                });
                if let Some(retry) = &retry {
                    let kept = match &out {
                        Ok(out) => {
                            let (output, left_out) = crate::hush::without(&decl.output, out);
                            match crate::budget::check_size(&output, KEPT_BYTES) {
                                Ok(()) => {
                                    json!({"state": "done", "output": output, "left_out": left_out})
                                }
                                Err(_) => json!({"state": "done_not_kept"}),
                            }
                        }
                        Err(e) => {
                            let mut e = e.clone();
                            crate::hush::error(&mut e);
                            json!({"state": "failed", "error": e})
                        }
                    };
                    let wrote = inner.db.write(&mut |w| {
                        let now = inner.clock.now();
                        let body = retry.record(who, now, kept.clone());
                        w.put("_idem", &retry.id, "kernel", body, Expect::Any, now)
                            .map(|_| ())
                    });
                    // the work is done: its answer is given, and a retry will be told that nobody knows
                    if let Err(e) = wrote {
                        self.log_error(
                            crate::telemetry::Level::Error,
                            "nuah.kernel",
                            "operation.not_remembered",
                            json!({"operation": op}),
                            &e,
                            Some(&request),
                        );
                    }
                }
                Ok(CallResponse {
                    output: out?,
                    replayed: false,
                    left_out: vec![],
                })
            }
            OpKind::Command => {
                let mut res: Option<CallResponse> = None;
                let mut committed: Option<u64> = None;
                let mut signals: Vec<Event> = vec![];
                inner.db.write(&mut |w| {
                    res = None;
                    committed = None;
                    signals.clear();
                    let current = fresh_identity(&*w)?;
                    let who = &current;
                    let now = inner.clock.now();
                    if let Some(retry) = &retry {
                        // Authorization comes first, so a removed member cannot read an old result by replaying a key.
                        let probe = Tx { inner, plugin: String::new(), who, request: &request, h: Handle::R(&*w), events: &mut vec![], docs: &mut vec![], signals: vec![], depth: 0, secrets: Default::default(), provide_data: Value::Null, system: false };
                        schema::validate(&decl.input, &input)?;
                        inner.authorize(&probe, decl, &input)?;
                        if let Some(d) = retry.found(&*w, who, now)? {
                            {
                                if let Some(resource) = &decl.resource {
                                    let targets = d.body["targets"].as_array().filter(|targets| !targets.is_empty())
                                        .ok_or_else(|| Error::conflict("kernel.idempotency_scope_changed", "the earlier result has no verified target"))?;
                                    for target in targets {
                                        let mut effective = serde_json::Map::new();
                                        effective.insert(resource.id.clone(), target.clone());
                                        inner.authorize(&probe, decl, &Value::Object(effective))?;
                                    }
                                }
                                let mut output = d.body["output"].clone();
                                if let Some(a) = &decl.affordances {
                                    inner.add_can(&probe, a, &mut output)?;
                                }
                                inner.execution_stage(&probe, op, "replayed", &inner.plan.ops[op], op);
                                res = Some(CallResponse { output, replayed: true, left_out: left_out(&d.body) });
                                return Ok(());
                            }
                        }
                    }
                    let (mut events, mut docs) = (vec![], vec![]);
                    let mut evidence = EffectiveCall::default();
                    let output = {
                        let mut tx = Tx { inner, plugin: String::new(), who, request: &request, h: Handle::W(&mut *w), events: &mut events, docs: &mut docs, signals: vec![], depth: 0, secrets: Default::default(), provide_data: Value::Null, system: false };
                        let out = guarded(|| inner.execute_with_evidence(&mut tx, op, input.clone(), &mut evidence))?;
                        signals = std::mem::take(&mut tx.signals);
                        out
                    };
                    crate::budget::check()?;
                    crate::hush::note_marked(&decl.output, &output);
                    if let Some(retry) = &retry {
                        let (kept, left_out) = crate::hush::without(&decl.output, &output);
                        let body = retry.record(who, now, json!({"targets": evidence.targets, "output": kept, "left_out": left_out}));
                        w.put("_idem", &retry.id, "kernel", body, Expect::Any, now)?;
                    }
                    if !events.is_empty() || !docs.is_empty() {
                        let seq = w.append_change(ChangeRecord { seq: 0, at: now, actor: who.subject.clone(), request: request.clone(), correlation: correlation.map(String::from), via: who.via.clone(), acting_for: who.acting_for.clone(), operation: op.into(), docs: std::mem::take(&mut docs), events: std::mem::take(&mut events) })?;
                        if seq % 100 == 0 {
                            w.prune_changes(CHANGE_RETENTION)?;
                        }
                        committed = Some(seq);
                    }
                    res = Some(CallResponse { output, replayed: false, left_out: vec![] });
                    Ok(())
                })?;
                if !signals.is_empty() {
                    inner.send_signals(&who.subject, signals);
                }
                if let Some(seq) = committed {
                    let _ = inner.wake.send(seq);
                }
                Ok(res.unwrap_or(CallResponse {
                    output: Value::Null,
                    replayed: false,
                    left_out: vec![],
                }))
            }
        }
    }
}

/// The largest answer of outside work that is kept for a retry.
const KEPT_BYTES: u64 = 1 << 20;

/// A call with a key: where it is remembered, and what makes a second one the same call.
struct Retried {
    id: String,
    input: String,
    contract: String,
}
impl Retried {
    /// The record of an earlier call with this key that still counts; refuses one that was another call.
    fn found(&self, r: &dyn DbRead, who: &Identity, now: i64) -> Result<Option<Doc>> {
        let Some(d) = r
            .get("_idem", &self.id)?
            .filter(|d| !d.deleted && d.body["expires_at"].as_i64().unwrap_or(0) > now)
        else {
            return Ok(None);
        };
        if d.body["input"].as_str() != Some(&self.input) {
            return Err(Error::reason(
                Category::Conflict,
                "kernel.idempotency_key_reused",
                "this key was used with different input",
            ));
        }
        if d.body["contract"].as_str() != Some(&self.contract) || d.body["via"] != json!(who.via) {
            return Err(Error::reason(
                Category::Conflict,
                "kernel.idempotency_scope_changed",
                "this key belongs to a different execution scope",
            ));
        }
        Ok(Some(d))
    }
    fn record(&self, who: &Identity, now: i64, mut what: Value) -> Value {
        what["input"] = json!(self.input);
        what["contract"] = json!(self.contract);
        what["via"] = json!(who.via);
        what["expires_at"] = json!(now + IDEMPOTENCY_TTL_MS);
        what
    }
}
fn left_out(body: &Value) -> Vec<String> {
    serde_json::from_value(body["left_out"].clone()).unwrap_or_default()
}

/// Says, while it lives, that this program is doing the work.
struct AtWork<'a>(&'a Inner, String);
impl<'a> AtWork<'a> {
    fn enter(inner: &'a Inner, id: &str) -> Result<Self> {
        let mut all = inner.at_work.lock().unwrap_or_else(|e| e.into_inner());
        match all.insert(id.into()) {
            true => Ok(AtWork(inner, id.into())),
            false => Err(still_running()),
        }
    }
}
impl Drop for AtWork<'_> {
    fn drop(&mut self) {
        let mut all = self.0.at_work.lock().unwrap_or_else(|e| e.into_inner());
        all.remove(&self.1);
    }
}
fn still_running() -> Error {
    Error::reason(
        Category::Conflict,
        "kernel.still_running",
        "the first call with this key is still at work",
    )
}

impl Core {
    /// Drop the remembered calls whose day is over; answers how many. Part of the Core's own upkeep.
    pub fn forget_retries(&self) -> Result<usize> {
        let mut n = 0;
        loop {
            let mut some = 0;
            self.inner.db.write(&mut |w| {
                let now = self.inner.clock.now();
                let old = w.query("_idem", &Query::new().lte("expires_at", now).limit(200))?;
                some = old.items.len();
                for d in old.items {
                    w.delete("_idem", &d.id, Expect::Any, now)?;
                }
                Ok(())
            })?;
            n += some;
            if some < 200 {
                return Ok(n);
            }
        }
    }
}

fn check_key_permission(who: &Identity, decl: &OperationDecl) -> Result<()> {
    if let (Some(allowed), Some(permission)) = (
        who.limits
            .as_ref()
            .and_then(|limits| limits["permissions"].as_array()),
        &decl.permission,
    ) {
        if !decl.public
            && !allowed
                .iter()
                .any(|entry| entry.as_str() == Some(permission.as_str()))
        {
            return Err(Error::reason(
                Category::Denied,
                "auth.key_limited",
                "this API key does not hold the required permission",
            ));
        }
    }
    Ok(())
}

fn guarded<T>(f: impl FnOnce() -> Result<T>) -> Result<T> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(r) => r,
        Err(_) => Err(Error::internal("a plugin panicked")),
    }
}

/// A Hook of another plugin did something the operator did not grant. The call stops: what it changed cannot be trusted.
fn overstepped(plugin: &str, op: &str, what: &str) -> Error {
    Error::internal(format!(
        "the hook of {plugin} on {op} changed {what} without the right to"
    ))
}

fn idem_id(subject: &str, op: &str, key: &str) -> String {
    let mut h = Sha256::new();
    h.update(format!("{subject}\u{1}{op}\u{1}{key}").as_bytes());
    format!("{:x}", h.finalize())[..32].to_string()
}

pub(crate) fn hash_value(v: &Value) -> String {
    let mut h = Sha256::new();
    h.update(serde_json::to_vec(v).unwrap_or_default());
    format!("{:x}", h.finalize())[..32].to_string()
}

impl Inner {
    /// What a second call with the key of earlier outside work is told: what the first one was, or that nobody knows.
    fn earlier(&self, d: &Doc, id: &str) -> Result<Result<CallResponse>> {
        let refused = |reason, message| Err(Error::reason(Category::Conflict, reason, message));
        Ok(match d.body["state"].as_str() {
            Some("done") => Ok(CallResponse {
                output: d.body["output"].clone(),
                replayed: true,
                left_out: left_out(&d.body),
            }),
            Some("failed") => Err(serde_json::from_value(d.body["error"].clone())
                .map_err(|e| Error::internal(e.to_string()))?),
            Some("done_not_kept") => refused(
                "kernel.answer_not_kept",
                "this was done; its answer was too large to keep",
            ),
            _ if self
                .at_work
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(id) =>
            {
                Err(still_running())
            }
            _ => refused(
                "kernel.outcome_unknown",
                "the first call with this key was cut off, and whether its work was done is not known; look before asking again with a new key",
            ),
        })
    }

    pub(crate) fn grant_for(
        &self,
        r: &dyn DbRead,
        who: &Identity,
        kind: &str,
        id: &str,
    ) -> Result<Option<Grant>> {
        let plugin = self
            .plan
            .resources
            .get(kind)
            .ok_or_else(|| Error::internal(format!("unknown resource type {kind}")))?;
        let f = self.plan.active[plugin]
            .bindings
            .resources
            .get(kind)
            .ok_or_else(|| Error::internal("resource handler missing"))?;
        Ok(f(r, who, id)?.map(|permissions| Grant {
            resource_type: kind.into(),
            resource_id: id.into(),
            permissions,
        }))
    }

    pub(crate) fn authorize(&self, tx: &Tx, decl: &OperationDecl, input: &Value) -> Result<()> {
        if decl.public {
            return Ok(());
        }
        let grant = match &decl.resource {
            None => None,
            Some(r) => {
                let id = input
                    .get(&r.id)
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| Error::invalid(&r.id, "is required"))?;
                Some(
                    self.grant_for(tx.rd(), tx.who, &r.kind, id)?
                        .ok_or_else(|| Error::not_found(&r.kind))?,
                )
            }
        };
        if let Some(perm) = &decl.permission {
            if !self
                .policy
                .allows(tx.who, perm, grant.as_ref(), &self.plan.table)
            {
                return Err(Error::denied(perm));
            }
        }
        Ok(())
    }

    fn execution_stage(&self, tx: &Tx, op: &str, stage: &'static str, plugin: &str, handler: &str) {
        self.saw(tx.request, op, stage, plugin, handler, &tx.who.subject);
    }

    /// Keep that a stage of a call was reached, and who reached it. Nothing of what was said is kept.
    pub(crate) fn saw(
        &self,
        request: &str,
        operation: &str,
        stage: &'static str,
        plugin: &str,
        handler: &str,
        subject: &str,
    ) {
        use crate::telemetry::{record, Level};
        let at = self.clock.now();
        self.evidence.add(crate::evidence::Step {
            n: 0,
            at,
            request: request.into(),
            operation: operation.into(),
            stage,
            plugin: plugin.into(),
            handler: handler.into(),
            subject: subject.into(),
            outcome: None,
            from: None,
        });
        if self.telemetry.enabled(Level::Debug, "nuah.kernel") {
            self.telemetry.log(record(at, Level::Debug, "nuah.kernel", "operation.stage",
                json!({"operation": operation, "stage": stage, "plugin": plugin, "generation": self.generation}), None, Some(request)));
        }
    }

    fn validate_effective(
        &self,
        tx: &Tx,
        decl: &OperationDecl,
        input: &Value,
        evidence: &mut EffectiveCall,
    ) -> Result<()> {
        schema::validate(&decl.input, input)?;
        self.authorize(tx, decl, input)?;
        if let Some(target) = decl.resource.as_ref().and_then(|r| input[&r.id].as_str()) {
            evidence.targets.insert(target.into());
        }
        Ok(())
    }

    fn run_before(
        &self,
        tx: &mut Tx,
        op: &str,
        decl: &OperationDecl,
        input: &mut Value,
        evidence: &mut EffectiveCall,
    ) -> Result<()> {
        self.validate_effective(tx, decl, input, evidence)?;
        self.execution_stage(tx, op, "requested", &self.plan.ops[op], op);
        let stopped = self.suspended.get().into_iter().flatten();
        if let Some(s) = stopped.into_iter().find(|s| s.operation == op) {
            return Err(Error::new(
                Category::Unsupported,
                "kernel.protection_missing",
                format!(
                    "{op} is stopped: the protection {} has no guard running",
                    s.protection
                ),
            )
            .with_params(json!({"protection": s.protection, "operation": op})));
        }
        for h in self.plan.hooks_on(Stage::Before, op) {
            let f = self.plan.active[&h.plugin].bindings.before[&h.handler].clone();
            let saved = std::mem::replace(&mut tx.plugin, h.plugin.clone());
            let r = match &h.targets[op] {
                None => f(tx, op, input),
                Some(access) => {
                    let given = access.input(input);
                    let mut back = given.clone();
                    match tx.with_savepoint(|tx| f(tx, op, &mut back)) {
                        Ok(()) => access
                            .merge(input, &given, &back)
                            .map(|merged| *input = merged)
                            .map_err(|field| overstepped(&h.plugin, op, &field)),
                        Err(e) if access.veto => Err(e),
                        Err(_) => {
                            tx.plugin = saved;
                            self.execution_stage(tx, op, "before_failed", &h.plugin, &h.handler);
                            continue;
                        }
                    }
                }
            };
            tx.plugin = saved;
            if r.is_err() {
                self.execution_stage(tx, op, "before_refused", &h.plugin, &h.handler);
            }
            r?;
            self.validate_effective(tx, decl, input, evidence)?;
            self.execution_stage(tx, op, "before", &h.plugin, &h.handler);
        }
        Ok(())
    }

    /// Ask the rules of an Operation about the input its handler will get. They only read.
    fn judge(&self, tx: &mut Tx, op: &str, input: &Value) -> Result<()> {
        let owner = &self.plan.ops[op];
        let Some(rules) = self.plan.active[owner].bindings.rules.get(op) else {
            return Ok(());
        };
        let saved = std::mem::replace(&mut tx.plugin, owner.clone());
        let said = tx.reading(
            crate::budget::Budget {
                ms: None,
                calls: None,
            },
            |tx| rules(tx, input),
        );
        tx.plugin = saved;
        let stage = match said {
            Ok(()) => "rules_passed",
            Err(_) => "rules_refused",
        };
        self.execution_stage(tx, op, stage, owner, op);
        said
    }

    /// Validate the request and each effective input in the read transaction before Outbound work.
    pub(crate) fn prepare_outbound(
        &self,
        tx: &mut Tx,
        op: &str,
        mut input: Value,
    ) -> Result<Value> {
        let decl = self
            .op_decl(op)
            .ok_or_else(|| Error::not_found(&format!("operation {op}")))?;
        self.run_before(tx, op, decl, &mut input, &mut EffectiveCall::default())?;
        self.judge(tx, op, &input)?;
        Ok(input)
    }

    pub(crate) fn execute(&self, tx: &mut Tx, op: &str, input: Value) -> Result<Value> {
        self.execute_with_evidence(tx, op, input, &mut EffectiveCall::default())
    }

    fn execute_with_evidence(
        &self,
        tx: &mut Tx,
        op: &str,
        input: Value,
        evidence: &mut EffectiveCall,
    ) -> Result<Value> {
        let owner = self
            .plan
            .ops
            .get(op)
            .ok_or_else(|| Error::not_found(&format!("operation {op}")))?;
        let decl = &self.plan.active[owner].manifest.operations[op];
        let _own = crate::budget::open(decl.limits.budget());
        let mut input = if input.is_null() { json!({}) } else { input };
        self.run_before(tx, op, decl, &mut input, evidence)?;

        let arounds: Vec<_> = self
            .plan
            .hooks_on(Stage::Around, op)
            .into_iter()
            .map(|h| {
                (
                    h.plugin.as_str(),
                    h.handler.as_str(),
                    &self.plan.active[&h.plugin].bindings.around[&h.handler],
                    h.targets[op].as_ref(),
                )
            })
            .collect();
        let handler = &self.plan.active[owner].bindings.ops[op];
        let chain = OperationChain {
            inner: self,
            op,
            decl,
            owner,
            handler,
        };
        let mut output = chain.run(tx, &arounds, input, evidence)?;
        if !decl.output.is_null() {
            schema::validate(&decl.output, &output).map_err(|e| {
                Error::internal(format!("{op} returned the wrong shape: {}", e.message))
            })?;
        }
        if let Some(actual) = evidence.handler_input.take() {
            for h in self.plan.hooks_on(Stage::After, op) {
                let f = self.plan.active[&h.plugin].bindings.after[&h.handler].clone();
                let saved = std::mem::replace(&mut tx.plugin, h.plugin.clone());
                let result = match &h.targets[op] {
                    None => f(tx, op, &actual, &output),
                    Some(access) => {
                        let (input, output) = (access.input(&actual), access.result(&output));
                        match tx.with_savepoint(|tx| f(tx, op, &input, &output)) {
                            Err(_) if !access.veto => {
                                tx.plugin = saved;
                                self.execution_stage(tx, op, "after_failed", &h.plugin, &h.handler);
                                continue;
                            }
                            other => other,
                        }
                    }
                };
                tx.plugin = saved;
                if result.is_err() {
                    self.execution_stage(tx, op, "after_refused", &h.plugin, &h.handler);
                }
                result?;
                self.execution_stage(tx, op, "after", &h.plugin, &h.handler);
            }
        } else {
            self.execution_stage(tx, op, "short_circuit", owner, op);
        }
        if let Some(a) = &decl.affordances {
            self.add_can(tx, a, &mut output)?;
        }
        self.check_size(decl, &output)?;
        // finished too late is not finished
        crate::budget::check()?;
        Ok(output)
    }

    fn check_size(&self, decl: &OperationDecl, out: &Value) -> Result<()> {
        let whole = self.plan.limits.output_bytes;
        crate::budget::check_size(out, decl.limits.output_bytes.unwrap_or(whole).min(whole))
    }

    fn add_can(&self, tx: &Tx, a: &Affordances, out: &mut Value) -> Result<()> {
        let mut cache: HashMap<String, Vec<String>> = HashMap::new();
        let mut targets: Vec<&mut Value> = vec![];
        let mut cur = &mut *out;
        if !a.at.is_empty() {
            for part in a.at.split('.') {
                match cur.get_mut(part) {
                    Some(v) => cur = v,
                    None => return Ok(()),
                }
            }
        }
        match cur {
            Value::Array(items) => targets.extend(items.iter_mut()),
            v @ Value::Object(_) => targets.push(v),
            _ => {}
        }
        for obj in targets {
            let Some(id) = obj
                .get(&a.id)
                .and_then(|v| v.as_str())
                .map(|s| s.to_string())
            else {
                continue;
            };
            if !cache.contains_key(&id) {
                let can = match self.grant_for(tx.rd(), tx.who, &a.kind, &id)? {
                    None => vec![],
                    Some(g) => g
                        .permissions
                        .iter()
                        .filter(|p| self.policy.allows(tx.who, p, Some(&g), &self.plan.table))
                        .cloned()
                        .collect(),
                };
                cache.insert(id.clone(), can);
            }
            obj["can"] = json!(cache[&id]);
        }
        Ok(())
    }
}

#[derive(Default)]
struct EffectiveCall {
    targets: BTreeSet<String>,
    handler_input: Option<Value>,
    refusal: Option<Error>,
}

struct OperationChain<'a> {
    inner: &'a Inner,
    op: &'a str,
    decl: &'a OperationDecl,
    owner: &'a str,
    handler: &'a OpFn,
}

impl OperationChain<'_> {
    fn run(
        &self,
        tx: &mut Tx,
        arounds: &[(&str, &str, &AroundFn, Option<&HookAccess>)],
        input: Value,
        evidence: &mut EffectiveCall,
    ) -> Result<Value> {
        let Some(((plugin, name, hook, access), rest)) = arounds.split_first() else {
            if let Err(e) = self.inner.judge(tx, self.op, &input) {
                evidence.refusal = Some(e.clone());
                return Err(e);
            }
            let saved = std::mem::replace(&mut tx.plugin, self.owner.into());
            self.inner
                .execution_stage(tx, self.op, "handler_attempt", self.owner, self.op);
            let ran_input = input.clone();
            let result = (self.handler)(tx, input);
            tx.plugin = saved;
            match &result {
                Ok(_) => {
                    evidence.handler_input = Some(ran_input);
                    self.inner.execution_stage(
                        tx,
                        self.op,
                        "handler_completed",
                        self.owner,
                        self.op,
                    );
                }
                Err(error) => {
                    if matches!(
                        error.category,
                        Category::Denied | Category::Unauthenticated | Category::NotFound
                    ) {
                        evidence.refusal = Some(error.clone());
                    }
                    self.inner
                        .execution_stage(tx, self.op, "handler_failed", self.owner, self.op);
                }
            }
            return result;
        };

        let saved = std::mem::replace(&mut tx.plugin, (*plugin).into());
        let result = tx.with_savepoint(|tx| {
            let mut used = false;
            let given = access.map_or_else(|| input.clone(), |a| a.input(&input));
            let mut real: Option<Value> = None;
            let mut next = |tx: &mut Tx, back: Value| {
                if used {
                    return Err(Error::internal("an around hook called next twice"));
                }
                used = true;
                let input = match access {
                    None => back,
                    Some(a) => a.merge(&input, &given, &back).map_err(|field| {
                        let error = overstepped(plugin, self.op, &field);
                        evidence.refusal = Some(error.clone());
                        error
                    })?,
                };
                if let Err(error) = self
                    .inner
                    .validate_effective(tx, self.decl, &input, evidence)
                {
                    evidence.refusal = Some(error.clone());
                    self.inner
                        .execution_stage(tx, self.op, "continuation_refused", plugin, name);
                    return Err(error);
                }
                self.inner
                    .execution_stage(tx, self.op, "continued", plugin, name);
                let output = tx.with_savepoint(|tx| self.run(tx, rest, input, evidence))?;
                Ok(match access {
                    None => output,
                    Some(a) => {
                        let shown = a.result(&output);
                        real = Some(output);
                        shown
                    }
                })
            };
            let output = hook(tx, self.op, given.clone(), &mut next);
            if !used {
                let stage = if output.is_ok() {
                    "answered"
                } else {
                    "around_refused"
                };
                self.inner.execution_stage(tx, self.op, stage, plugin, name);
            }
            // A Hook can recover from an ordinary handler failure. It cannot override a mandatory refusal.
            match &evidence.refusal {
                Some(error) => Err(error.clone()),
                None => match (access, output) {
                    (None, output) | (_, output @ Err(_)) => output,
                    (Some(a), Ok(answer)) => match real {
                        Some(whole) if a.result(&whole) == answer => Ok(whole),
                        _ if a.answers => Ok(answer),
                        _ => Err(overstepped(plugin, self.op, "the result")),
                    },
                },
            }
        });
        if result.is_err() {
            evidence.handler_input = None;
        }
        tx.plugin = saved;
        result
    }
}

/// Counts a call while it runs, so a stop can wait for it (ADR 0135).
struct InFlight<'a>(&'a Inner);
impl<'a> InFlight<'a> {
    fn enter(inner: &'a Inner) -> Self {
        inner
            .inflight
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        InFlight(inner)
    }
}
impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0
            .inflight
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}
