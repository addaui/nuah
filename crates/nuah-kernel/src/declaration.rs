// SPDX-License-Identifier: Apache-2.0
//! What a plugin says its Operations do, and what a declaration of the current Manifest version must say (doctrine BUILD-02 to BUILD-05,
//! ADR 0240, 0286). What is not said stays unknown and is shown as unknown: nothing here is guessed, and nothing here grants anything.

use crate::manifest::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The Manifest version whose declarations must be complete. Version 1 is what plugins wrote before; it keeps its meaning.
pub const MANIFEST_VERSION: u32 = 2;

pub(crate) fn first_version() -> u32 {
    1
}

/// Can the effect be taken back?
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Recovery {
    /// It can be put back as it was (`undo` names the Operation).
    Reversible,
    /// Another action makes up for it, such as a refund; what happened stays happened.
    Compensatable,
    Irreversible,
    #[default]
    Unknown,
}

/// What happens when the same call is made twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Retry {
    /// Twice is the same as once.
    Safe,
    /// Safe when the second call carries the first one's idempotency key.
    WithKey,
    /// It may happen twice.
    Unsafe,
    #[default]
    Unknown,
}

/// What asking it to stop does once it runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Cancel {
    /// It stops, and says what was done.
    Stops,
    /// It runs to its end.
    Finishes,
    #[default]
    Unknown,
}

/// The effects an Operation declares.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Effects {
    /// What it changes, in words a person is shown ("Deletes the page and its comments").
    pub changes: String,
    /// What outside this instance it reaches ("Charges the card at the payment service"). Required for an outbound Operation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external: Option<String>,
    /// What it may cost ("One image credit").
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<String>,
    pub recovery: Recovery,
    /// The plugin's Operation that takes it back or makes up for it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub undo: Option<String>,
    pub retry: Retry,
    pub cancel: Cancel,
    /// A person should be asked first.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub confirm: bool,
    /// The plugin's Query that shows what would happen. Its answer allows nothing: the work itself checks everything again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<String>,
    /// The Events it may announce.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<String>,
    /// The reason code it fails with when it cannot tell whether the outside work happened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unknown_outcome: Option<String>,
}

/// One thing wrong with a declaration: the Problem's code and what to say.
pub(crate) type Finding = (&'static str, String);

/// What must hold in every version: a name points at something that is there.
pub(crate) fn wrong_effects(m: &Manifest) -> Vec<Finding> {
    let mut out = vec![];
    for (op, d) in &m.operations {
        let Some(e) = &d.effects else { continue };
        let mut say = |what: String| out.push(("bad_effects", format!("{op} {what}")));
        if d.kind == OpKind::Query {
            say("is a query, so it has no effects to declare".into());
        }
        if let Some(p) = &e.preview {
            if m.operations.get(p).is_none_or(|p| p.kind != OpKind::Query) {
                say(format!(
                    "names the preview {p}, which is not one of the plugin's queries"
                ));
            }
        }
        if let Some(u) = &e.undo {
            if m.operations.get(u).is_none_or(|u| u.kind == OpKind::Query) {
                say(format!(
                    "names {u} to take it back, which is not one of the plugin's commands"
                ));
            }
            if matches!(e.recovery, Recovery::Irreversible | Recovery::Unknown) {
                say(format!(
                    "names {u} to take it back, but does not say it is reversible or compensatable"
                ));
            }
        }
        for kind in e.events.iter().filter(|k| !m.events.contains_key(*k)) {
            say(format!(
                "says it announces {kind}, which the plugin does not declare"
            ));
        }
        if let Some(r) = e
            .unknown_outcome
            .as_ref()
            .filter(|r| !d.reasons.contains_key(*r))
        {
            say(format!(
                "names the reason {r} for an unknown outcome, which it does not list"
            ));
        }
        if e.external.is_some() && d.kind != OpKind::Outbound {
            say("reaches outside, so it must be outbound".into());
        }
    }
    out
}

/// What a declaration of the current version leaves unsaid.
pub(crate) fn unsaid(m: &Manifest) -> Vec<Finding> {
    if m.manifest_version < MANIFEST_VERSION {
        return vec![];
    }
    let mut out = vec![];
    let mut say = |what: String| out.push(("incomplete_declaration", what));
    for (field, text) in [
        ("name", &m.name),
        ("description", &m.description),
        ("publisher", &m.publisher),
    ] {
        if text.trim().is_empty() {
            say(format!("it needs a {field}"));
        }
    }
    let values = |what: String, schema: &Value, say: &mut dyn FnMut(String)| {
        for f in crate::schema::imprecise(schema) {
            say(format!("{what}: {f}"));
        }
    };
    values("its settings".into(), &m.settings_schema, &mut say);
    values("its personal settings".into(), &m.person_settings, &mut say);
    for (op, d) in &m.operations {
        if d.description.trim().is_empty() {
            say(format!("{op} needs a description"));
        }
        for (what, schema) in [("input", &d.input), ("output", &d.output)] {
            if schema.is_null() {
                say(format!("{op} does not say what its {what} is"));
            }
            values(format!("the {what} of {op}"), schema, &mut say);
        }
        if d.permission.is_none() && !d.public && d.resource.is_none() && !d.signed_in {
            say(format!("{op} does not say who may use it: a permission, a resource, `signed_in` for everyone with an account, or `public`"));
        }
        if d.kind == OpKind::Query {
            continue;
        }
        let e = d.effects.clone().unwrap_or_default();
        if e.changes.trim().is_empty() {
            say(format!(
                "{op} does not say what it changes (`effects.changes`)"
            ));
        }
        if e.recovery == Recovery::Unknown {
            say(format!(
                "{op} does not say whether it can be taken back (`effects.recovery`)"
            ));
        }
        if matches!(e.recovery, Recovery::Reversible | Recovery::Compensatable) && e.undo.is_none()
        {
            say(format!(
                "{op} does not name the Operation that takes it back (`effects.undo`)"
            ));
        }
        if d.kind == OpKind::Outbound {
            if e.external.as_deref().unwrap_or("").trim().is_empty() {
                say(format!(
                    "{op} does not say what it reaches outside (`effects.external`)"
                ));
            }
            if e.retry == Retry::Unknown {
                say(format!(
                    "{op} does not say what a second call does (`effects.retry`)"
                ));
            }
        }
    }
    for (kind, d) in &m.events {
        if d.description.trim().is_empty() {
            say(format!("the event {kind} needs a description"));
        }
        if d.data.is_null() {
            say(format!("the event {kind} does not say what it carries"));
        }
        values(format!("the event {kind}"), &d.data, &mut say);
    }
    for (p, d) in &m.permissions {
        if d.description.trim().is_empty() {
            say(format!("the permission {p} needs a description"));
        }
    }
    for c in m
        .requires
        .capabilities
        .iter()
        .filter(|c| c.starts_with("call:@"))
    {
        say(format!("{c}: a named dependency is an import (`imports`)"));
    }
    out
}

/// Everything wrong with one Manifest that can be seen without the plugins beside it, for whoever is writing it.
pub fn review(m: &Manifest) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    if m.manifest_version != MANIFEST_VERSION {
        out.push(format!(
            "write `manifest: {MANIFEST_VERSION}`, the version of the rules it follows"
        ));
    }
    if split_id(&m.id).is_none() {
        out.push(format!("the id {:?} must look like @scope/name", m.id));
    }
    if semver::Version::parse(&m.version).is_err() {
        out.push(format!(
            "the version {:?} must be major.minor.patch",
            m.version
        ));
    }
    out.extend(wrong_effects(m).into_iter().chain(unsaid(m)).map(|f| f.1));
    let mut schemas: Vec<(String, &Value)> = vec![
        ("its settings".into(), &m.settings_schema),
        ("its personal settings".into(), &m.person_settings),
    ];
    for (n, d) in &m.operations {
        schemas.push((format!("the input of {n}"), &d.input));
        schemas.push((format!("the output of {n}"), &d.output));
    }
    for (n, d) in &m.events {
        schemas.push((format!("the event {n}"), &d.data));
    }
    for (what, s) in schemas {
        for rule in crate::schema::unsupported(s) {
            out.push(format!("{what} has a rule Nuah cannot check: {rule}"));
        }
    }
    for (what, name) in m
        .operations
        .keys()
        .map(|n| ("operation", n))
        .chain(m.events.keys().map(|n| ("event", n)))
        .chain(m.permissions.keys().map(|n| ("permission", n)))
    {
        if !m.owns_name(name) {
            out.push(format!(
                "the {what} {name} is outside the plugin's namespaces"
            ));
        }
    }
    let mut ps = vec![];
    let own = std::slice::from_ref(m);
    let known = crate::agreement::contracts(own, &mut ps);
    crate::agreement::check_implements(&m.id, m, &known, &mut ps);
    // a contract another plugin carries is checked where they meet
    out.extend(
        ps.into_iter()
            .filter(|p| p.code != "unknown_contract")
            .map(|p| p.message),
    );
    out
}

/// Which of two versions comes first when the newest does.
pub fn newer(a: &str, b: &str) -> std::cmp::Ordering {
    match (semver::Version::parse(a), semver::Version::parse(b)) {
        (Ok(a), Ok(b)) => b.cmp(&a),
        (a, b) => b.is_ok().cmp(&a.is_ok()),
    }
}

/// Does a version lie in this range? For tools that read Manifests.
pub fn version_range(range: &str) -> Result<impl Fn(&str) -> bool, String> {
    let r = semver::VersionReq::parse(range)
        .map_err(|_| format!("{range:?} is not a range of versions"))?;
    Ok(move |v: &str| semver::Version::parse(v).is_ok_and(|v| r.matches(&v)))
}
