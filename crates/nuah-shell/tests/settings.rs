// SPDX-License-Identifier: Apache-2.0
//! Settings that point at a file or the environment are read by the Host, and only when the kernel is given them (ADR 0014).

use nuah_adapters::*;
use nuah_kernel::*;
use nuah_shell::settings::{follow, read, with_settings};
use serde_json::{json, Value};
use std::sync::Arc;

const NOT_SET: &str = "NUAH_SURELY_NOT_SET_9f3";

fn dist(path: Value, level: Value, on: bool) -> Distribution {
    let mut profile = Profile {
        name: "t".into(),
        ..Default::default()
    };
    profile.enabled = ["@nuah/db-sqlite", "@nuah/clock-system", "@nuah/ids-random"]
        .map(String::from)
        .to_vec();
    profile
        .settings
        .insert("@nuah/db-sqlite".into(), json!({"path": path}));
    if on {
        profile.enabled.push("@nuah/log-file".into());
    }
    profile
        .settings
        .insert("@nuah/log-file".into(), json!({"path": level}));
    Distribution {
        name: "t".into(),
        catalog: Catalog(vec![
            Arc::new(AdapterSqlite),
            Arc::new(StdClock),
            Arc::new(StdIds),
            Arc::new(LogFile),
        ]),
        profile,
    }
}
fn place(name: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("nuah-settings-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn a_reference_becomes_the_text_it_points_at_wherever_it_is() {
    let d = place("follow");
    let f = d.join("secret");
    std::fs::write(&f, " from-a-file \r\n\n").unwrap();
    let path = std::env::var("PATH").unwrap();
    assert_eq!(
        follow(&json!({"a": {"$file": f}, "b": [{"$env": "PATH"}, 3], "c": {"$env": "PATH", "other": 1}})).unwrap(),
        json!({"a": " from-a-file ", "b": [path, 3], "c": {"$env": "PATH", "other": 1}})
    );
    assert_eq!(
        follow(&json!([{"$env": NOT_SET}])).unwrap_err(),
        format!("the environment variable {NOT_SET} is not set")
    );
    // what a file says is a value, never another reference
    std::fs::write(&f, r#"{"$env": "PATH"}"#).unwrap();
    assert_eq!(follow(&json!({"$file": f})).unwrap(), r#"{"$env": "PATH"}"#);
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn the_kernel_gets_the_value_and_every_reason_is_told() {
    let d = place("told");
    std::fs::write(d.join("where"), d.join("a.db").to_str().unwrap()).unwrap();
    let there = json!({"$file": d.join("where")});
    with_settings(dist(there.clone(), json!("x.log"), true), Core::database).unwrap();
    assert!(
        d.join("a.db").exists(),
        "the database is where the file says"
    );

    let gone = d.join("gone");
    let problems = with_settings(
        dist(json!({"$file": gone}), json!({"$env": NOT_SET}), true),
        Core::database,
    )
    .err()
    .unwrap();
    let told: Vec<&str> = problems
        .iter()
        .filter(|p| p.code == "bad_secret_ref")
        .map(|p| p.message.as_str())
        .collect();
    assert_eq!(told.len(), 2, "{problems:#?}");
    assert!(told[0].starts_with(&format!(
        "settings of @nuah/db-sqlite: cannot read {}",
        gone.display()
    )));
    assert_eq!(
        told[1],
        format!("settings of @nuah/log-file: the environment variable {NOT_SET} is not set")
    );
    std::fs::remove_dir_all(&d).unwrap();
}

#[test]
fn nothing_is_read_for_a_plugin_that_is_off() {
    let (d, unread) = read(dist(json!("a.db"), json!({"$env": NOT_SET}), false));
    assert!(unread.is_empty());
    assert_eq!(
        d.profile.settings["@nuah/log-file"],
        json!({"path": {"$env": NOT_SET}})
    );
}
