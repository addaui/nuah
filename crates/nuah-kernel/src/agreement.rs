// SPDX-License-Identifier: Apache-2.0
//! Contracts and imports (doctrine BIND-01 to BIND-04, ADR 0224, 0249, 0250, 0254, 0283).
//!
//! A Contract is a versioned promise with a steward, apart from whoever keeps it: its members (Operations and Events under names of its
//! own), what it obliges a provider to do, and cases that check it. A plugin says it `implements` one and which of its own names stand for
//! the members. Another plugin `imports` what it needs under a local alias, from a Contract or straight from one plugin. The operator picks
//! the provider when there is a choice: the order of installation never does. Nothing here grants anything; each Operation and Event an
//! import uses still needs its grant.

use crate::core::Core;
use crate::declaration::Effects;
use crate::error::{Category, Error, Result};
use crate::manifest::*;
use crate::plugin::{Outbound, Tx};
use crate::ports::Identity;
use crate::resolver::{Plan, Problem, Profile};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Maturity {
    #[default]
    Experimental,
    Stable,
    Deprecated,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ContractOperation {
    pub kind: OpKind,
    pub description: String,
    pub input: Value,
    pub output: Value,
    /// What it may fail with, under the Contract's own names.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub reasons: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effects: Option<Effects>,
}

/// One step of a case: a person calls a member and gets this back.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CaseStep {
    /// Which of the people taking part calls it.
    #[serde(rename = "as", skip_serializing_if = "String::is_empty")]
    pub person: String,
    pub call: String,
    /// `{"$saved": "name"}` stands for a value an earlier step saved.
    pub input: Value,
    /// These fields, and possibly more, are in the answer.
    #[serde(skip_serializing_if = "Value::is_null")]
    pub gives: Value,
    /// It is refused: with this reason of the Contract, or a category (`denied`, `not_found`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub fails: Vec<String>,
    /// Name -> field of the answer to keep for later steps.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub save: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ContractCase {
    pub name: String,
    pub steps: Vec<CaseStep>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Contract {
    /// `@scope/name`
    pub id: String,
    pub version: String,
    /// Who answers for it.
    pub steward: String,
    pub description: String,
    pub maturity: Maturity,
    #[serde(deserialize_with = "crate::strict_json::unique_map")]
    pub operations: BTreeMap<String, ContractOperation>,
    #[serde(deserialize_with = "crate::strict_json::unique_map")]
    pub events: BTreeMap<String, EventDecl>,
    /// What a provider must do that its shape cannot say.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub obligations: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cases: Vec<ContractCase>,
}

/// A plugin keeps a Contract: which of its own names stand for the members.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Implements {
    pub contract: String,
    pub version: String,
    pub operations: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub events: BTreeMap<String, String>,
    /// The Contract's reason -> the plugin's own.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub reasons: BTreeMap<String, String>,
}

/// What a plugin needs from another, under a name of its own.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Import {
    /// Any provider of this Contract...
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contract: Option<String>,
    /// ...or this plugin and no other.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    /// The versions that will do (`^1.2`).
    pub version: String,
    /// The members used: of the Contract, or the plugin's own names.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub operations: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<String>,
    /// The plugin works without it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub optional: bool,
}

/// One provider an import may use.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Provider {
    pub plugin: String,
    pub version: String,
    /// The Contract's version it keeps, when the import names a Contract.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contract_version: Option<String>,
    /// Member -> the provider's Operation or Event.
    pub operations: BTreeMap<String, String>,
    pub events: BTreeMap<String, String>,
    /// The provider's reason -> the Contract's.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub reasons: BTreeMap<String, String>,
}

/// What an import is connected to: the first provider takes new work, the others only what already belongs to them.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct BoundImport {
    pub providers: Vec<Provider>,
    /// The operator's first choice is not running: nothing takes its place.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub default_missing: bool,
    /// Who should serve this import is switched on and cannot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unfit: Option<Unfit>,
}

/// Why a provider that is switched on does not serve an import.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Misfit {
    /// Its version, or that of the Contract it keeps, is outside the range.
    WrongVersion,
    /// It lacks an Operation or an Event the import names.
    NotOffered,
    /// The Profile's `imports` connect something else, or nothing.
    NotChosen,
    /// The Profile does not let the importing plugin call every Operation the import names.
    NotGranted,
    /// It is an Adapter, and its Port went to another.
    NotRunning,
}

/// A provider that is switched on and cannot serve.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Unfit {
    pub plugin: String,
    pub why: Misfit,
    /// The same in a sentence, for whoever runs the instance.
    pub message: String,
}

/// Who stands behind an import, from [`Tx::partner`] and [`Outbound::partner`]. What only adds something may treat everything but `Ready` as
/// nobody. Where the partner sets a limit, `Unfit` must stop the work: the operator wants the limit and it does not hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Partner {
    /// This plugin takes new work. It may still refuse or fail when it is called.
    Ready(String),
    /// Not installed, or switched off.
    Absent,
    Unfit(Unfit),
}

/// Could `m` serve this import?
pub fn fits(m: &Manifest, i: &Import) -> bool {
    offers(m, i).is_ok()
        && (i.contract.is_none() || !m.implements.is_empty())
        && i.plugin.as_ref().is_none_or(|p| *p == m.id)
}

/// What `m` offers to an import, or why it does not fit.
fn offers(m: &Manifest, i: &Import) -> std::result::Result<Provider, (Misfit, String)> {
    use Misfit::{NotOffered, WrongVersion};
    let range = semver::VersionReq::parse(&i.version).map_err(|_| {
        (
            WrongVersion,
            format!("{:?} is not a range of versions", i.version),
        )
    })?;
    let fits = |v: &str| semver::Version::parse(v).is_ok_and(|v| range.matches(&v));
    let mut p = Provider {
        plugin: m.id.clone(),
        version: m.version.clone(),
        contract_version: None,
        operations: BTreeMap::new(),
        events: BTreeMap::new(),
        reasons: BTreeMap::new(),
    };
    if i.plugin.is_some() {
        if !fits(&m.version) {
            return Err((WrongVersion, format!("{} is version {}", m.id, m.version)));
        }
        for op in &i.operations {
            if !m.operations.contains_key(op) {
                return Err((NotOffered, format!("{} has no operation {op}", m.id)));
            }
            p.operations.insert(op.clone(), op.clone());
        }
        for kind in &i.events {
            if !m.events.contains_key(kind) {
                return Err((NotOffered, format!("{} has no event {kind}", m.id)));
            }
            p.events.insert(kind.clone(), kind.clone());
        }
        return Ok(p);
    }
    let of = |x: &&Implements| Some(&x.contract) == i.contract.as_ref();
    let kept: Vec<&Implements> = m.implements.iter().filter(of).collect();
    if kept.is_empty() {
        return Err((NotOffered, format!("{} does not keep that contract", m.id)));
    }
    // a provider may keep several major versions; the newest that fits is used
    let k = kept
        .iter()
        .filter(|k| fits(&k.version))
        .max_by_key(|k| semver::Version::parse(&k.version).ok())
        .ok_or_else(|| {
            let has: Vec<&str> = kept.iter().map(|k| k.version.as_str()).collect();
            (
                WrongVersion,
                format!("{} keeps version {}", m.id, has.join(", ")),
            )
        })?;
    for (members, own, into) in [
        (&i.operations, &k.operations, &mut p.operations),
        (&i.events, &k.events, &mut p.events),
    ] {
        for member in members {
            let name = own.get(member).ok_or_else(|| {
                (
                    NotOffered,
                    format!("{} {} has no member {member}", k.contract, k.version),
                )
            })?;
            into.insert(member.clone(), name.clone());
        }
    }
    p.contract_version = Some(k.version.clone());
    p.reasons = k
        .reasons
        .iter()
        .map(|(c, o)| (o.clone(), c.clone()))
        .collect();
    Ok(p)
}

/// Every plugin beside `m` that fits each of its imports: alias -> providers, by id.
pub(crate) fn candidates<'m, 'a>(
    m: &'m Manifest,
    beside: impl Iterator<Item = &'a Manifest> + Clone,
) -> Vec<(&'m str, &'m Import, Vec<Provider>)> {
    m.imports
        .iter()
        .map(|(alias, i)| {
            let mut fit: Vec<Provider> = beside
                .clone()
                .filter(|o| o.id != m.id && i.plugin.as_ref().is_none_or(|p| *p == o.id))
                .filter_map(|o| offers(o, i).ok())
                .collect();
            fit.sort_by(|a, b| a.plugin.cmp(&b.plugin));
            (alias.as_str(), i, fit)
        })
        .collect()
}

fn say(code: &str, plugins: &[&str], message: String) -> Problem {
    crate::resolver::problem(code, plugins, message)
}

/// Every Contract the installed plugins carry, by id and version. Copies are fine; two texts under one name are not.
pub(crate) fn contracts<'a>(
    all: &'a [Manifest],
    ps: &mut Vec<Problem>,
) -> BTreeMap<(&'a str, &'a str), &'a Contract> {
    let mut out: BTreeMap<(&str, &str), (&Contract, &str)> = BTreeMap::new();
    for m in all {
        for c in &m.contracts {
            let bad = |what: &str| {
                say(
                    "bad_contract",
                    &[&m.id],
                    format!(
                        "{} carries the contract {} {}: {what}",
                        m.id, c.id, c.version
                    ),
                )
            };
            if split_id(&c.id).is_none() {
                ps.push(bad("its id must look like @scope/name"));
            }
            if semver::Version::parse(&c.version).is_err() {
                ps.push(bad("its version must be written major.minor.patch"));
            }
            if c.steward.trim().is_empty() {
                ps.push(bad("it names no steward"));
            }
            let mut schemas: Vec<(String, &Value)> = vec![];
            for (n, o) in &c.operations {
                schemas.push((format!("the input of {n}"), &o.input));
                schemas.push((format!("the output of {n}"), &o.output));
                if o.kind != OpKind::Query && o.effects.is_none() {
                    ps.push(bad(&format!("{n} does not say what it changes")));
                }
            }
            for (n, e) in &c.events {
                schemas.push((format!("the event {n}"), &e.data));
            }
            for (what, schema) in schemas {
                if schema.is_null() {
                    ps.push(bad(&format!("{what} is not described")));
                }
                for f in crate::schema::unsupported(schema) {
                    ps.push(bad(&format!("{what} has a rule Nuah cannot check: {f}")));
                }
                for f in crate::schema::imprecise(schema) {
                    ps.push(bad(&format!("{what}: {f}")));
                }
            }
            for case in &c.cases {
                for s in case
                    .steps
                    .iter()
                    .filter(|s| !c.operations.contains_key(&s.call))
                {
                    ps.push(bad(&format!(
                        "the case {:?} calls {}, which is not a member",
                        case.name, s.call
                    )));
                }
            }
            let (first, by) = out.entry((&c.id, &c.version)).or_insert((c, &m.id));
            if *first != c {
                ps.push(say(
                    "contract_conflict",
                    &[by, &m.id],
                    format!(
                        "{by} and {} carry different texts of the contract {} {}",
                        m.id, c.id, c.version
                    ),
                ));
            }
        }
    }
    out.into_iter().map(|(k, (c, _))| (k, c)).collect()
}

/// Does each plugin that says it keeps a Contract have what the Contract promises?
pub(crate) fn check_implements(
    id: &str,
    m: &Manifest,
    known: &BTreeMap<(&str, &str), &Contract>,
    ps: &mut Vec<Problem>,
) {
    for k in &m.implements {
        let Some(c) = known.get(&(k.contract.as_str(), k.version.as_str())) else {
            ps.push(say(
                "unknown_contract",
                &[id],
                format!(
                    "{id} says it keeps {} {}, which no installed plugin carries",
                    k.contract, k.version
                ),
            ));
            continue;
        };
        let mut bad = |what: String| {
            ps.push(say(
                "contract_not_kept",
                &[id],
                format!("{id} does not keep {} {}: {what}", c.id, c.version),
            ))
        };
        for name in k
            .operations
            .keys()
            .filter(|n| !c.operations.contains_key(*n))
        {
            bad(format!("{name} is not a member"));
        }
        for name in k.events.keys().filter(|n| !c.events.contains_key(*n)) {
            bad(format!("the event {name} is not a member"));
        }
        for (member, want) in &c.operations {
            let Some(have) = k
                .operations
                .get(member)
                .and_then(|own| m.operations.get(own))
            else {
                bad(format!("nothing stands for {member}"));
                continue;
            };
            if have.kind != want.kind {
                bad(format!(
                    "{member} is a {:?}, not a {:?}",
                    have.kind, want.kind
                ));
            }
            if let Some(why) = crate::schema::not_within(&want.input, &have.input) {
                bad(format!(
                    "{member} refuses an input the contract allows ({why})"
                ));
            }
            if let Some(why) = crate::schema::not_within(&have.output, &want.output) {
                bad(format!(
                    "{member} may answer what the contract does not allow ({why})"
                ));
            }
            for r in want.reasons.keys() {
                let own = k.reasons.get(r);
                if own.is_none_or(|own| !have.reasons.contains_key(own)) {
                    bad(format!("{member} has no reason that stands for {r}"));
                }
            }
            if let Some(w) = &want.effects {
                let h = have.effects.clone().unwrap_or_default();
                if h.recovery != w.recovery
                    || h.retry != w.retry
                    || (h.external.is_some() && w.external.is_none())
                    || (h.cost.is_some() && w.cost.is_none())
                    || (h.confirm && !w.confirm)
                {
                    bad(format!("{member} has other effects than the contract says"));
                }
            }
        }
        for (member, want) in &c.events {
            match k.events.get(member).and_then(|own| m.events.get(own)) {
                None => bad(format!("nothing stands for the event {member}")),
                Some(have) => {
                    if let Some(why) = crate::schema::not_within(&have.data, &want.data) {
                        bad(format!(
                            "the event {member} may carry what the contract does not allow ({why})"
                        ));
                    }
                }
            }
        }
    }
}

/// Connect each import of the enabled plugins.
pub(crate) fn bind(
    enabled: &BTreeMap<String, Manifest>,
    p: &Profile,
    ps: &mut Vec<Problem>,
) -> BTreeMap<String, BTreeMap<String, BoundImport>> {
    let mut out: BTreeMap<String, BTreeMap<String, BoundImport>> = BTreeMap::new();
    for (id, m) in enabled {
        let chosen = p.imports.get(id);
        for alias in chosen
            .into_iter()
            .flat_map(|c| c.keys())
            .filter(|a| !m.imports.contains_key(*a))
        {
            ps.push(say("bad_binding", &[id], format!("the profile chooses a provider for {alias} of {id}, which imports nothing under that name")));
        }
        for (alias, i, mut fit) in candidates(m, enabled.values()) {
            if i.plugin.is_some() == i.contract.is_some() {
                ps.push(say(
                    "bad_import",
                    &[id],
                    format!("{id} imports {alias}: name either a contract or a plugin"),
                ));
                continue;
            }
            if alias.is_empty() || alias.contains(['.', ':', '/']) {
                ps.push(say(
                    "bad_import",
                    &[id],
                    format!("{id} imports {alias:?}: an alias is one plain word"),
                ));
            }
            if semver::VersionReq::parse(&i.version).is_err() || i.version.trim() == "*" {
                ps.push(say(
                    "bad_import",
                    &[id],
                    format!("{id} imports {alias}: say which versions will do, such as ^1.2"),
                ));
                continue;
            }
            let what = i.contract.as_ref().or(i.plugin.as_ref()).unwrap();
            let mut b = BoundImport::default();
            if let Some(names) = chosen.and_then(|c| c.get(alias)) {
                for (n, name) in names.iter().enumerate() {
                    match fit.iter().find(|f| f.plugin == *name) {
                        Some(f) if !b.providers.contains(f) => b.providers.push(f.clone()),
                        Some(_) => {}
                        None => {
                            b.default_missing |= n == 0;
                            // a choice that is switched off waits; one that cannot serve is wrong
                            if let Some(other) = enabled.get(name) {
                                let why = offers(other, i).err().map(|e| e.1).unwrap_or_default();
                                ps.push(say(
                                    "bad_binding",
                                    &[id, name],
                                    format!("{name} cannot serve {alias} ({what}) of {id}: {why}"),
                                ));
                            }
                        }
                    }
                }
            } else if fit.len() == 1 {
                b.providers.append(&mut fit);
            } else if fit.len() > 1 {
                let names: Vec<&str> = fit.iter().map(|f| f.plugin.as_str()).collect();
                let mut problem = say("import_choice", &[id], format!("{} can serve {alias} ({what}) of {id}; choose one in the profile's `imports`", names.join(" and ")));
                problem.details = json!({"plugin": id, "alias": alias, "providers": names});
                ps.push(problem);
                continue;
            }
            if (b.providers.is_empty() || b.default_missing) && !i.optional {
                let near: Vec<String> = enabled
                    .values()
                    .filter(|o| {
                        o.id != *id
                            && (i.plugin.as_ref() == Some(&o.id)
                                || o.implements
                                    .iter()
                                    .any(|k| Some(&k.contract) == i.contract.as_ref()))
                    })
                    .filter_map(|o| offers(o, i).err().map(|e| e.1))
                    .collect();
                let why = if near.is_empty() {
                    "no enabled plugin offers it".into()
                } else {
                    near.join("; ")
                };
                let mut problem = say(
                    "import_missing",
                    &[id],
                    format!("{id} needs {what} {} as {alias}: {why}", i.version),
                );
                problem.details =
                    json!({"plugin": id, "alias": alias, "needs": what, "version": i.version});
                ps.push(problem);
            }
            if b.providers.is_empty() || b.default_missing {
                b.unfit = misfit(id, alias, i, chosen.and_then(|c| c.get(alias)), enabled);
            }
            out.entry(id.clone()).or_default().insert(alias.into(), b);
        }
        for l in &m.listeners {
            if let Some(alias) = &l.from {
                let known = m.imports.get(alias);
                for on in
                    l.on.iter()
                        .filter(|on| known.is_none_or(|i| !i.events.contains(on)))
                {
                    ps.push(say("bad_import", &[id], format!("the listener {} waits for {on} from {alias}, which {id} does not import", l.id)));
                }
            }
        }
    }
    out
}

/// Whom an import without a provider would have had, when that plugin is switched on. A choice that is switched off is nobody: the operator
/// wants no other in its place.
fn misfit(
    id: &str,
    alias: &str,
    i: &Import,
    chosen: Option<&Vec<String>>,
    enabled: &BTreeMap<String, Manifest>,
) -> Option<Unfit> {
    let meant = |o: &&Manifest| {
        i.plugin.as_ref() == Some(&o.id)
            || o.implements
                .iter()
                .any(|k| Some(&k.contract) == i.contract.as_ref())
    };
    let first = chosen.and_then(|names| names.first());
    let on = match first {
        Some(name) if i.contract.is_some() => enabled.get(name),
        _ => enabled.values().filter(|o| o.id != id).find(meant),
    }?;
    let (why, how) = offers(on, i).err().unwrap_or_else(|| {
        let how = format!("the profile's `imports` connect {alias} of {id} to something else");
        (Misfit::NotChosen, how)
    });
    let how = match why {
        Misfit::WrongVersion => format!("{how}, and {id} needs {}", i.version),
        _ => how,
    };
    Some(unfit(id, alias, &on.id, why, &how))
}

fn unfit(id: &str, alias: &str, provider: &str, why: Misfit, how: &str) -> Unfit {
    let message = format!("{provider} is switched on, but {id} cannot use it as {alias}: {how}. Repair this, or switch {provider} off if you do not want it");
    Unfit {
        plugin: provider.into(),
        why,
        message,
    }
}

/// Once grants and Ports are settled: which connected providers cannot be called after all, and what of this somebody should be told.
/// An import a plugin needs is a Problem already.
pub(crate) fn settle(enabled: &BTreeMap<String, Manifest>, plan: &mut Plan) {
    for (id, aliases) in &mut plan.imports {
        for (alias, b) in aliases {
            if let Some(p) = b.providers.first().filter(|_| !b.default_missing) {
                let granted = |op: &&String| {
                    let grant = format!("call:{}:{op}", p.plugin);
                    plan.grants.get(id).is_some_and(|g| g.contains(&grant))
                };
                let found = if let Some(why) = plan.inactive.get(&p.plugin) {
                    Some((
                        Misfit::NotRunning,
                        format!("it does not run, because {why}"),
                    ))
                } else {
                    p.operations.values().find(|op| !granted(op)).map(|op| {
                        let how = format!("the profile does not grant {id} call:{}:{op}", p.plugin);
                        (Misfit::NotGranted, how)
                    })
                };
                b.unfit = found.map(|(why, how)| unfit(id, alias, &p.plugin, why, &how));
            }
            let optional = enabled[id].imports[alias].optional;
            if let Some(u) = b.unfit.as_ref().filter(|_| optional) {
                let mut w = say("partner_unfit", &[id, &u.plugin], u.message.clone());
                w.details =
                    json!({"plugin": id, "alias": alias, "provider": u.plugin, "why": u.why});
                plan.warnings.push(w);
            }
        }
    }
}

/// Does `m` import this Operation or Event of `owner`, whether or not `owner` fits now?
pub(crate) fn names(m: &Manifest, owner: &Manifest, word: &str, name: &str) -> bool {
    let calls = word == "call";
    m.imports.values().any(|i| {
        let members = if calls { &i.operations } else { &i.events };
        if i.plugin.as_ref() == Some(&owner.id) {
            return members.iter().any(|x| x == name);
        }
        let kept = |k: &&Implements| Some(&k.contract) == i.contract.as_ref();
        owner.implements.iter().filter(kept).any(|k| {
            let own = if calls { &k.operations } else { &k.events };
            members
                .iter()
                .any(|x| own.get(x).is_some_and(|o| o == name))
        })
    })
}

/// Where an import's call goes.
struct Route {
    op: String,
    reasons: BTreeMap<String, String>,
}

fn route(plan: &Plan, plugin: &str, alias: &str, member: &str, at: Option<&str>) -> Result<Route> {
    let gone = |what: String| {
        Error::new(Category::Unsupported, "kernel.import_unavailable", what)
            .with_reason("kernel.import_unavailable")
    };
    let b = plan
        .imports
        .get(plugin)
        .and_then(|i| i.get(alias))
        .ok_or_else(|| gone(format!("{plugin} has nothing connected as {alias}")))?;
    let provider = match at {
        // what belongs to one provider is never looked up at another (ADR 0254)
        Some(id) => b.providers.iter().find(|p| p.plugin == id),
        None if b.default_missing => None,
        None => b.providers.first(),
    }
    .ok_or_else(|| gone(format!("the provider of {alias} is not available")))?;
    let op = provider
        .operations
        .get(member)
        .ok_or_else(|| Error::internal(format!("{plugin} did not import {member} from {alias}")))?;
    Ok(Route {
        op: op.clone(),
        reasons: provider.reasons.clone(),
    })
}

impl Route {
    /// The provider's own reason, in the Contract's words.
    fn told(&self, mut e: Error) -> Error {
        if let Some(r) = e.reason.as_ref().and_then(|r| self.reasons.get(r)) {
            e.reason = Some(r.clone());
        }
        e
    }
}

impl Tx<'_> {
    /// Call a member of an import, at the provider that takes new work.
    pub fn import(&mut self, alias: &str, member: &str, input: Value) -> Result<Value> {
        let r = route(&self.inner.plan, &self.plugin, alias, member, None)?;
        self.call(&r.op, input).map_err(|e| r.told(e))
    }

    /// Call a member at the provider something already belongs to: keep the provider's id beside the id of the thing. Another provider
    /// never answers for it.
    pub fn import_at(
        &mut self,
        alias: &str,
        provider: &str,
        member: &str,
        input: Value,
    ) -> Result<Value> {
        let r = route(
            &self.inner.plan,
            &self.plugin,
            alias,
            member,
            Some(provider),
        )?;
        self.call(&r.op, input).map_err(|e| r.told(e))
    }

    /// The provider that takes new work for an import; none when it is not connected.
    pub fn provider(&self, alias: &str) -> Option<String> {
        provider(&self.inner.plan, &self.plugin, alias)
    }

    /// Who stands behind an import, and when nobody does, whether that is what the operator wants.
    pub fn partner(&self, alias: &str) -> Partner {
        partner(&self.inner.plan, &self.plugin, alias)
    }
}

impl Outbound<'_> {
    /// See [`Tx::import`].
    pub fn import(&self, alias: &str, member: &str, input: Value) -> Result<Value> {
        let r = route(&self.core.inner.plan, &self.plugin, alias, member, None)?;
        self.call(&r.op, input).map_err(|e| r.told(e))
    }

    /// See [`Tx::import_at`].
    pub fn import_at(
        &self,
        alias: &str,
        provider: &str,
        member: &str,
        input: Value,
    ) -> Result<Value> {
        let r = route(
            &self.core.inner.plan,
            &self.plugin,
            alias,
            member,
            Some(provider),
        )?;
        self.call(&r.op, input).map_err(|e| r.told(e))
    }

    /// See [`Tx::provider`].
    pub fn provider(&self, alias: &str) -> Option<String> {
        provider(&self.core.inner.plan, &self.plugin, alias)
    }

    /// See [`Tx::partner`].
    pub fn partner(&self, alias: &str) -> Partner {
        partner(&self.core.inner.plan, &self.plugin, alias)
    }
}

fn provider(plan: &Plan, plugin: &str, alias: &str) -> Option<String> {
    let b = plan.imports.get(plugin)?.get(alias)?;
    b.providers
        .first()
        .filter(|_| !b.default_missing)
        .map(|p| p.plugin.clone())
}

fn partner(plan: &Plan, plugin: &str, alias: &str) -> Partner {
    let Some(b) = plan.imports.get(plugin).and_then(|i| i.get(alias)) else {
        // a misspelt name must not read as nobody there, or a limit would go unasked
        let how = format!("{plugin} imports nothing under the name {alias}");
        return Partner::Unfit(Unfit {
            plugin: String::new(),
            why: Misfit::NotChosen,
            message: how,
        });
    };
    match (&b.unfit, provider(plan, plugin, alias)) {
        (Some(u), _) => Partner::Unfit(u.clone()),
        (None, Some(p)) => Partner::Ready(p),
        (None, None) => Partner::Absent,
    }
}

/// Run a Contract's cases against one provider in a running Core, and answer what it got wrong. `people` are the Identities the cases name.
/// It does real work, so give it a Core made for testing.
pub fn check_cases(
    core: &Core,
    contract: &Contract,
    provider: &str,
    people: &BTreeMap<String, Identity>,
) -> Vec<String> {
    let Some(kept) = core.inner.manifest(provider).and_then(|m| {
        m.implements
            .iter()
            .find(|k| k.contract == contract.id && k.version == contract.version)
    }) else {
        return vec![format!(
            "{provider} does not keep {} {}",
            contract.id, contract.version
        )];
    };
    let mut out = vec![];
    for case in &contract.cases {
        let mut saved: BTreeMap<String, Value> = BTreeMap::new();
        for (n, s) in case.steps.iter().enumerate() {
            let at = format!("{}: step {} ({})", case.name, n + 1, s.call);
            let (Some(who), Some(op)) = (people.get(&s.person), kept.operations.get(&s.call))
            else {
                out.push(format!("{at}: no such person or member"));
                break;
            };
            let r = core.call_as(who, op, fill(&s.input, &saved), None);
            match r {
                Ok(r) => {
                    if !s.fails.is_empty() {
                        out.push(format!("{at}: should be refused, answered {}", r.output));
                    } else if !holds(&fill(&s.gives, &saved), &r.output) {
                        out.push(format!("{at}: answered {}", r.output));
                    }
                    for (name, field) in &s.save {
                        saved.insert(name.clone(), r.output[field].clone());
                    }
                }
                Err(e) => {
                    let own = |r: &String| {
                        kept.reasons
                            .iter()
                            .find(|(_, o)| *o == r)
                            .map(|(c, _)| c.clone())
                    };
                    let category = json!(e.category).as_str().unwrap_or("").to_string();
                    let reason = e.reason.as_ref().and_then(own);
                    if !s
                        .fails
                        .iter()
                        .any(|f| *f == category || Some(f) == reason.as_ref())
                    {
                        out.push(format!("{at}: failed with {}", e.message));
                        break;
                    }
                }
            }
        }
    }
    out
}

fn fill(v: &Value, saved: &BTreeMap<String, Value>) -> Value {
    match v {
        Value::Object(o) if o.len() == 1 && o.contains_key("$saved") => saved
            .get(o["$saved"].as_str().unwrap_or(""))
            .cloned()
            .unwrap_or_default(),
        Value::Object(o) => o
            .iter()
            .map(|(k, v)| (k.clone(), fill(v, saved)))
            .collect::<serde_json::Map<_, _>>()
            .into(),
        Value::Array(a) => a.iter().map(|v| fill(v, saved)).collect(),
        v => v.clone(),
    }
}

fn holds(want: &Value, got: &Value) -> bool {
    match (want, got) {
        (Value::Null, _) => true,
        (Value::Object(w), Value::Object(g)) => w.iter().all(|(k, w)| {
            g.get(k).is_some_and(|g| {
                if w.is_null() {
                    g.is_null()
                } else {
                    holds(w, g)
                }
            })
        }),
        (Value::Array(w), Value::Array(g)) => {
            w.len() == g.len() && w.iter().zip(g).all(|(w, g)| holds(w, g))
        }
        _ => want == got,
    }
}
