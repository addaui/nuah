// SPDX-License-Identifier: Apache-2.0
//! What a Host promises beyond the baseline (doctrine RUNTIME-01, ADR 0284). Every Host keeps identity, declared contracts, bindings,
//! validated calls, authority, errors and context. The rest is named, with a version, so a plugin that needs what a Host does not have is
//! refused before it starts and not when the first call goes wrong.

use crate::manifest::{Manifest, OpKind, Runtime};
use std::collections::BTreeSet;

pub const TRANSACTIONS: &str = "transactions@1";
pub const DURABLE_DELIVERY: &str = "durable_delivery@1";
pub const MANAGED_STORAGE: &str = "managed_storage@1";
pub const ISOLATION: &str = "isolation@1";
pub const FACES: &str = "faces@1";
pub const MANAGED_INSTALLATION: &str = "managed_installation@1";

/// What this Core offers. Isolation is checked again for each plugin before it starts, because it depends on the computer. It installs
/// nothing by itself: the operator prepares packages with a command, and no plugin can ask for one. So it does not offer that.
pub const OFFERED: [&str; 5] = [
    DURABLE_DELIVERY,
    FACES,
    ISOLATION,
    MANAGED_STORAGE,
    TRANSACTIONS,
];

impl Manifest {
    /// What this plugin needs from its Host: what it says, and what follows from what it declares.
    pub fn guarantees(&self) -> BTreeSet<String> {
        let mut out: BTreeSet<String> = self.requires.guarantees.iter().cloned().collect();
        let mut needs = |g: &str, is: bool| {
            if is {
                out.insert(g.into());
            }
        };
        needs(
            TRANSACTIONS,
            self.operations.values().any(|o| o.kind == OpKind::Command),
        );
        needs(DURABLE_DELIVERY, !self.listeners.is_empty());
        needs(MANAGED_STORAGE, !self.data.collections.is_empty());
        needs(ISOLATION, self.runtime == Runtime::Worker);
        needs(FACES, self.face.is_some() || !self.browser.is_empty());
        out
    }
    /// Those of them this Core cannot give this plugin. It is refused before anything of it runs.
    pub fn unsupported(&self) -> Vec<String> {
        self.guarantees()
            .into_iter()
            .filter(|g| {
                !OFFERED.contains(&g.as_str())
                    || (g == ISOLATION && self.runtime != Runtime::Worker)
            })
            .collect()
    }
}
