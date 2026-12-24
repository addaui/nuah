// SPDX-License-Identifier: Apache-2.0
//! What plugins offer to every Face (doctrine FACE-01; ADR 0228, 0301, 0317).
//!
//! A Destination is a place a person can go, an Opener is a way to open one resource. Both name an Operation and say how its answer is
//! meant to be read; neither knows a route, a sidebar or a framework, and neither gives a right: the Operation decides who may call it,
//! also when a Face still shows an old link. A Face says what it can show (`offers`), so a change can tell what it cannot.

use crate::core::{Core, Inner};
use crate::manifest::*;
use crate::person_settings::{drawn_by, DrawnBy};
use crate::ports::{Grant, Identity};
use crate::resolver::{problem, Problem};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Where a Destination belongs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Area {
    /// The product people work in.
    #[default]
    Product,
    /// Looking after the instance.
    Administration,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Destination {
    /// Unique and stable, under one of the plugin's namespaces.
    pub id: String,
    /// Language code to text; `en` is required.
    pub label: BTreeMap<String, String>,
    /// A plain name a Face may have a picture for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(default)]
    pub area: Area,
    /// What is read to show it. It never changes anything.
    pub operation: String,
    /// The Operation's input: a literal, or `$name.path` read from where the person is.
    #[serde(default)]
    pub args: BTreeMap<String, Value>,
    /// How the answer is meant to be read, `owner/name@major`. A Face that does not know it shows plain values.
    #[serde(default)]
    pub view: Option<String>,
    /// Other Operations a person must be allowed for this to be of use.
    #[serde(default)]
    pub needs: Vec<String>,
    #[serde(default)]
    pub order: i32,
}

fn open_intent() -> String {
    "open".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Opener {
    pub id: String,
    pub label: BTreeMap<String, String>,
    /// The resource type it opens. Another plugin may answer for that type.
    pub resource: String,
    /// The versions of the reference it understands; empty means every one.
    #[serde(default)]
    pub versions: Vec<u64>,
    /// `open`, or another plain word such as `edit`.
    #[serde(default = "open_intent")]
    pub intent: String,
    pub operation: String,
    /// The Operation's input: a literal, `$ref.id`, `$ref.scope` or `$ref.version`.
    #[serde(default)]
    pub args: BTreeMap<String, Value>,
    #[serde(default)]
    pub view: Option<String>,
    #[serde(default)]
    pub order: i32,
}

/// One resource, wherever it was found. It is never an address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceRef {
    pub kind: String,
    pub id: String,
    /// Where it lives, when its type needs that to be found again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OpenerChoice {
    pub id: String,
    pub plugin: String,
    pub label: BTreeMap<String, String>,
}

/// What a Face does with a reference. It says nothing about whether the resource exists: the Operation answers that.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Opening {
    Open {
        opener: String,
        plugin: String,
        label: BTreeMap<String, String>,
        operation: String,
        input: Value,
        view: Option<String>,
    },
    /// Several can; the person chooses.
    Choose { openers: Vec<OpenerChoice> },
    /// Nothing this person may use opens it. The Face leaves the text as it is.
    None,
}

/// What a Slot of a Face gives and takes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SlotOffer {
    pub context: Vec<String>,
    pub results: Vec<SlotResult>,
}

/// How much of one setting or theme token a Face draws.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Draws {
    /// The whole of it, or (`false`) nothing.
    Whole(bool),
    /// Only these of its choices; none listed means nothing.
    Choices(Vec<String>),
}

/// What a Face can show.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct FaceOffers {
    pub slots: BTreeMap<String, SlotOffer>,
    /// The areas whose Destinations it lists.
    pub areas: Vec<Area>,
    pub views: Vec<String>,
    /// The names a Destination may read from where the person is.
    pub context: Vec<String>,
    /// It opens references.
    pub openers: bool,
    /// The theme tokens and `product` settings it draws. Absent means it did not say; an empty map means none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<BTreeMap<String, Draws>>,
    /// The browser Extension points it hosts.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub points: Vec<String>,
}

impl FaceOffers {
    /// Does a setting drawn by `by` take effect in this Face? `None` when the Face did not say.
    pub fn uses(&self, key: &str, by: &DrawnBy) -> Option<bool> {
        let settings = self.settings.as_ref()?;
        Some(match by {
            DrawnBy::Itself => true,
            DrawnBy::Product => match settings.get(key) {
                Some(Draws::Whole(all)) => *all,
                Some(Draws::Choices(some)) => !some.is_empty(),
                None => false,
            },
            DrawnBy::Point(point) => self.points.contains(point),
        })
    }
}

/// Something a plugin offers that a Face cannot show as meant.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct FaceGap {
    pub item: String,
    pub plugin: String,
    pub face: String,
    pub why: String,
}

/// The name in front of the first dot of `$name.path`.
fn names(args: &BTreeMap<String, Value>) -> impl Iterator<Item = &str> {
    args.values()
        .filter_map(|v| v.as_str()?.strip_prefix('$'))
        .map(|r| r.split('.').next().unwrap_or(r))
}

/// What the Faces among `active` cannot show of what the others offer. A Face that says nothing about itself is left out.
pub fn gaps(active: &[Manifest]) -> Vec<FaceGap> {
    let mut out = vec![];
    for f in active {
        let (Some(face), Some(offers)) = (&f.face, &f.offers) else {
            continue;
        };
        for m in active {
            let mut say = |item: &str, why: String| {
                out.push(FaceGap {
                    item: item.into(),
                    plugin: m.id.clone(),
                    face: face.clone(),
                    why,
                })
            };
            let plain = |v: &Option<String>| {
                v.as_ref()
                    .filter(|v| !offers.views.contains(v))
                    .map(|v| format!("{face} does not know the view {v} and shows plain values"))
            };
            for d in &m.destinations {
                if !offers.areas.contains(&d.area) {
                    let area = match d.area {
                        Area::Product => "product",
                        Area::Administration => "administration",
                    };
                    say(
                        &d.id,
                        format!("{face} does not list the area {area}, so it is not found there"),
                    );
                } else if let Some(n) =
                    names(&d.args).find(|n| !offers.context.iter().any(|c| c == n))
                {
                    say(
                        &d.id,
                        format!("it reads ${n}, which {face} does not provide"),
                    );
                } else if let Some(why) = plain(&d.view) {
                    say(&d.id, why);
                }
            }
            for o in &m.openers {
                if !offers.openers {
                    say(
                        &o.id,
                        format!("{face} does not open references and leaves them as text"),
                    );
                } else if let Some(why) = plain(&o.view) {
                    say(&o.id, why);
                }
            }
            for (key, p) in m.person_settings["properties"]
                .as_object()
                .into_iter()
                .flatten()
            {
                if offers.uses(key, &drawn_by(p)) == Some(false) {
                    say(
                        key,
                        format!("{face} does not use this setting; its value is kept"),
                    );
                }
            }
            for s in &m.slots {
                match offers.slots.get(&s.slot) {
                    None => say(&s.id, format!("{face} does not offer the slot {}", s.slot)),
                    Some(o) if !o.results.contains(&s.result) => say(
                        &s.id,
                        format!(
                            "{face} cannot handle its result {:?} in {}",
                            s.result, s.slot
                        ),
                    ),
                    Some(o) => {
                        if let Some(n) = names(&s.args).find(|n| !o.context.iter().any(|c| c == n))
                        {
                            say(
                                &s.id,
                                format!(
                                    "it reads ${n}, which {} of {face} does not provide",
                                    s.slot
                                ),
                            );
                        }
                    }
                }
            }
        }
    }
    out.sort();
    out
}

pub(crate) fn word(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// `owner/name@major`
fn valid_view(v: &str) -> bool {
    v.split_once('/').is_some_and(|(owner, rest)| {
        word(owner.strip_prefix('@').unwrap_or(owner))
            && rest
                .split_once('@')
                .is_some_and(|(name, major)| word(name) && major.parse::<u32>().is_ok())
    })
}

/// The answer a view of Nuah's own needs: the field that holds its rows.
fn rows_of(view: &str) -> Option<&'static str> {
    match view {
        "nuah/checks@1" => Some("checks"),
        "nuah/metrics@1" => Some("metrics"),
        _ => None,
    }
}

/// Everything wrong with the Destinations and Openers of `enabled`, before anything starts.
pub(crate) fn check(enabled: &BTreeMap<String, Manifest>, ps: &mut Vec<Problem>) {
    let op_of = |name: &str| enabled.values().find_map(|m| m.operations.get(name));
    let mut owner: BTreeMap<&str, &str> = BTreeMap::new();
    let types: BTreeSet<&String> = enabled.values().flat_map(|m| &m.resources).collect();
    for (id, m) in enabled {
        if m.offers.is_some() && m.face.is_none() {
            ps.push(problem(
                "bad_face",
                &[id],
                format!("{id} says what its Face can show but publishes none"),
            ));
        }
        let items = m
            .destinations
            .iter()
            .map(|d| ("destination", &d.id))
            .chain(m.openers.iter().map(|o| ("opener", &o.id)));
        for (what, item) in items {
            if !m.owns_name(item) {
                ps.push(problem(
                    "name_outside_namespace",
                    &[id],
                    format!(
                        "{id}: {what} {item} is not under one of its namespaces {:?}",
                        m.namespaces
                    ),
                ));
            }
            if let Some(other) = owner.insert(item, id) {
                ps.push(problem(
                    &format!("duplicate_{what}"),
                    &[other, id],
                    format!("{other} and {id} both declare the {what} {item}"),
                ));
            }
        }
        // what both kinds share: a label, a reading Operation that gets what it needs, a view that can be answered
        let mut common = |what: &str,
                          item: &str,
                          label: &BTreeMap<String, String>,
                          operation: &str,
                          args: &BTreeMap<String, Value>,
                          view: &Option<String>| {
            let mut bad = |why: String| {
                ps.push(problem(
                    &format!("bad_{what}"),
                    &[id],
                    format!("{id}: {what} {item}: {why}"),
                ))
            };
            if label.get("en").map_or(true, |l| l.trim().is_empty()) {
                bad("needs an English label (`label.en`)".into());
            }
            for (name, r) in args.iter().filter_map(|(n, v)| Some((n, v.as_str()?))) {
                if !r.starts_with('$') {
                    continue;
                }
                let good = match what {
                    "opener" => matches!(r, "$ref.id" | "$ref.scope" | "$ref.version"),
                    _ => crate::resolver::is_context_ref(r),
                };
                if !good {
                    bad(format!("argument {name} reads {r:?}, which it cannot have"));
                }
            }
            if let Some(v) = view.as_ref().filter(|v| !valid_view(v)) {
                bad(format!(
                    "the view {v:?} is not of the form `owner/name@major`"
                ));
            }
            let Some(op) = op_of(operation) else {
                bad(format!(
                    "names the operation {operation}, which no enabled plugin declares"
                ));
                return;
            };
            let changes = op
                .effects
                .as_ref()
                .is_some_and(|e| !e.changes.trim().is_empty());
            if op.kind == OpKind::Command || changes {
                bad(format!(
                    "{operation} changes something; going somewhere only reads"
                ));
            }
            for need in op.input["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|x| x.as_str())
                .filter(|r| !args.contains_key(*r))
            {
                bad(format!(
                    "{operation} requires {need}, which it does not give"
                ));
            }
            if let Some(known) = op.input["properties"].as_object() {
                for name in args.keys().filter(|n| !known.contains_key(*n)) {
                    bad(format!("{operation} has no input called {name}"));
                }
            }
            if let Some(rows) = view.as_deref().and_then(rows_of) {
                if op.output["properties"][rows]["type"] != "array" {
                    bad(format!(
                        "its view needs a list called {rows} in the answer of {operation}"
                    ));
                }
            }
        };
        for d in &m.destinations {
            common(
                "destination",
                &d.id,
                &d.label,
                &d.operation,
                &d.args,
                &d.view,
            );
        }
        for o in &m.openers {
            common("opener", &o.id, &o.label, &o.operation, &o.args, &o.view);
        }
        for d in &m.destinations {
            for n in d.needs.iter().filter(|n| op_of(n).is_none()) {
                ps.push(problem(
                    "bad_destination",
                    &[id],
                    format!(
                        "{id}: destination {}: needs the operation {n}, which no enabled plugin declares",
                        d.id
                    ),
                ));
            }
        }
        for o in &m.openers {
            let mut bad = |why: String| {
                ps.push(problem(
                    "bad_opener",
                    &[id],
                    format!("{id}: opener {}: {why}", o.id),
                ))
            };
            if !types.contains(&o.resource) {
                bad(format!(
                    "opens {}, a resource type no enabled plugin answers for",
                    o.resource
                ));
            }
            if !word(&o.intent) {
                bad(format!("the intent {:?} is not one plain word", o.intent));
            }
            if !o.args.values().any(|v| v == "$ref.id") {
                bad(
                    "gives $ref.id to no argument, so it would open the same thing every time"
                        .into(),
                );
            }
        }
    }
}

impl Inner {
    /// Could this person be allowed the Operation: by their Roles, and by the key they came in with? Where a resource decides, this
    /// asks what the best answer of the resource would give.
    pub(crate) fn may_offer(&self, who: &Identity, d: &OperationDecl) -> bool {
        let Some(p) = &d.permission else { return true };
        let best = d.resource.as_ref().map(|r| Grant {
            resource_type: r.kind.clone(),
            resource_id: String::new(),
            permissions: vec![p.clone()],
        });
        (d.public && self.policy.allows(who, p, best.as_ref(), &self.plan.table))
            || self.holds(who, p, best.as_ref())
    }

    /// Do the Roles give a permission, and the key they came in with not take it away?
    pub(crate) fn holds(&self, who: &Identity, permission: &str, grant: Option<&Grant>) -> bool {
        let key = who
            .limits
            .as_ref()
            .and_then(|l| l["permissions"].as_array())
            .is_none_or(|allowed| allowed.iter().any(|x| x.as_str() == Some(permission)));
        key && self.policy.allows(who, permission, grant, &self.plan.table)
    }

    pub(crate) fn offered(&self, who: &Identity, op: &str) -> bool {
        self.op_decl(op).is_some_and(|d| self.may_offer(who, d))
    }

    /// The Destinations this person may use, by area and order.
    pub(crate) fn destinations(&self, who: &Identity) -> Vec<Value> {
        let mut found: Vec<(&String, &Destination)> = self
            .plan
            .active
            .iter()
            .flat_map(|(id, a)| a.manifest.destinations.iter().map(move |d| (id, d)))
            .filter(|(_, d)| {
                std::iter::once(&d.operation)
                    .chain(&d.needs)
                    .all(|op| self.offered(who, op))
            })
            .collect();
        found.sort_by_key(|(_, d)| (d.order, &d.id));
        found
            .into_iter()
            .map(|(id, d)| with_plugin(d, id))
            .collect()
    }

    fn openers_for(&self, who: &Identity) -> Vec<(&String, &Opener)> {
        let mut found: Vec<_> = self
            .plan
            .active
            .iter()
            .flat_map(|(id, a)| a.manifest.openers.iter().map(move |o| (id, o)))
            .filter(|(_, o)| self.offered(who, &o.operation))
            .collect();
        found.sort_by_key(|(_, o)| (o.order, &o.id));
        found
    }
    pub(crate) fn openers(&self, who: &Identity) -> Vec<Value> {
        let of = self.openers_for(who);
        of.into_iter().map(|(id, o)| with_plugin(o, id)).collect()
    }
}

fn with_plugin(item: &impl Serialize, plugin: &str) -> Value {
    let mut v = json!(item);
    v["plugin"] = json!(plugin);
    v
}

impl Core {
    /// How `who` opens `r`. A `preferred` Opener counts only while it may be used; nothing here changes what the reference names.
    pub fn opening(
        &self,
        who: &Identity,
        r: &ResourceRef,
        intent: &str,
        preferred: Option<&str>,
    ) -> Opening {
        let fits = |o: &Opener| {
            let takes = |what: &str| o.args.values().any(|v| v == what);
            o.resource == r.kind
                && o.intent == intent
                && (o.versions.is_empty() || r.version.is_some_and(|v| o.versions.contains(&v)))
                // one that would lose the place would open the same id somewhere else
                && (r.scope.is_none() || takes("$ref.scope"))
        };
        let mut found = self.inner.openers_for(who);
        found.retain(|(_, o)| fits(o));
        let one = match found.as_slice() {
            [] => return Opening::None,
            [one] => *one,
            several => match several
                .iter()
                .find(|(_, o)| Some(o.id.as_str()) == preferred)
            {
                Some(chosen) => *chosen,
                None => {
                    return Opening::Choose {
                        openers: several
                            .iter()
                            .map(|(id, o)| OpenerChoice {
                                id: o.id.clone(),
                                plugin: id.to_string(),
                                label: o.label.clone(),
                            })
                            .collect(),
                    }
                }
            },
        };
        let (plugin, o) = one;
        let mut input = Map::new();
        for (name, v) in &o.args {
            let given = match v.as_str() {
                Some("$ref.id") => json!(r.id),
                Some("$ref.scope") => json!(r.scope),
                Some("$ref.version") => json!(r.version),
                _ => v.clone(),
            };
            if !given.is_null() {
                input.insert(name.clone(), given);
            }
        }
        Opening::Open {
            opener: o.id.clone(),
            plugin: plugin.clone(),
            label: o.label.clone(),
            operation: o.operation.clone(),
            input: Value::Object(input),
            view: o.view.clone(),
        }
    }
}
