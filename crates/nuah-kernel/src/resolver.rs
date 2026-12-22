// SPDX-License-Identifier: Apache-2.0
//! The Resolver: reads Manifests and a Profile and reports *every* problem at once, without starting
//! anything (no Adapter opened, no data touched). Problems carry their code and the plugins involved.

use crate::manifest::*;
use crate::plugin::{Bindings, Plugin};
use crate::ports::{cardinality, Cardinality, PORTS};
use crate::schema;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// One set of choices for a Distribution: which plugins are on, which Adapter fills each Port, the
/// Settings of each plugin, the Capabilities granted to each, and changes to default Permission grants.
///
/// In memory the three per-plugin parts are kept side by side; the file has one entry per plugin ([ADR 0042]):
/// `"plugins": {"@nuah/db-postgres": {"enabled": true, "grants": [...], "settings": {...}}}`. That is the only shape read;
/// an older key (`enabled`, `settings`, `grants` at the top) is an error that names it.
///
/// [ADR 0042]: https://docs.addaui.com/nuah/adr/0042-the-host-becomes-the-shell-plugins-have-scoped-ids-the-identity-file-is-nuah-json-with-one-entry-per-plugin-and-settings-render-as-forms/
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(from = "ProfileFile", into = "ProfileFile")]
pub struct Profile {
    pub name: String,
    /// The contract hash this file was last saved against (like a lockfile). A different hash at start
    /// means a plugin upgrade changed the API under this file; the shell warns.
    pub contract: Option<String>,
    /// The plugins that are on. A plugin that has settings or grants but is not here is switched off and keeps them.
    pub enabled: Vec<String>,
    /// Port -> Adapter plugin id. Optional when exactly one enabled Adapter fills the Port.
    pub bindings: BTreeMap<String, String>,
    /// Plugin -> alias of an import -> the plugins that may serve it: the first takes new work, the others only what is already theirs.
    /// Not needed while exactly one enabled plugin fits.
    pub imports: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    pub settings: BTreeMap<String, Value>,
    /// Plugin -> Capabilities the operator grants it ([ADR 0006]).
    ///
    /// [ADR 0006]: https://docs.addaui.com/nuah/adr/0006-the-operator-grants-capabilities-in-the-profile/
    pub grants: BTreeMap<String, Vec<String>>,
    /// Permission -> Roles, replacing the Manifest's default.
    pub permissions: BTreeMap<String, Vec<String>>,
    /// Levels, trace sampling and queue size of the telemetry Ports ([ADR 0032]).
    ///
    /// [ADR 0032]: https://docs.addaui.com/nuah/adr/0032-telemetry-is-four-optional-fan-out-ports-the-core-decides-what-to-record-adapters-decide-how-it-looks-and-where-it-goes/
    pub telemetry: crate::telemetry::TelemetrySettings,
    /// Who can reach this instance ([ADR 0087]); absent means the shell works it out from the address it listens on.
    ///
    /// [ADR 0087]: https://docs.addaui.com/nuah/adr/0087-the-operator-says-who-can-reach-the-instance-plugins-declare-how-far-they-are-safe-and-going-past-it-is-allowed-once-acknowledged/
    pub reach: Option<crate::manifest::Reach>,
    /// Plugins whose declared reach the operator knowingly goes past.
    pub accepted_risks: Vec<String>,
    /// Work that must not run without a guard (ADR 0337), by name.
    pub protections: crate::protection::Protections,
    /// Who approves a change, and what the Host may do by itself when one does not start.
    pub changes: crate::change::ChangePolicy,
    /// The most time and work one call may take.
    pub limits: crate::budget::WorkLimits,
    /// Extension point -> what the operator says about it.
    pub points: BTreeMap<String, crate::points::PointChoice>,
    /// Operation -> the plugins whose Hooks change the same field of it, in the order they run (ADR 0340).
    pub hook_order: BTreeMap<String, Vec<String>>,
}

/// One plugin's part of the file.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct EntryFile {
    #[serde(default = "yes")]
    enabled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    grants: Vec<String>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    settings: Value,
}

fn yes() -> bool {
    true
}

/// The file's shape.
#[derive(Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct ProfileFile {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    contract: Option<String>,
    #[serde(deserialize_with = "crate::strict_json::unique_map")]
    plugins: BTreeMap<String, EntryFile>,
    #[serde(deserialize_with = "crate::strict_json::unique_map")]
    bindings: BTreeMap<String, String>,
    #[serde(
        deserialize_with = "crate::strict_json::unique_map",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    imports: BTreeMap<String, BTreeMap<String, Vec<String>>>,
    #[serde(deserialize_with = "crate::strict_json::unique_map")]
    permissions: BTreeMap<String, Vec<String>>,
    telemetry: crate::telemetry::TelemetrySettings,
    #[serde(skip_serializing_if = "Option::is_none")]
    reach: Option<crate::manifest::Reach>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    accepted_risks: Vec<String>,
    #[serde(
        deserialize_with = "crate::strict_json::unique_map",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    protections: crate::protection::Protections,
    #[serde(skip_serializing_if = "crate::change::ChangePolicy::is_default")]
    changes: crate::change::ChangePolicy,
    #[serde(skip_serializing_if = "crate::budget::WorkLimits::is_default")]
    limits: crate::budget::WorkLimits,
    #[serde(
        deserialize_with = "crate::strict_json::unique_map",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    points: BTreeMap<String, crate::points::PointChoice>,
    #[serde(
        deserialize_with = "crate::strict_json::unique_map",
        skip_serializing_if = "BTreeMap::is_empty"
    )]
    hook_order: BTreeMap<String, Vec<String>>,
}

impl From<ProfileFile> for Profile {
    fn from(f: ProfileFile) -> Profile {
        let (mut enabled, mut settings, mut grants) = (vec![], BTreeMap::new(), BTreeMap::new());
        for (id, e) in f.plugins {
            if e.enabled {
                enabled.push(id.clone());
            }
            if !e.settings.is_null() {
                settings.insert(id.clone(), e.settings);
            }
            if !e.grants.is_empty() {
                grants.insert(id, e.grants);
            }
        }
        Profile {
            name: f.name,
            contract: f.contract,
            enabled,
            bindings: f.bindings,
            imports: f.imports,
            settings,
            grants,
            permissions: f.permissions,
            telemetry: f.telemetry,
            reach: f.reach,
            accepted_risks: f.accepted_risks,
            protections: f.protections,
            changes: f.changes,
            limits: f.limits,
            points: f.points,
            hook_order: f.hook_order,
        }
    }
}

impl From<Profile> for ProfileFile {
    fn from(p: Profile) -> ProfileFile {
        let ids: std::collections::BTreeSet<&String> = p
            .enabled
            .iter()
            .chain(p.settings.keys())
            .chain(p.grants.keys())
            .collect();
        let plugins = ids
            .into_iter()
            .map(|id| {
                (
                    id.clone(),
                    EntryFile {
                        enabled: p.enabled.contains(id),
                        grants: p.grants.get(id).cloned().unwrap_or_default(),
                        settings: p.settings.get(id).cloned().unwrap_or(Value::Null),
                    },
                )
            })
            .collect();
        ProfileFile {
            name: p.name,
            contract: p.contract,
            plugins,
            bindings: p.bindings,
            imports: p.imports,
            permissions: p.permissions,
            telemetry: p.telemetry,
            reach: p.reach,
            accepted_risks: p.accepted_risks,
            protections: p.protections,
            changes: p.changes,
            limits: p.limits,
            points: p.points,
            hook_order: p.hook_order,
        }
    }
}

/// Every plugin available to be switched on.
#[derive(Clone, Default)]
pub struct Catalog(pub Vec<Arc<dyn Plugin>>);

#[derive(Clone)]
pub struct Distribution {
    pub name: String,
    pub catalog: Catalog,
    pub profile: Profile,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    pub code: String,
    pub plugins: Vec<String>,
    pub message: String,
    /// More for a Face to show; for `upgrade_refused`, the list of Upgrade problems ([`crate::upgrade::UpgradeProblem`]).
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub details: Value,
}

pub(crate) fn problem(code: &str, plugins: &[&str], message: String) -> Problem {
    Problem {
        code: code.into(),
        plugins: plugins.iter().map(|p| p.to_string()).collect(),
        message,
        details: Value::Null,
    }
}

/// Stable identities for dependency diagnostics. Presentation text is never used for decisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyKind {
    DirectPlugin,
    ExtensionPoint,
    ExtensionVersion,
    ExtensionProvider,
    Contribution,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct DependencyCause {
    pub consumer: String,
    pub kind: DependencyKind,
    pub requirement: String,
}

fn dependency_problem(
    code: &str,
    plugins: &[&str],
    message: String,
    consumer: &str,
    kind: DependencyKind,
    requirement: &str,
) -> Problem {
    let mut p = problem(code, plugins, message);
    p.details = json!({"dependency": DependencyCause {consumer:consumer.into(), kind, requirement:requirement.into()}});
    p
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
    pub suspended: Vec<crate::protection::Suspended>,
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

#[derive(Debug, Clone)]
pub struct HookEntry {
    pub stage: Stage,
    pub on: String,
    pub order: i32,
    pub plugin: String,
    pub handler: String,
    /// The Operations it runs on. None is the plugin's own Operation; otherwise what the operator granted.
    pub targets: BTreeMap<String, Option<HookAccess>>,
}

impl Plan {
    /// The Hooks of one stage on an Operation, in the order they run. Where the operator ordered some, those take each other's places.
    pub fn hooks_on(&self, stage: Stage, op: &str) -> Vec<&HookEntry> {
        let mut all: Vec<&HookEntry> = self
            .hooks
            .iter()
            .filter(|h| h.stage == stage && h.matches(op))
            .collect();
        if let Some(order) = self.hook_order.get(op) {
            let place = |h: &HookEntry| order.iter().position(|p| *p == h.plugin);
            let spots: Vec<usize> = (0..all.len())
                .filter(|i| place(all[*i]).is_some())
                .collect();
            let mut named: Vec<&HookEntry> = spots.iter().map(|i| all[*i]).collect();
            named.sort_by_key(|h| place(h));
            for (i, h) in spots.into_iter().zip(named) {
                all[i] = h;
            }
        }
        all
    }
}

impl HookEntry {
    pub fn matches(&self, op: &str) -> bool {
        self.targets.contains_key(op)
    }
}

pub(crate) fn hook_names(on: &str, op: &str) -> bool {
    match on.strip_suffix(".*") {
        Some(prefix) => op.starts_with(&format!("{prefix}.")),
        None => on == "*" || on == op,
    }
}

/// Which Operations a Hook runs on. On its own plugin's it always does. On another's the owner must offer the stage and the
/// operator must grant exactly what the Hook asks (ADR 0230, 0335).
fn hook_targets(
    id: &str,
    h: &HookDecl,
    enabled: &BTreeMap<String, Manifest>,
    ops: &BTreeMap<String, String>,
    granted: &[String],
    asked: &mut BTreeSet<String>,
    ps: &mut Vec<Problem>,
) -> BTreeMap<String, Option<HookAccess>> {
    let mut out = BTreeMap::new();
    for (op, owner) in ops.iter().filter(|(op, _)| hook_names(&h.on, op)) {
        if owner == id {
            out.insert(op.clone(), None);
            continue;
        }
        let named = h.on == *op;
        let d = &enabled[owner].operations[op];
        if d.kind == OpKind::Outbound && h.stage != Stage::Before {
            continue; // reported by `hook_on_outbound` when it names the Operation
        }
        let grant = h.grant(owner, op);
        asked.insert(grant.clone());
        let Some(offer) = d.hooks.get(&h.stage) else {
            if named {
                ps.push(problem("hook_not_offered", &[id, owner], format!("{id} hooks {op} at stage {:?}, which {owner} does not offer to other plugins", h.stage)));
            }
            continue;
        };
        if !h.access.within(offer) || (h.stage == Stage::Around && !h.access.veto) {
            if named {
                ps.push(problem("hook_not_offered", &[id, owner], format!("{id} asks for more on {op} at stage {:?} than {owner} offers (an around hook always needs `veto`)", h.stage)));
            }
            continue;
        }
        if granted.contains(&grant) {
            out.insert(op.clone(), Some(h.access.clone()));
        } else if !h.optional {
            let mut p = problem("hook_not_granted", &[id, owner], format!("{id} wants to take part in {op} of {owner}; the profile does not grant it {grant}"));
            p.details = json!({ "grant": grant });
            ps.push(p);
        }
    }
    out
}

/// Two plugins that may change the same field of an Operation, or answer in its place, get their order from the operator. The numbers
/// their authors chose without knowing of each other do not settle it (ADR 0340).
fn check_hook_order(plan: &Plan, ps: &mut Vec<Problem>) {
    let mut by: BTreeMap<&String, Vec<(&String, &HookAccess)>> = BTreeMap::new();
    for h in &plan.hooks {
        for (op, access) in &h.targets {
            if let Some(a) = access {
                by.entry(op).or_default().push((&h.plugin, a));
            }
        }
    }
    for (op, all) in &by {
        for (n, (one, a)) in all.iter().enumerate() {
            for (other, b) in all[n + 1..].iter().filter(|(o, _)| o != one) {
                let mut fields: Vec<&str> = a
                    .writes
                    .iter()
                    .filter(|f| b.writes.contains(f))
                    .map(String::as_str)
                    .collect();
                if a.answers && b.answers {
                    fields.push("(the result)");
                }
                let order = plan.hook_order.get(*op);
                if fields.is_empty() || order.is_some_and(|o| o.contains(one) && o.contains(other))
                {
                    continue;
                }
                let mut two = [one.as_str(), other.as_str()];
                two.sort_unstable();
                let mut p = problem("hook_conflict", &two, format!("{} and {} both change {} of {op}; the profile's `hook_order` must say which comes first", two[0], two[1], fields.join(", ")));
                p.details = json!({"operation": op, "fields": fields});
                ps.push(p);
            }
        }
    }
    for (op, order) in &plan.hook_order {
        let unique: BTreeSet<&String> = order.iter().collect();
        if unique.len() != order.len() || !plan.ops.contains_key(op) {
            ps.push(problem(
                "bad_hook_order",
                &[],
                format!("the profile's `hook_order` for {op} names a plugin twice, or an operation nobody has"),
            ));
        }
    }
}

pub struct ActivePlugin {
    pub plugin: Arc<dyn Plugin>,
    pub manifest: Manifest,
    pub bindings: Bindings,
}

/// Everything the Resolver worked out.
#[derive(Default)]
pub struct Plan {
    /// Active plugins by id.
    pub active: BTreeMap<String, ActivePlugin>,
    /// Enabled but not running, with the reason.
    pub inactive: BTreeMap<String, String>,
    /// Port -> Adapter plugin id, for the Ports that take one Adapter.
    pub ports: BTreeMap<String, String>,
    /// Port -> every enabled Adapter, for the Ports that take several.
    pub many: BTreeMap<String, Vec<String>>,
    pub ops: BTreeMap<String, String>,
    /// Plugin -> alias -> what it is connected to.
    pub imports: BTreeMap<String, BTreeMap<String, crate::agreement::BoundImport>>,
    pub hooks: Vec<HookEntry>,
    pub events: BTreeMap<String, String>,
    pub scopes: BTreeMap<String, String>,
    pub resources: BTreeMap<String, String>,
    pub ext_points: BTreeMap<String, (String, ExtensionPointDef)>,
    pub providers: BTreeMap<String, Vec<(i32, String)>>,
    pub table: BTreeMap<String, Vec<String>>,
    pub settings: BTreeMap<String, Value>,
    pub grants: BTreeMap<String, Vec<String>>,
    pub telemetry: crate::telemetry::TelemetrySettings,
    pub limits: crate::budget::WorkLimits,
    pub points: BTreeMap<String, crate::points::PointChoice>,
    pub hook_order: BTreeMap<String, Vec<String>>,
    pub hash: String,
}

/// `serve`: the plugin runs a long-lived service (a Projection, for one). See ADR 0031. `net`: an outbound Operation may use the `net` Port (ADR 0040).
/// `storage`: inspect and clean up storage across plugins (ADR 0246).
const CAPABILITIES: [&str; 8] = [
    "emit", "serve", "net", "shell", "secrets", "inspect", "delegate", "storage",
];

/// One grant a plugin asks for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Ask {
    pub grant: String,
    /// The plugin whose Operation it touches; none for a mechanism such as `emit`.
    pub of: Option<String>,
    /// The plugin works without it.
    pub optional: bool,
}

/// The exact grants `m` asks for, given the plugins beside it. Every Face that lets an operator approve a plugin shows this list.
pub fn asks<'a>(m: &Manifest, beside: impl Iterator<Item = &'a Manifest> + Clone) -> Vec<Ask> {
    let mut out: Vec<Ask> = vec![];
    let mut add = |grant: String, of: Option<&str>, optional: bool| {
        if let Some(seen) = out.iter_mut().find(|a| a.grant == grant) {
            seen.optional &= optional;
        } else {
            out.push(Ask {
                grant,
                of: of.map(String::from),
                optional,
            });
        }
    };
    for c in &m.requires.capabilities {
        let optional = m.requires.optional.contains(c);
        match c.strip_prefix("call:") {
            None => add(c.clone(), None, optional),
            Some(target) if target.starts_with('@') => {
                add(c.clone(), target.split_once(':').map(|t| t.0), optional)
            }
            Some(point) => {
                for other in beside.clone().filter(|o| o.id != m.id) {
                    for p in other.provides.iter().filter(|p| p.extension_point == point) {
                        for op in &p.operations {
                            add(format!("call:{}:{op}", other.id), Some(&other.id), optional);
                        }
                    }
                }
            }
        }
    }
    // with several providers the operator chooses one, so none of them is needed yet
    for (_, i, fit) in crate::agreement::candidates(m, beside.clone()) {
        let optional = i.optional || fit.len() > 1;
        for p in &fit {
            for op in p.operations.values() {
                add(format!("call:{}:{op}", p.plugin), Some(&p.plugin), optional);
            }
            for kind in p.events.values() {
                add(
                    format!("event:{}:{kind}", p.plugin),
                    Some(&p.plugin),
                    optional,
                );
            }
        }
    }
    for l in m.listeners.iter().filter(|l| l.from.is_none()) {
        for other in beside.clone().filter(|o| o.id != m.id) {
            for kind in other
                .events
                .keys()
                .filter(|k| crate::pulse::pattern_matches(&l.on, k))
            {
                let named = l.on.iter().any(|on| on == kind);
                add(
                    format!("event:{}:{kind}", other.id),
                    Some(&other.id),
                    l.optional || !named,
                );
            }
        }
    }
    for h in &m.hooks {
        for other in beside.clone().filter(|o| o.id != m.id) {
            for (op, d) in other
                .operations
                .iter()
                .filter(|(op, _)| hook_names(&h.on, op))
            {
                if d.hooks
                    .get(&h.stage)
                    .is_some_and(|offer| h.access.within(offer))
                {
                    add(h.grant(&other.id, op), Some(&other.id), h.optional);
                }
            }
        }
    }
    out
}

/// The hash of the operation and schema set, so a Face can tell it was built for a different Core.
pub const ENVELOPE_VERSION: u32 = 1;

/// Provenance of the declarations consumed by the data-only Resolver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeclarationSource {
    Descriptor,
    TrustedNative,
}

pub struct DescriptorCatalog {
    pub manifests: Vec<Manifest>,
    pub source: DeclarationSource,
}

impl Catalog {
    /// Discover declarations from already trusted, compiled plugins. This invokes only Manifest methods.
    pub fn descriptors(&self) -> DescriptorCatalog {
        DescriptorCatalog {
            manifests: self.0.iter().map(|plugin| plugin.manifest()).collect(),
            source: DeclarationSource::TrustedNative,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Resolution {
    pub source: DeclarationSource,
    pub contract: String,
    pub problems: Vec<Problem>,
    pub deferred: Vec<DeferredCheck>,
    pub active: Vec<String>,
    pub ports: BTreeMap<String, String>,
    /// Plugin -> alias -> the providers its imports are connected to.
    pub imports: BTreeMap<String, BTreeMap<String, crate::agreement::BoundImport>>,
    /// What a mandatory protection of this Profile stops. Protections recorded earlier are known only to a running Core.
    pub suspended: Vec<crate::protection::Suspended>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeferredCheck {
    pub plugin: String,
    pub check: &'static str,
}

/// Resolve inert declarations and Profile choices. No plugin handles, secret readers or storage participate.
pub fn resolve_inert(catalog: &DescriptorCatalog, profile: &Profile) -> Resolution {
    let (problems, plan, enabled) = resolve_declarations(&catalog.manifests, profile, true);
    let mut deferred = Vec::new();
    for (id, manifest) in &enabled {
        if profile.settings.get(id).is_some_and(contains_reference) {
            deferred.push(DeferredCheck {
                plugin: id.clone(),
                check: "settings_references",
            });
        }
        if manifest.runtime != Runtime::Data {
            deferred.push(DeferredCheck {
                plugin: id.clone(),
                check: "handler_bindings",
            });
        }
        if !manifest.browser.is_empty() {
            deferred.push(DeferredCheck {
                plugin: id.clone(),
                check: "browser_assets",
            });
        }
        if manifest.fills.is_some() || !manifest.data.collections.is_empty() {
            deferred.push(DeferredCheck {
                plugin: id.clone(),
                check: "infrastructure_and_data",
            });
        }
    }
    Resolution {
        suspended: crate::protection::suspended(&plan, &profile.protections),
        source: catalog.source,
        contract: plan.hash,
        problems,
        deferred,
        active: enabled
            .into_keys()
            .filter(|id| !plan.inactive.contains_key(id))
            .collect(),
        ports: plan.ports,
        imports: plan.imports,
    }
}

/// What declarations alone give: the plan, without anything that could run in it, and the manifests that would be active.
pub(crate) fn plan_inert(
    catalog: &DescriptorCatalog,
    profile: &Profile,
) -> (Plan, BTreeMap<String, Manifest>) {
    let (_, plan, mut enabled) = resolve_declarations(&catalog.manifests, profile, true);
    enabled.retain(|id, _| !plan.inactive.contains_key(id));
    (plan, enabled)
}

fn contains_reference(value: &Value) -> bool {
    crate::setup::is_ref(value)
        || match value {
            Value::Array(values) => values.iter().any(contains_reference),
            Value::Object(values) => values.values().any(contains_reference),
            _ => false,
        }
}

/// Discover trusted native declarations, resolve supplied references and check real bindings.
pub fn resolve(dist: &Distribution) -> (Vec<Problem>, Plan) {
    let catalog = dist.catalog.descriptors();
    let mut preparation_problems = vec![];
    let mut selected = dist.profile.clone();
    selected
        .settings
        .retain(|id, _| selected.enabled.contains(id));
    let profile = crate::setup::resolve_profile_refs(&selected, &mut preparation_problems);
    let (mut problems, mut plan, enabled) =
        resolve_declarations(&catalog.manifests, &profile, false);
    problems.append(&mut preparation_problems);
    let executable: BTreeMap<_, _> = catalog
        .manifests
        .iter()
        .zip(&dist.catalog.0)
        .map(|(manifest, plugin)| (manifest.id.as_str(), plugin))
        .collect();
    for (id, manifest) in enabled {
        let plugin = executable[id.as_str()];
        let bindings = prepare_bindings(&id, plugin, &manifest, &plan, &mut problems);
        if !plan.inactive.contains_key(&id) {
            plan.active.insert(
                id,
                ActivePlugin {
                    plugin: plugin.clone(),
                    manifest,
                    bindings,
                },
            );
        }
    }
    (problems, plan)
}

fn resolve_declarations(
    manifests: &[Manifest],
    p: &Profile,
    defer_references: bool,
) -> (Vec<Problem>, Plan, BTreeMap<String, Manifest>) {
    let mut ps = vec![];
    let mut plan = Plan::default();
    for m in p.telemetry.problems() {
        ps.push(problem("bad_telemetry", &[], m));
    }
    plan.telemetry = p.telemetry.clone();
    plan.limits = p.limits.clone();
    plan.points = p.points.clone();
    plan.hook_order = p.hook_order.clone();

    let mut catalog = BTreeMap::new();
    for m in manifests {
        let id = &m.id;
        if split_id(id).is_none() {
            ps.push(problem("bad_plugin_id", &[id], format!("the plugin id {id} must look like @scope/name (lower case letters, digits and hyphens)")));
        }
        if catalog.insert(id, m).is_some() {
            ps.push(problem(
                "duplicate_plugin",
                &[id],
                format!("two plugins in the catalog are called {id}"),
            ));
        }
    }

    let mut enabled = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for id in p.enabled.iter().filter(|id| seen.insert(*id)) {
        match catalog.get(id) {
            None => ps.push(problem(
                "unknown_plugin",
                &[id],
                format!("the profile enables {id}, which is not in the catalog"),
            )),
            Some(m) => {
                let mut normalized = (*m).clone();
                normalize(&mut normalized);
                enabled.insert(id.clone(), normalized);
            }
        }
    }
    let ids: BTreeSet<&str> = enabled.keys().map(String::as_str).collect();

    // 2b. who can reach the instance, against how far each plugin says it is safe (ADR 0087)
    let reach = p.reach.unwrap_or_default();
    for (id, m) in &enabled {
        if let Some(safe) = m.safe_reach {
            if reach > safe && !p.accepted_risks.contains(id) {
                ps.push(problem(
                    "exceeds_reach",
                    &[id],
                    format!("{id} is safe for {} only, but this instance can be reached by {}: anyone who can reach it may see or change your data and settings. Put something in front of it (a sign-in portal, a firewall), choose another plugin, or accept the risk if you know what you are doing", safe.words(), reach.words()),
                ));
            }
        }
    }

    // 3. namespaces, collections and names each plugin owns
    let mut ns_owner: BTreeMap<String, String> = BTreeMap::new();
    let mut coll_owner: BTreeMap<String, String> = BTreeMap::new();
    for (id, m) in &enabled {
        for ns in &m.namespaces {
            if let Some(other) = ns_owner.insert(ns.clone(), id.clone()) {
                ps.push(problem(
                    "namespace_clash",
                    &[&other, id],
                    format!("{other} and {id} both claim the namespace {ns}"),
                ));
            }
        }
        for c in &m.data.collections {
            if let Some(other) = coll_owner.insert(c.clone(), id.clone()) {
                ps.push(problem(
                    "collection_clash",
                    &[&other, id],
                    format!("{other} and {id} both own the collection {c}"),
                ));
            }
            if c.starts_with('_') {
                ps.push(problem(
                    "reserved_name",
                    &[id],
                    format!("{id}: collections starting with _ belong to the kernel ({c})"),
                ));
            }
        }
        if !m.data.collections.is_empty() && m.data.schema.is_none() {
            ps.push(problem(
                "schema_missing",
                &[id],
                format!(
                    "{id} owns collections ({}) but has no schema file (`data.schema`)",
                    m.data.collections.join(", ")
                ),
            ));
        }
        // the name rules inside the plugin's schema file (ADR 0091)
        if let Some(file) = m
            .data
            .schema
            .as_ref()
            .and_then(|s| crate::upgrade::SchemaFile::parse(s).ok())
        {
            for u in crate::upgrade::static_problems(id, &file) {
                ps.push(problem(&u.code, &[id], format!("{id}: {}", u.message())));
            }
            // what the schema says about references and lifecycles (ADR 0244, ADR 0245)
            for c in file.live_collections() {
                let said = crate::references::Information::of(&file.collections[&c]);
                let wrong = match said {
                    Err(e) => Some(e),
                    Ok(i) => i
                        .resource
                        .filter(|r| !m.resources.contains(r))
                        .map(|r| format!("`x-resource` names {r}, which it does not answer for")),
                };
                if let Some(e) = wrong {
                    ps.push(problem("bad_reference", &[id], format!("{id}: {c}: {e}")));
                }
                if let Err(e) = crate::quota::of(&file.collections[&c]) {
                    ps.push(problem("bad_limit", &[id], format!("{id}: {c}: {e}")));
                }
            }
        }
    }

    // someone must be able to say who may see what a reference holds on to (ADR 0244)
    for (id, m) in &enabled {
        for (c, t) in m
            .data
            .information
            .iter()
            .flat_map(|(c, i)| i.targets().into_iter().map(move |t| (c, t)))
        {
            for (owner, o) in &enabled {
                let renamed = o.data.schemas.iter().any(|(_, s)| {
                    s["renamed_from"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|n| n == t.to.as_str()))
                });
                if renamed {
                    ps.push(problem(
                        "reference_unanswered",
                        &[id, owner],
                        format!("{c} of {id} points at {}, which {owner} has renamed", t.to),
                    ));
                }
                let Some(i) = o.data.information.get(&t.to) else {
                    continue;
                };
                let answered = i.resource.is_some() || o.data.per_subject.contains(&t.to);
                let needs = match t.kind {
                    crate::references::RefKind::Link => false,
                    crate::references::RefKind::DerivedFrom => true,
                    _ => owner != id,
                };
                if needs && !answered {
                    ps.push(problem(
                        "reference_unanswered",
                        &[id, owner],
                        format!("{c} of {id} points at {}, and {owner} does not say which resource type answers who may see one (`x-resource`)", t.to),
                    ));
                }
            }
        }
    }

    let mut resource_kinds: BTreeMap<String, String> = BTreeMap::new();
    let mut permission_owner: BTreeMap<String, String> = BTreeMap::new();
    let mut slot_item_owner: BTreeMap<String, String> = BTreeMap::new();

    for (id, m) in &enabled {
        let needs_ns = !m.operations.is_empty()
            || !m.events.is_empty()
            || !m.permissions.is_empty()
            || !m.data.collections.is_empty()
            || !m.scopes.is_empty()
            || !m.resources.is_empty()
            || !m.defines.extension_points.is_empty()
            || !m.slots.is_empty()
            || !m.destinations.is_empty()
            || !m.openers.is_empty();
        if needs_ns && m.namespaces.is_empty() {
            ps.push(problem(
                "no_namespace",
                &[id],
                format!("{id} contributes names but declares no namespace"),
            ));
        }
        let own = |what: &str, name: &str, ps: &mut Vec<Problem>| {
            if !m.owns_name(name) {
                ps.push(problem(
                    "name_outside_namespace",
                    &[id],
                    format!(
                        "{id}: {what} {name} is not under one of its namespaces {:?}",
                        m.namespaces
                    ),
                ));
            }
        };
        for c in &m.data.collections {
            own("collection", c, &mut ps);
        }
        for n in m.operations.keys() {
            own("operation", n, &mut ps);
            if let Some(other) = plan.ops.insert(n.clone(), id.clone()) {
                ps.push(problem(
                    "duplicate_operation",
                    &[&other, id],
                    format!("{other} and {id} both declare the operation {n}"),
                ));
            }
        }
        for f in &m.slots {
            own("slot item", &f.id, &mut ps);
            if let Some(other) = slot_item_owner.insert(f.id.clone(), id.clone()) {
                ps.push(problem(
                    "duplicate_slot_item",
                    &[&other, id],
                    format!("{other} and {id} both declare the slot item {}", f.id),
                ));
            }
        }
        for n in m.events.keys() {
            own("event kind", n, &mut ps);
            if let Some(other) = plan.events.insert(n.clone(), id.clone()) {
                ps.push(problem(
                    "duplicate_event_kind",
                    &[&other, id],
                    format!("{other} and {id} both declare the event kind {n}"),
                ));
            }
        }
        for n in m.permissions.keys() {
            own("permission", n, &mut ps);
            permission_owner.insert(n.clone(), id.clone());
        }
        for n in &m.scopes {
            own("scope", n, &mut ps);
            plan.scopes.insert(n.clone(), id.clone());
        }
        for n in &m.resources {
            own("resource type", n, &mut ps);
            resource_kinds.insert(n.clone(), id.clone());
            plan.resources.insert(n.clone(), id.clone());
        }
        for (n, d) in &m.defines.extension_points {
            own("extension point", n, &mut ps);
            plan.ext_points.insert(n.clone(), (id.clone(), d.clone()));
        }
        for (op, d) in &m.operations {
            for r in d.reasons.keys() {
                own("reason code", r, &mut ps);
            }
            for r in &d.rules {
                own("rule", r, &mut ps);
            }
            let _ = op;
        }
        for l in &m.listeners {
            own("listener", &l.id, &mut ps);
        }
        for h in &m.hooks {
            own("hook handler", &h.handler, &mut ps);
            for r in h.reasons.keys() {
                own("reason code", r, &mut ps);
            }
        }
    }

    // 4. references between declarations
    let contracts = crate::agreement::contracts(manifests, &mut ps);
    for (id, m) in &enabled {
        crate::agreement::check_implements(id, m, &contracts, &mut ps);
    }
    plan.imports = crate::agreement::bind(&enabled, p, &mut ps);
    for (id, m) in &enabled {
        if !(1..=crate::declaration::MANIFEST_VERSION).contains(&m.manifest_version) {
            ps.push(problem(
                "unknown_manifest_version",
                &[id],
                format!(
                    "{id} is written for Manifest version {}, which this Nuah does not know",
                    m.manifest_version
                ),
            ));
        }
        for (code, what) in crate::declaration::wrong_effects(m)
            .into_iter()
            .chain(crate::declaration::unsaid(m))
        {
            ps.push(problem(code, &[id], format!("{id}: {what}")));
        }
        let mut schemas: Vec<(String, &Value)> = vec![("its settings".into(), &m.settings_schema)];
        for (n, d) in &m.operations {
            schemas.push((format!("the input of {n}"), &d.input));
            schemas.push((format!("the output of {n}"), &d.output));
        }
        for (n, d) in &m.events {
            schemas.push((format!("the event {n}"), &d.data));
        }
        for (n, d) in &m.defines.extension_points {
            schemas.push((format!("the data of {n}"), &d.data));
            schemas.push((format!("the input of {n}"), &d.input));
            schemas.push((format!("the output of {n}"), &d.output));
        }
        for (what, schema) in schemas {
            for rule in crate::schema::unsupported(schema) {
                ps.push(problem(
                    "unsupported_value_rule",
                    &[id],
                    format!("{id}: {what} has a rule Nuah cannot check: {rule}"),
                ));
            }
        }
        for (op, d) in &m.operations {
            if d.limits.empty() {
                ps.push(problem(
                    "bad_limit",
                    &[id],
                    format!("{op} may use nothing at all"),
                ));
            }
            for (stage, a) in &d.hooks {
                if let Some(target) = d.resource.as_ref().filter(|r| a.writes.contains(&r.id)) {
                    ps.push(problem("hook_protected_field", &[id], format!("{op} lets hooks change {} at stage {stage:?}; the field that names the target of an Operation may only be read", target.id)));
                }
                for (schema, fields) in [
                    (&d.input, vec![&a.reads, &a.writes]),
                    (&d.output, vec![&a.output]),
                ] {
                    let Some(known) = schema["properties"].as_object() else {
                        continue;
                    };
                    for f in fields
                        .into_iter()
                        .flatten()
                        .filter(|f| !known.contains_key(*f))
                    {
                        ps.push(problem("hook_unknown_field", &[id], format!("{op} offers hooks the field {f} at stage {stage:?}, which its schema does not have")));
                    }
                }
            }
            if let Some(perm) = &d.permission {
                if !permission_owner.contains_key(perm) {
                    ps.push(problem(
                        "unknown_permission",
                        &[id],
                        format!("{op} needs permission {perm}, which no enabled plugin declares"),
                    ));
                }
            }
            if let Some(r) = &d.resource {
                if !resource_kinds.contains_key(&r.kind) {
                    ps.push(problem(
                        "unknown_resource",
                        &[id],
                        format!(
                            "{op} acts on resource type {}, which no enabled plugin answers for",
                            r.kind
                        ),
                    ));
                }
            }
            if let Some(a) = &d.affordances {
                if !resource_kinds.contains_key(&a.kind) {
                    ps.push(problem("unknown_resource", &[id], format!("{op} reports can-lists for resource type {}, which no enabled plugin answers for", a.kind)));
                }
            }
            if d.kind == OpKind::Outbound {
                if d.affordances.is_some() {
                    ps.push(problem("bad_operation", &[id], format!("{op} is outbound, so it cannot report can-lists (it holds no transaction to ask in)")));
                }
                for h in plan_hooks_on(&enabled, op) {
                    ps.push(problem("hook_on_outbound", &[id, &h.0], format!("{} hooks {op} at stage {:?}; an outbound Operation takes only `before` hooks", h.0, h.1)));
                }
            }
            if d.public && (d.permission.is_some() || d.resource.is_some()) {
                ps.push(problem(
                    "bad_operation",
                    &[id],
                    format!("{op} is public, so it cannot also need a permission or resource"),
                ));
            }
        }
        for dep in &m.requires.plugins {
            if split_id(id).is_some_and(|(scope, _)| scope == "nuah")
                && split_id(dep).is_some_and(|(scope, _)| scope != "nuah")
            {
                ps.push(problem("platform_needs_product", &[id, dep], format!("{id} is part of the platform and cannot require {dep}, which belongs to another scope")));
            }
            if !ids.contains(dep.as_str()) {
                ps.push(dependency_problem(
                    "missing_dependency",
                    &[id, dep],
                    format!("{id} needs {dep}, which is not enabled"),
                    id,
                    DependencyKind::DirectPlugin,
                    dep,
                ));
            }
        }
        for port in &m.requires.ports {
            if !PORTS.contains(&port.as_str()) {
                ps.push(problem(
                    "unknown_port",
                    &[id],
                    format!("{id} requires the port {port}, which does not exist"),
                ));
            }
        }
        for c in &m.requires.optional {
            if !m.requires.capabilities.contains(c) {
                ps.push(problem(
                    "unknown_capability",
                    &[id],
                    format!("{id} says it works without {c}, which it does not ask for"),
                ));
            }
        }
        for c in &m.requires.capabilities {
            if c == "call" {
                ps.push(problem("broad_call", &[id], format!("{id} asks to use every Operation; name each as call:@owner/plugin:operation, or ask for what a point's providers offer as call:<point>")));
            } else if let Some(target) = c.strip_prefix("call:") {
                let known = match target.split_once(':') {
                    Some((provider, op)) => {
                        split_id(provider).is_some()
                            && plan.ops.get(op).is_some_and(|owner| owner == provider)
                    }
                    None => {
                        m.defines.extension_points.contains_key(target)
                            || m.requires.extension_points.iter().any(|r| {
                                crate::manifest::point_requirement(r)
                                    .is_ok_and(|(name, _)| name == target)
                            })
                    }
                };
                if !known {
                    ps.push(problem(
                        "unknown_call_target",
                        &[id],
                        format!("{id} requests {c}; name an enabled provider and its operation, or a point {id} defines or requires"),
                    ));
                }
            } else if !CAPABILITIES.contains(&c.as_str()) {
                ps.push(problem(
                    "unknown_capability",
                    &[id],
                    format!("{id} asks for the capability {c}, which does not exist"),
                ));
            }
        }
        let granted = p.grants.get(id).map(Vec::as_slice).unwrap_or_default();
        let mut asked = asks(m, enabled.values());
        // of an import with a choice, the chosen provider is the one that is needed
        for (alias, b) in plan.imports.get(id).into_iter().flatten() {
            for p in b.providers.iter().filter(|_| !m.imports[alias].optional) {
                let ops = p.operations.values().map(|o| ("call", o));
                for (word, name) in ops.chain(p.events.values().map(|e| ("event", e))) {
                    let grant = format!("{word}:{}:{name}", p.plugin);
                    if let Some(a) = asked.iter_mut().find(|a| a.grant == grant) {
                        a.optional = false;
                    }
                }
            }
        }
        for a in asked.iter().filter(|a| !a.grant.starts_with("hook:")) {
            if !a.optional && !granted.contains(&a.grant) {
                let mut problem = problem(
                    "capability_not_granted",
                    &[id],
                    format!(
                        "{id} asks for the capability {}; the profile does not grant it",
                        a.grant
                    ),
                );
                problem.details = json!({ "grant": a.grant });
                ps.push(problem);
            }
        }
        for g in granted.iter().filter(|g| !g.starts_with("hook:")) {
            // a grant for a plugin that is switched off waits for it, like its settings do
            let waits = g
                .strip_prefix("call:")
                .or_else(|| g.strip_prefix("event:"))
                .and_then(|t| t.split_once(':'))
                .is_some_and(|(owner, _)| !enabled.contains_key(owner));
            if !waits && !asked.iter().any(|a| &a.grant == g) {
                ps.push(problem("capability_not_requested", &[id], format!("the profile grants {id} the capability {g}, which its manifest never asked for")));
            }
        }
        for provide in &m.provides {
            for op in provide
                .operations
                .iter()
                .filter(|op| !m.operations.contains_key(*op))
            {
                ps.push(problem(
                    "bad_operation",
                    &[id],
                    format!(
                        "{id} offers {op} at {}, which is not one of its own operations",
                        provide.extension_point
                    ),
                ));
            }
        }
        for req in &m.requires.extension_points {
            // `point@range` names what the plugin needs, not who gives it: any plugin defining the point at a fitting version will do (ADR 0095)
            let (point, range) = match crate::manifest::point_requirement(req) {
                Ok(x) => x,
                Err(e) => {
                    ps.push(problem("bad_requirement", &[id], format!("{id}: {e}")));
                    continue;
                }
            };
            match plan.ext_points.get(point) {
                None => ps.push(dependency_problem(
                    "unknown_extension_point",
                    &[id],
                    format!(
                        "{id} uses the extension point {point}, which no enabled plugin defines"
                    ),
                    id,
                    DependencyKind::ExtensionPoint,
                    req,
                )),
                Some((owner, d)) => match range {
                    Some(r) => match semver::Version::parse(&d.version) {
                        Ok(v) if r.matches(&v) => {}
                        _ => ps.push(dependency_problem(
                            "extension_point_version",
                            &[id, owner],
                            format!(
                                "{id} needs {point} at {r}, and {owner} defines it at {}",
                                d.version
                            ),
                            id,
                            DependencyKind::ExtensionVersion,
                            req,
                        )),
                    },
                    None if !m.requires.plugins.contains(owner) && owner != id => {
                        ps.push(dependency_problem(
                            "missing_dependency",
                            &[id, owner],
                            format!(
                                "{id} uses {point}, so it must list {owner} in requires.plugins"
                            ),
                            id,
                            DependencyKind::DirectPlugin,
                            owner,
                        ))
                    }
                    None => {}
                },
            }
        }
        for pr in &m.provides {
            if !plan.ext_points.contains_key(&pr.extension_point) {
                if pr.optional {
                    continue;
                }
                ps.push(dependency_problem(
                    "unknown_extension_point",
                    &[id],
                    format!(
                        "{id} provides {}, which no enabled plugin defines",
                        pr.extension_point
                    ),
                    id,
                    DependencyKind::Contribution,
                    &pr.extension_point,
                ));
            } else {
                let (_, d) = &plan.ext_points[&pr.extension_point];
                if d.browser {
                    match m.browser.get(&pr.extension_point) {
                        None => ps.push(problem("browser_module_missing", &[id], format!("{id} provides the browser point {} but names no Browser module for it", pr.extension_point))),
                        _ => {}
                    }
                }
                if let Some(data) = &pr.data {
                    if !d.data.is_null() {
                        if let Err(e) = schema::validate(&d.data, data) {
                            ps.push(problem(
                                "invalid_provide_data",
                                &[id],
                                format!(
                                    "what {id} declares to {}: {}",
                                    pr.extension_point, e.message
                                ),
                            ));
                        }
                    }
                }
                plan.providers
                    .entry(pr.extension_point.clone())
                    .or_default()
                    .push((pr.priority, id.clone()));
            }
        }
        for point in m.browser.keys() {
            if !m.provides.iter().any(|pr| &pr.extension_point == point) {
                ps.push(problem(
                    "browser_without_point",
                    &[id],
                    format!("{id} names a Browser module for {point}, which it does not provide"),
                ));
            }
        }
        for (r, fields) in &m.data.reads {
            let Some(owner) = coll_owner.get(r) else {
                ps.push(problem(
                    "unknown_collection",
                    &[id],
                    format!("{id} reads the collection {r}, which no enabled plugin owns"),
                ));
                continue;
            };
            // a Read declaration names fields the owner's Collection schema has (ADR 0091)
            let props = enabled
                .get(owner)
                .and_then(|om| om.data.schemas.get(r))
                .and_then(|s| s.get("properties"))
                .and_then(|p| p.as_object());
            if let Some(props) = props {
                for f in fields.iter().filter(|f| !props.contains_key(f.as_str())) {
                    ps.push(problem("reader_breaks", &[id, owner], format!("{id} reads the field {f} of {r}, which {owner} does not have (renamed or removed); {id} needs a version that follows it")));
                }
            }
        }
        if !m.settings_schema.is_null() {
            let settings = p.settings.get(id).cloned().unwrap_or_else(|| json!({}));
            if let Err(e) =
                schema::validate_settings(&m.settings_schema, &settings, defer_references)
            {
                ps.push(problem(
                    "invalid_settings",
                    &[id],
                    format!("settings of {id}: {}", e.message),
                ));
            }
        }
        let lacking = m.unsupported();
        if !lacking.is_empty() {
            ps.push(problem(
                "unsupported_guarantee",
                &[id],
                format!(
                    "{id} needs what this Host does not offer it: {}",
                    lacking.join(", ")
                ),
            ));
        }
        let beyond = m.beyond_a_worker();
        if m.runtime == Runtime::Worker && !beyond.is_empty() {
            ps.push(problem(
                "worker_cannot",
                &[id],
                format!(
                    "{id} runs in a process of its own and cannot have: {}",
                    beyond.join(", ")
                ),
            ));
        }
        if m.runtime == Runtime::Data
            && (!m.operations.is_empty() || !m.hooks.is_empty() || !m.listeners.is_empty())
        {
            ps.push(problem(
                "data_plugin_runs_code",
                &[id],
                format!("{id} is a data plugin but declares code"),
            ));
        }
    }
    for (point, provs) in &plan.providers {
        if plan
            .ext_points
            .get(point)
            .is_some_and(|(_, d)| d.policy == CallPolicy::Single)
            && provs.len() > 1
        {
            let mut names: Vec<&str> = provs.iter().map(|(_, i)| i.as_str()).collect();
            names.dedup();
            ps.push(problem(
                "extension_point_ambiguous",
                &names,
                format!(
                    "{point} takes one provider, and {} provides entries of {} fill it",
                    provs.len(),
                    names.join(", ")
                ),
            ));
        }
    }
    for (id, m) in &enabled {
        for req in &m.requires.extension_points {
            let point = crate::manifest::point_requirement(req)
                .map(|(p, _)| p)
                .unwrap_or(req.as_str());
            if plan
                .ext_points
                .get(point)
                .is_some_and(|(_, d)| d.policy == CallPolicy::Single)
                && !plan.providers.contains_key(point)
            {
                ps.push(dependency_problem(
                    "extension_point_unfilled",
                    &[id],
                    format!("{id} needs {point}, and no enabled plugin provides it"),
                    id,
                    DependencyKind::ExtensionProvider,
                    req,
                ));
            }
        }
    }

    // 4b. Slot items name an Operation and give it everything it needs
    for (id, m) in &enabled {
        for f in &m.slots {
            check_slot_item(id, f, &enabled, &mut ps);
        }
    }

    crate::face::check(&enabled, &mut ps);
    crate::protection::check(&p.protections, &mut ps);
    crate::points::check(&enabled, &p.points, &mut ps);
    if p.limits.empty() {
        ps.push(problem(
            "bad_limit",
            &[],
            "the profile's limits leave no room for any work".into(),
        ));
    }

    // 5. ports
    let mut fillers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (id, m) in &enabled {
        if let Some(port) = &m.fills {
            if !PORTS.contains(&port.as_str()) {
                ps.push(problem(
                    "unknown_port",
                    &[id],
                    format!("{id} fills the port {port}, which does not exist"),
                ));
            } else {
                fillers.entry(port.as_str()).or_default().push(id.as_str());
            }
        }
    }
    for (port, plugin) in &p.bindings {
        let ok = fillers
            .get(port.as_str())
            .is_some_and(|f| f.contains(&plugin.as_str()));
        if !PORTS.contains(&port.as_str()) {
            ps.push(problem(
                "unknown_port",
                &[plugin],
                format!("the profile binds the port {port}, which does not exist"),
            ));
        } else if !ok {
            ps.push(problem(
                "bad_binding",
                &[plugin],
                format!(
                    "the profile binds {port} to {plugin}, which is not an enabled adapter for it"
                ),
            ));
        }
    }
    // A Port is needed only by the plugins that say so (or whose declarations imply it).
    let mut needers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (id, m) in &enabled {
        for port in implied_ports(m) {
            needers.entry(port).or_default().push(id.as_str());
        }
    }
    for port in PORTS {
        if let Some(Cardinality::Many(_)) = cardinality(port) {
            if let Some(b) = p.bindings.get(port) {
                ps.push(problem("port_many_bound", &[b], format!("the port {port} feeds every enabled adapter; remove it from the profile's bindings")));
            }
            match fillers.get(port) {
                Some(f) => {
                    plan.many
                        .insert(port.into(), f.iter().map(|s| s.to_string()).collect());
                }
                None => {
                    if let Some(who) = needers.get(port) {
                        ps.push(problem(
                            "port_unfilled",
                            who,
                            format!(
                                "{} need the port {port}, and no enabled adapter fills it",
                                who.join(", ")
                            ),
                        ))
                    }
                }
            }
            continue;
        }
        match (p.bindings.get(port), fillers.get(port)) {
            (Some(b), _) => {
                plan.ports.insert(port.into(), b.clone());
            }
            (None, None) => {
                if let Some(who) = needers.get(port) {
                    ps.push(problem(
                        "port_unfilled",
                        who,
                        format!(
                            "{} need the port {port}, and no enabled adapter fills it",
                            who.join(", ")
                        ),
                    ))
                }
            }
            (None, Some(f)) if f.len() == 1 => {
                plan.ports.insert(port.into(), f[0].to_string());
            }
            (None, Some(f)) => ps.push(problem(
                "port_ambiguous",
                f,
                format!(
                    "{} adapters fill {port}; the profile must choose one",
                    f.len()
                ),
            )),
        }
    }
    for (id, m) in &enabled {
        if let Some(port) = &m.fills {
            if plan.ports.get(port).is_some_and(|b| b != id) {
                plan.inactive.insert(
                    id.clone(),
                    format!("the port {port} went to {}", plan.ports[port]),
                );
            }
        }
    }

    // 7. hooks, permission table, settings, hash
    for (id, m) in &enabled {
        let mut asked = BTreeSet::new();
        for h in &m.hooks {
            let granted = p.grants.get(id).map(Vec::as_slice).unwrap_or_default();
            let targets = hook_targets(id, h, &enabled, &plan.ops, granted, &mut asked, &mut ps);
            plan.hooks.push(HookEntry {
                targets,
                stage: h.stage,
                on: h.on.clone(),
                order: h.order,
                plugin: id.clone(),
                handler: h.handler.clone(),
            });
        }
        for g in p
            .grants
            .get(id)
            .into_iter()
            .flatten()
            .filter(|g| g.starts_with("hook:"))
        {
            // a grant for a plugin that is switched off waits for it, like its settings do
            let owner_on = g
                .splitn(4, ':')
                .nth(2)
                .is_some_and(|o| enabled.contains_key(o));
            if owner_on && !asked.contains(g) {
                ps.push(problem(
                    "capability_not_requested",
                    &[id],
                    format!("the profile grants {id} {g}, which none of its hooks asks for"),
                ));
            }
        }
        for (perm, d) in &m.permissions {
            plan.table.insert(perm.clone(), d.default.clone());
        }
        if let Some(s) = p.settings.get(id) {
            plan.settings.insert(id.clone(), s.clone());
        }
        if let Some(g) = p.grants.get(id) {
            plan.grants.insert(id.clone(), g.clone());
        }
    }
    for (perm, roles) in &p.permissions {
        if !plan.table.contains_key(perm) {
            ps.push(problem(
                "unknown_permission",
                &[],
                format!(
                    "the profile changes the grants of {perm}, which no enabled plugin declares"
                ),
            ));
        } else {
            plan.table.insert(perm.clone(), roles.clone());
        }
    }
    plan.hooks.sort_by(|a, b| {
        a.order
            .cmp(&b.order)
            .then_with(|| a.plugin.cmp(&b.plugin))
            .then_with(|| a.handler.cmp(&b.handler))
    });
    check_hook_order(&plan, &mut ps);

    let mut parts: BTreeMap<&str, Value> = BTreeMap::new();
    for (id, m) in &enabled {
        if !plan.inactive.contains_key(id) {
            parts.insert(id.as_str(), m.contract_part());
        }
    }
    let mut h = Sha256::new();
    h.update(format!("envelope:{ENVELOPE_VERSION};").as_bytes());
    h.update(serde_json::to_vec(&parts).unwrap_or_default());
    plan.hash = format!("{:x}", h.finalize())[..16].to_string();

    plan.ops.retain(|_, pid| !plan.inactive.contains_key(pid));
    plan.events
        .retain(|_, pid| !plan.inactive.contains_key(pid));
    let enabled = enabled.into_iter().collect();
    (ps, plan, enabled)
}

fn prepare_bindings(
    id: &str,
    plugin: &Arc<dyn Plugin>,
    m: &Manifest,
    plan: &Plan,
    ps: &mut Vec<Problem>,
) -> Bindings {
    for (point, file) in &m.browser {
        if plan
            .ext_points
            .get(point)
            .is_some_and(|(_, definition)| definition.browser)
            && !plugin.browser_files().iter().any(|(name, _)| name == file)
        {
            ps.push(problem("browser_module_missing", &[id], format!("{id} names {file} as its Browser module for {point} but does not carry that file")));
        }
    }
    if m.runtime == Runtime::Data {
        return Bindings::default();
    }
    let mut b = Bindings::default();
    plugin.bind(&mut b);
    let miss = |ps: &mut Vec<Problem>, what: &str, name: &str| {
        ps.push(problem(
            "unbound_handler",
            &[id],
            format!("{id} declares {what} {name} but binds no handler for it"),
        ))
    };
    let extra = |ps: &mut Vec<Problem>, what: &str, name: &str| {
        ps.push(problem(
            "extra_handler",
            &[id],
            format!("{id} binds a handler for {what} {name} that its manifest does not declare"),
        ))
    };
    let outbound = |n: &String| {
        m.operations
            .get(n)
            .is_some_and(|d| d.kind == OpKind::Outbound)
    };
    for n in m.operations.keys() {
        if !(if outbound(n) {
            b.outbound.contains_key(n)
        } else {
            b.ops.contains_key(n)
        }) {
            miss(ps, "operation", n);
        }
    }
    for n in b.ops.keys() {
        if !m.operations.contains_key(n) || outbound(n) {
            extra(ps, "operation", n);
        }
    }
    for n in b.outbound.keys() {
        if !outbound(n) {
            extra(ps, "outbound operation", n);
        }
    }
    for (n, d) in &m.operations {
        if !d.rules.is_empty() && !b.rules.contains_key(n) {
            ps.push(problem(
                "rule_not_bound",
                &[id],
                format!("{id} states rules for {n} but binds nothing that decides them"),
            ));
        }
    }
    for n in b.rules.keys() {
        if m.operations.get(n).is_none_or(|d| d.rules.is_empty()) {
            extra(ps, "the rules of", n);
        }
    }
    for (stage, bindings) in [
        (Stage::Before, b.before.keys().collect::<BTreeSet<_>>()),
        (Stage::Around, b.around.keys().collect::<BTreeSet<_>>()),
        (Stage::After, b.after.keys().collect::<BTreeSet<_>>()),
    ] {
        let declared: BTreeSet<_> = m
            .hooks
            .iter()
            .filter(|h| h.stage == stage)
            .map(|h| &h.handler)
            .collect();
        for name in declared.difference(&bindings) {
            miss(ps, &format!("{stage:?} hook"), name);
        }
        for name in bindings.difference(&declared) {
            extra(ps, &format!("{stage:?} hook"), name);
        }
    }
    for l in &m.listeners {
        if !b.listeners.contains_key(&l.id) {
            miss(ps, "listener", &l.id);
        }
    }
    for n in b.listeners.keys() {
        if !m.listeners.iter().any(|l| &l.id == n) {
            extra(ps, "listener", n);
        }
    }
    for s in &m.scopes {
        if !b.scopes.contains_key(s) {
            miss(ps, "scope", s);
        }
    }
    for s in b.scopes.keys() {
        if !m.scopes.contains(s) {
            extra(ps, "scope", s);
        }
    }
    for r in &m.resources {
        if !b.resources.contains_key(r) {
            miss(ps, "resource type", r);
        }
    }
    for r in b.resources.keys() {
        if !m.resources.contains(r) {
            extra(ps, "resource type", r);
        }
    }
    for pr in &m.provides {
        // a browser point's Provider is its Browser module; a server handler is optional (ADR 0095)
        let browser = plan
            .ext_points
            .get(&pr.extension_point)
            .is_some_and(|(_, d)| d.browser);
        // an optional provider of a point nobody enabled defines offers nothing, so it needs no handler either
        let absent = pr.optional && !plan.ext_points.contains_key(&pr.extension_point);
        // a point that says no input is never called: its Providers only hand over Operations
        let hands_over = !pr.operations.is_empty()
            && plan
                .ext_points
                .get(&pr.extension_point)
                .is_some_and(|(_, d)| d.input.is_null());
        if !browser && !absent && !hands_over && !b.provides.contains_key(&pr.extension_point) {
            miss(ps, "extension point", &pr.extension_point);
        }
    }
    for n in b.provides.keys() {
        if !m.provides.iter().any(|x| &x.extension_point == n) {
            extra(ps, "extension point", n);
        }
    }
    b
}

/// Fill in defaults so the rest of the kernel can rely on them.
/// `$name` or `$name.path.to.field`: where a Slot item's argument comes from.
pub(crate) fn is_context_ref(s: &str) -> bool {
    s.strip_prefix('$').is_some_and(|r| {
        !r.is_empty()
            && r.split('.').all(|w| {
                !w.is_empty()
                    && w.chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            })
    })
}

fn check_slot_item(
    plugin: &str,
    f: &SlotFill,
    enabled: &BTreeMap<String, Manifest>,
    ps: &mut Vec<Problem>,
) {
    let bad = |ps: &mut Vec<Problem>, why: String| {
        ps.push(problem(
            "bad_slot",
            &[plugin],
            format!("{plugin}: slot item {}: {why}", f.id),
        ))
    };
    let named = |s: &str| {
        !s.is_empty()
            && s.split('.').all(|w| {
                !w.is_empty()
                    && w.chars()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            })
    };
    if !named(&f.slot) {
        bad(
            ps,
            format!(
                "the slot name {:?} must be lowercase words joined by dots",
                f.slot
            ),
        );
    }
    if f.label.get("en").map_or(true, |l| l.trim().is_empty()) {
        bad(ps, "needs an English label (`label.en`)".into());
    }
    for (name, value) in &f.args {
        if let Some(r) = value.as_str().filter(|r| r.starts_with('$')) {
            if !is_context_ref(r) {
                bad(
                    ps,
                    format!("argument {name} reads {r:?}, which is not `$name` or `$name.path`"),
                );
            }
        }
    }
    if f.result == SlotResult::Download && f.file.as_deref().map_or(true, |t| t.trim().is_empty()) {
        bad(ps, "a download needs a `file` name".into());
    }
    let Some(op) = enabled
        .values()
        .find_map(|m| m.operations.get(&f.operation))
    else {
        bad(
            ps,
            format!(
                "names the operation {}, which no enabled plugin declares",
                f.operation
            ),
        );
        return;
    };
    // The item must give the Operation what it requires, and nothing it does not know.
    let required: Vec<&str> = op.input["required"]
        .as_array()
        .map(|r| r.iter().filter_map(|x| x.as_str()).collect())
        .unwrap_or_default();
    for r in required {
        if !f.args.contains_key(r) {
            bad(
                ps,
                format!(
                    "{} requires {r}, which the item does not provide",
                    f.operation
                ),
            );
        }
    }
    if let Some(props) = op.input["properties"].as_object() {
        for name in f.args.keys() {
            if !props.contains_key(name) {
                bad(ps, format!("{} has no input called {name}", f.operation));
            }
        }
    }
}

fn normalize(m: &mut Manifest) {
    for d in m.operations.values_mut() {
        if d.input.is_null() {
            d.input = json!({"type":"object","additionalProperties":false});
        }
    }
}

/// The Ports a plugin needs: the ones it lists in `requires.ports`, plus the ones its declarations imply
/// (owning collections needs `db`; an operation that is not public needs `auth` and `policy`).
pub(crate) fn implied_ports(m: &Manifest) -> BTreeSet<&'static str> {
    let mut out: BTreeSet<&'static str> = BTreeSet::new();
    for want in &m.requires.ports {
        if let Some(name) = PORTS.iter().find(|p| *p == want) {
            out.insert(name);
        }
    }
    if !m.data.collections.is_empty()
        || !m.data.reads.is_empty()
        || !m.data.requires.is_empty()
        || !m.listeners.is_empty()
    {
        out.insert("db");
    }
    if m.requires.capabilities.iter().any(|c| c == "net") {
        out.insert("net");
    }
    if m.requires.capabilities.iter().any(|c| c == "delegate") {
        out.insert("db");
    }
    if m.requires.capabilities.iter().any(|c| c == "secrets") {
        out.extend(["db", "secrets"]);
    }
    if m.operations.values().any(|d| !d.public) {
        out.insert("auth");
        out.insert("policy");
    }
    out
}

/// The (plugin, stage) of every `around` or `after` hook that names the Operation exactly. A wildcard hook
/// (`notes.*`, `*`) simply does not apply to an outbound Operation, which has only `before` hooks.
fn plan_hooks_on(enabled: &BTreeMap<String, Manifest>, op: &str) -> Vec<(String, Stage)> {
    let mut v = vec![];
    for (id, m) in enabled {
        for h in &m.hooks {
            if h.stage != Stage::Before && h.on == op {
                v.push((id.clone(), h.stage));
            }
        }
    }
    v
}

/// Moves a Profile off plugins the catalog no longer has onto the plugins that replace them: those that declare it (`replaces`), and
/// the pairs a product names itself (`also`: old id, successor; a product's own renames, which a reusable plugin must not know). The id
/// in `enabled`, its settings and its grants move. Returns each move (old, new); run it before resolving a Profile that an older version
/// of the product saved. A plugin the catalog still has is never replaced, and a second run changes nothing.
pub fn successors(
    catalog: &Catalog,
    profile: &mut Profile,
    also: &[(String, String)],
) -> Vec<(String, String)> {
    let mut by_old: BTreeMap<String, String> = BTreeMap::new();
    let ids: Vec<String> = catalog.0.iter().map(|p| p.manifest().id).collect();
    for (old, new) in also {
        if !ids.contains(old) && ids.contains(new) {
            by_old.insert(old.clone(), new.clone());
        }
    }
    for p in &catalog.0 {
        let m = p.manifest();
        for old in &m.replaces {
            if !ids.contains(old) {
                by_old.entry(old.clone()).or_insert(m.id.clone());
            }
        }
    }
    let mut moved = vec![];
    for old in profile.enabled.clone() {
        let Some(new) = by_old.get(&old) else {
            continue;
        };
        profile.enabled.retain(|x| x != &old);
        if !profile.enabled.contains(new) {
            profile.enabled.push(new.clone());
        }
        if let Some(s) = profile.settings.remove(&old) {
            profile.settings.entry(new.clone()).or_insert(s);
        }
        if let Some(g) = profile.grants.remove(&old) {
            let have = profile.grants.entry(new.clone()).or_default();
            for c in g {
                if !have.contains(&c) {
                    have.push(c);
                }
            }
        }
        moved.push((old, new.clone()));
    }
    moved
}

#[cfg(test)]
mod resolution_tests {
    use super::*;

    fn manifest(value: Value) -> Manifest {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn inert_settings_defer_only_the_reference_and_execution() {
        struct Unbound;
        impl Plugin for Unbound {
            fn manifest(&self) -> Manifest {
                manifest(
                    json!({"id":"@test/example","version":"1","namespaces":["example"],
                    "operations":{"example.read":{"kind":"query"}},
                    "settings_schema":{"type":"object","required":["secret","count"],"properties":{
                        "secret":{"type":"string"},"count":{"type":"integer"}}}}),
                )
            }
            fn bind(&self, _: &mut Bindings) {
                panic!("inert resolution called a native binding");
            }
        }
        let catalog = Catalog(vec![Arc::new(Unbound)]);
        let mut profile = Profile {
            enabled: vec!["@test/example".into()],
            ..Default::default()
        };
        profile.settings.insert(
            "@test/example".into(),
            json!({"secret":{"$file":"/example/nonexistent"},"count":"not an integer"}),
        );
        let result = resolve_inert(&catalog.descriptors(), &profile);
        assert_eq!(result.source, DeclarationSource::TrustedNative);
        assert!(result
            .problems
            .iter()
            .any(|problem| problem.code == "invalid_settings"));
        assert!(!result
            .problems
            .iter()
            .any(|problem| problem.code == "bad_secret_ref"));
        assert!(result
            .deferred
            .iter()
            .any(|check| check.check == "settings_references"));
        assert!(result
            .deferred
            .iter()
            .any(|check| check.check == "handler_bindings"));
    }

    #[test]
    fn disablement_retains_diamond_causes_and_reports_optional_losses() {
        let catalog = DescriptorCatalog {
            source: DeclarationSource::Descriptor,
            manifests: vec![
                manifest(
                    json!({"id":"@test/base","version":"1","namespaces":["base"],
                "defines":{"extension_points":{"base.sample":{"version":"1.0.0","policy":"many","input":{}}}}}),
                ),
                manifest(
                    json!({"id":"@test/left","version":"1","requires":{"plugins":["@test/base"]}}),
                ),
                manifest(
                    json!({"id":"@test/right","version":"1","requires":{"plugins":["@test/base"]}}),
                ),
                manifest(
                    json!({"id":"@test/top","version":"1","requires":{"plugins":["@test/left","@test/right"]}}),
                ),
                manifest(
                    json!({"id":"@test/add","version":"1","provides":[{"extension_point":"base.sample","optional":true}]}),
                ),
                manifest(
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
}
