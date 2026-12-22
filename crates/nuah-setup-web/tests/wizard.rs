// SPDX-License-Identifier: Apache-2.0
//! The web wizard's own requests: it collects answers, and the shared setup and the Change Plan decide (SETUP-01).

use nuah_adapters::*;
use nuah_kernel::*;
use nuah_setup_web::{setup_router, SetupConfig};
use nuah_shell::edit::ProfileStore;
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::sync::Arc;

fn post(port: u16, code: &str, path: &str, body: Option<&Value>) -> (u16, Value) {
    let mut c = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    let text = body.map(|b| b.to_string()).unwrap_or_default();
    let method = if body.is_some() { "POST" } else { "GET" };
    write!(c, "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Nuah-Setup: {code}\r\nX-Nuah-Face: setup-web\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len()).unwrap();
    let mut out = String::new();
    c.read_to_string(&mut out).unwrap();
    let status = out.split(' ').nth(1).unwrap().parse().unwrap();
    let body = out.split_once("\r\n\r\n").unwrap().1;
    let (a, z) = (body.find('{').unwrap(), body.rfind('}').unwrap());
    (status, serde_json::from_str(&body[a..=z]).unwrap())
}

#[test]
fn the_wizard_saves_once_and_never_over_somebody_else() {
    let d = std::env::temp_dir().join(format!("nuah-wizard-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let list: Vec<Arc<dyn Plugin>> = vec![
        Arc::new(AdapterMemory),
        Arc::new(AuthPassword),
        Arc::new(PolicyRoles),
        Arc::new(StdClock),
        Arc::new(StdIds),
    ];
    let mut p = Profile {
        name: "t".into(),
        ..Default::default()
    };
    p.enabled = list.iter().map(|x| x.manifest().id).collect();
    let store = Arc::new(ProfileStore::new(
        "t",
        Catalog(list),
        p,
        d.join("nuah.json"),
    ));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let app = setup_router(SetupConfig {
        store: store.clone(),
        code: "abc".into(),
        server: Default::default(),
    });
    std::thread::spawn(move || {
        tokio::runtime::Runtime::new()
            .unwrap()
            .block_on(async move {
                axum::serve(tokio::net::TcpListener::from_std(listener).unwrap(), app)
                    .await
                    .unwrap()
            })
    });

    assert_eq!(post(port, "wrong", "/setup/state", None).0, 401);
    let (_, state) = post(port, "abc", "/setup/state", None);
    assert_eq!(state["missing"][0]["input"], "first_account");
    let with = |name: &str, base: &Value| {
        let mut b = state["profile"].clone();
        b["base"] = base.clone();
        b["first_account"] = json!({"username": name, "password": "long enough pw"});
        b
    };
    // an answer that will not do is said, and nothing is written by asking
    let mut short = with("ana", &state["base"]);
    short["first_account"]["password"] = json!("short");
    let said = post(port, "abc", "/setup/check", Some(&short)).1;
    assert_eq!(
        said["problems"][0]["code"], "first_account_missing",
        "{said}"
    );
    assert_eq!(post(port, "abc", "/setup/save", Some(&short)).0, 422);
    assert!(!store.path.exists());

    let (code, done) = post(
        port,
        "abc",
        "/setup/save",
        Some(&with("ana", &state["base"])),
    );
    assert_eq!((code, &done["ok"]), (200, &json!(true)), "{done}");
    assert!(!done.to_string().contains("$argon2") && !done.to_string().contains("long enough pw"));
    // a second page that was open before does not make a second administrator
    let (code, no) = post(
        port,
        "abc",
        "/setup/save",
        Some(&with("eve", &state["base"])),
    );
    assert_eq!(
        (code, &no["problems"][0]["code"]),
        (422, &json!("changed_meanwhile")),
        "{no}"
    );
    let accounts =
        store.stored().unwrap().unwrap().settings["@nuah/auth-password"]["accounts"].clone();
    assert_eq!(
        (accounts.as_array().unwrap().len(), &accounts[0]["username"]),
        (1, &json!("ana"))
    );
    std::fs::remove_dir_all(d).unwrap();
}
