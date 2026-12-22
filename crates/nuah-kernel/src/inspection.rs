// SPDX-License-Identifier: Apache-2.0
//! Payload-free inspection of one running composition. A projection must authorize its inspection Operation.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::{core::Inner, manifest::Stage, ports::Identity};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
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
        }
    }

    fn id(self, name: &str) -> String {
        format!("{}:{name}", self.prefix())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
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
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    Declared,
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

#[derive(Debug, Clone, Serialize)]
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
    pub generation: String,
    pub contract: String,
    pub at: i64,
    pub complete_within_scope: bool,
    pub unknown: Vec<&'static str>,
    pub nodes: Vec<InspectionNode>,
    pub edges: Vec<InspectionEdge>,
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

impl Inner {
    pub(crate) fn architecture(&self, who: &Identity) -> ArchitectureSnapshot {
        use Evidence::{Declared, Resolved};
        use NodeKind::*;
        use Relation::*;
        let mut graph = Graph::default();
        // Compute which operations are visible before forming or counting any relationships.
        for (name, owner) in &self.plan.ops {
            let decl = &self.plan.active[owner].manifest.operations[name];
            let permission = decl.permission.as_deref();
            let role_allowed =
                permission.is_none_or(|p| self.policy.allows(who, p, None, &self.plan.table));
            let key_allowed = who
                .limits
                .as_ref()
                .and_then(|l| l["permissions"].as_array())
                .is_none_or(|allowed| {
                    permission.is_none_or(|p| allowed.iter().any(|entry| entry.as_str() == Some(p)))
                });
            if !role_allowed || !key_allowed {
                continue;
            }
            let operation = graph.node(Operation, name, Some(format!("{:?}", decl.kind)));
            graph.edge(&Plugin.id(owner), operation.clone(), Owns, Resolved, None);
            if let Some(name) = permission {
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

        for (id, plugin) in &self.plan.active {
            let manifest = &plugin.manifest;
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
                for event in self.plan.events.keys().filter(|event| {
                    listener.on.iter().any(|pattern| {
                        pattern == "*"
                            || pattern == *event
                            || pattern
                                .strip_suffix(".*")
                                .is_some_and(|prefix| event.starts_with(&format!("{prefix}.")))
                    })
                }) {
                    graph.edge(&target, Event.id(event), ListensTo, Declared, None);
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
                if self
                    .plan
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
            for port in crate::implied_ports(manifest) {
                let port = graph.node(Port, port, None);
                graph.edge(&owner, port, Requires, Declared, None);
            }
            if let Some(face) = &manifest.face {
                let face = graph.node(Face, face, None);
                graph.edge(&owner, face, Projects, Declared, None);
            }
            // what a Hook was granted is told by its own Intercepts edges
            let grants = self.plan.grants.get(id).into_iter().flatten();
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
        for hook in &self.plan.hooks {
            let matches: Vec<_> = self
                .plan
                .ops
                .keys()
                .filter(|op| {
                    hook.matches(op)
                        && graph.nodes.contains_key(&Operation.id(op))
                        && (hook.stage == Stage::Before
                            || self
                                .op_decl(op)
                                .is_some_and(|d| d.kind != crate::OpKind::Outbound))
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
        for (port, providers) in self
            .plan
            .ports
            .iter()
            .map(|(name, plugin)| (name, std::slice::from_ref(plugin)))
            .chain(
                self.plan
                    .many
                    .iter()
                    .map(|(name, plugins)| (name, plugins.as_slice())),
            )
        {
            let port = graph.node(Port, port, None);
            for provider in providers {
                graph.edge(&Plugin.id(provider), port.clone(), Fills, Resolved, None);
            }
        }

        const NODE_LIMIT: usize = 800;
        const EDGE_LIMIT: usize = 2400;
        let complete_nodes = graph.nodes.len() <= NODE_LIMIT;
        let nodes: BTreeMap<_, _> = graph.nodes.into_iter().take(NODE_LIMIT).collect();
        graph
            .edges
            .retain(|e| nodes.contains_key(&e.from) && nodes.contains_key(&e.to));
        graph.edges.sort_by(|a, b| {
            (&a.from, a.relation, &a.to, a.source, &a.detail)
                .cmp(&(&b.from, b.relation, &b.to, b.source, &b.detail))
        });
        graph.edges.dedup_by(|a, b| {
            a.from == b.from
                && a.to == b.to
                && a.relation == b.relation
                && a.source == b.source
                && a.detail == b.detail
        });
        let complete = complete_nodes && graph.edges.len() <= EDGE_LIMIT;
        ArchitectureSnapshot {
            version: 1,
            generation: self.generation.clone(),
            contract: self.plan.hash.clone(),
            at: self.clock.now(),
            complete_within_scope: complete,
            unknown: vec![
                "durable_resource_references",
                "external_artifact_verification",
                "unrecorded_execution",
            ],
            nodes: nodes.into_values().collect(),
            edges: graph.edges.into_iter().take(EDGE_LIMIT).collect(),
        }
    }
}
