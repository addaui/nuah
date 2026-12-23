// SPDX-License-Identifier: Apache-2.0
//! Backups, and the proof that one can be put back (doctrine DATA-06, ADMIN-04; ADR 0361, 0363).
//!
//! A backup is every document and change record of the database, in one file with a checksum. A rehearsal reads it into a copy of its own,
//! looks through it and starts this program on it; what it found is kept beside the Profile with its date, and a change that puts stored
//! data at risk needs it for persistent storage. A restore goes into an empty database only.

use crate::edit::ProfileStore;
use crate::findings::{of_secrets, of_stored, Finding, Proof};
use crate::ledger::now;
use crate::settings::{read, with_settings};
use nuah_adapters::transfer::{export_backup, import_verified, Backup};
use nuah_adapters::{verify, SqliteDb};
use nuah_kernel::rehearsal::{dataset, inspect};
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

/// Where a backup came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Source {
    pub sha256: String,
    pub profile: String,
    /// The name of the database it was taken from.
    pub dataset: Option<String>,
}

/// What has to be there still for a rehearsal to count: the file it read, and the key it opened secrets with.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ground {
    pub sha256: String,
    pub place: PathBuf,
    /// Size and time of change. The content is read again by a restore, not every time somebody looks.
    pub seen: (u64, u128),
    pub key: Option<String>,
}
fn seen(place: &Path) -> std::io::Result<(u64, u128)> {
    let m = std::fs::metadata(place)?;
    let changed = m
        .modified()?
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    Ok((m.len(), changed))
}

/// Why the last rehearsal proves nothing for a change made now. What was never shown is told apart from what was shown to fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Lacking {
    NotTried,
    Incomplete,
    Failed,
    AnotherConfiguration,
    AnotherProgram,
    AnotherBackup,
    AnotherDatabase,
    TooOld,
    NotAvailable,
    KeyNotAvailable,
}
impl Lacking {
    pub fn why(self) -> &'static str {
        match self {
            Lacking::NotTried => "No backup was tried out yet.",
            Lacking::Incomplete => "Not everything could be checked when the backup was tried out.",
            Lacking::Failed => "The backup that was tried out did not pass.",
            Lacking::AnotherConfiguration => {
                "The configuration changed since the backup was tried out."
            }
            Lacking::AnotherProgram => {
                "The backup was tried out with another version of the program."
            }
            Lacking::AnotherBackup => {
                "The backup that was tried out is not the last one made here."
            }
            Lacking::AnotherDatabase => {
                "The backup was taken from another database than the one this instance runs on."
            }
            Lacking::TooOld => "The backup is too old.",
            Lacking::NotAvailable => {
                "The backup that was tried out is no longer where it was, or was changed."
            }
            Lacking::KeyNotAvailable => {
                "The key that opened the stored secrets is no longer there."
            }
        }
    }
}

/// A rehearsal as anybody who may look sees it.
pub(crate) fn shown(r: &Rehearsal, lacking: Option<Lacking>) -> Value {
    json!({"at": r.at, "taken_at": r.backup.taken_at, "up_to": r.backup.up_to, "outcome": r.outcome, "passed": r.passed, "results": r.results,
        "still_holds": lacking.is_none(), "lacking": lacking, "why": lacking.map(Lacking::why), "not_in_backup": NOT_IN_BACKUP})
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
        let db = with_settings(self.chosen()?, Core::database).map_err(first)?;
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
                .record_backup(&Source {
                    sha256: verified.sha256.clone(),
                    profile: profile.clone(),
                    dataset: dataset(&*db)?,
                })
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
    fn try_out(&self, from: &Path) -> Result<(Backup, Vec<Finding>, Option<String>)> {
        let mut key = None;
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
        results.extend(of_stored(&inspect(&*copy)?));
        match with_settings(self.chosen()?, |d| Core::rehearse(d, copy)) {
            Ok(core) => {
                let secrets = of_secrets(core.stored_secrets()?);
                if secrets.is == Proof::Proved && core.has_stored_secrets()? {
                    key = core.sealed_mark()?;
                }
                results.push(secrets);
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
        Ok((backup, results, key))
    }

    /// Try a backup out and remember what came of it.
    pub fn rehearse_restore(&self, from: &Path) -> Result<Value> {
        let _lock = self.lock_profile().map_err(Error::internal)?;
        // looked at first, so that a file changed while it is read does not count
        let place = from
            .canonicalize()
            .map_err(|e| file_error("read", from, e))?;
        let was = seen(&place).map_err(|e| file_error("read", from, e))?;
        let (backup, results, key) = self.try_out(from)?;
        let ground = Ground {
            sha256: backup.sha256.clone(),
            place,
            seen: was,
            key,
        };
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
        self.ledger.keep_ground(&ground).map_err(Error::internal)?;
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
        let (backup, results, _) = self.try_out(from)?;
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
        let db = with_settings(self.chosen()?, Core::database).map_err(first)?;
        // a database may write a number in another way than the one the backup came from; the values are the same
        said["identical"] = json!(import_verified(&*db, &mut open(from)?, &backup)?.identical);
        said["restored"] = json!(backup);
        Ok(said)
    }

    /// The last rehearsal, and why it proves nothing for a change made now, if so. It has to have passed, with this program and
    /// configuration, on the last backup made here, itself no older than `within` days, and what it read has to be there still.
    pub(crate) fn rehearsal(&self, within: Option<u32>) -> (Option<Rehearsal>, Option<Lacking>) {
        let r = self.ledger.rehearsal().ok().flatten();
        let lacking = match &r {
            None => Some(Lacking::NotTried),
            Some(r) => self.lacking(r, within),
        };
        (r, lacking)
    }
    fn lacking(&self, r: &Rehearsal, within: Option<u32>) -> Option<Lacking> {
        match outcome(&r.results) {
            "failed" => return Some(Lacking::Failed),
            "verified" if r.passed && r.outcome == "verified" => {}
            _ => return Some(Lacking::Incomplete),
        }
        let text = std::fs::read_to_string(&self.path).unwrap_or_default();
        if r.profile.is_empty()
            || self.ledger.digest_of(&text, false).ok().as_ref() != Some(&r.profile)
        {
            return Some(Lacking::AnotherConfiguration);
        }
        if r.program != self.program_now() {
            return Some(Lacking::AnotherProgram);
        }
        let source = match self.ledger.backup_source() {
            Ok(Some(s)) if s.sha256 == r.backup.sha256 && s.profile == r.profile => s,
            _ => return Some(Lacking::AnotherBackup),
        };
        match self.ledger.dataset() {
            // an instance that never ran under this program has not said which database it runs on
            Ok(None) => {}
            Ok(running) if running == source.dataset => {}
            _ => return Some(Lacking::AnotherDatabase),
        }
        if !fresh(r.backup.taken_at, r.at, now(), within) {
            return Some(Lacking::TooOld);
        }
        let ground = match self.ledger.ground() {
            Ok(Some(g)) if g.sha256 == r.backup.sha256 => g,
            _ => return Some(Lacking::NotAvailable),
        };
        if seen(&ground.place).ok() != Some(ground.seen) {
            return Some(Lacking::NotAvailable);
        }
        let opens = |mark: &String| self.chosen().is_ok_and(|d| Core::opens(&read(d).0, mark));
        (!ground.key.as_ref().is_none_or(opens)).then_some(Lacking::KeyNotAvailable)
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
