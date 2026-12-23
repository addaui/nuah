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
    /// The number of the last change it holds the outcome of. What came later is not in it.
    #[serde(default)]
    pub up_to: u64,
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
/// What [`import_verified`] put into the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Restored {
    pub docs: u64,
    pub changes: u64,
    /// It is byte for byte what the file holds. If not, the values are the same and only some numbers are written in another way.
    pub identical: bool,
}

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

/// Every document and every change record, in the order an export has.
fn each(
    r: &dyn DbRead,
    doc: &mut dyn FnMut(&Doc) -> Result<()>,
    change: &mut dyn FnMut(&ChangeRecord) -> Result<()>,
) -> Result<()> {
    let (mut c, mut i) = (String::new(), String::new());
    loop {
        let page = r.scan(&c, &i, PAGE)?;
        let Some(last) = page.last() else { break };
        (c, i) = (last.collection.clone(), last.id.clone());
        page.iter().try_for_each(&mut *doc)?;
    }
    let mut after = r.oldest_change()?.saturating_sub(1);
    loop {
        let page = r.changes_after(after, PAGE)?;
        let Some(last) = page.last() else { break };
        after = last.seq;
        page.iter().try_for_each(&mut *change)?;
    }
    Ok(())
}

fn snapshot(r: &dyn DbRead, out: &mut dyn Write, taken_at: u64) -> Result<Backup> {
    let mut b = Backup {
        taken_at,
        up_to: r.latest_change()?,
        ..Default::default()
    };
    let mut out = Out {
        to: out,
        hash: Sha256::new(),
    };
    out.line(&json!({"nuah_export": 2, "latest_change": b.up_to, "taken_at": b.taken_at}))?;
    let out = std::cell::RefCell::new(out);
    each(
        r,
        &mut |d| {
            b.docs += 1;
            *b.collections.entry(d.collection.clone()).or_default() += 1;
            out.borrow_mut().line(&json!({ "doc": d }))
        },
        &mut |rec| {
            b.changes += 1;
            out.borrow_mut().line(&json!({ "change": rec }))
        },
    )?;
    let mut out = out.into_inner();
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
            found.up_to = latest;
        } else if let (Some(e), 2) = (v.get("end"), version) {
            found.sha256 = format!("{:x}", hash.clone().finalize());
            let mut said: Backup = serde_json::from_value(e.clone())
                .map_err(|e| bad(&format!("the end line is damaged: {e}")))?;
            (said.taken_at, said.up_to) = (found.taken_at, found.up_to);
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

/// Compare both the input and the staged database with the exact backup reviewed by the Host. PostgreSQL writes some numbers in another way
/// (`1e16` as `10000000000000000`), so where the bytes differ the values are compared: the same number passes, another one does not.
pub fn import_verified(
    db: &dyn Db,
    input: &mut dyn BufRead,
    expected: &Backup,
) -> Result<Restored> {
    let mut identical = false;
    let c = load(db, input, Some((expected, &mut identical)))?;
    Ok(Restored {
        docs: c.docs,
        changes: c.changes,
        identical,
    })
}

/// A checksum over what the records say, however their numbers are written.
struct Values(Sha256);
impl Values {
    fn add(&mut self, record: &impl Serialize) -> Result<()> {
        let mut v = serde_json::to_value(record).map_err(|e| Error::internal(e.to_string()))?;
        plain(&mut v);
        self.0.update(v.to_string().as_bytes());
        self.0.update(b"\n");
        Ok(())
    }
    /// The same over everything in `r`, in the order an export has.
    fn of(r: &dyn DbRead) -> Result<Sha256> {
        let all = std::cell::RefCell::new(Values(Sha256::new()));
        each(r, &mut |d| all.borrow_mut().add(d), &mut |c| {
            all.borrow_mut().add(c)
        })?;
        Ok(all.into_inner().0)
    }
}
/// A whole number is written as one, also when it came as `1e16` or `1.0`; zero has no sign.
fn plain(v: &mut Value) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(plain),
        Value::Object(o) => o.values_mut().for_each(plain),
        Value::Number(n) if n.is_f64() => {
            let f = n.as_f64().unwrap_or_default();
            // both limits are powers of two, so nothing is rounded here
            if f.fract() == 0.0 && (0.0..18446744073709551616.0).contains(&f) {
                *v = Value::from(f as u64);
            } else if f.fract() == 0.0 && (-9223372036854775808.0..0.0).contains(&f) {
                *v = Value::from(f as i64);
            }
        }
        _ => {}
    }
}

fn load(
    db: &dyn Db,
    input: &mut dyn BufRead,
    mut expected: Option<(&Backup, &mut bool)>,
) -> Result<Counts> {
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
        let compared = expected.is_some();
        let mut values = Values(Sha256::new());
        let (backup, latest) = walk(input, &mut |mut v| {
            if let Some(d) = v.get_mut("doc") {
                let d: Doc = serde_json::from_value(d.take())
                    .map_err(|e| bad(&format!("bad document: {e}")))?;
                if compared {
                    values.add(&d)?;
                }
                w.restore(d)?;
                counts.docs += 1;
            } else {
                let c: ChangeRecord = serde_json::from_value(v["change"].take())
                    .map_err(|e| bad(&format!("bad change record: {e}")))?;
                if compared {
                    values.add(&c)?;
                }
                w.restore_change(c)?;
                counts.changes += 1;
            }
            Ok(())
        })?;
        w.restore_latest_change(latest)?;
        if let Some((want, identical)) = &mut expected {
            if backup.as_ref() != Some(*want) {
                return Err(bad("the file differs from the reviewed backup"));
            }
            let staged = snapshot(w, &mut std::io::sink(), want.taken_at)?;
            **identical = staged == **want;
            let same = || -> Result<bool> {
                Ok((staged.docs, staged.changes, w.latest_change()?)
                    == (want.docs, want.changes, latest)
                    && staged.collections == want.collections
                    && Values::of(w)?.finalize() == values.0.clone().finalize())
            };
            if !**identical && !same()? {
                return Err(bad("the staged data differs from the verified backup"));
            }
        }
        Ok(())
    })?;
    Ok(counts)
}
