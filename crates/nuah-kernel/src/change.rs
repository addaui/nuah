// SPDX-License-Identifier: Apache-2.0
//! The rules by which an instance lets itself be changed (doctrine PLAN-04, ADR 0361), and a Profile as anyone may see it. What a change
//! would do is worked out by the Host, from [`crate::resolver::resolve_inert`].

use crate::resolver::{DescriptorCatalog, Profile};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// How this instance lets itself be changed. Part of the Profile, so changing it is a change like any other, under the policy it replaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChangePolicy {
    pub approval: Approval,
    /// How often in a row the Host may go back to the last revision that worked, by itself, when a change does not start. 0: never.
    pub recovery_attempts: u32,
    /// How long a changed instance has to become ready before that counts as not starting.
    pub ready_within_secs: u32,
    /// Which new versions of the program start without a review.
    pub releases: crate::lock::Releases,
    /// Maximum age of the verified backup itself in days. The standard Host defaults
    /// to one day for existing persistent databases and exempts volatile databases.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rehearsed_within_days: Option<u32>,
    /// The digest of the cases somebody reviewed. A change needs a simulation that ran exactly those on it, and held. Left out: a simulation
    /// is shown when there is one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub simulated_with: Option<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Approval {
    /// The person who made the plan may approve it.
    #[default]
    AnyAdministrator,
    /// Somebody else must.
    AnotherPerson,
}

impl Default for ChangePolicy {
    fn default() -> Self {
        ChangePolicy {
            approval: Approval::default(),
            recovery_attempts: 1,
            ready_within_secs: 30,
            releases: Default::default(),
            rehearsed_within_days: None,
            simulated_with: None,
        }
    }
}

impl ChangePolicy {
    pub(crate) fn is_default(&self) -> bool {
        *self == ChangePolicy::default()
    }
}

/// One plugin's settings as anyone may see them.
pub fn redacted(catalog: &DescriptorCatalog, plugin: &str, v: &Value) -> Value {
    match catalog.manifests.iter().find(|m| m.id == plugin) {
        Some(m) => crate::setup::redact(v, &m.settings_schema),
        // nothing says which of an unknown plugin's settings are secret
        None => Value::Object(
            v.as_object()
                .into_iter()
                .flatten()
                .map(|(k, _)| (k.clone(), crate::setup::marker()))
                .collect::<Map<_, _>>(),
        ),
    }
}

/// The Profile as anyone may see it: every secret value, and every setting of a plugin nobody knows, hidden.
pub fn shown(catalog: &DescriptorCatalog, p: &Profile) -> Value {
    let mut p = p.clone();
    for (id, v) in p.settings.iter_mut() {
        *v = redacted(catalog, id, v);
    }
    serde_json::to_value(p).unwrap_or_default()
}
