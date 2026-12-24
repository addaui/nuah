// SPDX-License-Identifier: Apache-2.0
//! What a change would do, worked out from declarations alone (PLAN-03, PLAN-04), without a program started.

use nuah_kernel::*;
use nuah_shell::impact::{compare_profiles, disablement_impact, go_back};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn manifest(id: &str, extra: Value) -> Manifest {
    let ns = id.rsplit('/').next().unwrap();
    let mut m = json!({"id": id, "version": "1.0.0", "name": ns, "namespaces": [ns]});
    for (k, v) in extra.as_object().unwrap() {
        m[k] = v.clone();
    }
    serde_json::from_value(m).unwrap()
}
fn catalog(extra: Value) -> DescriptorCatalog {
    DescriptorCatalog {
        manifests: vec![
            manifest("@t/notes", extra),
            manifest(
                "@t/mail",
                json!({"requires": {"plugins": ["@t/notes"]}, "settings_schema": {"type": "object", "properties": {"key": {"type": "string", "x-secret": true}, "from": {"type": "string"}}}}),
            ),
        ],
        source: DeclarationSource::Descriptor,
    }
}
fn profile() -> Profile {
    Profile {
        name: "t".into(),
        enabled: vec!["@t/notes".into()],
        settings: BTreeMap::from([("@t/mail".to_string(), json!({"key": "s3cret", "from": "a"}))]),
        ..Default::default()
    }
}
fn declared(v: Value) -> Manifest {
    serde_json::from_value(v).unwrap()
}

#[test]
fn a_comparison_separates_old_and_new_problems_and_never_shows_a_secret() {
    let c = catalog(json!({}));
    let mut base = profile();
    base.enabled.push("@t/gone".into());
    let mut next = base.clone();
    next.enabled = vec!["@t/mail".into(), "@t/gone".into()];
    next.settings
        .insert("@t/mail".into(), json!({"key": "other", "from": "b"}));
    next.grants.insert("@t/mail".into(), vec!["clock".into()]);
    let i = compare_profiles(&c, &base, &next);
    assert_eq!(
        (i.switched_on.clone(), i.switched_off.clone()),
        (vec!["@t/mail".to_string()], vec!["@t/notes".to_string()])
    );
    assert!(
        i.existing
            .iter()
            .any(|p| p.plugins.contains(&"@t/gone".to_string())),
        "{i:?}"
    );
    assert!(
        i.introduced
            .iter()
            .any(|p| p.plugins.contains(&"@t/mail".to_string())),
        "{i:?}"
    );
    assert!(!i
        .introduced
        .iter()
        .any(|p| p.plugins.contains(&"@t/gone".to_string())));
    let text = serde_json::to_string(&i).unwrap();
    assert!(
        !text.contains("s3cret") && !text.contains("other"),
        "{text}"
    );
    assert!(
        i.differences.iter().any(|d| d.key == "key" && d.secret)
            && i.differences
                .iter()
                .any(|d| d.key == "from" && !d.secret && d.after == "b")
    );
    assert!(i.widens_authority());
    // and the way back resolves them
    assert_eq!(compare_profiles(&c, &next, &base).resolved, i.introduced);
}

#[test]
fn going_back_keeps_todays_authority() {
    let mut then = profile();
    then.grants
        .insert("@t/notes".into(), vec!["clock".into(), "ids".into()]);
    then.accepted_risks = vec!["@t/notes".into()];
    let mut now = profile();
    now.grants.insert("@t/notes".into(), vec!["clock".into()]);
    now.changes.recovery_attempts = 0;
    let (p, held) = go_back(&then, &now, false);
    assert_eq!(p.grants["@t/notes"], ["clock"]);
    assert!(p.accepted_risks.is_empty() && p.changes.recovery_attempts == 0);
    assert_eq!(held.len(), 3, "{held:?}");
    let (p, _) = go_back(&then, &now, true);
    assert_eq!(
        p.grants["@t/notes"],
        ["clock", "ids"],
        "asked for, so a person sees it in the plan"
    );
}

fn notes_manifest() -> Value {
    json!({
        "id": "@test/memos", "version": "1.0.0", "name": "Notes", "namespaces": ["notes"], "resources": ["notes.note"],
        "permissions": {"notes.read": {"default": ["member"]}, "notes.manage": {"default": ["admin"]}},
        "operations": {
            "notes.list": {"kind": "query", "permission": "notes.read", "output": {"type": "object", "properties": {"notes": {"type": "array", "items": {"type": "object"}}}}},
            "notes.get": {"kind": "query", "permission": "notes.read", "resource": {"type": "notes.note", "id": "id"},
                "input": {"type": "object", "required": ["id"], "properties": {"id": {"type": "string"}}}},
            "notes.health": {"kind": "query", "permission": "notes.manage",
                "output": {"type": "object", "properties": {"checks": {"type": "array", "items": {"type": "object"}}}}},
            "notes.tidy": {"kind": "command", "permission": "notes.manage"}
        },
        "destinations": [
            {"id": "notes.home", "label": {"en": "Notes", "ar": "ملاحظات"}, "icon": "note", "operation": "notes.list", "view": "nuah/list@1", "order": 2},
            {"id": "notes.checks", "label": {"en": "Notes health"}, "area": "administration", "operation": "notes.health", "view": "nuah/checks@1"},
            {"id": "notes.cleaning", "label": {"en": "Tidy up"}, "operation": "notes.list", "needs": ["notes.tidy"]}
        ],
        "openers": [{"id": "notes.open", "label": {"en": "Open the note"}, "resource": "notes.note", "operation": "notes.get", "args": {"id": "$ref.id"}}]
    })
}
#[test]
fn a_change_says_what_a_face_cannot_show() {
    let face: Manifest = serde_json::from_value(json!({
        "id": "@test/face", "version": "1.0.0", "face": "pocket",
        "offers": {"views": ["nuah/value@1"], "areas": ["product"]}
    }))
    .unwrap();
    let catalog = DescriptorCatalog {
        manifests: vec![face, serde_json::from_value(notes_manifest()).unwrap()],
        source: DeclarationSource::Descriptor,
    };
    let base = Profile {
        enabled: vec!["@test/face".into()],
        ..Default::default()
    };
    let mut next = base.clone();
    next.enabled.push("@test/memos".into());
    let i = compare_profiles(&catalog, &base, &next);
    let said: Vec<String> = i
        .faces
        .iter()
        .map(|g| format!("{} {}", g.item, g.why))
        .collect();
    assert_eq!(said.len(), 3, "{said:#?}");
    assert!(
        said[0].starts_with("notes.checks") && said[0].contains("administration"),
        "{said:#?}"
    );
    assert!(
        said[1].starts_with("notes.home")
            && said[1].contains("nuah/list@1")
            && said[1].contains("plain"),
        "{said:#?}"
    );
    assert!(
        said[2].starts_with("notes.open") && said[2].contains("text"),
        "{said:#?}"
    );
    assert!(
        compare_profiles(&catalog, &next, &next).faces.is_empty(),
        "nothing new to say"
    );
}

/// What the Face `pocket` leaves out of a plugin's personal settings, when it offers `offers`.
fn left_out(offers: Value) -> Vec<FaceGap> {
    let setting = |by: Option<&str>| {
        let mut p = json!({"type": "boolean", "default": true, "x-label": {"en": "Show it"}});
        if let Some(by) = by {
            p["x-drawn-by"] = json!(by);
        }
        p
    };
    let catalog = DescriptorCatalog {
        manifests: vec![
            declared(
                json!({"id": "@test/face", "version": "1.0.0", "face": "pocket", "offers": offers}),
            ),
            manifest(
                "@test/reading",
                json!({"person_settings": {"type": "object", "additionalProperties": false, "properties": {
                    "reading.width": setting(Some("product")),
                    "reading.cover": setting(Some("product")),
                    "reading.time": setting(None),
                    "reading.bar": setting(Some("face.editor")),
                    "reading.pen": setting(Some("other.host"))
                }}}),
            ),
        ],
        source: DeclarationSource::Descriptor,
    };
    let base = Profile {
        enabled: vec!["@test/face".into()],
        ..Default::default()
    };
    let mut next = base.clone();
    next.enabled.push("@test/reading".into());
    compare_profiles(&catalog, &base, &next).faces
}

#[test]
fn a_change_says_which_settings_a_face_leaves_out() {
    let faces = left_out(json!({"settings": {"reading.width": true}, "points": ["face.editor"]}));
    let items: Vec<&str> = faces.iter().map(|g| g.item.as_str()).collect();
    assert_eq!(items, ["reading.cover", "reading.pen"], "{faces:#?}");
    assert_eq!(
        (&*faces[0].plugin, &*faces[0].face, &*faces[0].why),
        (
            "@test/reading",
            "pocket",
            "pocket does not use this setting; its value is kept"
        )
    );
}

#[test]
fn a_face_that_did_not_say_reports_nothing() {
    let faces = left_out(json!({"points": ["face.editor"]}));
    assert!(faces.is_empty(), "{faces:#?}");
}

#[test]
fn disablement_retains_diamond_causes_and_reports_optional_losses() {
    let catalog = DescriptorCatalog {
        source: DeclarationSource::Descriptor,
        manifests: vec![
            declared(
                json!({"id":"@test/base","version":"1","namespaces":["base"],
            "defines":{"extension_points":{"base.sample":{"version":"1.0.0","policy":"many","input":{}}}}}),
            ),
            declared(
                json!({"id":"@test/left","version":"1","requires":{"plugins":["@test/base"]}}),
            ),
            declared(
                json!({"id":"@test/right","version":"1","requires":{"plugins":["@test/base"]}}),
            ),
            declared(
                json!({"id":"@test/top","version":"1","requires":{"plugins":["@test/left","@test/right"]}}),
            ),
            declared(
                json!({"id":"@test/add","version":"1","provides":[{"extension_point":"base.sample","optional":true}]}),
            ),
            declared(
                json!({"id":"@test/broken","version":"1","requires":{"plugins":["@test/absent"]}}),
            ),
        ],
    };
    let profile = Profile {
        enabled: catalog.manifests.iter().map(|m| m.id.clone()).collect(),
        ..Default::default()
    };
    let (candidate, impact) = disablement_impact(&catalog, &profile, "@test/base");
    assert_eq!(candidate.enabled, ["@test/add", "@test/broken"]);
    assert_eq!(
        impact
            .dependants
            .iter()
            .map(|d| d.plugin.as_str())
            .collect::<Vec<_>>(),
        ["@test/left", "@test/right", "@test/top"]
    );
    assert_eq!(impact.dependants[2].causes.len(), 2);
    assert_eq!(impact.existing[0].requirement, "@test/absent");
    assert_eq!(impact.lost_contributions[0].plugin, "@test/add");
    assert!(impact
        .blockers
        .iter()
        .any(|p| p.code == "missing_dependency"));
}

#[test]
fn the_operator_is_told_before_switching_a_guard_off() {
    let hook = |op: &str| json!({"stage": "before", "on": op, "handler": "guard.check", "access": {"veto": true}});
    let catalog = DescriptorCatalog {
        source: DeclarationSource::Descriptor,
        manifests: vec![
            declared(
                json!({"id": "@test/bank", "version": "1.0.0", "namespaces": ["bank"], "operations": {
                "bank.pay": {"kind": "command", "hooks": {"before": {"veto": true}}},
                "bank.wire": {"kind": "outbound", "hooks": {"before": {"veto": true}}},
                "bank.look": {"kind": "query"}}}),
            ),
            declared(
                json!({"id": "@test/guard", "version": "1.0.0", "namespaces": ["guard"], "hooks": [hook("bank.pay"), hook("bank.wire")]}),
            ),
        ],
    };
    let mut p = json!({"name": "p", "plugins": {"@test/bank": {}, "@test/guard": {}},
        "protections": {"payments": {"revision": 1, "operations": ["bank.pay", "bank.wire"], "stage": "before", "providers": ["@test/guard"]}}});
    p["plugins"]["@test/guard"]["grants"] =
        json!(["hook:bank.pay:before:veto", "hook:bank.wire:before:veto"]);
    let p = setup::profile_from_json(&p).unwrap();
    let (_, impact) = disablement_impact(&catalog, &p, "@test/guard");
    let stopped: Vec<_> = impact
        .suspended
        .iter()
        .map(|s| (s.protection.as_str(), s.operation.as_str()))
        .collect();
    assert_eq!(
        stopped,
        [("payments", "bank.pay"), ("payments", "bank.wire")]
    );
}
