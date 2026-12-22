// SPDX-License-Identifier: Apache-2.0
//! Backups, and the proof that one can be put back (doctrine DATA-06, ADMIN-04; ADR 0361, 0363).
//!
//! A backup is every document and change record of the database, in one file with a checksum. A rehearsal reads it into a copy of its own,
//! looks through it and starts this program on it; what it found is kept beside the Profile with its date, and a change that puts stored
//! data at risk shows it (and needs it, when `changes.rehearsed_within_days` says so). A restore goes into an empty database only.

use crate::edit::ProfileStore;
use crate::ledger::now;
use nuah_adapters::transfer::{measure, Backup};
use nuah_adapters::{export, import, verify, SqliteDb};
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
    /// Nothing failed, and the program started on it. What was not tested is in `results`.
    pub passed: bool,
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
        let db = Core::database(&self.chosen()?).map_err(first)?;
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        let file = o.open(to).map_err(|e| file_error("create", to, e))?;
        let done = (|| {
            let mut out = BufWriter::new(file);
            let n = export(&*db, &mut out)?;
            if n.docs == 0 {
                return Err(Error::invalid("database", "the database is empty; one kept in memory can only be read by the program that runs"));
            }
            out.flush()
                .and_then(|_| out.get_ref().sync_all())
                .map_err(|e| file_error("write", to, e))?;
            // read back from the disk, not from what was meant to be written
            verify(&mut open(to)?)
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
        import(&*copy, &mut open(from)?)?;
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
        let (backup, results) = self.try_out(from)?;
        let is = |f: &Finding, p: Proof| f.is == p;
        let r = Rehearsal {
            at: now(),
            backup,
            program: self.program_now(),
            passed: !results.iter().any(|f| is(f, Proof::Failed))
                && results
                    .iter()
                    .any(|f| f.of == "start" && is(f, Proof::Proved)),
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
        let (backup, results) = self.try_out(from)?;
        let failed: Vec<&str> = results
            .iter()
            .filter(|f| f.is == Proof::Failed)
            .map(|f| f.why.as_str())
            .collect();
        if !failed.is_empty() && !incomplete {
            return Err(Error::reason(
                Category::Conflict,
                "restore.incomplete",
                &format!("Nothing was restored. {} If this is all there is, run it again with --incomplete.", failed.join(" ")),
            ));
        }
        let mut said = json!({"format": 1, "backup": backup, "results": results, "not_in_backup": NOT_IN_BACKUP,
            "comes_back": "Everything is as it was when the backup was taken: accounts, rights and keys taken away since then work again, and what was deleted since is back. Look through them before people sign in."});
        if !yes {
            said["needs_approval"] = json!(true);
            said["how"] = json!("stop the instance, look at this, then run it again with --yes");
            return Ok(said);
        }
        let db = Core::database(&self.chosen()?).map_err(first)?;
        import(&*db, &mut open(from)?)?;
        // what counts is what is in the database now, not what was sent to it
        let restored = measure(&*db, backup.taken_at)?;
        if (restored.docs, restored.changes, &restored.collections)
            != (backup.docs, backup.changes, &backup.collections)
        {
            return Err(Error::internal("the database does not hold what the backup holds; do not use it, start again with an empty one"));
        }
        // a database may write a number or a text in another way than the one the backup came from
        said["identical"] = json!(restored.sha256 == backup.sha256);
        said["restored"] = json!(restored);
        Ok(said)
    }

    /// The last rehearsal, and whether it still says something: it passed, with this program, no longer ago than `within` days.
    pub(crate) fn rehearsal(&self, within: Option<u32>) -> (Option<Rehearsal>, bool) {
        let r = self.ledger.rehearsal().ok().flatten();
        let good = r.as_ref().is_some_and(|r| {
            r.passed
                && r.program == self.program_now()
                && within.is_none_or(|d| now().saturating_sub(r.at) <= u64::from(d) * DAY)
        });
        (r, good)
    }
}
