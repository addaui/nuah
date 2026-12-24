// SPDX-License-Identifier: Apache-2.0
//! The settings each person has for themselves, as a plugin declares them (`person_settings`). A declaration is a schema whose
//! properties are the settings. It only says what may be chosen: the values are a person's data.

use crate::core::Inner;
use crate::face::{word, FaceOffers};
use crate::manifest::Manifest;
use crate::resolver::{problem, Problem};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Who has to act for a setting to take effect (`x-drawn-by`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DrawnBy {
    /// The plugin's own server code; nothing else is needed.
    Itself,
    /// The Face must draw it.
    Product,
    /// The plugin's own module at this browser Extension point, when a Face hosts it.
    Point(String),
}

/// Who draws the setting that `p`, one property of a `person_settings`, declares.
pub fn drawn_by(p: &Value) -> DrawnBy {
    match p["x-drawn-by"].as_str() {
        None | Some("") => DrawnBy::Itself,
        Some("product") => DrawnBy::Product,
        Some(point) => DrawnBy::Point(point.into()),
    }
}

/// Reading what the active plugins declared.
impl Inner {
    pub(crate) fn person_settings(&self) -> Vec<Value> {
        self.plan
            .active
            .iter()
            .flat_map(|(plugin, a)| {
                let props = a.manifest.person_settings["properties"].as_object();
                props
                    .into_iter()
                    .flatten()
                    .map(move |(key, p)| json!({"key": key, "plugin": plugin, "schema": p}))
            })
            .collect()
    }

    pub(crate) fn face_offers(&self, face: &str) -> Option<FaceOffers> {
        self.plan
            .active
            .values()
            .find(|a| a.manifest.face.as_deref() == Some(face))
            .and_then(|a| a.manifest.offers.clone())
    }

    pub(crate) fn theme_ids(&self) -> Vec<String> {
        self.plan
            .active
            .iter()
            .filter(|(_, a)| a.manifest.theme.is_some())
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// `person_settings`, each with the Faces that said they do not use it.
    pub(crate) fn described_person_settings(&self) -> Vec<Value> {
        let mut items = self.person_settings();
        for item in &mut items {
            let key = item["key"].as_str().unwrap_or_default();
            let by = drawn_by(&item["schema"]);
            let unused: BTreeSet<&String> = self
                .plan
                .active
                .values()
                .filter_map(|a| Some((a.manifest.face.as_ref()?, a.manifest.offers.as_ref()?)))
                .filter(|(_, offers)| offers.uses(key, &by) == Some(false))
                .map(|(face, _)| face)
                .collect();
            item["unused_by"] = json!(unused);
        }
        items
    }
}

/// Rules of the installation's settings that mean nothing for a person's.
const NOT_PERSONAL: [&str; 3] = ["x-tier", "x-apply", "x-secret"];

/// Everything wrong with the `person_settings` of one Manifest.
pub fn problems(m: &Manifest) -> Vec<String> {
    let mut out = vec![];
    if m.person_settings.is_null() {
        return out;
    }
    for x in NOT_PERSONAL
        .iter()
        .filter(|x| m.person_settings.get(**x).is_some())
    {
        out.push(format!("personal settings cannot have {x}"));
    }
    if m.person_settings["type"] != "object" {
        out.push("personal settings are an object: `type: \"object\"`".into());
    }
    if m.person_settings.get("oneOf").is_some() {
        out.push("personal settings cannot have oneOf".into());
    }
    let Some(props) = m.person_settings["properties"].as_object() else {
        out.push("personal settings are listed under `properties`".into());
        return out;
    };
    for (key, p) in props {
        let mut say = |why: String| out.push(format!("the personal setting {key}: {why}"));
        if !m.owns_name(key) {
            say(format!(
                "is not under one of the plugin's namespaces {:?}",
                m.namespaces
            ));
        }
        check_one(p, &mut say);
    }
    out
}

fn check_one(p: &Value, say: &mut dyn FnMut(String)) {
    for x in NOT_PERSONAL.iter().filter(|x| p.get(**x).is_some()) {
        say(format!("cannot have {x}"));
    }
    let kind = p["type"].as_str().unwrap_or("");
    let color = p["x-kind"] == "color";
    match kind {
        "boolean" => {}
        "integer" => {
            if !(p["minimum"].is_i64() && p["maximum"].is_i64()) {
                say("a whole number needs a minimum and maximum".into());
            }
        }
        "string" => {
            if p.get("enum").is_none() && !p["maxLength"].is_u64() && !color {
                say("a string needs an enum, a maxLength or `x-kind: color`".into());
            }
        }
        _ => say("its type must be boolean, integer or string".into()),
    }
    if p.get("oneOf").is_some() {
        say("has one type, not `oneOf`".into());
    }
    if p.get("x-kind").is_some() && !(color && kind == "string") {
        say("the only x-kind is color, on a string".into());
    }
    if let Some(choices) = p.get("enum") {
        if kind != "string" {
            say("only a string has an enum".into());
        }
        for v in choices.as_array().into_iter().flatten() {
            let Some(v) = v.as_str() else {
                say(format!("the enum value {v} is not a string"));
                continue;
            };
            if !english(&p["x-choices"][v]) {
                say(format!("the choice {v:?} needs `x-choices.{v}.en`"));
            }
        }
    }
    match p.get("default") {
        None => say("needs a default".into()),
        Some(d) => {
            if let Err(e) = crate::schema::validate(p, d) {
                say(format!("the default is not allowed: {}", e.message));
            } else if color && !d.as_str().is_some_and(is_color) {
                say(r##"the default must be "" or a colour written #rrggbb"##.into());
            }
        }
    }
    if !english(&p["x-label"]) {
        say("needs an English label (`x-label.en`)".into());
    }
    if p.get("x-about")
        .is_some_and(|a| *a != json!("looks") && *a != json!("behaviour"))
    {
        say("x-about is `looks` or `behaviour`".into());
    }
    if p.get("x-group")
        .is_some_and(|g| !g.as_str().is_some_and(word))
    {
        say("x-group is a plain word".into());
    }
    if p.get("x-drawn-by")
        .is_some_and(|by| by.as_str().is_none_or(str::is_empty))
    {
        say("x-drawn-by is `product` or the name of a browser Extension point".into());
    }
}

/// A text by language code that has English.
fn english(labels: &Value) -> bool {
    labels["en"].as_str().is_some_and(|l| !l.trim().is_empty())
}

/// Empty (no colour chosen) or `#rrggbb`.
fn is_color(s: &str) -> bool {
    s.is_empty()
        || s.strip_prefix('#')
            .is_some_and(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// The `person_settings` of `enabled`, before anything starts.
pub(crate) fn check(enabled: &BTreeMap<String, Manifest>, ps: &mut Vec<Problem>) {
    let mut owner: BTreeMap<&str, &str> = BTreeMap::new();
    for (id, m) in enabled {
        for why in problems(m) {
            ps.push(problem("bad_person_setting", &[id], format!("{id}: {why}")));
        }
        for key in m.person_settings["properties"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(key, _)| key)
        {
            if let Some(other) = owner.insert(key, id) {
                ps.push(problem(
                    "bad_person_setting",
                    &[other, id],
                    format!("{other} and {id} both declare the personal setting {key}"),
                ));
            }
        }
    }
}
