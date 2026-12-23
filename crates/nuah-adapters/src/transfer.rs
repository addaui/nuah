// SPDX-License-Identifier: Apache-2.0
//! Export and import in a neutral format, through the data Port alone, so data can leave any Adapter and enter
//! any other: one JSON value per line. The first line is a header, then documents (tombstones and the
//! kernel's own `_meta` included), then the change log, then an end line with what the file holds and the SHA-256 of
//! every byte before it, so a file that was cut short or damaged is known before anything is restored from it.
//!
//! ```text
//! {"nuah_export":2,"latest_change":42,"taken_at":1782000000000}
//! {"doc":{...}}
//! {"change":{...}}
//! {"end":{"docs":1,"changes":1,"collections":{"a.b":1},"sha256":"..."}}
//! ```

use nuah_kernel::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{BufRead, Read, Write};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Counts {
    pub docs: u64,
    pub changes: u64,
}

/// What a whole file says it holds.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Backup {
    /// When it was written, in milliseconds since 1970; 0 when the file does not say.
    #[serde(default)]
    pub taken_at: u64,
    pub docs: u64,
    pub changes: u64,
    /// Documents by collection, those deleted included.
    pub collections: BTreeMap<String, u64>,
    pub sha256: String,
}

fn io(e: std::io::Error) -> Error {
    Error::internal(format!("transfer: {e}"))
}
fn bad(why: &str) -> Error {
    Error::invalid("export", why)
}

const PAGE: usize = 500;

/// Writes lines and keeps the digest of them.
struct Out<'a> {
    to: &'a mut dyn Write,
    hash: Sha256,
}
impl Out<'_> {
    fn line(&mut self, v: &Value) -> Result<()> {
        let mut text = v.to_string();
        text.push('\n');
        self.hash.update(text.as_bytes());
        self.to.write_all(text.as_bytes()).map_err(io)
    }
}

/// Write everything in `db` as it was at one moment.
pub fn export(db: &dyn Db, out: &mut dyn Write) -> Result<Counts> {
    export_backup(db, out).map(|b| Counts {
        docs: b.docs,
        changes: b.changes,
    })
}

/// Return the checksum calculated from the source snapshot, before reopening the file.
pub fn export_backup(db: &dyn Db, out: &mut dyn Write) -> Result<Backup> {
    let taken_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    write_all(db, out, taken_at)
}

/// What a backup of `db` would hold, had it been taken at `taken_at`: the same as the file it was restored from, digest included, when
/// nothing was lost or changed on the way.
pub fn measure(db: &dyn Db, taken_at: u64) -> Result<Backup> {
    write_all(db, &mut std::io::sink(), taken_at)
}

fn write_all(db: &dyn Db, out: &mut dyn Write, taken_at: u64) -> Result<Backup> {
    let mut b = Backup::default();
    let mut started = false;
    db.read(&mut |r| {
        // half a file cannot be taken back out of `out`, so a database that asks for a second attempt gets none
        if std::mem::replace(&mut started, true) {
            return Err(Error::internal("transfer: the database was read twice"));
        }
        b = snapshot(r, out, taken_at)?;
        Ok(())
    })?;
    Ok(b)
}

fn snapshot(r: &dyn DbRead, out: &mut dyn Write, taken_at: u64) -> Result<Backup> {
    let mut b = Backup {
        taken_at,
        ..Default::default()
    };
    let mut out = Out {
        to: out,
        hash: Sha256::new(),
    };
    out.line(
        &json!({"nuah_export": 2, "latest_change": r.latest_change()?, "taken_at": b.taken_at}),
    )?;
    let (mut c, mut i) = (String::new(), String::new());
    loop {
        let page = r.scan(&c, &i, PAGE)?;
        let Some(last) = page.last() else { break };
        (c, i) = (last.collection.clone(), last.id.clone());
        for d in &page {
            out.line(&json!({"doc": d}))?;
            b.docs += 1;
            *b.collections.entry(d.collection.clone()).or_default() += 1;
        }
    }
    let mut after = r.oldest_change()?.saturating_sub(1);
    loop {
        let page = r.changes_after(after, PAGE)?;
        let Some(last) = page.last() else { break };
        after = last.seq;
        for rec in &page {
            out.line(&json!({"change": rec}))?;
            b.changes += 1;
        }
    }
    b.sha256 = format!("{:x}", out.hash.clone().finalize());
    out.line(&json!({"end": {"docs": b.docs, "changes": b.changes, "collections": b.collections, "sha256": b.sha256}}))?;
    Ok(b)
}

/// Read a file to its end, handing each document and change record to `each`. Answers what it holds (`None` for a file of an earlier
/// version, which does not say) and the largest change number.
fn walk(
    input: &mut dyn BufRead,
    each: &mut dyn FnMut(Value) -> Result<()>,
) -> Result<(Option<Backup>, u64)> {
    let mut hash = Sha256::new();
    let mut text = String::new();
    let mut found = Backup::default();
    let (mut version, mut latest, mut end) = (0, 0, None::<Backup>);
    // Cap allocations even for a file without a newline. The header and footer count too.
    const MAX_LINE: u64 = 64 * 1024 * 1024;
    let mut bytes = 0u64;
    let mut lines = 0u64;
    loop {
        text.clear();
        let n = (&mut *input)
            .take(MAX_LINE + 1)
            .read_line(&mut text)
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::InvalidData => bad("the file is not text"),
                _ => io(e),
            })?;
        if n == 0 {
            break;
        }
        bytes += n as u64;
        lines += 1;
        if n as u64 > MAX_LINE || bytes > 1024u64.pow(4) || lines > 100_000_002 {
            return Err(bad(
                "backup exceeds 64 MiB per line, 1 TiB total or 100 million records",
            ));
        }
        if text.trim().is_empty() {
            hash.update(text.as_bytes());
            continue;
        }
        if end.is_some() {
            return Err(bad("something was added after the end of the file"));
        }
        let v: Value =
            serde_json::from_str(&text).map_err(|e| bad(&format!("a line is not JSON: {e}")))?;
        if version == 0 {
            version = v["nuah_export"].as_u64().unwrap_or(0);
            if version != 1 && version != 2 {
                return Err(bad("not a Nuah export, or a newer format"));
            }
            latest = v["latest_change"].as_u64().unwrap_or(0);
            found.taken_at = v["taken_at"].as_u64().unwrap_or(0);
        } else if let (Some(e), 2) = (v.get("end"), version) {
            found.sha256 = format!("{:x}", hash.clone().finalize());
            let mut said: Backup = serde_json::from_value(e.clone())
                .map_err(|e| bad(&format!("the end line is damaged: {e}")))?;
            said.taken_at = found.taken_at;
            if said != found {
                return Err(bad(
                    "the file is damaged: it does not hold what its last line says",
                ));
            }
            end = Some(said);
        } else {
            if let Some(d) = v.get("doc") {
                found.docs += 1;
                let c = d["collection"].as_str().unwrap_or("").to_string();
                *found.collections.entry(c).or_default() += 1;
            } else if v.get("change").is_some() {
                found.changes += 1;
            } else {
                return Err(bad("a line is neither a document nor a change record"));
            }
            each(v)?;
        }
        hash.update(text.as_bytes());
    }
    match (version, &end) {
        (0, _) => Err(bad("the file is empty")),
        (2, None) => Err(bad("the file was cut short: its last line is missing")),
        _ => Ok((end, latest)),
    }
}

/// Is the file whole and unchanged? Reads it once and writes nothing.
pub fn verify(input: &mut dyn BufRead) -> Result<Backup> {
    walk(input, &mut |_| Ok(()))?.0.ok_or_else(|| {
        bad("the file was written by an earlier version and has no checksum, so nothing can be said about it")
    })
}

/// Stream into one transaction. A truncated file, adapter failure or failed comparison
/// rolls back the whole import. Legacy exports have no checksum and are for migration only.
pub fn import(db: &dyn Db, input: &mut dyn BufRead) -> Result<Counts> {
    load(db, input, None)
}

/// Compare both the input and the staged database with the exact backup reviewed by the Host.
pub fn import_verified(db: &dyn Db, input: &mut dyn BufRead, expected: &Backup) -> Result<Counts> {
    load(db, input, Some(expected))
}

fn load(db: &dyn Db, input: &mut dyn BufRead, expected: Option<&Backup>) -> Result<Counts> {
    let mut counts = Counts::default();
    let mut started = false;
    db.write(&mut |w| {
        if std::mem::replace(&mut started, true) {
            return Err(bad("the import stream cannot be retried"));
        }
        if !w.scan("", "", 1)?.is_empty() || w.latest_change()? != 0 {
            return Err(Error::invalid(
                "target",
                "the database is not empty; import into a new one",
            ));
        }
        let (backup, latest) = walk(input, &mut |mut v| {
            if let Some(d) = v.get_mut("doc") {
                w.restore(
                    serde_json::from_value(d.take())
                        .map_err(|e| bad(&format!("bad document: {e}")))?,
                )?;
                counts.docs += 1;
            } else {
                w.restore_change(
                    serde_json::from_value(v["change"].take())
                        .map_err(|e| bad(&format!("bad change record: {e}")))?,
                )?;
                counts.changes += 1;
            }
            Ok(())
        })?;
        w.restore_latest_change(latest)?;
        if let Some(want) = expected {
            if backup.as_ref() != Some(want) {
                return Err(bad("the file differs from the reviewed backup"));
            }
            if snapshot(w, &mut std::io::sink(), want.taken_at)? != *want {
                return Err(bad("the staged data differs from the verified backup"));
            }
        }
        Ok(())
    })?;
    Ok(counts)
}
