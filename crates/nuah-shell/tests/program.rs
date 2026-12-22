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
        ])
    }
    fn about(&self) -> Value {
        json!({"name": "small", "version": std::env::var("NUAH_TEST_VERSION").unwrap_or("1.0.0".into()), "commit": "abc", "components": []})
    }
    fn starting_point(&self, _: &std::path::Path) -> Profile {
        Profile::default()
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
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
    std::fs::remove_dir_all(&d).unwrap();
    println!("test the_program_as_an_operator_meets_it ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out");
}
