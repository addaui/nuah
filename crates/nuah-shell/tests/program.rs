// SPDX-License-Identifier: Apache-2.0
//! The program as an operator meets it: started, changed with a change that does not start, back by itself, and led from the command line.
//! With `NUAH_TEST_PRODUCT` set this file is a small product; without it, it starts itself as one.

use nuah_adapters::*;
use nuah_kernel::*;
use nuah_shell::edit::write_profile;
use serde_json::{json, Value};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Books somewhere: one of two that can serve the same import.
struct Shelf(&'static str);
impl Plugin for Shelf {
    fn manifest(&self) -> Manifest {
        let ns = if self.0 == "@t/shelf" {
            "shelf"
        } else {
            "shelf-two"
        };
        let list = format!("{ns}.list");
        serde_json::from_value(json!({"id": self.0, "version": "1.0.0", "namespaces": [ns],
            "implements": [{"contract": "@t/books", "version": "1.0.0", "operations": {"list": list}}],
            "contracts": if ns == "shelf" { json!([{"id": "@t/books", "version": "1.0.0", "steward": "t", "operations": {"list": {"kind": "query", "input": {"type": "object", "additionalProperties": true}, "output": {"type": "object", "additionalProperties": true}}}}]) } else { json!([]) },
            "operations": {list: {"kind": "query", "input": {"type": "object", "additionalProperties": true}, "output": {"type": "object", "additionalProperties": true}}}})).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        let ns = if self.0 == "@t/shelf" {
            "shelf"
        } else {
            "shelf-two"
        };
        b.op(&format!("{ns}.list"), |_, _| Ok(json!({"items": []})));
    }
}

/// Something with everything a Console can show of another plugin, some of it hostile.
struct Desk;
impl Plugin for Desk {
    fn manifest(&self) -> Manifest {
        let en = |t: &str| json!({"en": t});
        serde_json::from_value(json!({"id": "@t/desk", "version": "1.0.0", "namespaces": ["desk"], "resources": ["desk.card"],
            "description": "<img src=x onerror=alert(1)> Cards on a desk",
            "imports": {"books": {"contract": "@t/books", "version": "^1", "operations": ["list"]}},
            "defines": {"extension_points": {"desk.advice": {"policy": "many", "purpose": "suggestion", "may": ["report", "skip"], "input": {"type": "object"}, "output": {"type": "object"}, "description": "Advice about a card"}}},
            "permissions": {"desk.use": {"default": ["member", "admin"]}, "desk.run": {"default": ["admin"]}},
            "provides": [{"extension_point": "personal.offer", "operations": ["desk.cards", "desk.move"], "optional": true}],
            "openers": [{"id": "desk.open", "label": en("Open card"), "resource": "desk.card", "operation": "desk.card", "args": {"id": "$ref.id"}, "view": "nuah/value@1"}],
            "destinations": [
                {"id": "desk.all", "label": {"en": "<b>Cards</b>", "ar": "البطاقات"}, "area": "administration", "operation": "desk.cards", "view": "nuah/list@1"},
                {"id": "desk.none", "label": en("Nothing yet"), "area": "administration", "operation": "desk.empty", "view": "nuah/list@1"},
                {"id": "desk.health", "label": en("Desk health"), "area": "administration", "operation": "desk.health", "view": "nuah/checks@1"},
                {"id": "desk.numbers", "label": en("Desk numbers"), "area": "administration", "operation": "desk.numbers", "view": "nuah/metrics@1"},
                {"id": "desk.odd", "label": en("Odd view"), "area": "administration", "operation": "desk.card", "args": {"id": "1"}, "view": "t/kanban@1"},
                {"id": "desk.broken", "label": en("Broken"), "area": "administration", "operation": "desk.broken"}],
            "slots": [{"slot": "administration.actions", "id": "desk.tidy", "label": en("Tidy the desk"), "operation": "desk.tidy"}],
            "operations": {
                "desk.cards": {"kind": "query", "permission": "desk.use", "description": "The cards", "input": {"type": "object", "properties": {"column": {"type": "string"}}}},
                "desk.card": {"kind": "query", "permission": "desk.use", "input": {"type": "object", "required": ["id"], "properties": {"id": {"type": "string"}}}},
                "desk.move": {"kind": "command", "permission": "desk.use", "description": "Move a card", "input": {"type": "object", "required": ["card", "to"], "properties": {"card": {"type": "string"}, "to": {"type": "string"}}},
                    "effects": {"changes": "Moves the card", "recovery": "reversible", "undo": "desk.move"}},
                "desk.empty": {"kind": "query", "permission": "desk.use"},
                "desk.broken": {"kind": "query", "permission": "desk.use"},
                "desk.health": {"kind": "query", "permission": "desk.run", "output": {"type": "object", "properties": {"checks": {"type": "array", "items": {"type": "object"}}}}},
                "desk.numbers": {"kind": "query", "permission": "desk.run", "output": {"type": "object", "properties": {"metrics": {"type": "array", "items": {"type": "object"}}}}},
                "desk.tidy": {"kind": "command", "permission": "desk.run", "description": "Puts every card straight", "effects": {"changes": "The order of the cards", "recovery": "irreversible"}}
            }})).unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.resource("desk.card", |_, _, _| Ok(Some(vec![])));
        b.op("desk.cards", |_, i| {
            let card = |n: u8, t: &str| json!({"title": t, "column": i["column"], "card": {"kind": "desk.card", "id": n.to_string()}});
            Ok(json!({"items": [card(1, "First"), card(2, "<script>alert(1)</script>")]}))
        });
        b.op("desk.card", |_, i| {
            Ok(json!({"id": i["id"], "title": "A card", "tags": ["a", "b"]}))
        });
        b.op("desk.move", |_, i| {
            Ok(json!({"moved": i["card"], "to": i["to"]}))
        });
        b.op("desk.empty", |_, _| Ok(json!({"items": []})));
        b.op("desk.broken", |_, _| {
            Err(Error::unsupported("this", "the desk"))
        });
        b.op("desk.health", |_, _| Ok(json!({"checks": [{"name": "Legs", "status": "pass"}, {"name": "Top", "status": "fail", "message": "Scratched"}]})));
        b.op("desk.numbers", |_, _| Ok(json!({"metrics": [{"name": "Cards", "value": 2}, {"name": "Weight", "value": 12.5, "unit": "kg"}]})));
        b.op("desk.tidy", |_, _| Ok(json!({})));
    }
}

/// A service that is told to stop while the services are still starting.
struct Hasty;
impl Plugin for Hasty {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": "@t/hasty", "version": "1.0.0", "namespaces": ["hasty"], "requires": {"capabilities": ["serve"]}})).unwrap()
    }
    fn bind(&self, _: &mut Bindings) {}
    fn serve(&self, _: ServiceContext) -> Result<Option<Box<dyn Service>>> {
        let me = std::process::id().to_string();
        Command::new("kill").args(["-TERM", &me]).status().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        Ok(None)
    }
}

struct Small;
impl nuah_shell::Product for Small {
    fn name(&self) -> &str {
        "small"
    }
    fn catalog(&self) -> Catalog {
        Catalog(vec![
            Arc::new(AdapterMemory),
            Arc::new(AuthLocal),
            Arc::new(PolicyRoles),
            Arc::new(StdClock),
            Arc::new(StdIds),
            Arc::new(nuah_http::Http::new()),
            Arc::new(nuah_console::Console),
            Arc::new(nuah_console::Inspect),
            Arc::new(nuah_console::Storage),
            Arc::new(nuah_personal::Personal),
            Arc::new(AuthPassword),
            Arc::new(Shelf("@t/shelf")),
            Arc::new(Shelf("@t/shelf-two")),
            Arc::new(Desk),
            Arc::new(Hasty),
        ])
    }
    fn about(&self) -> Value {
        json!({"name": "small", "version": std::env::var("NUAH_TEST_VERSION").unwrap_or("1.0.0".into()), "commit": "abc", "components": []})
    }
    fn starting_point(&self, _: &std::path::Path) -> Profile {
        Profile::default()
    }
}

/// A port for a program that is started more than once and must find it again. It lies below the ports a system hands out by itself, so
/// no other test is given it in between.
fn free_port() -> u16 {
    let first = 20_000 + (std::process::id() % 10_000) as u16;
    (first..first + 100)
        .find(|p| std::net::TcpListener::bind(("127.0.0.1", *p)).is_ok())
        .expect("a free port")
}
fn answers(port: u16) -> bool {
    use std::io::{Read, Write};
    let Ok(mut c) = std::net::TcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let _ = c.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = c.write_all(b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    let mut t = String::new();
    let _ = c.read_to_string(&mut t);
    t.starts_with("HTTP/1.1 200")
}
struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn main() {
    if std::env::var("NUAH_TEST_PRODUCT").is_ok() {
        nuah_shell::run(Small);
    }
    let d = std::env::temp_dir().join(format!("nuah-program-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let port = free_port();
    let mut p = Profile {
        name: "small".into(),
        ..Default::default()
    };
    p.enabled = [
        "@nuah/db-memory",
        "@nuah/auth-local",
        "@nuah/policy-roles",
        "@nuah/clock-system",
        "@nuah/ids-random",
        "@nuah/http",
        "@nuah/console",
    ]
    .map(String::from)
    .to_vec();
    p.settings.insert(
        "@nuah/http".into(),
        json!({"listen": format!("127.0.0.1:{port}")}),
    );
    p.grants.insert("@nuah/http".into(), vec!["serve".into()]);
    p.grants
        .insert("@nuah/console".into(), vec!["shell".into()]);
    let file = d.join("nuah.json");
    write_profile(&file, &p).unwrap();

    let program = |version: &str| {
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.env("NUAH_TEST_PRODUCT", "1")
            .env("NUAH_TEST_VERSION", version)
            .env("NUAH_HOME", &d);
        c
    };
    let run = |version: &str, args: &[&str]| -> (Value, i32) {
        let o = program(version).args(args).output().unwrap();
        (
            serde_json::from_slice(&o.stdout).unwrap_or(Value::Null),
            o.status.code().unwrap_or(-1),
        )
    };
    let serve = |version: &str| {
        Running(
            program(version)
                .arg("serve")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap(),
        )
    };
    let wait = |port: u16| {
        let end = Instant::now() + Duration::from_secs(20);
        while !answers(port) {
            assert!(Instant::now() < end, "the program did not answer on {port}");
            std::thread::sleep(Duration::from_millis(50));
        }
    };

    // it runs, and says so
    let running = serve("1.0.0");
    wait(port);
    let (s, code) = run("1.0.0", &["status"]);
    assert_eq!(
        (
            code,
            &s["chosen"]["revision"],
            &s["observed"]["last_reported"]["state"]
        ),
        (0, &json!(1), &json!("ready")),
        "{s}"
    );
    drop(running);

    // a change that resolves but cannot start: the address is taken. It goes back by itself, and keeps what failed
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut bad = p.clone();
    bad.settings.insert(
        "@nuah/http".into(),
        json!({"listen": format!("127.0.0.1:{}", taken.local_addr().unwrap().port())}),
    );
    let draft = d.join("draft.json");
    write_profile(&draft, &bad).unwrap();
    let base = s["chosen"]["base"].as_str().unwrap().to_string();
    let change = ["--file", draft.to_str().unwrap(), "--base", &base];
    let (plan, code) = run("1.0.0", &[&["plan"], &change[..]].concat());
    assert_eq!((code, &plan["ready"]), (0, &json!(true)), "{plan}");
    let (_, code) = run("1.0.0", &[&["apply"], &change[..]].concat());
    assert_eq!(code, 3, "a person has to approve it");
    let (done, code) = run("1.0.0", &[&["apply"], &change[..], &["--yes"]].concat());
    assert_eq!((code, &done["revision"]), (0, &json!(2)), "{done}");
    let (_, code) = run("1.0.0", &[&["apply"], &change[..], &["--yes"]].concat());
    assert_eq!(code, 4, "made from what was there before");
    let running = serve("1.0.0");
    wait(port);
    let (h, _) = run("1.0.0", &["history"]);
    assert_eq!(
        (
            &h["revisions"][0]["source"],
            &h["revisions"][0]["recovered_from"],
            &h["revisions"][1]["revision"]
        ),
        (&json!("recovery"), &json!(1), &json!(2)),
        "{h}"
    );
    assert!(h["generations"]
        .as_array()
        .unwrap()
        .iter()
        .any(|g| g["revision"] == 2 && g["state"] == "failed"));
    drop(running);

    // an older program is not the reviewed one: nothing starts until the operator accepts it
    let o = program("0.9.0").arg("serve").output().unwrap();
    assert!(
        !o.status.success() && String::from_utf8_lossy(&o.stderr).contains("--accept-release"),
        "{o:?}"
    );
    assert_eq!(run("0.9.0", &["apply", "--accept-release", "--yes"]).1, 0);
    let running = serve("0.9.0");
    wait(port);
    drop(running);
    // a newer one starts, and is written down
    let running = serve("1.1.0");
    wait(port);
    assert_eq!(
        run("1.1.0", &["history"]).0["revisions"][0]["source"],
        "release"
    );
    drop(running);
    // told to stop while it is starting, it stops as cleanly as at any other time (SIGTERM, which Windows does not have)
    if cfg!(unix) {
        let home = d.join("hasty");
        std::fs::create_dir_all(&home).unwrap();
        p.enabled.push("@t/hasty".into());
        p.grants.insert("@t/hasty".into(), vec!["serve".into()]);
        write_profile(&home.join("nuah.json"), &p).unwrap();
        let mut running = Running(program("1.0.0").env("NUAH_HOME", &home).arg("serve").stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
        let end = Instant::now() + Duration::from_secs(20);
        let ended = loop {
            if let Some(s) = running.0.try_wait().unwrap() {
                break s;
            }
            assert!(Instant::now() < end, "it did not stop");
            std::thread::sleep(Duration::from_millis(50));
        };
        assert!(ended.success(), "{ended:?}");
        drop(running);
    }
    std::fs::remove_dir_all(&d).unwrap();
    println!("test the_program_as_an_operator_meets_it ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out");
}
