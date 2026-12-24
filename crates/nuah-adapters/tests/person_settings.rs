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

#[test]
fn a_current_manifest_may_declare_it() {
    let mut m = reading("@test/reading", KEY, show_time());
    m.as_object_mut().unwrap().extend(
        json!({"manifest": 2, "name": "Reading", "description": "Reading time", "publisher": "test"})
            .as_object()
            .unwrap()
            .clone(),
    );
    m["person_settings"]["additionalProperties"] = json!(false);
    let ps = problems(vec![m], |_| {});
    assert!(ps.is_empty(), "{ps:?}");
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
    for (field, value, word) in [
        ("type", Value::Null, "object"),
        ("type", json!("array"), "object"),
        ("oneOf", json!([{"type": "object"}]), "oneOf"),
    ] {
        let mut top = reading("@test/reading", KEY, show_time());
        let fields = top["person_settings"].as_object_mut().unwrap();
        match value {
            Value::Null => fields.remove(field),
            value => fields.insert(field.into(), value),
        };
        cases.push((top, word));
    }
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

/// What one plugin reads of the others, from inside a transaction and from outbound work.
struct Asker;
impl Plugin for Asker {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(
            json!({"id": "@test/asker", "version": "1.0.0", "namespaces": ["asker"],
            "permissions": {"asker.use": {"default": ["member"]}},
            "operations": {
                "asker.read": {"kind": "query", "permission": "asker.use"},
                "asker.fetch": {"kind": "outbound", "permission": "asker.use"}}}),
        )
        .unwrap()
    }
    fn bind(&self, b: &mut Bindings) {
        b.op("asker.read", |tx, _| {
            Ok(json!({"settings": tx.person_settings(), "themes": tx.theme_ids(),
                "web": tx.face_offers("web"), "quiet": tx.face_offers("quiet"), "gone": tx.face_offers("gone")}))
        });
        b.outbound("asker.fetch", |out, _| {
            Ok(json!({"settings": out.person_settings(), "themes": out.theme_ids(),
                "web": out.face_offers("web"), "quiet": out.face_offers("quiet"), "gone": out.face_offers("gone")}))
        });
    }
}

/// Two plugins with settings, a theme, and Faces that use one setting, none, or did not say.
fn readers(finish: impl FnOnce(&mut Profile)) -> Core {
    let mut drawn = show_time();
    drawn["x-drawn-by"] = json!("product");
    let manifests = [
        json!({"id": "@test/reading", "version": "1.0.0", "namespaces": ["reading"],
            "person_settings": {"type": "object", "properties": {KEY: drawn, "reading.later": show_time()}}}),
        json!({"id": "@test/alarm", "version": "1.0.0", "namespaces": ["alarm"],
            "person_settings": {"type": "object", "properties": {"alarm.sound": show_time()}}}),
        json!({"id": "@test/dark", "version": "1.0.0", "theme": {"colors": {}}}),
        json!({"id": "@test/web", "version": "1.0.0", "face": "web", "offers": {"settings": {KEY: true}}}),
        json!({"id": "@test/console", "version": "1.0.0", "face": "console", "offers": {"settings": {}}}),
        json!({"id": "@test/quiet", "version": "1.0.0", "face": "quiet"}),
    ];
    let mut plugins: Vec<Arc<dyn Plugin>> = vec![Arc::new(Asker)];
    plugins.extend(
        manifests
            .into_iter()
            .map(|m| Arc::new(Declares(m)) as Arc<dyn Plugin>),
    );
    start_profile(&fresh(), &FixedClock::at(1000), plugins, finish)
        .unwrap_or_else(|p| panic!("start failed: {p:#?}"))
}

fn ask(core: &Core, op: &str) -> Value {
    core.call_as(&person("ann", &["member"]), op, json!({}), None)
        .unwrap()
        .output
}

/// `plugin key` of each item.
fn listed(items: &[Value]) -> Vec<String> {
    items
        .iter()
        .map(|i| {
            format!(
                "{} {}",
                i["plugin"].as_str().unwrap(),
                i["key"].as_str().unwrap()
            )
        })
        .collect()
}

const ALL: [&str; 3] = [
    "@test/alarm alarm.sound",
    "@test/reading reading.later",
    "@test/reading reading.show_time",
];

#[test]
fn an_active_plugin_can_read_what_others_declare() {
    let core = readers(|_| {});
    for op in ["asker.read", "asker.fetch"] {
        let got = ask(&core, op);
        assert_eq!(listed(got["settings"].as_array().unwrap()), ALL, "{op}");
        assert_eq!(got["settings"][1]["schema"], show_time(), "{op}");
        assert_eq!(got["themes"], json!(["@test/dark"]), "{op}");
        assert_eq!(got["web"]["settings"], json!({KEY: true}), "{op}");
        // a Face that said nothing, and one there is not
        assert_eq!(got["quiet"], Value::Null, "{op}");
        assert_eq!(got["gone"], Value::Null, "{op}");
    }
    assert_eq!(listed(&core.person_settings()), ALL);
    assert_eq!(core.theme_ids(), ["@test/dark"]);
    assert!(core.face_offers("console").is_some());
}

#[test]
fn a_switched_off_plugin_is_not_listed() {
    let core = readers(|p| {
        p.enabled
            .retain(|id| !["@test/reading", "@test/dark", "@test/web"].contains(&id.as_str()))
    });
    assert_eq!(listed(&core.person_settings()), ALL[..1]);
    assert!(core.theme_ids().is_empty());
    assert!(core.face_offers("web").is_none());
    let d = core.describe(&person("ann", &["member"]));
    assert_eq!(listed(d["person_settings"].as_array().unwrap()), ALL[..1]);
}

#[test]
fn describe_names_the_faces_that_do_not_use_it() {
    let d = readers(|_| {}).describe(&person("ann", &["member"]));
    let items = d["person_settings"].as_array().unwrap();
    assert_eq!(listed(items), ALL);
    let unused: Vec<&Value> = items.iter().map(|i| &i["unused_by"]).collect();
    // the plugin's own code draws the first two; `quiet` did not say
    assert_eq!(unused, [&json!([]), &json!([]), &json!(["console"])]);
    assert_eq!(items[1]["schema"], show_time());
}

#[test]
fn nothing_is_said_before_signing_in() {
    let d = readers(|_| {}).describe_public();
    assert!(d.get("person_settings").is_none(), "{d}");
}

#[test]
fn a_face_without_points_declares_nothing_about_them() {
    let written = |offers: Value| json!(serde_json::from_value::<FaceOffers>(offers).unwrap());
    assert!(written(json!({"openers": true})).get("points").is_none());
    assert_eq!(
        written(json!({"points": ["reading.panel"]}))["points"],
        json!(["reading.panel"])
    );
}
