// SPDX-License-Identifier: Apache-2.0
//! Pulse (what one Subject sees of the Event log) and durable Listeners ([ADR 0003]).
//!
//! [ADR 0003]: https://docs.addaui.com/nuah/adr/0003-one-change-record-scoped-audience-durable-listeners/

use crate::core::{Core, Inner};
use crate::db::*;
use crate::error::{Error, Result};
use crate::plugin::*;
use crate::ports::Identity;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const SCAN: usize = 200;
/// The largest Signal, serialized.
pub const SIGNAL_MAX: usize = 16 * 1024;
/// How long a Signal waits in memory for a stream to pick it up.
pub const SIGNAL_KEEP_MS: Millis = 10_000;

/// A [Signal](https://docs.addaui.com/nuah/references/glossary/#signal) as one Subject receives it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PulseSignal {
    /// Its place among Signals (not a Pulse cursor).
    pub seq: u64,
    pub kind: String,
    pub data: Value,
    pub at: Millis,
    pub actor: String,
}

/// The Signals of the last few seconds, in memory only.
#[derive(Default)]
pub(crate) struct Signals {
    next: u64,
    items: std::collections::VecDeque<(u64, Millis, String, Event)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PulseEvent {
    pub cursor: String,
    pub kind: String,
    pub data: Value,
    pub at: Millis,
    pub actor: String,
    pub operation: String,
    /// The request that made the event, and the caller's correlation id when it gave one (ADR 0130).
    #[serde(default)]
    pub request: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation: Option<String>,
    /// The API key the call came in through, when it did (ADR 0132).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PulseBatch {
    pub events: Vec<PulseEvent>,
    /// Hand this back to continue. Opaque.
    pub cursor: String,
    /// The cursor is older than the log keeps: reload everything, then follow from `cursor`.
    pub reset: bool,
    /// There may be more right now.
    pub more: bool,
}

fn parse_cursor(c: &str) -> Result<u64> {
    c.strip_prefix('c')
        .and_then(|n| n.parse().ok())
        .ok_or_else(|| Error::invalid("cursor", "is not a Pulse cursor"))
}

impl Inner {
    pub(crate) fn visible(&self, r: &dyn DbRead, a: &Audience, subject: &str) -> Result<bool> {
        match a {
            Audience::Subject { subject: s } => Ok(s == subject),
            Audience::Scope { scope, id } => {
                let Some(owner) = self.plan.scopes.get(scope) else {
                    return Ok(false);
                };
                let f = &self.plan.active[owner].bindings.scopes[scope];
                f(r, id, subject)
            }
        }
    }
}

impl Inner {
    pub(crate) fn send_signals(&self, actor: &str, list: Vec<Event>) {
        let now = self.clock.now();
        {
            let mut s = self.signals.lock().unwrap_or_else(|e| e.into_inner());
            while s
                .items
                .front()
                .is_some_and(|(_, at, _, _)| now - at > SIGNAL_KEEP_MS)
            {
                s.items.pop_front();
            }
            for ev in list {
                s.next += 1;
                let seq = s.next;
                s.items.push_back((seq, now, actor.to_string(), ev));
            }
        }
        // Wake the streams; the value is the log's own, unchanged.
        self.wake.send_modify(|_| {});
    }
}

impl Core {
    /// Where a stream starts following Signals: only those sent from now on.
    pub fn signal_now(&self) -> u64 {
        self.inner
            .signals
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .next
    }

    /// The Signals after `after` that `who` may receive (resolved now, as Pulse resolves an Audience), and where to continue.
    /// Signals older than ten seconds are gone.
    pub fn signals(&self, who: &Identity, after: u64) -> Result<(Vec<PulseSignal>, u64)> {
        self.host_only()?;
        self.signals_of(who, after)
    }

    /// Like `signals`, for whoever this credential belongs to now. A plugin's service follows people only this way.
    pub fn signals_for(
        &self,
        credential: Option<&str>,
        after: u64,
    ) -> Result<(Vec<PulseSignal>, u64)> {
        self.signals_of(&self.authenticate(credential)?, after)
    }

    fn signals_of(&self, who: &Identity, after: u64) -> Result<(Vec<PulseSignal>, u64)> {
        let inner = &*self.inner;
        let now = inner.clock.now();
        let (list, next) = {
            let s = inner.signals.lock().unwrap_or_else(|e| e.into_inner());
            let list: Vec<_> = s
                .items
                .iter()
                .filter(|(seq, at, _, _)| *seq > after && now - at <= SIGNAL_KEEP_MS)
                .cloned()
                .collect();
            (list, s.next)
        };
        if list.is_empty() {
            return Ok((vec![], next.max(after)));
        }
        let mut out = vec![];
        inner.db.read(&mut |r| {
            out.clear();
            for (seq, at, actor, ev) in &list {
                if inner.visible(r, &ev.audience, &who.subject)? {
                    out.push(PulseSignal {
                        seq: *seq,
                        kind: ev.kind.clone(),
                        data: ev.data.clone(),
                        at: *at,
                        actor: actor.clone(),
                    });
                }
            }
            Ok(())
        })?;
        Ok((out, next.max(after)))
    }

    /// The newest cursor: where a Face that has just loaded its state starts following.
    pub fn pulse_now(&self) -> Result<String> {
        let mut latest = 0;
        self.inner.db.read(&mut |r| {
            latest = r.latest_change()?;
            Ok(())
        })?;
        Ok(format!("c{latest}"))
    }

    /// The Events `who` may see after `after`, in commit order. Scopes are resolved now, so someone
    /// removed from a group stops receiving its Events.
    pub fn pulse(&self, who: &Identity, after: Option<&str>, limit: usize) -> Result<PulseBatch> {
        self.host_only()?;
        self.pulse_of(who, after, limit)
    }

    /// Like `pulse`, for whoever this credential belongs to now: a stream ends when the session does. A plugin's service follows
    /// people only this way.
    pub fn pulse_for(
        &self,
        credential: Option<&str>,
        after: Option<&str>,
        limit: usize,
    ) -> Result<PulseBatch> {
        self.pulse_of(&self.authenticate(credential)?, after, limit)
    }

    fn pulse_of(&self, who: &Identity, after: Option<&str>, limit: usize) -> Result<PulseBatch> {
        let inner = &*self.inner;
        let mut out: Option<PulseBatch> = None;
        let after_seq = match after {
            Some(c) => Some(parse_cursor(c)?),
            None => None,
        };
        inner.db.read(&mut |r| {
            let latest = r.latest_change()?;
            let Some(from) = after_seq else {
                out = Some(PulseBatch {
                    events: vec![],
                    cursor: format!("c{latest}"),
                    reset: false,
                    more: false,
                });
                return Ok(());
            };
            let oldest = r.oldest_change()?;
            if oldest > 0 && from + 1 < oldest {
                out = Some(PulseBatch {
                    events: vec![],
                    cursor: format!("c{latest}"),
                    reset: true,
                    more: false,
                });
                return Ok(());
            }
            let records = r.changes_after(from, SCAN)?;
            let mut events = vec![];
            let mut cursor = from;
            let mut more = false;
            for rec in &records {
                let mut mine = vec![];
                for ev in &rec.events {
                    if inner.visible(r, &ev.audience, &who.subject)? {
                        mine.push(PulseEvent {
                            cursor: format!("c{}", rec.seq),
                            kind: ev.kind.clone(),
                            data: ev.data.clone(),
                            at: rec.at,
                            actor: rec.actor.clone(),
                            operation: rec.operation.clone(),
                            request: rec.request.clone(),
                            correlation: rec.correlation.clone(),
                            via: rec.via.clone(),
                        });
                    }
                }
                if !events.is_empty() && events.len() + mine.len() > limit {
                    more = true;
                    break;
                }
                events.extend(mine);
                cursor = rec.seq;
            }
            if !more && records.len() == SCAN {
                more = true;
            }
            out = Some(PulseBatch {
                events,
                cursor: format!("c{cursor}"),
                reset: false,
                more,
            });
            Ok(())
        })?;
        Ok(out.expect("pulse ran"))
    }

    /// Forget all but the newest `keep` change records. A Pulse cursor older than that gets a reset.
    pub fn prune_log(&self, keep: usize) -> Result<()> {
        self.host_only()?;
        self.inner.db.write(&mut |w| w.prune_changes(keep))
    }

    /// Deliver committed Events to every Listener that has not seen them yet, each in its own
    /// transaction with its own stored cursor. At least once: a Listener whose handler fails is retried
    /// from where it was. Returns how many deliveries succeeded; the first failure, if any, is returned
    /// after every Listener has had its turn.
    pub fn drain_listeners(&self) -> Result<usize> {
        self.host_only()?;
        let inner = &*self.inner;
        let mut delivered = 0;
        let mut first_err: Option<Error> = None;
        for (pid, a) in &inner.plan.active {
            for l in &a.manifest.listeners {
                loop {
                    match inner.run_listener(pid, l, &a.bindings.listeners[&l.id]) {
                        Ok(0) => break,
                        Ok(n) => delivered += n,
                        Err(e) => {
                            first_err.get_or_insert(e);
                            break;
                        }
                    }
                }
            }
        }
        match first_err {
            Some(e) => Err(e),
            None => Ok(delivered),
        }
    }
}

pub(crate) fn pattern_matches(patterns: &[String], kind: &str) -> bool {
    patterns.iter().any(|p| match p.strip_suffix(".*") {
        Some(prefix) => kind.starts_with(&format!("{prefix}.")),
        None => p == "*" || p == kind,
    })
}

impl Inner {
    /// Make sure every Listener has a cursor; a new one starts at "now".
    pub(crate) fn init_listener_cursors(&self) -> Result<()> {
        self.db.write(&mut |w| {
            let latest = w.latest_change()?;
            let now = self.clock.now();
            for (pid, a) in &self.plan.active {
                for l in &a.manifest.listeners {
                    let id = format!("{pid}:{}", l.id);
                    if w.get("_cursors", &id)?.is_none() {
                        w.put(
                            "_cursors",
                            &id,
                            "kernel",
                            json!({"seq": latest}),
                            Expect::Any,
                            now,
                        )?;
                    }
                }
            }
            Ok(())
        })
    }

    /// One batch for one Listener. Returns the number of Events delivered (0 when caught up).
    fn run_listener(
        &self,
        plugin: &str,
        l: &crate::manifest::ListenerDecl,
        f: &ListenerFn,
    ) -> Result<usize> {
        let cursor_id = format!("{plugin}:{}", l.id);
        let who = Identity {
            subject: format!("listener:{cursor_id}"),
            display: cursor_id.clone(),
            roles: vec![],
            via: None,
            limits: None,
            acting_for: None,
        };
        let mut delivered = 0usize;
        // request, operation and whether it was heard; told once it is settled
        let mut heard: Vec<(String, String)> = vec![];
        let mut failure: Option<Error> = None;
        let mut committed: Option<u64> = None;
        let mut signals: Vec<Event> = vec![];
        let _whole = crate::budget::open(self.plan.limits.transaction);
        let write = self.db.write(&mut |w| {
            delivered = 0;
            heard.clear();
            failure = None;
            committed = None;
            signals.clear();
            let from = w
                .get("_cursors", &cursor_id)?
                .and_then(|d| d.body["seq"].as_u64())
                .unwrap_or(0);
            let records = w.changes_after(from, 50)?;
            let Some(last) = records.last().map(|r| r.seq) else {
                return Ok(());
            };
            let request = self.ids.new_id();
            let _heard = crate::hush::open();
            let (mut events, mut docs) = (vec![], vec![]);
            {
                let mut tx = Tx {
                    inner: self,
                    plugin: plugin.into(),
                    who: &who,
                    request: &request,
                    h: Handle::W(&mut *w),
                    events: &mut events,
                    docs: &mut docs,
                    signals: vec![],
                    depth: 0,
                    secrets: Default::default(),
                    provide_data: Value::Null,
                    system: false,
                };
                for rec in &records {
                    for ev in &rec.events {
                        let Some(member) = self.plan.may_hear(plugin, l, &ev.kind) else {
                            continue;
                        };
                        let d = Delivery {
                            seq: rec.seq,
                            at: rec.at,
                            actor: rec.actor.clone(),
                            operation: rec.operation.clone(),
                            event: ev.clone(),
                            member,
                        };
                        heard.push((rec.request.clone(), rec.operation.clone()));
                        // what a Listener says of it has the same causes
                        let _because = crate::delegation::because(ev.causes.clone());
                        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            f(&mut tx, &d).and_then(|_| crate::budget::check())
                        }));
                        match r {
                            Ok(Ok(())) => delivered += 1,
                            Ok(Err(e)) => {
                                failure = Some(e);
                                return Err(Error::internal("listener failed"));
                            }
                            Err(_) => {
                                failure = Some(Error::internal("a listener panicked"));
                                return Err(Error::internal("listener failed"));
                            }
                        }
                    }
                }
                signals = std::mem::take(&mut tx.signals);
            }
            let now = self.clock.now();
            w.put(
                "_cursors",
                &cursor_id,
                "kernel",
                json!({"seq": last}),
                Expect::Any,
                now,
            )?;
            if !events.is_empty() || !docs.is_empty() {
                committed = Some(w.append_change(ChangeRecord {
                    seq: 0,
                    at: now,
                    actor: who.subject.clone(),
                    request,
                    correlation: None,
                    via: None,
                    acting_for: None,
                    operation: format!("listener:{cursor_id}"),
                    docs,
                    events,
                })?);
            }
            // Count batches that only skipped events as progress too, so the loop ends.
            if delivered == 0 {
                delivered = 0;
            }
            Ok(())
        });
        let saw = |(request, op): &(String, String), stage| {
            self.saw(request, op, stage, plugin, &l.id, &who.subject)
        };
        if let Some(e) = failure {
            // the batch is undone; only the one that failed is known to have been tried
            heard
                .last()
                .into_iter()
                .for_each(|h| saw(h, "listener_failed"));
            return Err(e);
        }
        write?;
        heard.iter().for_each(|h| saw(h, "listener_delivered"));
        if !signals.is_empty() {
            self.send_signals(&who.subject, signals);
        }
        if let Some(seq) = committed {
            let _ = self.wake.send(seq);
        }
        // Progress is made whenever the cursor moved, even if nothing matched.
        let mut more = 0usize;
        self.db.read(&mut |r| {
            let at = r
                .get("_cursors", &cursor_id)?
                .and_then(|d| d.body["seq"].as_u64())
                .unwrap_or(0);
            more = if r.latest_change()? > at { 1 } else { 0 };
            Ok(())
        })?;
        Ok(delivered.max(more))
    }
}

impl crate::resolver::Plan {
    /// A plugin hears its own Events, and another's when the grant names that plugin and the kind. Answers whether it hears this one and,
    /// for a Listener on an import, the member it stands for.
    pub(crate) fn may_hear(
        &self,
        plugin: &str,
        l: &crate::manifest::ListenerDecl,
        kind: &str,
    ) -> Option<Option<String>> {
        let owner = self.events.get(kind)?;
        let member = match &l.from {
            None => pattern_matches(&l.on, kind).then_some(None)?,
            Some(alias) => {
                let bound = self.imports.get(plugin)?.get(alias)?;
                let from = bound.providers.iter().find(|p| p.plugin == *owner)?;
                let found = from
                    .events
                    .iter()
                    .find(|(m, k)| *k == kind && l.on.contains(m))?;
                Some(found.0.clone())
            }
        };
        let grant = format!("event:{owner}:{kind}");
        let granted = self.grants.get(plugin);
        (owner == plugin || granted.is_some_and(|g| g.contains(&grant))).then_some(member)
    }
}
