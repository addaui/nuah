// SPDX-License-Identifier: Apache-2.0
//! How many documents may be in one state (doctrine RULE-03; ADR 0323): counted by the Core in the transaction that writes, on every
//! way into that state.
mod common;
#[path = "common/library.rs"]
mod library;
use common::*;
use library::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::{Arc, Barrier};

/// Seats: a room holds three open ones, a person may hold `max_mine` in all.
fn seats(limits: Value) -> Store {
    Store {
        id: "@test/seats",
        ns: "seat",
        resources: vec![],
        extract: None,
        schema: json!({"version": 1, "collections": {"seat.items": {"type": "object", "x-most": limits,
            "properties": {"room": {"type": "string"}, "by": {"type": "string"}, "state": {"type": "string"}, "note": {"type": "string"}}}}}),
    }
}
fn room() -> Value {
    json!([{"name": "seats", "per": ["room"], "where": {"state": "open"}, "most": 3}])
}
fn ann() -> Identity {
    person("ann", &["member"])
}
fn start(limits: Value) -> Core {
    let clock = FixedClock::at(1_000_000);
    start_on(&fresh(), &clock, vec![Arc::new(seats(limits))], &[])
        .unwrap_or_else(|p| panic!("{p:#?}"))
}
fn seat(core: &Core, id: &str, room: &str, state: &str) -> Result<Value> {
    put(
        core,
        &ann(),
        "seat.items",
        id,
        json!({"room": room, "state": state}),
    )
}
use nuah_adapters::FixedClock;

#[test]
fn every_way_into_the_state_is_counted() {
    let core = start(room());
    for id in ["a", "b", "c"] {
        seat(&core, id, "red", "open").unwrap();
    }
    // creating a fourth
    let e = seat(&core, "d", "red", "open").unwrap_err();
    assert_eq!(e.category, Category::Conflict);
    assert_eq!(e.reason.as_deref(), Some("kernel.limit_reached"));
    assert_eq!(e.params, json!({"limit": "seats", "most": 3}));
    assert_eq!(get(&core, &ann(), "seat.items", "d"), Value::Null);
    // another room is another count, a closed seat is not counted
    seat(&core, "d", "blue", "open").unwrap();
    seat(&core, "e", "red", "closed").unwrap();
    // reopening it, and moving one in from elsewhere, are counted as well
    assert!(seat(&core, "e", "red", "open").is_err());
    assert!(seat(&core, "d", "red", "open").is_err());
    // changing one that is counted already is not an entry
    put(
        &core,
        &ann(),
        "seat.items",
        "a",
        json!({"room":"red","state":"open","note":"by the window"}),
    )
    .unwrap();
    // leaving makes room, by closing or by deleting
    seat(&core, "a", "red", "closed").unwrap();
    seat(&core, "e", "red", "open").unwrap();
    remove(&core, &ann(), "seat.items", "b").unwrap();
    seat(&core, "d", "red", "open").unwrap();
    assert!(seat(&core, "f", "red", "open").is_err());
}

#[test]
fn a_new_one_and_a_reopened_one_race_for_the_last_place() {
    for _ in 0..20 {
        let core = start(room());
        for id in ["a", "b"] {
            seat(&core, id, "red", "open").unwrap();
        }
        seat(&core, "old", "red", "closed").unwrap();
        let gate = Arc::new(Barrier::new(2));
        let runs: Vec<_> = ["old", "new"]
            .into_iter()
            .map(|id| {
                let (core, gate) = (core.clone(), gate.clone());
                std::thread::spawn(move || {
                    gate.wait();
                    seat(&core, id, "red", "open").is_ok()
                })
            })
            .collect();
        let won = runs
            .into_iter()
            .filter(|_| true)
            .map(|r| r.join().unwrap())
            .filter(|ok| *ok)
            .count();
        assert_eq!(won, 1);
    }
}

#[test]
fn a_setting_moves_the_limit_and_what_is_over_it_stays() {
    let limits =
        json!([{"name": "mine", "per": ["by"], "most": {"setting": "max_mine", "else": 2}}]);
    let (db, clock) = (fresh(), FixedClock::at(1_000_000));
    let start = |setting: Option<u64>| {
        let mut p = seats(limits.clone());
        p.id = "@test/seats";
        let core = start_with(
            &db,
            &clock,
            Arc::new(p),
            setting.map(|n| json!({"max_mine": n})),
        );
        core.unwrap_or_else(|p| panic!("{p:#?}"))
    };
    let mine = |core: &Core, id: &str| put(core, &ann(), "seat.items", id, json!({"by": "ann"}));
    let core = start(None);
    mine(&core, "a").unwrap();
    mine(&core, "b").unwrap();
    assert!(mine(&core, "c").is_err());
    drop(core);
    let core = start(Some(3));
    mine(&core, "c").unwrap();
    drop(core);
    // lowered below what is there: nothing is lost, what is there can be changed, and nothing enters until there is room
    let core = start(Some(1));
    put(
        &core,
        &ann(),
        "seat.items",
        "a",
        json!({"by": "ann", "note": "kept"}),
    )
    .unwrap();
    assert!(mine(&core, "d").is_err());
    remove(&core, &ann(), "seat.items", "a").unwrap();
    remove(&core, &ann(), "seat.items", "b").unwrap();
    assert!(mine(&core, "d").is_err());
    remove(&core, &ann(), "seat.items", "c").unwrap();
    mine(&core, "d").unwrap();
}

#[test]
fn a_limit_that_makes_no_sense_stops_the_start() {
    for (wrong, says) in [
        (json!([{"name": "x", "per": ["rom"], "most": 1}]), "rom"),
        (
            json!([{"name": "x", "where": {"stat": "open"}, "most": 1}]),
            "stat",
        ),
        (json!([{"name": "x", "most": -1}]), "x-most"),
        (
            json!([{"name": "x", "most": 1}, {"name": "x", "most": 2}]),
            "twice",
        ),
        (json!([{"name": "x", "most": 1, "unless": true}]), "unless"),
    ] {
        let clock = FixedClock::at(1);
        let Err(ps) = start_on(&fresh(), &clock, vec![Arc::new(seats(wrong.clone()))], &[]) else {
            panic!("{wrong} was accepted")
        };
        assert!(
            ps.iter()
                .any(|p| p.code == "bad_limit" && p.message.contains(says)),
            "{wrong}: {ps:#?}"
        );
    }
}

#[test]
fn in_a_collection_kept_per_person_each_person_has_their_own_count() {
    let mut own = seats(json!([{"name": "mine", "most": 1}]));
    own.schema["collections"]["seat.items"]["per_subject"] = json!(true);
    let clock = FixedClock::at(1_000_000);
    let core =
        start_on(&fresh(), &clock, vec![Arc::new(own)], &[]).unwrap_or_else(|p| panic!("{p:#?}"));
    let bob = person("bob", &["member"]);
    put(&core, &ann(), "seat.items", "a", json!({"room": "red"})).unwrap();
    put(&core, &bob, "seat.items", "b", json!({"room": "red"})).unwrap();
    assert!(put(&core, &ann(), "seat.items", "c", json!({"room": "red"})).is_err());
}
