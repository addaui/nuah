// SPDX-License-Identifier: Apache-2.0
//! A product that takes plugins from a registry, as an operator meets it (PLAN-01, PLAN-02, BIND-03): look, prepare, review, approve, run;
//! then a changed file, a new version, another key and a taken-back approval. With `NUAH_TEST_PRODUCT` set this file is the product.

use nuah_adapters::*;
use nuah_kernel::*;
use nuah_worker::release::{make_key, public_key, publish};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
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
            Arc::new(AdapterSqlite),
            Arc::new(AuthPassword),
            Arc::new(PolicyRoles),
            Arc::new(StdClock),
            Arc::new(StdIds),
            Arc::new(nuah_http::Http::new()),
            Arc::new(nuah_console::Console),
        ])
    }
    fn publishers(&self) -> Vec<(String, String)> {
        vec![("nuah".into(), "nuah".into())]
    }
    fn starting_point(&self, _: &Path) -> Profile {
        Profile::default()
    }
}

struct Running(Child);
impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
/// Who is signed in, once somebody is.
static TOKEN: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());
fn post(port: u16, op: &str, body: &Value) -> (u16, Value) {
    use std::io::{Read, Write};
    let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    let b = body.to_string();
    let who = match TOKEN.lock().unwrap().as_str() {
        "" => String::new(),
        t => format!("Authorization: Bearer {t}\r\n"),
    };
    write!(c, "POST /link/call/{op} HTTP/1.1\r\nHost: localhost\r\n{who}X-Nuah-Face: test\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{b}", b.len()).unwrap();
    let mut t = String::new();
    c.read_to_string(&mut t).unwrap();
    let status = t[9..12].parse().unwrap();
    (
        status,
        serde_json::from_str(t.split("\r\n\r\n").nth(1).unwrap()).unwrap_or_default(),
    )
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
fn free_port() -> u16 {
    let first = 30_000 + (std::process::id() % 2_000) as u16;
    (first..first + 100)
        .find(|p| std::net::TcpListener::bind(("127.0.0.1", *p)).is_ok())
        .expect("a free port")
}
fn conformance(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/packages")
        .join(name)
}
/// A package with its declaration changed.
fn variant(d: &Path, of: &str, change: impl Fn(&mut Value)) -> PathBuf {
    let to = d.join(format!("make-{}", uuid::Uuid::new_v4()));
    nuah_worker::copy(&conformance(of), &to).unwrap();
    let f = to.join("plugin.json");
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
    change(&mut v);
    std::fs::write(f, v.to_string()).unwrap();
    to
}

fn main() {
    if std::env::var("NUAH_TEST_PRODUCT").is_ok() {
        nuah_shell::run(Small);
    }
    if !cfg!(target_os = "linux") {
        println!("\ntest result: ok. 0 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out");
        return;
    }
    let d = std::env::temp_dir().join(format!("nuah-packages-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let home = d.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let port = free_port();
    let key = make_key().unwrap();
    let registry = d.join("registry");
    publish(&conformance("shelf"), &key, &registry).unwrap();
    publish(&conformance("greeter"), &key, &registry).unwrap();
    // another one that could serve the same import
    publish(
        &variant(&d, "shelf", |v| v["version"] = json!("2.0.0")),
        &key,
        &registry,
    )
    .unwrap();

    let wants = |key: &str, shelf: &str, publishers: &str| {
        std::fs::write(home.join("product.yaml"), format!("product: 1\nregistries:\n  proof:\n    folder: ../registry\n    publishers:\n      {publishers}: {{publisher: proof, key: {key}}}\npackages:\n  \"@proof/shelf\": {{from: proof, version: {shelf:?}}}\n  \"@proof/greeter\": {{from: proof, version: ^1}}\n")).unwrap();
    };
    let public = public_key(&key).unwrap();
    wants(&public, "^1", "proof");
    let mut p = json!({"name": "small", "plugins": {
        "@nuah/db-sqlite": {"enabled": true, "settings": {"path": home.join("a.db")}, "grants": []},
        "@nuah/auth-password": {"settings": {"accounts": [{"username": "root", "password_hash": AuthPassword::hash_password("first-password"), "roles": ["admin"]}]}}, "@nuah/console": {"grants": ["shell"]},
        "@nuah/policy-roles": {}, "@nuah/clock-system": {}, "@nuah/ids-random": {},
        "@nuah/http": {"settings": {"listen": format!("127.0.0.1:{port}")}, "grants": ["serve"]}}});
    let file = home.join("nuah.json");
    std::fs::write(&file, p.to_string()).unwrap();

    let program = || {
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.env("NUAH_TEST_PRODUCT", "1").env("NUAH_HOME", &home);
        c
    };
    let run = |args: &[&str]| -> (Value, i32) {
        let o = program().args(args).output().unwrap();
        let v = serde_json::from_slice(&o.stdout)
            .unwrap_or_else(|_| panic!("{args:?}: {}", String::from_utf8_lossy(&o.stderr)));
        (v, o.status.code().unwrap_or(-1))
    };
    let serve = || {
        let log = d.join("serve.log");
        let err = std::fs::File::create(&log).unwrap();
        let mut c = program();
        let r = Running(
            c.arg("serve")
                .stdout(Stdio::null())
                .stderr(err)
                .spawn()
                .unwrap(),
        );
        let end = Instant::now() + Duration::from_secs(20);
        while !answers(port) {
            let said = || std::fs::read_to_string(&log).unwrap_or_default();
            assert!(Instant::now() < end, "it did not start: {}", said());
            std::thread::sleep(Duration::from_millis(50));
        }
        r
    };
    let refused_start = || {
        let o = program().arg("serve").output().unwrap();
        assert!(!o.status.success());
        String::from_utf8_lossy(&o.stderr).to_string()
    };
    let files = |at: &Path| std::fs::read_dir(at).unwrap().count();

    // looking: everything to judge it by, and nothing left behind
    drop(serve());
    let before = files(&home);
    let (v, code) = run(&["packages"]);
    assert_eq!((code, files(&home)), (0, before), "{v}");
    let of = |v: &Value, id: &str, version: &str| {
        v["packages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == id && p["version"] == version)
            .cloned()
            .unwrap()
    };
    let shelf = of(&v, "@proof/shelf", "1.0.0");
    assert_eq!(
        (&shelf["wanted"], &shelf["prepared"], &shelf["on"]),
        (&json!(true), &json!(false), &json!(false)),
        "{shelf}"
    );
    assert_eq!(of(&v, "@proof/shelf", "2.0.0")["wanted"], false);
    assert!(
        shelf["asks"].to_string().contains("emit")
            && shelf["runs_on"]["here"] == true
            && shelf["not_offered_here"] == json!([]),
        "{shelf}"
    );
    let books = of(&v, "@proof/greeter", "1.0.0")["imports"]["books"].clone();
    assert_eq!(
        (&books["here"], &books["on_offer"]),
        (
            &json!([]),
            &json!(["@proof/shelf 1.0.0", "@proof/shelf 2.0.0"])
        ),
        "who could serve it: {books}"
    );

    // preparing: exactly the signed files, still off
    let (v, code) = run(&["prepare"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["prepared"]["@proof/shelf"]["version"], "1.0.0", "{v}");
    let (s, _) = run(&["status"]);
    let base = s["chosen"]["base"].as_str().unwrap().to_string();
    assert_eq!(s["chosen"]["revision"], 1, "nothing was changed: {s}");

    // switching on is a change like any other: refused without its rights, then shown, then approved
    let greeter = json!({"enabled": true, "grants": ["call:@proof/shelf:shelf.list"]});
    p["plugins"]["@proof/shelf"] = json!({"enabled": true, "grants": []});
    p["plugins"]["@proof/greeter"] = greeter.clone();
    p["permissions"] = json!({"shelf.use": ["admin"]});
    let draft = d.join("draft.json");
    let plan = |p: &Value, base: &str, how: &[&str]| {
        std::fs::write(&draft, p.to_string()).unwrap();
        run(&[how, &["--file", draft.to_str().unwrap(), "--base", base]].concat())
    };
    let (v, code) = plan(&p, &base, &["plan"]);
    assert!(
        code == 5 && v["problems"].to_string().contains("capability_not_granted"),
        "{v}"
    );
    p["plugins"]["@proof/shelf"]["grants"] = json!(["emit"]);
    // it brings data of its own, so a backup that was tried out comes first
    let (v, code) = plan(&p, &base, &["plan"]);
    assert!(
        code == 5 && v["problems"][0]["code"] == "restore_not_proved",
        "{v}"
    );
    let rehearse = |name: &str| {
        let copy = d.join(name);
        assert_eq!(run(&["backup", copy.to_str().unwrap()]).1, 0);
        let (v, code) = run(&["rehearse", copy.to_str().unwrap()]);
        assert_eq!(code, 0, "{v}");
    };
    rehearse("first.jsonl");
    let (v, code) = plan(&p, &base, &["plan"]);
    assert_eq!((code, &v["widens_authority"]), (0, &json!(true)), "{v}");
    assert_eq!(plan(&p, &base, &["apply"]).1, 3, "a person approves it");
    let (v, code) = plan(&p, &base, &["apply", "--yes"]);
    assert_eq!(code, 0, "{v}");
    let lock = || -> Value {
        serde_json::from_str(&std::fs::read_to_string(home.join("nuah.lock")).unwrap()).unwrap()
    };
    let first = lock()["plugins"]["@proof/shelf"].clone();
    assert!(
        first["artifact"].as_str().unwrap().starts_with("sha256:")
            && first["source"].as_str().unwrap().contains(&public),
        "{first}"
    );
    assert!(lock()["plugins"]["@nuah/http"].get("artifact").is_none());

    let use_it = |books: usize| {
        let add = |pages: i32| post(port, "shelf.add", &json!({"title": "Emma", "pages": pages}));
        let first = add(400);
        assert_eq!(first.0, 200, "{}", first.1);
        assert_eq!(add(0).0, 400, "the values of its declaration hold");
        let (_, v) = post(port, "greeter.hello", &json!({"name": "Ada"}));
        let said = format!("Hello, Ada! You keep {books} books.");
        assert_eq!(v["output"]["text"], said, "{v}");
    };
    let r = serve();
    let (code, v) = post(
        port,
        "auth.sign_in",
        &json!({"username": "root", "password": "first-password"}),
    );
    assert_eq!(code, 200, "{v}");
    *TOKEN.lock().unwrap() = v["output"]["token"].as_str().unwrap().into();
    use_it(1);
    drop(r);

    // one changed file of what was prepared, and it does not start; preparing again brings back the same one, not a newer one
    publish(
        &variant(&d, "shelf", |v| v["version"] = json!("1.1.0")),
        &key,
        &registry,
    )
    .unwrap();
    let artifact = first["artifact"]
        .as_str()
        .unwrap()
        .trim_start_matches("sha256:");
    let code_file = home.join("nuah.packages").join(artifact).join("main.mjs");
    let text = std::fs::read(&code_file).unwrap();
    std::fs::write(&code_file, [&text[..], b"\n"].concat()).unwrap();
    let said = refused_start();
    assert!(said.contains("package_damaged"), "{said}");
    let (v, code) = run(&["prepare"]);
    assert_eq!(
        (code, &v["prepared"]["@proof/shelf"]["version"]),
        (0, &json!("1.0.0")),
        "{v}"
    );
    let r = serve();
    use_it(2);

    // a newer version is asked for, and looked at, even under the rule that lets newer programs in; what runs goes on
    let (v, code) = run(&["prepare", "--update"]);
    assert_eq!(
        (code, &v["prepared"]["@proof/shelf"]["version"]),
        (0, &json!("1.1.0")),
        "{v}"
    );
    assert_eq!(v["changed"][0]["needs_review"], true, "{v}");
    use_it(3);
    drop(r);
    let said = refused_start();
    assert!(
        said.contains("artifact_changed") && said.contains("1.1.0"),
        "{said}"
    );
    let (v, code) = run(&["plan", "--accept-release"]);
    // stored data may be brought up to date by it, so a backup that was tried out is asked for as for any program
    assert!(
        v["accepts"][0]["message"]
            .as_str()
            .unwrap()
            .contains("1.1.0"),
        "{v}"
    );
    assert!(
        code == 5 && v["problems"][0]["code"] == "restore_not_proved",
        "{v}"
    );
    let o = program()
        .args(["reset-password", "ada"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        String::from_utf8_lossy(&o.stderr).contains("artifact_changed"),
        "no other command starts it either: {o:?}"
    );
    rehearse("second.jsonl");
    let (v, code) = run(&["apply", "--accept-release", "--yes"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(lock()["plugins"]["@proof/shelf"]["version"], "1.1.0");
    let r = serve();
    use_it(4);
    // a running program that is restarted from inside takes what was prepared and approved meanwhile
    let shelf_110 = lock()["plugins"]["@proof/shelf"]["artifact"].clone();
    publish(
        &variant(&d, "greeter", |v| v["version"] = json!("1.1.0")),
        &key,
        &registry,
    )
    .unwrap();
    assert_eq!(run(&["prepare", "--update"]).1, 0);
    rehearse("third.jsonl");
    let (v, code) = run(&["apply", "--accept-release", "--yes"]);
    assert_eq!(code, 0, "{v}");
    let started = || run(&["history"]).0["generations"].as_array().unwrap().len();
    let before = started();
    let (s, v) = post(port, "console.restart", &json!({}));
    assert_eq!(s, 200, "{v}");
    let end = Instant::now() + Duration::from_secs(20);
    while started() == before || !answers(port) {
        assert!(
            Instant::now() < end,
            "it did not come back: {}",
            std::fs::read_to_string(d.join("serve.log")).unwrap()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    let l = lock();
    assert_eq!(
        (
            &l["plugins"]["@proof/greeter"]["version"],
            &l["plugins"]["@proof/shelf"]["artifact"]
        ),
        (&json!("1.1.0"), &shelf_110)
    );
    use_it(5);
    drop(r);

    // an older version is not slipped in either
    wants(&public, "=1.0.0", "proof");
    let (v, code) = run(&["prepare"]);
    assert_eq!(
        (code, &v["prepared"]["@proof/shelf"]["version"]),
        (0, &json!("1.0.0")),
        "{v}"
    );
    // the older one is another artifact than the one that is reviewed by now
    let said = refused_start();
    assert!(said.contains("artifact_changed"), "{said}");
    wants(&public, "=1.1.0", "proof");
    assert_eq!(run(&["prepare"]).1, 0);
    let r = serve();
    use_it(6);
    drop(r);

    // the publisher is no longer approved: what was prepared does not run any more, and nothing else is taken from there
    let other = public_key(&make_key().unwrap()).unwrap();
    wants(&other, "^1", "proof");
    let said = refused_start();
    assert!(
        said.contains("package_refused") && said.contains("no longer approves"),
        "{said}"
    );
    let (v, code) = run(&["prepare"]);
    assert!(
        code == 5
            && v["error"]["message"]
                .as_str()
                .unwrap()
                .contains("signature"),
        "{v}"
    );
    let (v, _) = run(&["packages"]);
    assert!(
        v["packages"] == json!([]) && v["refused"].as_array().unwrap().len() == 5,
        "{v}"
    );

    // one that is on is not simply taken away
    std::fs::write(home.join("product.yaml"), format!("product: 1\nregistries:\n  proof:\n    folder: ../registry\n    publishers:\n      proof: {{publisher: proof, key: {public}}}\npackages: {{}}\n")).unwrap();
    let (v, code) = run(&["prepare"]);
    assert!(
        code == 5
            && v["error"]["message"]
                .as_str()
                .unwrap()
                .contains("Switch it off first"),
        "{v}"
    );

    // a registry cannot give another plugin under the name of one the program has
    wants(&public, "^1", "proof");
    let y = std::fs::read_to_string(home.join("product.yaml")).unwrap();
    std::fs::write(
        home.join("product.yaml"),
        y + "  \"@nuah/http\": {from: proof, version: \"*\"}\n",
    )
    .unwrap();
    let (v, code) = run(&["prepare"]);
    assert!(
        code == 5
            && v["error"]["message"]
                .as_str()
                .unwrap()
                .contains("part of this program"),
        "{v}"
    );

    std::fs::remove_dir_all(&d).unwrap();
    println!("test a_product_takes_plugins_from_a_registry ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out");
}
