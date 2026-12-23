// SPDX-License-Identifier: Apache-2.0
//! The small product that is loaded: notes that are written, read and heard about, with SQLite, sign-in, permissions and HTTP as an
//! instance has them. Only the people are made up, so checking a password is not part of what is measured.

use nuah_adapters::{AdapterMemory, AdapterSqlite, PolicyRoles, RandomIds, StdClock, StdIds};
use nuah_kernel::*;
use nuah_verify::{Call, MadeUpPeople, Person, MADE_UP};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

pub struct Notes;
impl Plugin for Notes {
    fn manifest(&self) -> Manifest {
        let text = json!({"type": "object", "required": ["text"], "additionalProperties": false, "properties": {"text": {"type": "string", "maxLength": 1000}}});
        serde_json::from_value(json!({"id": "@capacity/notes", "version": "1.0.0", "namespaces": ["notes"],
            "requires": {"capabilities": ["emit"]},
            "data": {"schema": {"version": 1, "collections": {"notes.items": text, "notes.heard": {"type": "object", "properties": {}}}}},
            "permissions": {"notes.use": {"default": ["member"]}},
            "events": {"notes.written": {"data": {"type": "object"}}},
            "listeners": [{"id": "notes.heard", "on": ["notes.written"], "handler": "notes.heard"}],
            "operations": {
                "notes.nothing": {"kind": "query", "public": true},
                "notes.allowed": {"kind": "query", "permission": "notes.use"},
                "notes.hooked": {"kind": "query", "permission": "notes.use"},
                "notes.read": {"kind": "query", "permission": "notes.use", "input": {"type": "object", "required": ["id"], "properties": {"id": {"type": "string"}}}},
                "notes.write": {"kind": "command", "permission": "notes.use", "input": text},
                "notes.count": {"kind": "query", "permission": "notes.use"}},
            "hooks": [{"on": "notes.hooked", "stage": "before", "handler": "notes.first"}]}))
        .expect("a Manifest")
    }
    fn bind(&self, b: &mut Bindings) {
        for op in ["notes.nothing", "notes.allowed", "notes.hooked"] {
            b.op(op, |_, _| Ok(json!({})));
        }
        b.before("notes.first", |_, _, _| Ok(()));
        b.op("notes.read", |tx, i| {
            let id = i["id"].as_str().unwrap_or_default();
            let d = tx
                .get("notes.items", id)?
                .ok_or_else(|| Error::not_found("the note"))?;
            Ok(json!({"text": d.body["text"]}))
        });
        b.op("notes.write", |tx, i| {
            let id = tx.create("notes.items", i)?.id;
            let to = Audience::subject(&tx.who().subject.clone());
            tx.emit("notes.written", to, json!({}))?;
            Ok(json!({"id": id}))
        });
        b.op("notes.count", |tx, _| {
            Ok(json!({"n": tx.count("notes.items", &[])?}))
        });
        b.listener("notes.heard", |_, _| Ok(()));
    }
}

pub fn people(token: &str) -> BTreeMap<String, Person> {
    let p = Person {
        token: token.into(),
        roles: vec!["member".into()],
    };
    BTreeMap::from([("ann".into(), p)])
}

/// `db`: where SQLite writes, or nothing to keep the data in memory. `on`: also serve the Link on that socket.
pub fn distribution(
    db: Option<&Path>,
    token: &str,
    on: Option<std::net::TcpListener>,
    calls_at_once: usize,
) -> Distribution {
    let mut list: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(PolicyRoles),
        Arc::new(StdClock),
        Arc::new(StdIds),
        Arc::new(MadeUpPeople(people(token))),
        Arc::new(Notes),
    ];
    let mut p = Profile {
        name: "capacity".into(),
        ..Default::default()
    };
    let mut set = |id: &str, v: Value| p.settings.insert(id.into(), v);
    match db {
        Some(at) => {
            list.push(Arc::new(AdapterSqlite));
            set("@nuah/db-sqlite", json!({"path": at}));
        }
        None => list.push(Arc::new(AdapterMemory)),
    }
    if let Some(l) = on {
        list.push(Arc::new(nuah_http::Http::new().on(l)));
        set(
            "@nuah/http",
            json!({"listen": "127.0.0.1:0", "calls_at_once": calls_at_once}),
        );
        p.grants.insert("@nuah/http".into(), vec!["serve".into()]);
    }
    p.grants
        .insert("@capacity/notes".into(), vec!["emit".into()]);
    p.enabled = list.iter().map(|p| p.manifest().id).collect();
    debug_assert!(p.enabled.iter().any(|e| e == MADE_UP));
    Distribution {
        name: "capacity".into(),
        profile: p,
        catalog: Catalog(list),
    }
}

/// What the web server allows when nothing is said.
pub const CALLS_AT_ONCE: usize = 256;
/// How many of ten calls read; the others write.
pub const READS_OF_TEN: usize = 8;
pub const TEXT: usize = 200;
/// Notes there from the start.
pub const NOTES: usize = 1000;

pub fn write(text: &str) -> (&'static str, Value) {
    ("notes.write", json!({ "text": text }))
}
/// The `n`th call of the mix.
pub fn mixed(n: usize, ids: &[String]) -> (&'static str, Value) {
    match n % 10 < READS_OF_TEN {
        // a step that shares no factor with the number of notes visits them all, in no order a cache likes
        true => (
            "notes.read",
            json!({"id": ids[n.wrapping_mul(617) % ids.len()]}),
        ),
        false => write(&"x".repeat(TEXT)),
    }
}
pub fn call<'a>(ann: &'a Person, op: &'a str, input: &'a Value) -> Call<'a> {
    Call {
        who: Some(("ann", ann)),
        op,
        input,
        key: None,
        contract: None,
    }
}
pub fn token() -> String {
    Ids::new_id(&RandomIds)
}
