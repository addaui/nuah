// SPDX-License-Identifier: Apache-2.0
//! Payload-free inspection of one composition: what is in it and how it is connected (doctrine INSPECT-01, INSPECT-02; ADR 0372).
//!
//! A snapshot says what it was made from and which generation it belongs to. What a reader may not see is taken out before anything is
//! followed, counted or put in parts; that something was taken out is said, not how much. A plugin that offers this must authorize its own
//! Operations and decide who may see everything.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    core::Inner,
    db::Millis,
    error::{Error, Result},
    manifest::{Manifest, Stage},
    ports::Identity,
    resolver::{DescriptorCatalog, Plan, Problem, Profile},
};

/// How much of the composition a reader gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Sight {
    /// The Operations this person could use, and what those directly belong to.
    Own,
    Everything,
}

/// What a snapshot was made from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    /// The composition that runs.
    Running,
    /// The choices of an earlier revision, resolved with the program as it is now.
    Historical,
    /// Choices nobody has made yet.
    Simulated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    /// To what it needs, owns or acts on.
    Out,
    /// To what needs, owns or acts on it.
    In,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    Plugin,
    Operation,
    Event,
    Hook,
    Listener,
    ExtensionPoint,
    Permission,
    Capability,
    ResourceType,
    Collection,
    Port,
    Face,
    Destination,
    Opener,
}

impl NodeKind {
    fn prefix(self) -> &'static str {
        match self {
            Self::Plugin => "plugin",
            Self::Operation => "operation",
            Self::Event => "event",
            Self::Hook => "hook",
            Self::Listener => "listener",
            Self::ExtensionPoint => "point",
            Self::Permission => "permission",
            Self::Capability => "capability",
            Self::ResourceType => "resource",
            Self::Collection => "collection",
            Self::Port => "port",
            Self::Face => "face",
            Self::Destination => "destination",
            Self::Opener => "opener",
        }
    }

    fn id(self, name: &str) -> String {
        format!("{}:{name}", self.prefix())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Relation {
    DependsOn,
    Owns,
    Requires,
    Grants,
    MayDispatch,
    Targets,
    ListensTo,
    Intercepts,
    Provides,
    Fills,
    Uses,
    Projects,
    /// A Destination or an Opener, and the Operation it shows.
    Shows,
    /// A plugin, and one its import is connected to.
    BoundTo,
}

/// Where a statement comes from. What was seen to run is told apart from these, by the trace of a request ([`Inspection::trace`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    /// A plugin says so.
    Declared,
    /// The Resolver settled it.
    Resolved,
}

#[derive(Debug, Clone, Serialize)]
pub struct InspectionNode {
    pub id: String,
    pub name: String,
    pub kind: NodeKind,
    pub source: &'static str,
    pub evidence: Evidence,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct InspectionEdge {
    pub from: String,
    pub to: String,
    pub relation: Relation,
    pub source: &'static str,
    pub evidence: Evidence,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArchitectureSnapshot {
    pub version: u8,
    pub basis: Basis,
    pub reach: Sight,
    /// The start it was read from; empty when these choices do not run.
    pub generation: String,
    /// The Profile revision, for a historical one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    pub contract: String,
    pub at: i64,
    pub complete_within_scope: bool,
    pub unknown: Vec<&'static str>,
    pub nodes: Vec<InspectionNode>,
    pub edges: Vec<InspectionEdge>,
    /// What does not stop these choices and somebody should look at; only for who sees everything.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<Problem>,
}

#[derive(Default)]
struct Graph {
    nodes: BTreeMap<String, InspectionNode>,
    edges: Vec<InspectionEdge>,
}

impl Graph {
    fn node(&mut self, kind: NodeKind, name: &str, detail: Option<String>) -> String {
        let id = kind.id(name);
        self.nodes
            .entry(id.clone())
            .or_insert_with(|| InspectionNode {
                id: id.clone(),
                name: name.into(),
                kind,
                source: "trusted_native_manifest",
                evidence: Evidence::Declared,
                detail,
            });
        id
    }

    fn edge(
        &mut self,
        from: &str,
        to: String,
        relation: Relation,
        evidence: Evidence,
        detail: Option<String>,
    ) {
        self.edges.push(InspectionEdge {
            from: from.into(),
            to,
            relation,
            evidence,
            detail,
            source: match evidence {
                Evidence::Declared => "trusted_native_manifest",
                Evidence::Resolved => "resolver",
            },
        });
    }
}

/// Everything a composition is made of and how it is connected.
fn graph(plan: &Plan, active: &BTreeMap<&String, &Manifest>) -> Graph {
    use Evidence::{Declared, Resolved};
    use NodeKind::*;
    use Relation::*;
    let mut graph = Graph::default();
    for (name, owner) in &plan.ops {
        let decl = &active[owner].operations[name];
        let operation = graph.node(Operation, name, Some(format!("{:?}", decl.kind)));
        graph.edge(&Plugin.id(owner), operation.clone(), Owns, Resolved, None);
        if let Some(name) = decl.permission.as_deref() {
            let permission = graph.node(Permission, name, None);
            graph.edge(&operation, permission, Requires, Declared, None);
        }
        if let Some(resource) = &decl.resource {
            graph.edge(
                &operation,
                ResourceType.id(&resource.kind),
                Targets,
                Declared,
                None,
            );
        }
    }

    for (id, manifest) in active {
        let (id, manifest) = (*id, *manifest);
        let owner = graph.node(Plugin, id, Some(manifest.version.clone()));
        for dependency in &manifest.requires.plugins {
            graph.edge(&owner, Plugin.id(dependency), DependsOn, Resolved, None);
        }
        for name in &manifest.resources {
            let resource = graph.node(ResourceType, name, None);
            graph.edge(&owner, resource, Owns, Declared, None);
        }
        for name in &manifest.data.collections {
            let collection = graph.node(Collection, name, None);
            graph.edge(&owner, collection, Owns, Declared, None);
        }
        for name in manifest.data.reads.keys() {
            graph.edge(&owner, Collection.id(name), Uses, Declared, None);
        }
        for name in manifest.events.keys() {
            let event = graph.node(Event, name, None);
            graph.edge(&owner, event, Owns, Declared, None);
        }
        for listener in &manifest.listeners {
            let target = graph.node(Listener, &listener.id, None);
            graph.edge(&owner, target.clone(), Owns, Declared, None);
            for event in plan.events.keys() {
                if plan.may_hear(id, listener, event).is_some() {
                    graph.edge(&target, Event.id(event), ListensTo, Resolved, None);
                }
            }
        }
        for (name, point) in &manifest.defines.extension_points {
            let point = graph.node(ExtensionPoint, name, Some(point.version.clone()));
            graph.edge(&owner, point, Owns, Declared, None);
        }
        for requirement in &manifest.requires.extension_points {
            if let Ok((point, _)) = crate::manifest::point_requirement(requirement) {
                graph.edge(
                    &owner,
                    ExtensionPoint.id(point),
                    Uses,
                    Resolved,
                    Some(requirement.clone()),
                );
            }
        }
        for provider in &manifest.provides {
            graph.edge(
                &owner,
                ExtensionPoint.id(&provider.extension_point),
                Provides,
                Declared,
                None,
            );
            if plan
                .providers
                .get(&provider.extension_point)
                .is_some_and(|p| p.iter().any(|(_, plugin)| plugin == id))
            {
                graph.edge(
                    &owner,
                    ExtensionPoint.id(&provider.extension_point),
                    Provides,
                    Resolved,
                    None,
                );
            }
        }
        for d in &manifest.destinations {
            let node = graph.node(Destination, &d.id, d.view.clone());
            graph.edge(&owner, node.clone(), Owns, Declared, None);
            graph.edge(&node, Operation.id(&d.operation), Shows, Declared, None);
        }
        for o in &manifest.openers {
            let node = graph.node(Opener, &o.id, Some(o.resource.clone()));
            graph.edge(&owner, node.clone(), Owns, Declared, None);
            graph.edge(&node, Operation.id(&o.operation), Shows, Declared, None);
        }
        for (alias, bound) in plan.imports.get(id).into_iter().flatten() {
            for p in &bound.providers {
                graph.edge(
                    &owner,
                    Plugin.id(&p.plugin),
                    BoundTo,
                    Resolved,
                    Some(alias.clone()),
                );
            }
        }
        for port in crate::implied_ports(manifest) {
            let port = graph.node(Port, port, None);
            graph.edge(&owner, port, Requires, Declared, None);
        }
        if let Some(face) = &manifest.face {
            let face = graph.node(Face, face, None);
            graph.edge(&owner, face, Projects, Declared, None);
        }
        // what a Hook was granted is told by its own Intercepts edges
        let grants = plan.grants.get(id).into_iter().flatten();
        for capability in grants.filter(|g| !g.starts_with("hook:")) {
            if let Some(target) = capability
                .strip_prefix("call:")
                .and_then(|value| value.split_once(':'))
            {
                let operation = Operation.id(target.1);
                if graph.nodes.contains_key(&operation) {
                    graph.edge(
                        &owner,
                        operation,
                        MayDispatch,
                        Resolved,
                        Some("Exact provider and Operation".into()),
                    );
                }
                continue;
            }
            let node = graph.node(Capability, capability, None);
            graph.edge(&owner, node, Grants, Resolved, None);
        }
    }
    for hook in &plan.hooks {
        let matches: Vec<_> = plan
            .ops
            .keys()
            .filter(|op| {
                hook.matches(op)
                    && graph.nodes.contains_key(&Operation.id(op))
                    && (hook.stage == Stage::Before
                        || plan.ops.get(*op).is_some_and(|o| {
                            active[o].operations[*op].kind != crate::OpKind::Outbound
                        }))
            })
            .collect();
        if matches.is_empty() {
            continue;
        }
        let name = format!("{} · {:?} · {}", hook.plugin, hook.stage, hook.handler);
        let node = graph.node(Hook, &name, Some(format!("Order {}", hook.order)));
        graph.edge(&Plugin.id(&hook.plugin), node.clone(), Owns, Declared, None);
        for operation in matches {
            graph.edge(
                &node,
                Operation.id(operation),
                Intercepts,
                Resolved,
                Some(format!("{:?}", hook.stage)),
            );
        }
    }
    for (port, providers) in plan
        .ports
        .iter()
        .map(|(name, plugin)| (name, std::slice::from_ref(plugin)))
        .chain(
            plan.many
                .iter()
                .map(|(name, plugins)| (name, plugins.as_slice())),
        )
    {
        let port = graph.node(Port, port, None);
        for provider in providers {
            graph.edge(&Plugin.id(provider), port.clone(), Fills, Resolved, None);
        }
    }

    graph
}

impl Graph {
    /// Keep the Operations somebody could use and what these say about themselves: who owns them, the permission they need, the kind
    /// of thing they work on, and the places that show them.
    fn only(&mut self, offered: impl Fn(&str) -> bool, needs: impl Fn(&str) -> bool) {
        use NodeKind::*;
        use Relation::*;
        let kinds: BTreeMap<&String, NodeKind> =
            self.nodes.iter().map(|(id, n)| (id, n.kind)).collect();
        let mut keep: BTreeSet<String> = self
            .nodes
            .values()
            .filter(|n| match n.kind {
                Operation => offered(&n.name),
                Destination | Opener => needs(&n.name),
                _ => false,
            })
            .map(|n| n.id.clone())
            .collect();
        let shown = keep.clone();
        for e in &self.edges {
            match e.relation {
                Owns if shown.contains(&e.to) => keep.insert(e.from.clone()),
                Requires | Targets if shown.contains(&e.from) => keep.insert(e.to.clone()),
                _ => false,
            };
        }
        let of_operation = |id: &String| kinds.get(id) == Some(&Operation);
        self.edges.retain(|e| {
            keep.contains(&e.from)
                && keep.contains(&e.to)
                && match e.relation {
                    Owns | Shows => true,
                    Requires | Targets => of_operation(&e.from),
                    _ => false,
                }
        });
        self.nodes.retain(|id, _| keep.contains(id));
    }

    fn snapshot(mut self, about: About) -> ArchitectureSnapshot {
        // a relationship to something that is not here says nothing
        let nodes = &self.nodes;
        self.edges
            .retain(|e| nodes.contains_key(&e.from) && nodes.contains_key(&e.to));
        let key = |e: &InspectionEdge| {
            (
                e.from.clone(),
                e.relation,
                e.to.clone(),
                e.source,
                e.detail.clone(),
            )
        };
        self.edges.sort_by_cached_key(key);
        self.edges.dedup_by(|a, b| key(a) == key(b));
        let mut unknown = vec![
            "durable_resource_references",
            "external_artifact_verification",
            "unrecorded_execution",
        ];
        if about.reach == Sight::Own {
            unknown.push("outside_your_access");
        }
        if about.basis != Basis::Running {
            unknown.push("handler_bindings");
        }
        if about.basis == Basis::Historical {
            unknown.push("declarations_of_that_time");
        }
        ArchitectureSnapshot {
            version: 2,
            basis: about.basis,
            reach: about.reach,
            generation: about.generation,
            revision: about.revision,
            contract: about.contract,
            at: about.at,
            complete_within_scope: true,
            unknown,
            nodes: self.nodes.into_values().collect(),
            edges: self.edges,
            // it names plugins and what connects them, which a person with less sight is not told
            warnings: match about.reach {
                Sight::Everything => about.warnings,
                Sight::Own => vec![],
            },
        }
    }
}

struct About {
    basis: Basis,
    reach: Sight,
    generation: String,
    revision: Option<u64>,
    contract: String,
    at: Millis,
    warnings: Vec<Problem>,
}

/// The composition some choices would give, worked out from declarations alone. Nothing is opened, started or kept. A `revision` makes it
/// historical; without one it is simulated.
pub fn composition(
    catalog: &DescriptorCatalog,
    profile: &Profile,
    revision: Option<u64>,
    at: Millis,
) -> ArchitectureSnapshot {
    let (plan, manifests) = crate::resolver::plan_inert(catalog, profile);
    graph(&plan, &manifests.iter().collect()).snapshot(About {
        basis: if revision.is_some() {
            Basis::Historical
        } else {
            Basis::Simulated
        },
        reach: Sight::Everything,
        generation: String::new(),
        revision,
        contract: plan.hash,
        at,
        warnings: plan.warnings,
    })
}

/// How much one answer holds at most.
const PART: usize = 200;

impl ArchitectureSnapshot {
    fn head(&self) -> Value {
        json!({"basis": self.basis, "reach": self.reach, "generation": self.generation, "revision": self.revision, "contract": self.contract, "at": self.at})
    }
    fn with_head(&self, more: Value) -> Value {
        let mut out = self.head();
        if let (Some(o), Value::Object(more)) = (out.as_object_mut(), more) {
            o.extend(more);
        }
        out
    }
    fn node(&self, id: &str) -> Result<&InspectionNode> {
        // the same words for what is not there and for what may not be seen
        self.nodes
            .binary_search_by(|n| n.id.as_str().cmp(id))
            .map(|i| &self.nodes[i])
            .map_err(|_| Error::not_found("anything you can see under that id"))
    }

    /// Where to start: what there is of each kind, and what is not known.
    pub fn overview(&self) -> Value {
        let mut kinds: BTreeMap<NodeKind, usize> = BTreeMap::new();
        let mut relations: BTreeMap<Relation, usize> = BTreeMap::new();
        self.nodes
            .iter()
            .for_each(|n| *kinds.entry(n.kind).or_default() += 1);
        self.edges
            .iter()
            .for_each(|e| *relations.entry(e.relation).or_default() += 1);
        self.with_head(
            json!({"kinds": kinds, "relations": relations, "unknown": self.unknown, "warnings": self.warnings,
            "complete": self.complete_within_scope && self.reach == Sight::Everything}),
        )
    }

    /// The parts, by id. `text` is looked for in the name; `after` is the last id of the part before.
    pub fn list(&self, kind: Option<NodeKind>, text: &str, after: &str, most: usize) -> Value {
        let (text, most) = (text.to_lowercase(), most.clamp(1, PART));
        let mut found = self.nodes.iter().filter(|n| {
            n.id.as_str() > after
                && kind.is_none_or(|k| n.kind == k)
                && n.name.to_lowercase().contains(&text)
        });
        let nodes: Vec<&InspectionNode> = found.by_ref().take(most).collect();
        let next = found.next().and(nodes.last()).map(|n| &n.id);
        self.with_head(json!({"nodes": nodes, "next": next}))
    }

    /// One part and its direct relationships, a page at a time.
    pub fn about(&self, id: &str, direction: Option<Direction>, from: usize) -> Result<Value> {
        let node = self.node(id)?;
        let of: Vec<&InspectionEdge> = self
            .edges
            .iter()
            .filter(|e| {
                direction != Some(Direction::In) && e.from == id
                    || direction != Some(Direction::Out) && e.to == id
            })
            .collect();
        let edges = of.get(from..).unwrap_or_default();
        let next = (edges.len() > PART).then_some(from + PART);
        Ok(self.with_head(
            json!({"node": node, "edges": &edges[..edges.len().min(PART)], "next": next}),
        ))
    }

    /// Everything met from `id` that way, nearest first, each once, with the step it was met by.
    fn walk(&self, id: &str, direction: Direction) -> (Vec<(&str, usize, &InspectionEdge)>, bool) {
        let mut by: BTreeMap<&str, Vec<&InspectionEdge>> = BTreeMap::new();
        for e in &self.edges {
            let end = match direction {
                Direction::Out => &e.from,
                Direction::In => &e.to,
            };
            by.entry(end).or_default().push(e);
        }
        let (mut out, mut cycle) = (vec![], false);
        let mut seen: BTreeSet<&str> = BTreeSet::from([id]);
        let mut next: VecDeque<(&str, usize)> = VecDeque::from([(id, 0)]);
        while let Some((at, depth)) = next.pop_front() {
            for e in by.get(at).into_iter().flatten() {
                let to = match direction {
                    Direction::Out => e.to.as_str(),
                    Direction::In => e.from.as_str(),
                };
                cycle |= to == id;
                if seen.insert(to) {
                    out.push((to, depth + 1, *e));
                    next.push_back((to, depth + 1));
                }
            }
        }
        (out, cycle)
    }

    /// Everything that can be reached from one part by following relationships one way.
    pub fn reach(&self, id: &str, direction: Direction) -> Result<Value> {
        self.node(id)?;
        let (met, cycle) = self.walk(id, direction);
        let nodes = met
            .iter()
            .take(PART)
            .map(|(id, steps, by)| {
                let n = self.node(id)?;
                Ok(json!({"id": n.id, "name": n.name, "kind": n.kind, "steps": steps, "by": by.relation}))
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(self.with_head(
            json!({"from": id, "nodes": nodes, "more": met.len() > PART, "cycle": cycle}),
        ))
    }

    /// A shortest way from one part to another, following relationships forward. Empty when there is none.
    pub fn path(&self, from: &str, to: &str) -> Result<Value> {
        self.node(from)?;
        self.node(to)?;
        let (met, _) = self.walk(from, Direction::Out);
        let mut edges = vec![];
        let mut at = to;
        while at != from {
            let Some((_, _, e)) = met.iter().find(|(id, _, _)| *id == at) else {
                edges.clear();
                break;
            };
            edges.push(*e);
            at = &e.from;
        }
        edges.reverse();
        let mut path = vec![];
        if from == to || !edges.is_empty() {
            path.push(self.node(from)?);
            for e in &edges {
                path.push(self.node(&e.to)?);
            }
        }
        Ok(self.with_head(json!({"path": path, "edges": edges})))
    }

    /// What `to` has that this one has not, and the other way round. Each side keeps saying what it was made from.
    pub fn compare(&self, to: &ArchitectureSnapshot) -> Value {
        fn part<T: Serialize>(all: Vec<T>) -> Value {
            json!({"count": all.len(), "first": all.iter().take(PART).collect::<Vec<_>>()})
        }
        let index = |s: &'_ ArchitectureSnapshot| -> BTreeMap<String, InspectionNode> {
            s.nodes.iter().map(|n| (n.id.clone(), n.clone())).collect()
        };
        let (a, b) = (index(self), index(to));
        let missing = |x: &BTreeMap<String, InspectionNode>,
                       y: &BTreeMap<String, InspectionNode>| {
            part(
                x.values()
                    .filter(|n| !y.contains_key(&n.id))
                    .cloned()
                    .collect(),
            )
        };
        let changed = a
            .values()
            .filter_map(|n| {
                b.get(&n.id)
                    .filter(|m| m.detail != n.detail)
                    .map(|m| json!({"id": n.id, "from": n.detail, "to": m.detail}))
            })
            .collect();
        let edges = |x: &ArchitectureSnapshot, y: &ArchitectureSnapshot| {
            let have: BTreeSet<_> = y
                .edges
                .iter()
                .map(|e| (&e.from, e.relation, &e.to, &e.detail))
                .collect();
            part(
                x.edges
                    .iter()
                    .filter(|e| !have.contains(&(&e.from, e.relation, &e.to, &e.detail)))
                    .cloned()
                    .collect::<Vec<_>>(),
            )
        };
        let mut unknown = self.unknown.clone();
        unknown.extend(to.unknown.iter().filter(|u| !self.unknown.contains(u)));
        json!({"from": self.head(), "to": to.head(), "unknown": unknown,
            "nodes": {"added": missing(&b, &a), "removed": missing(&a, &b), "changed": part::<Value>(changed)},
            "edges": {"added": edges(to, self), "removed": edges(self, to)}})
    }
}

/// What a plugin with the capability `inspect` can read for one person.
pub struct Inspection<'a> {
    pub(crate) inner: &'a Inner,
    pub(crate) who: &'a Identity,
    pub(crate) sight: Sight,
}

impl Inspection<'_> {
    pub fn sight(&self) -> Sight {
        self.sight
    }
    fn offered(&self, op: &str) -> bool {
        self.inner.offered(self.who, op)
    }
    /// May this person use a Destination or an Opener with this id?
    fn shown(&self, id: &str) -> bool {
        self.inner.plan.active.values().any(|a| {
            let mut places = a.manifest.destinations.iter().filter(|d| d.id == id);
            let mut openers = a.manifest.openers.iter().filter(|o| o.id == id);
            places.any(|d| {
                std::iter::once(&d.operation)
                    .chain(&d.needs)
                    .all(|op| self.offered(op))
            }) || openers.any(|o| self.offered(&o.operation))
        })
    }
    /// The running composition.
    pub fn snapshot(&self) -> ArchitectureSnapshot {
        let plan = &self.inner.plan;
        let active = plan.active.iter().map(|(id, a)| (id, &a.manifest));
        let mut g = graph(plan, &active.collect());
        if self.sight == Sight::Own {
            g.only(|op| self.offered(op), |id| self.shown(id));
        }
        g.snapshot(About {
            basis: Basis::Running,
            reach: self.sight,
            generation: self.inner.generation.clone(),
            revision: None,
            contract: self.inner.plan.hash.clone(),
            at: self.inner.clock.now(),
            warnings: plan.warnings.clone(),
        })
    }
    /// Who takes part in an Operation, in order, or where a plugin takes part in the work of others.
    pub fn influence(
        &self,
        operation: Option<&str>,
        plugin: Option<&str>,
    ) -> Vec<crate::Contribution> {
        self.inner
            .influence(self.who, self.sight, operation, plugin)
    }
    /// The requests seen lately. Recent activity, not a record: it is bounded and gone at the next start.
    pub fn recent(&self, most: usize) -> Value {
        self.inner.recent(self.who, self.sight, most)
    }
    /// What was seen of one request.
    pub fn trace(&self, request: &str) -> Value {
        self.inner.trace(self.who, self.sight, request)
    }
    /// What the owner declared about an Operation (`operation:…`) or a plugin (`plugin:…`), and whether something of it was left out.
    pub fn declaration(&self, id: &str) -> Option<(String, Value, bool)> {
        let plan = &self.inner.plan;
        let all = self.sight == Sight::Everything;
        let manifest = |id: &str| -> Option<&Manifest> { plan.active.get(id).map(|a| &a.manifest) };
        if let Some(op) = id.strip_prefix("operation:") {
            let owner = plan.ops.get(op).filter(|_| all || self.offered(op))?;
            return Some((owner.clone(), json!(manifest(owner)?.operations[op]), false));
        }
        let m = manifest(id.strip_prefix("plugin:")?)?;
        if all {
            return Some((m.id.clone(), json!(m), false));
        }
        let ops: BTreeMap<_, _> = m
            .operations
            .iter()
            .filter(|(op, _)| self.offered(op))
            .collect();
        let places: Vec<_> = m
            .destinations
            .iter()
            .filter(|d| self.shown(&d.id))
            .collect();
        let openers: Vec<_> = m.openers.iter().filter(|o| self.shown(&o.id)).collect();
        (!ops.is_empty() || !places.is_empty() || !openers.is_empty()).then(|| {
            (m.id.clone(), json!({"id": m.id, "version": m.version, "description": m.description, "operations": ops, "destinations": places, "openers": openers}), true)
        })
    }
}
