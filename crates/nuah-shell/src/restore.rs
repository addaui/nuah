// SPDX-License-Identifier: Apache-2.0
//! Backups, and the proof that one can be put back (doctrine DATA-06, ADMIN-04; ADR 0361, 0363).
//!
//! A backup is every document and change record of the database, in one file with a checksum. A rehearsal reads it into a copy of its own,
//! looks through it and starts this program on it; what it found is kept beside the Profile with its date, and a change that puts stored
//! data at risk needs it for persistent storage. A restore goes into an empty database only.

use crate::edit::ProfileStore;
use crate::ledger::now;
use nuah_adapters::transfer::{export_backup, import_verified, Backup};
use nuah_adapters::{verify, SqliteDb};
use nuah_kernel::rehearsal::{inspect, Finding, Proof};
use nuah_kernel::{Category, Core, Db, Distribution, Error, Problem, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// What nobody should expect from this file.
const NOT_IN_BACKUP: [&str; 4] = [
    "the configuration: keep the Profile and its history too",
    "the key that opens stored secrets: keep its file too, apart from the backup",
    "files a plugin keeps outside the database",
    "what was done at other services",
];
const DAY: u64 = 86_400_000;

/// What the last rehearsal showed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Rehearsal {
    pub at: u64,
    pub backup: Backup,
    /// The program it was tried with.
    pub program: String,
    pub results: Vec<Finding>,
    #[serde(default)]
    pub profile: String,
    #[serde(default)]
    pub outcome: String,
    /// Every required check has affirmative evidence.
    pub passed: bool,
}

fn outcome(results: &[Finding]) -> &'static str {
    if results.iter().any(|f| f.is == Proof::Failed) {
        return "failed";
    }
    if results.iter().any(|f| f.is != Proof::Proved)
        || [
            "file",
            "ownership",
            "documents",
            "references",
            "secrets",
            "start",
        ]
        .iter()
        .any(|name| !results.iter().any(|f| f.of == *name))
    {
        return "incomplete";
    }
    "verified"
}
fn fresh(taken: u64, tried: u64, current: u64, within: Option<u32>) -> bool {
    taken > 0
        && taken <= tried
        && tried <= current
        && within.is_none_or(|days| current - taken <= u64::from(days) * DAY)
}

fn file_error(what: &str, path: &Path, e: std::io::Error) -> Error {
    Error::invalid("file", &format!("cannot {what} {}: {e}", path.display()))
}
fn open(path: &Path) -> Result<BufReader<std::fs::File>> {
    std::fs::File::open(path)
        .map(BufReader::new)
        .map_err(|e| file_error("read", path, e))
}
fn first(problems: Vec<Problem>) -> Error {
    Error::internal(
        problems
            .into_iter()
            .map(|p| p.message)
            .collect::<Vec<_>>()
            .join("; "),
    )
}

/// A place for the copy that is gone when the rehearsal ends, however it ends.
struct Copy(PathBuf);
impl Drop for Copy {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl ProfileStore {
    fn chosen(&self) -> Result<Distribution> {
        self.stored()
            .map_err(Error::internal)?
            .map(|p| self.dist(p))
            .ok_or_else(|| Error::not_found("the Profile"))
    }

    /// Write everything the database holds to a new file that only its owner can read. The instance may be running, if its database lets
    /// a second program read.
    pub fn back_up(&self, to: &Path) -> Result<Value> {
        let _lock = self.lock_profile().map_err(Error::internal)?;
        let profile = self.base().map_err(Error::internal)?;
        let db = Core::database(&self.chosen()?).map_err(first)?;
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        let file = o.open(to).map_err(|e| file_error("create", to, e))?;
        let done = (|| {
            let mut out = BufWriter::new(file);
            let n = export_backup(&*db, &mut out)?;
            if n.docs == 0 {
                return Err(Error::invalid("database", "the database is empty; one kept in memory can only be read by the program that runs"));
            }
            out.flush()
                .and_then(|_| out.get_ref().sync_all())
                .map_err(|e| file_error("write", to, e))?;
            // read back from the disk, not from what was meant to be written
            let verified = verify(&mut open(to)?)?;
            if verified != n {
                return Err(Error::invalid(
                    "backup",
                    "the file differs from the source snapshot",
                ));
            }
            self.ledger
                .record_backup(&verified.sha256, &profile)
                .map_err(Error::internal)?;
            Ok(verified)
        })();
        match done {
            Ok(b) => Ok(
                json!({"format": 1, "file": to, "backup": b, "not_in_backup": NOT_IN_BACKUP,
                "next": "It is only known to be whole. Try it out with `rehearse`."}),
            ),
            Err(e) => {
                let _ = std::fs::remove_file(to);
                Err(e)
            }
        }
    }

    /// Read a file into a copy and look at it, without the instance's database being opened.
    fn try_out(&self, from: &Path) -> Result<(Backup, Vec<Finding>)> {
        let backup = verify(&mut open(from)?)?;
        let place = Copy(self.ledger.place_for_a_copy().map_err(Error::internal)?);
        let path = place.0.join("copy.db");
        let copy: Arc<dyn Db> = Arc::new(SqliteDb::open(&path.to_string_lossy())?);
        import_verified(&*copy, &mut open(from)?, &backup)?;
        let mut results = vec![Finding::new(
            "file",
            Proof::Proved,
            "The file is whole and unchanged.",
        )];
        results.extend(inspect(&*copy)?);
        match Core::rehearse(&self.chosen()?, copy) {
            Ok(core) => {
                results.push(core.stored_secrets()?);
                results.push(Finding::new("start", Proof::Proved, "This program starts on it, with the configuration as it is now. No service was started and nothing outside was called."));
            }
            Err(problems) => {
                // what the copy's database cannot do says nothing about the backup
                let is = match problems.iter().all(|p| p.code == "unsupported") {
                    true => Proof::NotTested,
                    false => Proof::Failed,
                };
                results.push(Finding::new(
                    "secrets",
                    Proof::NotTested,
                    "The program did not start on the copy.",
                ));
                results.push(Finding::new("start", is, first(problems).message));
            }
        }
        Ok((backup, results))
    }

    /// Try a backup out and remember what came of it.
    pub fn rehearse_restore(&self, from: &Path) -> Result<Value> {
        let _lock = self.lock_profile().map_err(Error::internal)?;
        let (backup, results) = self.try_out(from)?;
        let status = outcome(&results);
        let r = Rehearsal {
            at: now(),
            profile: self.base().map_err(Error::internal)?,
            backup,
            program: self.program_now(),
            outcome: status.into(),
            passed: status == "verified",
            results,
        };
        self.ledger.keep_rehearsal(&r).map_err(Error::internal)?;
        let mut v = json!(r);
        v["format"] = json!(1);
        v["not_in_backup"] = json!(NOT_IN_BACKUP);
        Ok(v)
    }

    /// Put a backup into the instance's database, which must be empty. It is tried out first, in the same call; `incomplete` goes on when
    /// something in it is missing or does not fit, never when the file itself is damaged.
    pub fn restore_from(&self, from: &Path, yes: bool, incomplete: bool) -> Result<Value> {
        let _lock = self.lock_profile().map_err(Error::internal)?;
        let (backup, results) = self.try_out(from)?;
        let failed: Vec<&str> = results
            .iter()
            .filter(|f| f.is != Proof::Proved)
            .map(|f| f.why.as_str())
            .collect();
        if outcome(&results) != "verified" && !incomplete {
            return Err(Error::reason(
                Category::Conflict,
                "restore.incomplete",
                &format!("Nothing was restored. {} If this is all there is, run it again with --incomplete.", failed.join(" ")),
            ));
        }
        let mut said = json!({"format": 1, "outcome":outcome(&results), "backup": backup, "results": results, "not_in_backup": NOT_IN_BACKUP,
            "comes_back": "Everything is as it was when the backup was taken: accounts, rights and keys taken away since then work again, and what was deleted since is back. Look through them before people sign in."});
        if !yes {
            said["needs_approval"] = json!(true);
            said["how"] = json!("stop the instance, look at this, then run it again with --yes");
            return Ok(said);
        }
        let db = Core::database(&self.chosen()?).map_err(first)?;
        import_verified(&*db, &mut open(from)?, &backup)?;
        said["identical"] = json!(true);
        said["restored"] = json!(backup);
        Ok(said)
    }

    /// The last rehearsal, and whether it still says something: it passed, with this program, using the most recent local backup, itself no older than `within` days.
    pub(crate) fn rehearsal(&self, within: Option<u32>) -> (Option<Rehearsal>, bool) {
        let r = self.ledger.rehearsal().ok().flatten();
        let good = r.as_ref().is_some_and(|r| {
            r.passed
                && r.outcome == "verified"
                && outcome(&r.results) == "verified"
                && !r.profile.is_empty()
                && self
                    .ledger
                    .digest_of(
                        &std::fs::read_to_string(&self.path).unwrap_or_default(),
                        false,
                    )
                    .ok()
                    .as_ref()
                    == Some(&r.profile)
                && self
                    .ledger
                    .backup_source()
                    .ok()
                    .flatten()
                    .is_some_and(|(sha, profile)| sha == r.backup.sha256 && profile == r.profile)
                && r.program == self.program_now()
                && fresh(r.backup.taken_at, r.at, now(), within)
        });
        (r, good)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn incomplete_evidence_never_becomes_verified() {
        let mut findings: Vec<_> = [
            "file",
            "ownership",
            "documents",
            "references",
            "secrets",
            "start",
        ]
        .iter()
        .map(|key| Finding::new(key, Proof::Proved, "ok"))
        .collect();
        assert_eq!(outcome(&findings), "verified");
        findings[3].is = Proof::NotTested;
        assert_eq!(outcome(&findings), "incomplete");
        findings[3].is = Proof::Failed;
        assert_eq!(outcome(&findings), "failed");
        findings.remove(3);
        assert_eq!(outcome(&findings), "incomplete");
    }
    #[test]
    fn rehearsing_today_does_not_refresh_old_data() {
        assert!(!fresh(1, DAY + 2, DAY + 2, Some(1)));
        assert!(fresh(2, DAY, DAY + 2, Some(1)));
        assert!(!fresh(4, 3, 3, None));
        assert!(!fresh(1, 3, 2, None));
    }
}
