// SPDX-License-Identifier: Apache-2.0
//! Time and work have an end (doctrine EXT-03, RUNTIME-05; ADR 0237, 0345): one budget for a call and everything it sets off. Native
//! code cannot be stopped from outside, so a late plugin is refused at its next step, and nothing it wrote is kept.
mod common;
#[path = "common/library.rs"]
mod library;
use common::*;
use library::*;
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Log = Arc<Mutex<Vec<Value>>>;

/// Does what its input says: sleeps, writes, calls itself.
struct Worker {
    limits: Value,
    log: Log,
}
fn work(tx: &mut Tx, i: &Value) -> Result<Value> {
    if let Some(ms) = i["sleep"].as_u64() {
        std::thread::sleep(Duration::from_millis(ms));
    }
    if let Some(id) = i["write"].as_str() {
        tx.put("work.items", id, json!({}), Expect::Any)?;
    }
    for _ in 0..i["times"].as_u64().unwrap_or(0) {
        tx.call("work.small", json!({}))?;
    }
    if !i["then"].is_null() {
        let r = tx.call(i["op"].as_str().unwrap_or("work.do"), i["then"].clone());
        if i["shrug"] == true {
            return Ok(json!({"inner": r.is_ok()}));
        }
        r?;
    }
    Ok(json!({"text": "x".repeat(i["size"].as_u64().unwrap_or(0) as usize)}))
}
impl Plugin for Worker {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": "@test/work", "version": "1.0.0", "namespaces": ["work"],
            "requires": {"capabilities": ["emit", "net"]},
            "data": {"schema": {"version": 1, "collections": {"work.items": {"type": "object", "properties": {}}}}},
            "events": {"work.done": {}},
            "listeners": [{"id": "work.late", "on": ["work.done"], "handler": "work.late"}],
            "operations": {
                "work.do": {"kind": "command"},
                "work.tight": {"kind": "command", "limits": self.limits},
                "work.small": {"kind": "query"},
                "work.look": {"kind": "query", "limits": self.limits},
                "work.tell": {"kind": "command"},
                "work.ids": {"kind": "query"},
                "work.out": {"kind": "outbound", "limits": self.limits}}}))
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("work.do", |tx, i| work(tx, &i));
        b.op("work.tight", |tx, i| work(tx, &i));
        b.op("work.look", |tx, i| work(tx, &i));
        b.op("work.small", |_, _| Ok(json!({})));
        b.op("work.tell", |tx, i| {
            tx.emit("work.done", Audience::subject("ann"), i)?;
            Ok(json!({}))
        });
        b.op("work.ids", |tx, _| {
            Ok(json!(tx
                .query("work.items", &Query::new())?
                .items
                .into_iter()
                .map(|d| d.id)
                .collect::<Vec<_>>()))
        });
        b.listener("work.late", |tx, d| work(tx, &d.event.data).map(|_| ()));
        let log = self.log.clone();
        b.outbound("work.out", move |o, i| {
            if i["within"] == true {
                let r = o.call_within("work.do", i["then"].clone(), Duration::from_secs(5));
                return Ok(json!({"inner": r.is_ok()}));
            }
            if let Some(ms) = i["sleep"].as_u64() {
                std::thread::sleep(Duration::from_millis(ms));
            }
            if i["fetch"] == true {
                let r = o.net()?.fetch(&NetRequest::get("http://example.test/"));
                log.lock().unwrap().push(json!(r.is_ok()));
            }
            if !i["then"].is_null() {
                o.call("work.do", i["then"].clone())?;
            }
            Ok(json!({"done": true}))
        });
    }
}
/// A network that notes how long it was given.
struct Wire(Log);
impl Net for Wire {
    fn name(&self) -> &str {
        "wire"
    }
    fn fetch(&self, r: &NetRequest) -> Result<NetResponse> {
        self.0.lock().unwrap().push(json!(r.timeout_ms));
        Err(Error::internal("nothing there"))
    }
}
struct WirePlugin(Log);
impl Plugin for WirePlugin {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": "@test/wire", "version": "1.0.0", "fills": "net"}))
            .unwrap()
    }
    fn fill(&self, _: &Value) -> Result<Option<PortImpl>> {
        Ok(Some(PortImpl::Net(Arc::new(Wire(self.0.clone())))))
    }
}
fn start(op: Value, whole: Value) -> (Core, Log) {
    let log = Log::default();
    let core = try_start(op, whole, &log).unwrap_or_else(|p| panic!("{p:#?}"));
    (core, log)
}
fn try_start(op: Value, whole: Value, log: &Log) -> std::result::Result<Core, Vec<Problem>> {
    let clock = FixedClock::at(1_000_000);
    let plugins: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(Worker {
            limits: op,
            log: log.clone(),
        }),
        Arc::new(WirePlugin(log.clone())),
    ];
    start_profile(&fresh(), &clock, plugins, |p| {
        p.limits = serde_json::from_value(whole).unwrap();
        p.grants
            .insert("@test/work".into(), vec!["emit".into(), "net".into()]);
    })
}
fn ann() -> Identity {
    person("ann", &["member"])
}
fn go(core: &Core, op: &str, i: Value) -> Result<Value> {
    run(core, &ann(), op, i)
}
fn ids(core: &Core) -> Value {
    go(core, "work.ids", json!({})).unwrap()
}
fn why(r: Result<Value>) -> String {
    r.unwrap_err().reason.unwrap_or_default()
}

#[test]
fn a_late_command_leaves_nothing_behind() {
    let (core, _) = start(json!({"ms": 40}), json!({}));
    assert_eq!(
        why(go(&core, "work.tight", json!({"write": "a", "sleep": 80}))),
        "kernel.timeout"
    );
    // even when all it did late was to finish
    assert_eq!(
        why(go(&core, "work.look", json!({"sleep": 80}))),
        "kernel.timeout"
    );
    assert_eq!(ids(&core), json!([]));
    go(&core, "work.tight", json!({"write": "b"})).unwrap();
    assert_eq!(ids(&core), json!(["b"]));
}

#[test]
fn what_a_call_sets_off_spends_the_same_time() {
    let (core, _) = start(json!({"ms": 60}), json!({"transaction": {"ms": 10_000}}));
    // the inner operation may take ten seconds by itself, not here
    let slow = json!({"write": "a", "then": {"sleep": 100, "write": "b"}});
    assert_eq!(why(go(&core, "work.tight", slow.clone())), "kernel.timeout");
    // and shrugging off the inner refusal does not buy more time
    let mut shrug = slow;
    shrug["shrug"] = json!(true);
    assert_eq!(why(go(&core, "work.tight", shrug)), "kernel.timeout");
    assert_eq!(ids(&core), json!([]));
}

#[test]
fn an_optional_helper_that_is_late_can_be_done_without() {
    let (core, _) = start(json!({"ms": 40}), json!({}));
    let r = go(&core, "work.do", json!({"write": "a", "op": "work.tight", "then": {"write": "b", "sleep": 80}, "shrug": true})).unwrap();
    assert_eq!(r, json!({"inner": false}));
    assert_eq!(ids(&core), json!(["a"]));
}

#[test]
fn the_number_of_calls_has_an_end_wherever_they_are_made() {
    let (core, _) = start(json!({"calls": 10}), json!({}));
    go(&core, "work.tight", json!({"times": 10})).unwrap();
    assert_eq!(
        why(go(&core, "work.tight", json!({"times": 11, "write": "a"}))),
        "kernel.too_much_work"
    );
    // two levels share the ten, and hiding the refusal does not help
    let deep = json!({"times": 6, "then": {"times": 6}, "write": "a", "shrug": true});
    assert_eq!(why(go(&core, "work.tight", deep)), "kernel.too_much_work");
    assert_eq!(ids(&core), json!([]));
    // the next call starts anew
    go(&core, "work.tight", json!({"times": 10})).unwrap();
}

#[test]
fn an_answer_that_is_too_large_is_refused_and_undone() {
    let (core, _) = start(json!({"output_bytes": 1000}), json!({"output_bytes": 5000}));
    go(&core, "work.tight", json!({"size": 900})).unwrap();
    assert_eq!(
        why(go(&core, "work.tight", json!({"size": 1100, "write": "a"}))),
        "kernel.answer_too_large"
    );
    go(&core, "work.do", json!({"size": 4000})).unwrap();
    assert_eq!(
        why(go(&core, "work.do", json!({"size": 5000, "write": "a"}))),
        "kernel.answer_too_large"
    );
    assert_eq!(ids(&core), json!([]));
}

#[test]
fn outbound_work_passes_its_deadline_on() {
    let (core, log) = start(json!({"ms": 300}), json!({}));
    go(&core, "work.out", json!({"fetch": true})).unwrap();
    let given = log.lock().unwrap()[0].as_u64().unwrap();
    assert!(given <= 300, "{given}");
    log.lock().unwrap().clear();
    // after it no request leaves and no call starts
    go(&core, "work.out", json!({"sleep": 350, "fetch": true})).unwrap();
    assert_eq!(*log.lock().unwrap(), vec![json!(false)]);
    assert_eq!(
        why(go(
            &core,
            "work.out",
            json!({"sleep": 350, "then": {"write": "a"}})
        )),
        "kernel.timeout"
    );
    // on a thread of its own the work is still under it
    let r = go(
        &core,
        "work.out",
        json!({"within": true, "then": {"sleep": 400, "write": "a"}}),
    )
    .unwrap();
    assert_eq!(r, json!({"inner": false}));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(ids(&core), json!([]));
}

#[test]
fn a_late_listener_keeps_nothing_and_the_command_before_it_stands() {
    let (core, _) = start(json!({}), json!({"transaction": {"ms": 60}}));
    go(&core, "work.tell", json!({"write": "late", "sleep": 120})).unwrap();
    let e = core.drain_listeners().unwrap_err();
    assert_eq!(e.reason.as_deref(), Some("kernel.timeout"));
    assert_eq!(ids(&core), json!([]));
}

#[test]
fn without_a_word_a_transaction_ends_and_outbound_work_does_not() {
    let l = WorkLimits::default();
    assert_eq!(
        l.transaction,
        Budget {
            ms: Some(30_000),
            calls: Some(10_000)
        }
    );
    assert_eq!(
        l.outbound,
        Budget {
            ms: None,
            calls: None
        }
    );
    // the operator's word is the ceiling: an operation asking for more is held to it
    let (core, _) = start(json!({"ms": 60_000}), json!({"transaction": {"ms": 50}}));
    let begun = Instant::now();
    assert_eq!(
        why(go(&core, "work.tight", json!({"sleep": 90, "times": 1}))),
        "kernel.timeout"
    );
    assert!(begun.elapsed() < Duration::from_secs(5));
}

#[test]
fn a_limit_of_nothing_stops_the_start() {
    let log = Log::default();
    for (op, whole) in [
        (json!({"ms": 0}), json!({})),
        (json!({}), json!({"transaction": {"calls": 0}})),
    ] {
        let Err(ps) = try_start(op, whole, &log) else {
            panic!("accepted")
        };
        assert!(ps.iter().any(|p| p.code == "bad_limit"), "{ps:#?}");
    }
}

#[test]
fn a_query_only_reads_also_when_a_command_asks_it() {
    let (core, _) = start(json!({}), json!({}));
    let r = go(
        &core,
        "work.do",
        json!({"op": "work.look", "then": {"write": "sneaked"}}),
    );
    assert!(r.unwrap_err().message.contains("may not write"));
    assert_eq!(ids(&core), json!([]));
    go(
        &core,
        "work.do",
        json!({"write": "mine", "op": "work.look", "then": {}}),
    )
    .unwrap();
}
