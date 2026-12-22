// SPDX-License-Identifier: Apache-2.0
//! What a setup Face needs, without starting anything: the Catalog as plain data, a strict reader
//! for Profiles, and the secret handling of [ADR 0014].
//!
//! [ADR 0014]: https://docs.addaui.com/nuah/adr/0014-setup-wizard-is-a-separate-mode-with-a-setup-code-and-no-secrets/

use crate::ports::PORTS;
use crate::resolver::{Distribution, Profile};
use serde_json::{json, Map, Value};

/// Read a Profile strictly: an unknown key or a wrong shape is an error, so a typo does not
/// silently switch a plugin off.
pub fn profile_from_json(v: &Value) -> Result<Profile, String> {
    let obj = v.as_object().ok_or("a profile must be a JSON object")?;
    if obj
        .get("name")
        .and_then(|n| n.as_str())
        .map_or(true, |n| n.trim().is_empty())
    {
        return Err("profile needs a `name`".into());
    }
    serde_json::from_value(v.clone()).map_err(|e| format!("profile is malformed: {e}"))
}

/// A setting that points at its value instead of holding it: `{"$env": "NAME"}` or `{"$file": "/path"}`.
/// Works with container secrets, and a Profile with references can be shared or kept in a repository.
pub fn is_ref(v: &Value) -> bool {
    match v.as_object() {
        Some(o) if o.len() == 1 => o
            .get("$env")
            .or_else(|| o.get("$file"))
            .is_some_and(|x| x.is_string()),
        _ => false,
    }
}

/// Replace every reference in `v` by the text it points at.
pub fn resolve_refs(v: &Value) -> Result<Value, String> {
    if is_ref(v) {
        let o = v.as_object().unwrap();
        if let Some(name) = o.get("$env").and_then(|x| x.as_str()) {
            return std::env::var(name)
                .map(Value::String)
                .map_err(|_| format!("the environment variable {name} is not set"));
        }
        let path = o.get("$file").and_then(|x| x.as_str()).unwrap_or_default();
        return std::fs::read_to_string(path)
            .map(|s| Value::String(s.trim_end_matches(['\r', '\n']).to_string()))
            .map_err(|e| format!("cannot read {path}: {e}"));
    }
    match v {
        Value::Object(o) => o
            .iter()
            .map(|(k, x)| resolve_refs(x).map(|x| (k.clone(), x)))
            .collect::<Result<Map<_, _>, _>>()
            .map(Value::Object),
        Value::Array(a) => a
            .iter()
            .map(resolve_refs)
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        x => Ok(x.clone()),
    }
}

/// The Profile with every setting's references resolved. A reference that cannot be resolved is a Problem
/// and the setting is left as it was, so the Resolver goes on and reports everything else too.
pub fn resolve_profile_refs(p: &Profile, problems: &mut Vec<crate::resolver::Problem>) -> Profile {
    let mut out = p.clone();
    for (id, v) in out.settings.iter_mut() {
        match resolve_refs(v) {
            Ok(r) => *v = r,
            Err(m) => problems.push(crate::resolver::Problem {
                code: "bad_secret_ref".into(),
                plugins: vec![id.clone()],
                message: format!("settings of {id}: {m}"),
                details: Default::default(),
            }),
        }
    }
    out
}

/// Where a setting lives and how a change takes effect (ADR 0033): `x-tier` is `bootstrap` (needed before the
/// database opens), `operator`, or `owner` (the product Owner may set it, ADR 0080); `x-apply` is `live`, `service` (restart that plugin's service) or `restart`.
/// Returns what is missing or misspelled for every top-level property of a settings schema, so a plugin's own
/// test can keep its schema honest.
pub fn settings_annotation_problems(schema: &Value) -> Vec<String> {
    let mut out = vec![];
    let Some(props) = schema.get("properties").and_then(|p| p.as_object()) else {
        return out;
    };
    for (name, p) in props {
        match p.get("x-tier").and_then(|t| t.as_str()) {
            Some("bootstrap") | Some("operator") | Some("owner") => {}
            other => out.push(format!(
                "{name}: x-tier must be bootstrap, operator or owner, not {other:?}"
            )),
        }
        match p.get("x-apply").and_then(|t| t.as_str()) {
            Some("live") | Some("service") | Some("restart") => {}
            other => out.push(format!(
                "{name}: x-apply must be live, service or restart, not {other:?}"
            )),
        }
    }
    out
}

/// A secret setting is marked `"x-secret": true` in the plugin's `settings_schema`.
fn is_secret(schema: &Value) -> bool {
    schema.get("x-secret") == Some(&Value::Bool(true))
}

pub(crate) fn marker() -> Value {
    json!({"$secret": true})
}

fn is_marker(v: &Value) -> bool {
    v.get("$secret") == Some(&Value::Bool(true))
}

/// Replace every secret value with the marker. Reads the schema; the data never leaves.
pub fn redact(value: &Value, schema: &Value) -> Value {
    if is_ref(value) {
        return value.clone();
    }
    // Nothing is there to hide when the value is empty, and a form needs to see "no accounts yet".
    let empty = matches!(value, Value::Null) || value.as_array().is_some_and(|a| a.is_empty());
    if is_secret(schema) && !empty {
        return marker();
    }
    match value {
        Value::Object(o) => {
            let props = schema.get("properties");
            Value::Object(
                o.iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            redact(v, props.and_then(|p| p.get(k)).unwrap_or(&Value::Null)),
                        )
                    })
                    .collect(),
            )
        }
        Value::Array(a) => {
            let items = schema.get("items").unwrap_or(&Value::Null);
            Value::Array(a.iter().map(|v| redact(v, items)).collect())
        }
        v => v.clone(),
    }
}

/// Settings for a trial: no secret and nothing a reference points at goes along. A text gets a made-up one, anything else is left out.
pub fn without_secrets(value: &Value, schema: &Value) -> Value {
    let hidden = |v: &Value, s: &Value| is_ref(v) || is_secret(s) && !v.is_null();
    match value {
        Value::Object(o) if !is_ref(value) => {
            let props = schema.get("properties");
            let of = |k: &str| props.and_then(|p| p.get(k)).unwrap_or(&Value::Null);
            Value::Object(
                o.iter()
                    .filter(|(k, v)| !hidden(v, of(k)) || v.is_string() || is_ref(v))
                    .map(|(k, v)| match hidden(v, of(k)) {
                        true => (k.clone(), json!("made-up")),
                        false => (k.clone(), without_secrets(v, of(k))),
                    })
                    .collect(),
            )
        }
        Value::Array(a) => {
            let items = schema.get("items").unwrap_or(&Value::Null);
            Value::Array(
                a.iter()
                    .filter(|v| !hidden(v, items))
                    .map(|v| without_secrets(v, items))
                    .collect(),
            )
        }
        v if hidden(v, schema) => json!("made-up"),
        v => v.clone(),
    }
}

/// Put the stored value back wherever a draft still holds the marker. A secret that the draft
/// replaces is taken as typed. Arrays are matched by position.
pub fn restore(draft: &Value, stored: &Value, schema: &Value) -> Value {
    if is_marker(draft) {
        return stored.clone();
    }
    match draft {
        Value::Object(o) => {
            let props = schema.get("properties");
            let empty = Map::new();
            let st = stored.as_object().unwrap_or(&empty);
            Value::Object(
                o.iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            restore(
                                v,
                                st.get(k).unwrap_or(&Value::Null),
                                props.and_then(|p| p.get(k)).unwrap_or(&Value::Null),
                            ),
                        )
                    })
                    .collect(),
            )
        }
        Value::Array(a) => {
            let items = schema.get("items").unwrap_or(&Value::Null);
            let st = stored.as_array().cloned().unwrap_or_default();
            Value::Array(
                a.iter()
                    .enumerate()
                    .map(|(i, v)| restore(v, st.get(i).unwrap_or(&Value::Null), items))
                    .collect(),
            )
        }
        v => v.clone(),
    }
}

/// Redact all settings of a Profile with their plugins' schemas; a plugin the Catalog does not have has none, so all of its are hidden.
pub fn redact_profile(dist: &Distribution) -> Value {
    crate::change::shown(&dist.catalog.descriptors(), &dist.profile)
}

/// Restore the markers in a draft Profile from the stored one.
pub fn restore_profile(draft: &mut Profile, stored: &Profile, dist: &Distribution) {
    for (id, v) in draft.settings.iter_mut() {
        let schema = dist
            .catalog
            .0
            .iter()
            .find(|pl| pl.manifest().id == *id)
            .map(|pl| pl.manifest().settings_schema)
            .unwrap_or(Value::Null);
        *v = restore(v, stored.settings.get(id).unwrap_or(&Value::Null), &schema);
    }
}

/// The Catalog and the current choices as JSON for a setup Face. Reads manifests only; secrets are
/// redacted.
pub fn catalog_info(dist: &Distribution) -> Value {
    let manifests: Vec<_> = dist.catalog.0.iter().map(|pl| pl.manifest()).collect();
    // who owns a Collection: the enabled plugin that does, else any in the catalog
    let owner_of = |c: &str| {
        let owns = |m: &&crate::manifest::Manifest| m.data.collections.iter().any(|x| x == c);
        manifests
            .iter()
            .filter(owns)
            .find(|m| dist.profile.enabled.contains(&m.id))
            .or_else(|| manifests.iter().find(owns))
            .map(|m| m.id.clone())
    };
    let mut plugins: Vec<Value> = dist
        .catalog
        .0
        .iter()
        .map(|pl| {
            let m = pl.manifest();
            json!({
                "id": m.id, "scope": m.scope(), "version": m.version, "name": m.name, "description": m.description,
                "kind": m.kind(), "role": m.role(), "powers": m.powers(), "face": m.face, "safe_reach": m.safe_reach, "class": m.class(), "quality": m.quality, "runtime": m.runtime,
                "fills": m.fills,
                "defines": m.defines.extension_points.iter().map(|(n, d)| json!({"name": n, "policy": d.policy, "purpose": d.purpose, "on_failure": d.failure(), "may": d.may, "description": d.description})).collect::<Vec<_>>(),
                "provides": m.provides.iter().map(|p| &p.extension_point).collect::<Vec<_>>(),
                "requires": {"plugins": m.requires.plugins, "ports": m.requires.ports, "extension_points": m.requires.extension_points, "capabilities": m.requires.capabilities},
                // the imports, and which plugins of the catalog could serve each
                "imports": m.imports.iter().map(|(alias, i)| {
                    let fits: Vec<&String> = manifests.iter().filter(|o| o.id != m.id && crate::agreement::fits(o, i)).map(|o| &o.id).collect();
                    (alias.clone(), json!({"of": i.contract.as_ref().or(i.plugin.as_ref()), "version": i.version, "optional": i.optional, "fits": fits}))
                }).collect::<serde_json::Map<_, _>>(),
                "operations": m.operations.keys().collect::<Vec<_>>(),
                "asks": crate::resolver::asks(&m, manifests.iter()),
                "settings_schema": m.settings_schema,
                // what a person is shown before switching it on: the fields of other plugins' data it reads (ADR 0091)
                "reads": m.data.reads.iter().map(|(c, f)| json!({"owner": owner_of(c), "collection": c, "fields": f})).collect::<Vec<_>>(),
            })
        })
        .collect();
    plugins.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    json!({"distribution": dist.name, "profile": redact_profile(dist), "core_ports": PORTS, "plugins": plugins, "limits": crate::budget::WorkLimits::default()})
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whatever a Profile can hold can be written down and read again.
    #[test]
    fn every_choice_can_be_saved() {
        let v = json!({"name": "a", "contract": "x", "plugins": {}, "bindings": {"db": "@a/db"}, "imports": {"@a/x": {"y": ["@a/z"]}},
            "permissions": {"a.b": ["admin"]}, "reach": "network", "accepted_risks": ["@a/x"], "protections": {}, "changes": {}, "telemetry": {},
            "limits": {"transaction": {"ms": 5}}, "points": {"a.b": {"needs": ["@a/x"]}}, "hook_order": {"a.b": ["@a/x", "@a/y"]}});
        let p = profile_from_json(&v).unwrap();
        let again = serde_json::to_value(&p).unwrap();
        for k in v
            .as_object()
            .unwrap()
            .keys()
            .filter(|k| !["protections", "changes", "telemetry"].contains(&k.as_str()))
        {
            assert!(!again[k].is_null(), "{k} was lost");
        }
        assert_eq!(profile_from_json(&again).unwrap().limits, p.limits);
        // one number changed is not the others lifted
        let whole = crate::budget::WorkLimits::default();
        assert_eq!(
            (p.limits.transaction.ms, p.limits.transaction.calls),
            (Some(5), whole.transaction.calls)
        );
        let none = json!({"name": "a", "limits": {"transaction": {"ms": null}}});
        assert_eq!(
            profile_from_json(&none).unwrap().limits.transaction.ms,
            None
        );
        assert!(
            profile_from_json(&json!({"name": "a", "limits": {"transaction": {"mss": 1}}}))
                .is_err()
        );
    }

    #[test]
    fn strict_profiles() {
        assert!(profile_from_json(&json!({"name":"a","enabeld":[]}))
            .unwrap_err()
            .contains("enabeld"));
        assert!(profile_from_json(&json!({"plugins":{}})).is_err());
        assert!(profile_from_json(&json!({"name":"a","plugins":"x"})).is_err());
        assert!(profile_from_json(&json!({"name":"a","enabled":["x"]}))
            .unwrap_err()
            .contains("enabled"));
        assert_eq!(
            profile_from_json(&json!({"name":"a","plugins":{"@a/x":{}}}))
                .unwrap()
                .enabled,
            vec!["@a/x"]
        );
    }

    #[test]
    fn a_trial_gets_no_secret() {
        let schema = json!({"properties": {"key": {"x-secret": true}, "accounts": {"x-secret": true, "type": "array"},
            "to": {"type": "string"}, "deep": {"items": {"properties": {"pin": {"x-secret": true}}}}}});
        let stored = json!({"key": "s3cret", "accounts": [{"hash": "s3cret"}], "to": {"$env": "TO"}, "deep": [{"pin": "s3cret", "n": 1}], "n": 2});
        assert_eq!(
            without_secrets(&stored, &schema),
            json!({"key": "made-up", "to": "made-up", "deep": [{"pin": "made-up", "n": 1}], "n": 2})
        );
    }

    #[test]
    fn secrets_are_hidden_and_restored() {
        let schema = json!({"type":"object","properties":{"accounts":{"x-secret":true},"hours":{"type":"integer"}}});
        let stored = json!({"accounts":[{"name":"a","password_hash":"h"}],"hours":3});
        let shown = redact(&stored, &schema);
        assert_eq!(shown, json!({"accounts": {"$secret": true}, "hours": 3}));
        assert!(!shown.to_string().contains("password_hash"));
        // Untouched: the stored value comes back. Replaced: the typed value wins.
        assert_eq!(restore(&shown, &stored, &schema), stored);
        let typed = json!({"accounts":[{"name":"b","password_hash":"x"}],"hours":4});
        assert_eq!(restore(&typed, &stored, &schema), typed);
    }
}
