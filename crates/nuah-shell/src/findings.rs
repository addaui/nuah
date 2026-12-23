// SPDX-License-Identifier: Apache-2.0
//! What a database that was read back from a backup proves (doctrine ADMIN-04; ADR 0361, 0363). Each thing is said apart: that the program
//! starts on it proves nothing about what people had in it, and what could not be checked is never called good. The kernel looks and
//! counts; the words and the verdicts are here.

use nuah_kernel::rehearsal::{Stored, StoredSecrets};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Proof {
    Proved,
    Failed,
    NotTested,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finding {
    /// `file`, `ownership`, `documents`, `references`, `secrets` or `start`.
    pub of: String,
    pub is: Proof,
    pub why: String,
}
impl Finding {
    pub fn new(of: &str, is: Proof, why: impl Into<String>) -> Self {
        Finding {
            of: of.into(),
            is,
            why: why.into(),
        }
    }
}

/// `3 in a.b, 1 in c.d`.
fn told(counts: &BTreeMap<String, u64>) -> String {
    counts
        .iter()
        .map(|(c, n)| format!("{n} in {c}"))
        .collect::<Vec<_>>()
        .join(", ")
}
fn listed(names: &BTreeSet<String>) -> String {
    names.iter().cloned().collect::<Vec<_>>().join(", ")
}

/// What everything stored shows.
pub fn of_stored(s: &Stored) -> Vec<Finding> {
    let ownership = match s.stray.is_empty() {
        true => Finding::new(
            "ownership",
            Proof::Proved,
            "Every document belongs to the plugin that keeps its collection.",
        ),
        false => Finding::new(
            "ownership",
            Proof::Failed,
            format!(
                "Documents whose collection is not recorded as their plugin's: {}.",
                told(&s.stray)
            ),
        ),
    };
    let first = s
        .first_misfit
        .as_ref()
        .map(|(c, why)| format!(" (first: {c}: {why})"))
        .unwrap_or_default();
    let documents = if !s.misfit.is_empty() {
        Finding::new(
            "documents",
            Proof::Failed,
            format!(
                "Documents that do not fit the schema they were stored under: {}{first}.",
                told(&s.misfit)
            ),
        )
    } else if !s.half_done.is_empty() {
        Finding::new(
            "documents",
            Proof::NotTested,
            format!(
                "The backup was taken in the middle of bringing the data of {} up to date.",
                listed(&s.half_done)
            ),
        )
    } else if !s.unread.is_empty() {
        Finding::new(
            "documents",
            Proof::NotTested,
            format!("No schema is stored for {}.", listed(&s.unread)),
        )
    } else {
        Finding::new(
            "documents",
            Proof::Proved,
            format!(
                "All {} documents fit the schema they were stored under.",
                s.documents
            ),
        )
    };
    let references = if !s.missing.is_empty() || !s.lost_sources.is_empty() {
        let mut parts = vec![];
        if !s.missing.is_empty() {
            parts.push(format!(
                "Documents that others need are missing: {}.",
                told(&s.missing)
            ));
        }
        if !s.lost_sources.is_empty() {
            parts.push(format!(
                "Documents that pointed at others are missing: {}.",
                told(&s.lost_sources)
            ));
        }
        Finding::new("references", Proof::Failed, parts.join(" "))
    } else if !s.unstated.is_empty() {
        Finding::new("references", Proof::NotTested, format!("Nothing recorded is missing, but it was never stated that all references are declared for {}.", listed(&s.unstated)))
    } else {
        Finding::new(
            "references",
            Proof::Proved,
            "Everything a document needs is there.",
        )
    };
    vec![ownership, documents, references]
}

/// Can the secrets that people stored be opened with the key this instance has now?
pub fn of_secrets(s: StoredSecrets) -> Finding {
    match (s.all, s.shut) {
        (0, _) => Finding::new("secrets", Proof::Proved, "Nobody has stored a secret."),
        (n, 0) => Finding::new("secrets", Proof::Proved, format!("All {n} stored secrets open with the key this instance has now. The key is not in the backup: keep it too.")),
        (n, s) => Finding::new("secrets", Proof::Failed, format!("{s} of {n} stored secrets do not open with the key this instance has now. People would have to give them again.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(c: &str) -> BTreeMap<String, u64> {
        BTreeMap::from([(c.to_string(), 2)])
    }
    fn said(s: Stored) -> Vec<(Proof, String)> {
        of_stored(&s).into_iter().map(|f| (f.is, f.why)).collect()
    }

    #[test]
    fn what_was_not_checked_is_never_called_good_and_what_failed_comes_first() {
        use Proof::*;
        let good = said(Stored::default());
        assert!(good.iter().all(|(is, _)| *is == Proved), "{good:?}");
        let names = || BTreeSet::from(["@a/x".to_string()]);
        let unsure = said(Stored {
            half_done: names(),
            unread: names(),
            unstated: names(),
            ..Default::default()
        });
        assert_eq!(
            [unsure[0].0, unsure[1].0, unsure[2].0],
            [Proved, NotTested, NotTested]
        );
        assert!(unsure[1].1.contains("in the middle"), "{unsure:?}");
        let bad = said(Stored {
            stray: one("a.b"),
            misfit: one("c.d"),
            first_misfit: Some(("c.d".into(), "text: expected string".into())),
            half_done: names(),
            missing: one("e.f"),
            lost_sources: one("g.h"),
            unstated: names(),
            ..Default::default()
        });
        assert_eq!([bad[0].0, bad[1].0, bad[2].0], [Failed; 3]);
        assert!(bad[0].1.ends_with("plugin's: 2 in a.b."), "{bad:?}");
        assert!(
            bad[1]
                .1
                .ends_with("2 in c.d (first: c.d: text: expected string)."),
            "{bad:?}"
        );
        assert!(
            bad[2].1.contains("2 in e.f") && bad[2].1.contains("2 in g.h"),
            "{bad:?}"
        );
    }

    #[test]
    fn a_secret_that_does_not_open_is_a_failure() {
        let is = |all, shut| of_secrets(StoredSecrets { all, shut }).is;
        assert_eq!(
            [is(0, 0), is(3, 0), is(3, 1)],
            [Proof::Proved, Proof::Proved, Proof::Failed]
        );
    }
}
