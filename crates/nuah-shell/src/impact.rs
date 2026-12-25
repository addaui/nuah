// SPDX-License-Identifier: Apache-2.0
//! What changing a Profile would do (doctrine PLAN-03, PLAN-04, ADR 0319, 0361, 0363, 0369): the choices that differ, the problems that
//! come and go, what is lost, what a person can take back and what nobody knows. It reads declarations and choices only: no plugin runs,
//! no reference to a secret is followed, and no secret value is in the answer. The Change Plan is built from this. It decides nothing:
//! the kernel resolves and checks the result again, whatever was planned.

use nuah_kernel::change::redacted;
use nuah_kernel::face::{gaps, FaceGap};
use nuah_kernel::{
    resolve_inert, DeferredCheck, DependencyCause, DependencyKind, DescriptorCatalog, Manifest,
    OpKind, Problem, Profile, Resolution, Suspended,
};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// One choice that differs. Secret values are never shown, only that they differ.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Difference {
    /// `settings`, `bindings`, `imports`, `permissions`, `protections`, `reach`, `accepted_risks`, `telemetry`, `changes` or `name`.
    pub choice: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugin: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub key: String,
    pub before: Value,
    pub after: Value,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub secret: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GrantChange {
    pub plugin: String,
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

/// What can be taken back, for each thing a change touches. These are different questions with different answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Recoverable {
    Reversible,
    Conditional,
    ForwardRepair,
    RestoreRequired,
    Compensatable,
    Irreversible,
    Unknown,
    NotAffected,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RecoveryNote {
    /// `configuration`, `implementation`, `schema`, `information` or `external_effects`.
    pub of: &'static str,
    pub is: Recoverable,
    pub why: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChangeImpact {
    pub base_contract: String,
    pub candidate_contract: String,
    pub switched_on: Vec<String>,
    pub switched_off: Vec<String>,
    pub grants: Vec<GrantChange>,
    pub differences: Vec<Difference>,
    /// Port, or plugin and import -> who does the work, where that differs.
    pub providers: Vec<Difference>,
    pub operations_added: Vec<String>,
    pub operations_lost: Vec<String>,
    pub lost_contributions: Vec<LostContribution>,
    /// Problems both have, only the candidate has, and only the base had.
    pub existing: Vec<Problem>,
    pub introduced: Vec<Problem>,
    pub resolved: Vec<Problem>,
    /// What would not stop the start and somebody should look at.
    pub warnings: Vec<Problem>,
    /// Operations a mandatory protection would stop, that run now.
    pub suspended: Vec<Suspended>,
    /// What only preparation can tell.
    pub deferred: Vec<DeferredCheck>,
    /// What a Face will not show as meant, that the present choices do not have.
    pub faces: Vec<FaceGap>,
    pub recovery: Vec<RecoveryNote>,
    pub unknowns: Vec<String>,
}

impl ChangeImpact {
    pub fn is_empty(&self) -> bool {
        self.switched_on.is_empty()
            && self.switched_off.is_empty()
            && self.grants.is_empty()
            && self.differences.is_empty()
    }
    /// Would going back need a backup, because stored data may be changed in a way the earlier choices cannot read?
    pub fn puts_data_at_risk(&self) -> bool {
        self.recovery.iter().any(|n| {
            matches!(n.of, "schema" | "information")
                && !matches!(n.is, Recoverable::Reversible | Recoverable::NotAffected)
        })
    }
    /// Does the candidate let anyone or anything do more? What a person must decide and no automatic step may.
    pub fn widens_authority(&self) -> bool {
        self.grants.iter().any(|g| !g.added.is_empty())
            || self.differences.iter().any(|d| {
                matches!(
                    d.choice.as_str(),
                    "permissions" | "reach" | "accepted_risks" | "protections" | "changes"
                )
            })
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DisabledDependant {
    pub plugin: String,
    pub causes: Vec<DependencyCause>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LostContribution {
    pub plugin: String,
    pub point: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct DisablementImpact {
    pub base_contract: String,
    pub candidate_contract: String,
    pub requested: String,
    pub dependants: Vec<DisabledDependant>,
    pub lost_contributions: Vec<LostContribution>,
    pub existing: Vec<DependencyCause>,
    pub introduced: Vec<DependencyCause>,
    pub resolved: Vec<DependencyCause>,
    pub blockers: Vec<Problem>,
    /// The Operations that would stop, because a mandatory protection loses its guard.
    pub suspended: Vec<Suspended>,
}

fn causes(problems: &[Problem]) -> BTreeSet<DependencyCause> {
    problems
        .iter()
        .filter_map(|p| serde_json::from_value(p.details["dependency"].clone()).ok())
        .collect()
}

/// Preview disablement to a fixed point using only declared relationships.
/// Retains settings, grants, pins and all stored data. Explicit incompatible pins remain blockers.
pub fn disablement_impact(
    catalog: &DescriptorCatalog,
    base: &Profile,
    plugin: &str,
) -> (Profile, DisablementImpact) {
    let before = resolve_inert(catalog, base);
    let original = causes(&before.problems);
    let mut candidate = base.clone();
    let mut disabled = BTreeSet::from([plugin.to_string()]);
    let mut dependants = BTreeMap::<String, BTreeSet<DependencyCause>>::new();
    let mut introduced = BTreeSet::new();
    let after = loop {
        candidate.enabled.retain(|id| !disabled.contains(id));
        let resolution = resolve_inert(catalog, &candidate);
        let current = causes(&resolution.problems);
        let changes: Vec<_> = current.difference(&original).cloned().collect();
        if changes.is_empty() {
            break resolution;
        }
        for cause in changes {
            disabled.insert(cause.consumer.clone());
            dependants
                .entry(cause.consumer.clone())
                .or_default()
                .insert(cause.clone());
            introduced.insert(cause);
        }
    };
    // Restore parallel explanatory legs that appeared in different fixed-point rounds.
    for (consumer, paths) in &mut dependants {
        if let Some(manifest) = catalog.manifests.iter().find(|m| &m.id == consumer) {
            for target in manifest
                .requires
                .plugins
                .iter()
                .filter(|id| disabled.contains(*id) && base.enabled.contains(*id))
            {
                let cause = DependencyCause {
                    consumer: consumer.clone(),
                    kind: DependencyKind::DirectPlugin,
                    requirement: target.clone(),
                };
                introduced.insert(cause.clone());
                paths.insert(cause);
            }
        }
    }
    let active_points = |profile: &Profile| {
        catalog
            .manifests
            .iter()
            .filter(|m| profile.enabled.contains(&m.id))
            .flat_map(|m| m.defines.extension_points.keys())
            .cloned()
            .collect::<BTreeSet<_>>()
    };
    let base_points = active_points(base);
    let candidate_points = active_points(&candidate);
    let mut lost_contributions = vec![];
    for manifest in catalog
        .manifests
        .iter()
        .filter(|m| base.enabled.contains(&m.id))
    {
        for entry in manifest
            .provides
            .iter()
            .filter(|p| base_points.contains(&p.extension_point))
        {
            if disabled.contains(&manifest.id) || !candidate_points.contains(&entry.extension_point)
            {
                lost_contributions.push(LostContribution {
                    plugin: manifest.id.clone(),
                    point: entry.extension_point.clone(),
                });
            }
        }
    }
    lost_contributions.sort_by(|a, b| (&a.plugin, &a.point).cmp(&(&b.plugin, &b.point)));
    lost_contributions.dedup_by(|a, b| a.plugin == b.plugin && a.point == b.point);
    let remaining = causes(&after.problems);
    let impact = DisablementImpact {
        base_contract: before.contract,
        candidate_contract: after.contract,
        requested: plugin.into(),
        dependants: dependants
            .into_iter()
            .map(|(plugin, paths)| DisabledDependant {
                plugin,
                causes: paths.into_iter().collect(),
            })
            .collect(),
        lost_contributions,
        existing: original.intersection(&remaining).cloned().collect(),
        introduced: introduced.into_iter().collect(),
        resolved: original.difference(&remaining).cloned().collect(),
        blockers: after.problems,
        suspended: after.suspended,
    };
    (candidate, impact)
}

fn split<T: Clone + PartialEq>(a: &[T], b: &[T]) -> (Vec<T>, Vec<T>, Vec<T>) {
    (
        b.iter().filter(|x| a.contains(x)).cloned().collect(),
        b.iter().filter(|x| !a.contains(x)).cloned().collect(),
        a.iter().filter(|x| !b.contains(x)).cloned().collect(),
    )
}

pub fn compare_profiles(
    catalog: &DescriptorCatalog,
    base: &Profile,
    candidate: &Profile,
) -> ChangeImpact {
    let (before, after) = (
        resolve_inert(catalog, base),
        resolve_inert(catalog, candidate),
    );
    let (_, mut switched_on, mut switched_off) = split(&base.enabled, &candidate.enabled);
    switched_on.sort();
    switched_off.sort();
    let of = |id: &String| catalog.manifests.iter().find(|m| m.id == *id);

    let ids: BTreeSet<&String> = base.grants.keys().chain(candidate.grants.keys()).collect();
    let grants = ids
        .into_iter()
        .filter_map(|id| {
            let get = |p: &Profile| p.grants.get(id).cloned().unwrap_or_default();
            let (_, added, removed) = split(&get(base), &get(candidate));
            (!added.is_empty() || !removed.is_empty()).then(|| GrantChange {
                plugin: id.clone(),
                added,
                removed,
            })
        })
        .collect();

    let mut differences = vec![];
    let ids: BTreeSet<&String> = base
        .settings
        .keys()
        .chain(candidate.settings.keys())
        .collect();
    for id in ids {
        let get = |p: &Profile| p.settings.get(id).cloned().unwrap_or(json!({}));
        let (b, a) = (get(base), get(candidate));
        let (rb, ra) = (redacted(catalog, id, &b), redacted(catalog, id, &a));
        let keys: BTreeSet<&String> = b
            .as_object()
            .into_iter()
            .chain(a.as_object())
            .flat_map(|o| o.keys())
            .collect();
        for k in keys.into_iter().filter(|k| b.get(*k) != a.get(*k)) {
            let (sb, sa) = (
                rb.get(k).cloned().unwrap_or_default(),
                ra.get(k).cloned().unwrap_or_default(),
            );
            let secret = Some(&sb) != b.get(k).or(Some(&Value::Null))
                || Some(&sa) != a.get(k).or(Some(&Value::Null));
            differences.push(Difference {
                choice: "settings".into(),
                plugin: Some(id.clone()),
                key: k.clone(),
                before: sb,
                after: sa,
                secret,
            });
        }
    }
    let whole = |p: &Profile| {
        let mut v = serde_json::to_value(p).unwrap_or_default();
        // left out of the file while they are as delivered: that is not a difference
        v["limits"] = json!(p.limits);
        v
    };
    let (b, a) = (whole(base), whole(candidate));
    for choice in [
        "bindings",
        "imports",
        "permissions",
        "protections",
        "reach",
        "accepted_risks",
        "telemetry",
        "changes",
        "limits",
        "points",
        "hook_order",
        "name",
    ] {
        let (b, a) = (&b[choice], &a[choice]);
        if b == a {
            continue;
        }
        let mut one = |key: &str, b: &Value, a: &Value| {
            differences.push(Difference {
                choice: choice.into(),
                plugin: None,
                key: key.into(),
                before: b.clone(),
                after: a.clone(),
                secret: false,
            });
        };
        let maps = |v: &Value| v.is_object() || v.is_null();
        if maps(b) && maps(a) && choice != "changes" {
            let keys: BTreeSet<&String> = b
                .as_object()
                .into_iter()
                .chain(a.as_object())
                .flat_map(|o| o.keys())
                .collect();
            for k in keys.into_iter().filter(|k| b.get(*k) != a.get(*k)) {
                one(k, &b[k.as_str()], &a[k.as_str()]);
            }
        } else {
            one("", b, a);
        }
    }

    let who = |r: &Resolution| {
        let mut out: BTreeMap<String, Value> =
            r.ports.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
        for (plugin, aliases) in &r.imports {
            for (alias, b) in aliases {
                out.insert(
                    format!("{plugin} {alias}"),
                    b.providers.first().map_or(Value::Null, |p| json!(p.plugin)),
                );
            }
        }
        out
    };
    let (wb, wa) = (who(&before), who(&after));
    let keys: BTreeSet<&String> = wb.keys().chain(wa.keys()).collect();
    let providers: Vec<Difference> = keys
        .into_iter()
        .filter(|k| wb.get(*k) != wa.get(*k))
        .map(|k| Difference {
            choice: "provider".into(),
            plugin: None,
            key: k.clone(),
            before: wb.get(k).cloned().unwrap_or_default(),
            after: wa.get(k).cloned().unwrap_or_default(),
            secret: false,
        })
        .collect();

    let running = |r: &Resolution| -> Vec<Manifest> {
        catalog
            .manifests
            .iter()
            .filter(|m| r.active.contains(&m.id))
            .cloned()
            .collect()
    };
    let (rb, ra) = (running(&before), running(&after));
    let ops = |l: &[Manifest]| -> Vec<String> {
        l.iter()
            .flat_map(|m| m.operations.keys().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    };
    let (_, faces, _) = split(&gaps(&rb), &gaps(&ra));
    let (_, operations_added, operations_lost) = split(&ops(&rb), &ops(&ra));
    let points = |l: &[Manifest]| -> BTreeSet<String> {
        l.iter()
            .flat_map(|m| m.defines.extension_points.keys().cloned())
            .collect()
    };
    let (pb, pa) = (points(&rb), points(&ra));
    let given = |l: &[Manifest], points: &BTreeSet<String>| -> Vec<LostContribution> {
        let mut out: Vec<LostContribution> = l
            .iter()
            .flat_map(|m| {
                m.provides
                    .iter()
                    .filter(|p| points.contains(&p.extension_point))
                    .map(|p| LostContribution {
                        plugin: m.id.clone(),
                        point: p.extension_point.clone(),
                    })
            })
            .collect();
        out.sort_by(|a, b| (&a.plugin, &a.point).cmp(&(&b.plugin, &b.point)));
        out.dedup();
        out
    };
    let (_, _, lost_contributions) = split(&given(&rb, &pb), &given(&ra, &pa));
    let (existing, introduced, resolved) = split(&before.problems, &after.problems);
    let (_, suspended, _) = split(&before.suspended, &after.suspended);

    // what can be taken back
    let mut recovery = vec![
        RecoveryNote { of: "configuration", is: Recoverable::Reversible, why: "The earlier choices stay in the history and can be planned again. Secret values and grants taken away do not come back by themselves.".into() },
        RecoveryNote { of: "implementation", is: Recoverable::NotAffected, why: "The program stays the same.".into() },
    ];
    let mut unknowns = vec![];
    let store = |w: &BTreeMap<String, Value>| w.get("db").cloned().unwrap_or_default();
    let moved = store(&wb) != store(&wa) || switched_store(&differences, &store(&wa));
    let names = |ids: &[String], f: &dyn Fn(&Manifest) -> bool| -> Vec<String> {
        ids.iter()
            .filter(|id| of(id).is_some_and(f))
            .cloned()
            .collect()
    };
    let keeps = |m: &Manifest| !m.data.collections.is_empty();
    let new_data = names(&switched_on, &keeps);
    recovery.push(if new_data.is_empty() {
        RecoveryNote { of: "schema", is: Recoverable::NotAffected, why: "No plugin that keeps data is switched on.".into() }
    } else {
        unknowns.push(format!("Whether data left by an earlier version of {} can be brought up to date is only known when it starts; if not, nothing is changed and the start is refused.", new_data.join(", ")));
        RecoveryNote { of: "schema", is: Recoverable::Conditional, why: format!("{} may bring stored data up to date at the start. An older version cannot read the newer data. A copy of the database is saved first only where its plugin has a backup folder; make a backup before.", new_data.join(", ")) }
    });
    let left = names(&switched_off, &keeps);
    recovery.push(if moved {
        unknowns.push("What the other database holds is not known here.".into());
        RecoveryNote { of: "information", is: Recoverable::Conditional, why: "The instance would use another database. What people have now stays in the present one and is not copied.".into() }
    } else if left.is_empty() {
        RecoveryNote { of: "information", is: Recoverable::NotAffected, why: "Nothing people have made is touched.".into() }
    } else {
        RecoveryNote { of: "information", is: Recoverable::Reversible, why: format!("What {} keeps stays stored and is found again when it is switched on.", left.join(", ")) }
    });
    let outside = names(&switched_off, &|m: &Manifest| {
        m.operations.values().any(|o| o.kind == OpKind::Outbound)
    });
    recovery.push(if outside.is_empty() {
        RecoveryNote { of: "external_effects", is: Recoverable::NotAffected, why: "No outside work is interrupted by this change itself; work under way when the instance restarts is.".into() }
    } else {
        unknowns.push(format!("Whether {} has work under way at another service.", outside.join(", ")));
        RecoveryNote { of: "external_effects", is: Recoverable::Unknown, why: format!("What {} already did at another service stays done. Going back does not undo it.", outside.join(", ")) }
    });

    ChangeImpact {
        base_contract: before.contract,
        candidate_contract: after.contract,
        switched_on,
        switched_off,
        grants,
        differences,
        providers,
        operations_added,
        operations_lost,
        lost_contributions,
        existing,
        introduced,
        resolved,
        warnings: after.warnings,
        suspended,
        deferred: after.deferred,
        faces,
        recovery,
        unknowns,
    }
}

/// Were settings of the database Adapter changed, so that it may open another one?
fn switched_store(differences: &[Difference], db: &Value) -> bool {
    differences
        .iter()
        .any(|d| d.choice == "settings" && d.plugin.as_deref() == db.as_str())
}

/// The Profile for going back to an earlier one. The earlier choices are the intent; authority is today's: a grant, an accepted risk, a
/// protection or a change policy is never revived or dropped by going back (ADR 0362). `with_grants` asks for the earlier grants too, for
/// a person to approve. Answers what was held back.
pub fn go_back(target: &Profile, now: &Profile, with_grants: bool) -> (Profile, Vec<String>) {
    let mut p = target.clone();
    let mut held = vec![];
    for (id, grants) in p.grants.iter_mut() {
        let has = now.grants.get(id).cloned().unwrap_or_default();
        let gone: Vec<String> = grants
            .iter()
            .filter(|g| !has.contains(g))
            .cloned()
            .collect();
        if !gone.is_empty() && !with_grants {
            grants.retain(|g| has.contains(g));
            held.push(format!("{id} is not given back: {}", gone.join(", ")));
        }
    }
    p.grants.retain(|_, g| !g.is_empty());
    let risks: Vec<String> = p
        .accepted_risks
        .iter()
        .filter(|r| !now.accepted_risks.contains(r))
        .cloned()
        .collect();
    if !risks.is_empty() {
        p.accepted_risks.retain(|r| now.accepted_risks.contains(r));
        held.push(format!(
            "the risk of {} is not accepted again",
            risks.join(", ")
        ));
    }
    if p.protections != now.protections {
        p.protections = now.protections.clone();
        held.push("today's protections stay".into());
    }
    if p.changes != now.changes {
        p.changes = now.changes.clone();
        held.push("today's rules for changes stay".into());
    }
    (p, held)
}
