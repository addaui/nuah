// SPDX-License-Identifier: Apache-2.0
//! The lock (doctrine PLAN-01, ADR 0220, 0221, 0295): exactly which plugins an instance was reviewed with, who publishes them and who does
//! the work of each Port and import. It holds data only: no setting, no secret, no grant, no approval. The same lock on two instances with
//! different grants authorizes different things. A plugin switched off stays in the lock, so nobody else can take its name meanwhile.

use crate::manifest::Manifest;
use crate::resolver::{problem, resolve_inert, DescriptorCatalog, Problem, Profile};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const LOCK_VERSION: u32 = 1;

/// Where a plugin comes from, as the program that contains it states it. Never taken from the plugin's own word alone.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    pub publisher: String,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LockedPlugin {
    pub version: String,
    pub publisher: String,
    pub source: String,
    /// The digest of its whole Manifest.
    pub declaration: String,
    /// The digest of its files, for a plugin that is files and not part of the program.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
    /// The Contracts it keeps, with their versions.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub contracts: BTreeMap<String, String>,
}

/// The program the plugins are compiled into. What it does not know about itself is absent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LockedProgram {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// The digest of the program file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lock {
    pub lock: u32,
    pub program: LockedProgram,
    pub contract: String,
    pub plugins: BTreeMap<String, LockedPlugin>,
    /// Port -> the plugin that fills it.
    pub ports: BTreeMap<String, String>,
    /// Plugin -> alias -> its providers, the one for new work first.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub imports: BTreeMap<String, BTreeMap<String, Vec<String>>>,
}

/// Which new versions of the program may start without a person looking at the change first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Releases {
    /// A higher version from the same publisher and source, which the operator installed. The same version with other content is refused.
    #[default]
    Newer,
    /// None: every difference is reviewed.
    Reviewed,
    /// Any content under the same publisher and source: for developing a plugin.
    Any,
}

/// The program as it is now: its plugins' declarations, and where each comes from.
pub struct Installed<'a> {
    pub catalog: &'a DescriptorCatalog,
    pub origins: BTreeMap<String, Origin>,
    pub program: LockedProgram,
}

pub(crate) fn sha256(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

/// The digest of what a reader gives, piece by piece.
pub fn digest_read(from: &mut dyn std::io::Read) -> std::io::Result<String> {
    let (mut h, mut buf) = (Sha256::new(), vec![0u8; 1 << 16]);
    loop {
        match from.read(&mut buf)? {
            0 => return Ok(format!("sha256:{:x}", h.finalize())),
            n => h.update(&buf[..n]),
        }
    }
}

/// The digest of a JSON value, whatever the order its keys were written in.
pub fn digest(v: &impl Serialize) -> String {
    fn sorted(v: serde_json::Value) -> serde_json::Value {
        use serde_json::Value;
        match v {
            Value::Object(o) => {
                let m: BTreeMap<String, Value> =
                    o.into_iter().map(|(k, v)| (k, sorted(v))).collect();
                Value::Object(m.into_iter().collect())
            }
            Value::Array(a) => Value::Array(a.into_iter().map(sorted).collect()),
            v => v,
        }
    }
    sha256(
        sorted(serde_json::to_value(v).unwrap_or_default())
            .to_string()
            .as_bytes(),
    )
}

impl Installed<'_> {
    fn locked(&self, m: &Manifest) -> LockedPlugin {
        let origin = self.origins.get(&m.id).cloned().unwrap_or_default();
        LockedPlugin {
            version: m.version.clone(),
            publisher: origin.publisher,
            source: origin.source,
            declaration: digest(m),
            artifact: m.artifact.clone(),
            contracts: m
                .implements
                .iter()
                .map(|i| (i.contract.clone(), i.version.clone()))
                .collect(),
        }
    }

    /// The lock for this Profile: every plugin it names, on or off, and those the earlier lock knew.
    pub fn lock(&self, profile: &Profile, before: Option<&Lock>) -> Lock {
        let r = resolve_inert(self.catalog, profile);
        let named: BTreeSet<&String> = profile
            .enabled
            .iter()
            .chain(profile.settings.keys())
            .chain(profile.grants.keys())
            .chain(before.iter().flat_map(|l| l.plugins.keys()))
            .collect();
        let mut plugins: BTreeMap<String, LockedPlugin> =
            before.map(|l| l.plugins.clone()).unwrap_or_default();
        for m in self
            .catalog
            .manifests
            .iter()
            .filter(|m| named.contains(&m.id))
        {
            plugins.insert(m.id.clone(), self.locked(m));
        }
        Lock {
            lock: LOCK_VERSION,
            program: self.program.clone(),
            contract: r.contract,
            plugins,
            ports: r.ports,
            imports: r
                .imports
                .into_iter()
                .map(|(p, a)| {
                    (
                        p,
                        a.into_iter()
                            .map(|(a, b)| (a, b.providers.into_iter().map(|p| p.plugin).collect()))
                            .collect(),
                    )
                })
                .collect(),
        }
    }

    /// What is installed now that the lock was not made with. Problems stop the start; notes are differences the rule for releases accepts.
    pub fn check(&self, lock: &Lock, releases: Releases) -> (Vec<Problem>, Vec<String>) {
        let (mut problems, mut notes) = (vec![], vec![]);
        if lock.lock != LOCK_VERSION {
            problems.push(problem(
                "bad_lock",
                &[],
                format!(
                    "the lock has format {}, and this version reads format {LOCK_VERSION}",
                    lock.lock
                ),
            ));
            return (problems, notes);
        }
        let newer =
            |old: &str, new: &str| match (semver::Version::parse(old), semver::Version::parse(new))
            {
                (Ok(o), Ok(n)) => n > o,
                _ => false,
            };
        for m in &self.catalog.manifests {
            let Some(was) = lock.plugins.get(&m.id) else {
                continue;
            };
            let now = self.locked(m);
            // who stands behind a name is never settled by a version rule
            if was.publisher != now.publisher || was.source != now.source {
                let mut p = problem(
                    "publisher_changed",
                    &[&m.id],
                    format!("{} was reviewed as published by {:?} from {:?}, and this one is by {:?} from {:?}. A plugin moves to another publisher only when a person approves it.", m.id, was.publisher, was.source, now.publisher, now.source),
                );
                p.details = json!({"locked": was, "installed": now});
                problems.push(p);
                continue;
            }
            if was == &now {
                continue;
            }
            let accepted = match releases {
                Releases::Any => true,
                // a package did not come with the program the operator installed: somebody looks at each one
                Releases::Newer => {
                    now.artifact.is_none()
                        && was.artifact.is_none()
                        && newer(&was.version, &now.version)
                }
                Releases::Reviewed => false,
            };
            if accepted {
                notes.push(if was.version == now.version {
                    format!("{} {} has changed", m.id, now.version)
                } else {
                    format!("{} is now {} (was {})", m.id, now.version, was.version)
                });
                continue;
            }
            let mut p = problem(
                "artifact_changed",
                &[&m.id],
                if was.version == now.version {
                    format!(
                        "{} says it is still version {}, but it is not the one that was reviewed",
                        m.id, was.version
                    )
                } else {
                    format!(
                        "{} is version {}, and version {} was reviewed",
                        m.id, now.version, was.version
                    )
                },
            );
            p.details = json!({"locked": was, "installed": now});
            problems.push(p);
        }
        let (was, now) = (&lock.program, &self.program);
        if was != now {
            let same =
                was.name == now.name && was.version == now.version && was.commit == now.commit;
            let up = match (&was.version, &now.version) {
                (Some(o), Some(n)) => newer(o, n),
                // a lock made before the program knew its own version
                (None, _) => true,
                _ => false,
            };
            let accepted = match releases {
                Releases::Any => true,
                // the same commit built again has another digest; what it was built from is the same
                Releases::Newer => up || (same && was.commit.is_some()),
                Releases::Reviewed => false,
            };
            if accepted {
                notes.push(format!(
                    "the program is now {} {}",
                    now.name,
                    now.version.as_deref().unwrap_or("(no version)")
                ));
            } else {
                let mut p = problem(
                    "program_changed",
                    &[],
                    format!(
                        "this is not the program that was reviewed: {} {} is locked",
                        was.name,
                        was.version.as_deref().unwrap_or("(no version)")
                    ),
                );
                p.details = json!({"locked": was, "installed": now});
                problems.push(p);
            }
        }
        (problems, notes)
    }
}
