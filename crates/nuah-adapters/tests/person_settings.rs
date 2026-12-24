// SPDX-License-Identifier: Apache-2.0
//! The settings of each person, declared in a Manifest and checked before the start.
mod common;
#[path = "common/library.rs"]
mod library;
use common::*;
use library::*;
use nuah_adapters::*;
use nuah_kernel::*;
use serde_json::{json, Value};
use std::sync::Arc;

const KEY: &str = "reading.show_time";

/// A plugin with the Manifest the test wrote.
struct Declares(Value);
impl Plugin for Declares {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(self.0.clone()).unwrap()
    }
    fn bind(&self, _: &mut Bindings) {}
}
fn show_time() -> Value {
    json!({"type": "boolean", "default": true,
        "x-label": {"en": "Show reading time", "ar": "إظهار وقت القراءة"},
        "x-about": "behaviour"})
}
fn reading(id: &str, key: &str, setting: Value) -> Value {
    json!({"id": id, "version": "1.0.0", "namespaces": ["reading"],
        "person_settings": {"type": "object", "properties": {key: setting}}})
}
fn start(
    manifests: Vec<Value>,
    finish: impl FnOnce(&mut Profile),
) -> std::result::Result<Core, Vec<Problem>> {
    let plugins = manifests
        .into_iter()
        .map(|m| Arc::new(Declares(m)) as Arc<dyn Plugin>)
        .collect();
    start_profile(&fresh(), &FixedClock::at(1000), plugins, finish)
}
fn problems(manifests: Vec<Value>, finish: impl FnOnce(&mut Profile)) -> Vec<Problem> {
    start(manifests, finish).err().unwrap_or_default()
}

#[test]
fn a_good_declaration_is_accepted() {
    let label = json!({"en": "Setting"});
    for setting in [
        show_time(),
        json!({"type": "integer", "minimum": 1, "maximum": 9, "default": 3, "x-label": label, "x-group": "text"}),
        json!({"type": "string", "enum": ["a", "b"], "default": "a", "x-label": label, "x-about": "looks",
            "x-choices": {"a": {"en": "A"}, "b": {"en": "B"}}}),
        json!({"type": "string", "maxLength": 20, "default": "", "x-label": label, "x-drawn-by": "product"}),
        json!({"type": "string", "x-kind": "color", "default": "#1a2B3c", "x-label": label, "x-drawn-by": "reading.panel"}),
        json!({"type": "string", "x-kind": "color", "default": "", "x-label": label}),
    ] {
        let ps = problems(vec![reading("@test/reading", KEY, setting.clone())], |_| {});
        assert!(ps.is_empty(), "{setting}: {ps:?}");
    }
}

/// One thing made wrong in the good setting, and the word the refusal must say.
type Wrong = (fn(&mut Value), &'static str);

#[test]
fn each_rule_is_refused_by_name() {
    fn set(s: &mut Value, fields: Value) {
        s.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
    }
    fn drop(s: &mut Value, field: &str) {
        s.as_object_mut().unwrap().remove(field);
    }
    let table: [Wrong; 20] = [
        (|s| drop(s, "default"), "default"),
        (|s| set(s, json!({"default": 3})), "default"),
        (
            |s| {
                set(
                    s,
                    json!({"type": "string", "x-kind": "color", "default": "red"}),
                )
            },
            "default",
        ),
        (|s| set(s, json!({"x-label": {"ar": "وقت"}})), "label"),
        (|s| set(s, json!({"type": "object"})), "type"),
        (
            |s| set(s, json!({"type": "integer", "default": 3})),
            "minimum",
        ),
        (
            |s| set(s, json!({"type": "string", "default": ""})),
            "maxLength",
        ),
        (|s| set(s, json!({"x-kind": "shape"})), "x-kind"),
        (|s| set(s, json!({"x-kind": "color"})), "x-kind"),
        (
            |s| {
                set(
                    s,
                    json!({"type": "string", "enum": ["a", "b"], "default": "a", "x-choices": {"a": {"en": "A"}}}),
                )
            },
            "x-choices",
        ),
        (|s| set(s, json!({"enum": [true]})), "enum"),
        (|s| set(s, json!({"x-about": "tips"})), "x-about"),
        (|s| set(s, json!({"x-group": "Two words"})), "x-group"),
        (|s| set(s, json!({"x-drawn-by": ""})), "x-drawn-by"),
        (|s| set(s, json!({"x-drawn-by": true})), "x-drawn-by"),
        (|s| set(s, json!({"x-tier": "owner"})), "x-tier"),
        (|s| set(s, json!({"x-apply": "restart"})), "x-apply"),
        (|s| set(s, json!({"x-secret": true})), "x-secret"),
        (
            |s| {
                drop(s, "type");
                set(s, json!({"oneOf": [{"type": "boolean"}]}));
            },
            "type",
        ),
        (|s| set(s, json!({"type": ["boolean", "null"]})), "type"),
    ];
    let mut cases: Vec<(Value, &str)> = vec![(
        reading("@test/reading", "other.x", show_time()),
        "namespace",
    )];
    for (change, word) in table {
        let mut setting = show_time();
        change(&mut setting);
        cases.push((reading("@test/reading", KEY, setting), word));
    }
    let mut tier_outside = reading("@test/reading", KEY, show_time());
    tier_outside["person_settings"]["x-tier"] = json!("owner");
    cases.push((tier_outside, "x-tier"));
    let mut no_properties = reading("@test/reading", KEY, show_time());
    no_properties["person_settings"] = json!({"type": "object"});
    cases.push((no_properties, "properties"));
    // `manifest: 2` also has every default checked against the whole rule
    let mut current = reading("@test/reading", KEY, show_time());
    current["manifest"] = json!(2);
    current["person_settings"]["properties"][KEY]["oneOf"] = json!([{"type": "boolean"}]);
    cases.push((current, "type"));
    for (manifest, word) in cases {
        let ps = problems(vec![manifest.clone()], |_| {});
        assert!(
            ps.iter()
                .any(|p| p.code == "bad_person_setting" && p.message.contains(word)),
            "{word}: {manifest}: {ps:?}"
        );
    }
}

#[test]
fn two_plugins_cannot_share_a_key() {
    let mut other = reading("@test/other", KEY, show_time());
    other["namespaces"] = json!(["reading"]);
    let ps = problems(
        vec![reading("@test/reading", KEY, show_time()), other],
        |_| {},
    );
    assert!(
        ps.iter().any(|p| p.code == "bad_person_setting"
            && p.plugins.contains(&"@test/reading".to_string())
            && p.plugins.contains(&"@test/other".to_string())),
        "{ps:?}"
    );
}

#[test]
fn an_isolated_plugin_may_declare_it() {
    let mut m = reading("@test/reading", KEY, show_time());
    m["runtime"] = json!("worker");
    let m: Manifest = serde_json::from_value(m).unwrap();
    assert!(m.beyond_a_worker().is_empty());
}

#[test]
fn it_does_not_make_a_plugin_the_operators() {
    let m: Manifest = serde_json::from_value(reading("@test/reading", KEY, show_time())).unwrap();
    assert_eq!(m.class().class, PluginClass::Feature);
}

#[test]
fn a_personal_value_in_the_profile_is_refused() {
    let mut m = reading("@test/reading", KEY, show_time());
    m["settings_schema"] = json!(
        {"type": "object", "properties": {}, "additionalProperties": false});
    let ps = problems(vec![m], |p| {
        p.settings
            .insert("@test/reading".into(), json!({KEY: false}));
    });
    assert!(ps.iter().any(|p| p.code == "invalid_settings"), "{ps:?}");
}

#[test]
fn who_draws_a_setting_is_read_from_the_declaration() {
    for (setting, by) in [
        (show_time(), DrawnBy::Itself),
        (json!({"x-drawn-by": "product"}), DrawnBy::Product),
        (
            json!({"x-drawn-by": "reading.panel"}),
            DrawnBy::Point("reading.panel".into()),
        ),
    ] {
        assert_eq!(drawn_by(&setting), by, "{setting}");
    }
}
