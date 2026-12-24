// SPDX-License-Identifier: Apache-2.0
//! What a person reads in the Console exists in every language it offers, and its page can be read from right to left (doctrine FACE-02).

use nuah_kernel::{Manifest, Plugin};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::PathBuf;

fn read(f: &str) -> String {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../faces/nuah/console")
        .join(f);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{f}: {e}"))
}
const SCRIPTS: [&str; 7] = [
    "text.js", "form.js", "skin.js", "app.js", "look.js", "map.js", "data.js",
];

fn arabic() -> serde_json::Map<String, Value> {
    let t = read("text.ar.js");
    let (a, b) = (t.find('{').unwrap(), t.rfind('}').unwrap());
    let v: Value = serde_json::from_str(&t[a..=b]).expect("the texts are plain JSON");
    v.as_object().unwrap().clone()
}

struct Literal {
    text: String,
    before: String,
}
/// Every string in a script, with what stands before it. Comments and regular expressions are passed over.
fn literals(js: &str) -> Vec<Literal> {
    let c: Vec<char> = js.chars().collect();
    let (mut out, mut i) = (vec![], 0);
    let mut last = ' ';
    while i < c.len() {
        match c[i] {
            '/' if c.get(i + 1) == Some(&'/') => {
                while i < c.len() && c[i] != '\n' {
                    i += 1;
                }
            }
            '/' if "(,=:[!&|?{};>".contains(last) => {
                i += 1;
                let mut class = false;
                while c[i] != '/' || class {
                    match c[i] {
                        '\\' => i += 1,
                        '[' => class = true,
                        ']' => class = false,
                        _ => {}
                    }
                    i += 1;
                }
                i += 1;
                last = '/';
            }
            q @ ('"' | '`' | '\'') => {
                let from = i;
                i += 1;
                let mut text = String::new();
                while c[i] != q {
                    if c[i] == '\\' {
                        i += 1;
                        text.push(if c[i] == 'n' { '\n' } else { c[i] });
                    } else {
                        text.push(c[i]);
                    }
                    i += 1;
                }
                i += 1;
                last = q;
                out.push(Literal {
                    text,
                    before: c[from.saturating_sub(24)..from].iter().collect(),
                });
            }
            x => {
                if !x.is_whitespace() {
                    last = x;
                }
                i += 1;
            }
        }
    }
    out
}
/// Does this stand right in the look-up, `t(`, and not in some other call that ends so?
fn asks(before: &str) -> bool {
    before
        .strip_suffix("t(")
        .is_some_and(|b| !b.ends_with(|c: char| c.is_alphanumeric() || c == '.' || c == '_'))
}
/// What the page itself says: its text, and what fields say when they are empty or read aloud.
fn page() -> Vec<String> {
    let html = read("index.html");
    let mut out = vec![];
    for part in html.split('<').skip(1) {
        let (tag, text) = part.split_once('>').unwrap_or((part, ""));
        for a in ["placeholder=\"", "aria-label=\"", "title=\""] {
            if let Some(i) = tag.find(a) {
                let v = &tag[i + a.len()..];
                out.push(v[..v.find('"').unwrap()].to_string());
            }
        }
        if !text.trim().is_empty() {
            out.push(text.trim().to_string());
        }
    }
    out
}

/// The ways to sign in that come with Nuah. A product may bring others, which the Console has never heard of.
fn sign_in_ways() -> Vec<Manifest> {
    use nuah_adapters::{AuthLocal, AuthOpen, AuthPassword};
    vec![
        AuthLocal.manifest(),
        AuthOpen.manifest(),
        AuthPassword.manifest(),
    ]
}

/// The Console shows what fills `auth` as each plugin describes itself, so a new one fits in without a change here.
#[test]
fn the_console_names_no_plugin_that_signs_people_in() {
    for f in SCRIPTS {
        let js = read(f);
        for m in sign_in_ways() {
            assert!(!js.contains(&m.id), "{f} names {}", m.id);
        }
    }
}

#[test]
fn every_text_of_the_console_has_its_arabic() {
    let ar = arabic();
    let mut asked: BTreeSet<String> = page().into_iter().collect();
    for f in SCRIPTS {
        for l in literals(&read(f)) {
            if asks(&l.before) {
                asked.insert(l.text);
            }
        }
    }
    // the ways to sign in that come with Nuah are looked up by what their Manifests say
    for m in sign_in_ways() {
        asked.extend([m.name, m.description]);
    }
    // the languages call themselves by their own names
    asked.retain(|t| !["English", "العربية"].contains(&t.as_str()));
    let missing: Vec<_> = asked.iter().filter(|t| !ar.contains_key(*t)).collect();
    assert!(missing.is_empty(), "no Arabic for: {missing:#?}");
    let unused: Vec<_> = ar.keys().filter(|k| !asked.contains(*k)).collect();
    assert!(unused.is_empty(), "nobody asks for: {unused:#?}");
    let places = |s: &str| -> BTreeSet<char> {
        s.split('{')
            .skip(1)
            .filter(|p| p.chars().nth(1) == Some('}'))
            .filter_map(|p| p.chars().next())
            .collect()
    };
    for (en, ar) in &ar {
        let ar = ar.as_str().expect("a text");
        assert!(!ar.trim().is_empty(), "{en}: empty");
        assert_eq!(places(en), places(ar), "{en}: other places for values");
    }
}

#[test]
fn no_english_stands_in_the_console_where_it_cannot_be_translated() {
    let mut bare = vec![];
    for f in SCRIPTS {
        for l in literals(&read(f)) {
            let words = l
                .text
                .split_whitespace()
                .filter(|w| w.len() > 1 && w.chars().all(|c| c.is_ascii_alphabetic()))
                .count();
            let known = asks(&l.before)
                || l.before.contains("class: ")
                || l.before.contains("className = ")
                || l.text == "use strict";
            if words > 1 && !known {
                bare.push(format!("{f}: {:?}", l.text));
            }
        }
    }
    assert!(bare.is_empty(), "{bare:#?}");
}

#[test]
fn nothing_in_the_console_is_fixed_to_the_left_or_the_right() {
    let css = read("style.css");
    let fixed = [
        "margin-left",
        "margin-right",
        "padding-left",
        "padding-right",
        "border-left",
        "border-right",
        "text-align:left",
        "text-align:right",
        " left:",
        " right:",
        ";left:",
        ";right:",
    ];
    let found: Vec<_> = fixed.iter().filter(|f| css.contains(**f)).collect();
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn every_part_the_console_scripts_ask_for_is_in_its_page() {
    let html = read("index.html");
    for f in SCRIPTS {
        assert!(html.contains(&format!("src=\"{f}\"")), "{f} is not loaded");
        for l in literals(&read(f)) {
            let id = &l.text;
            let made = id.ends_with('-') || ["inspect-head", "inspect-more"].contains(&id.as_str());
            if l.before.ends_with("$(") && !made {
                assert!(html.contains(&format!("id=\"{id}\"")), "{f}: #{id}");
            }
        }
    }
}
