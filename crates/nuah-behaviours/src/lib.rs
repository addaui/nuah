// SPDX-License-Identifier: Apache-2.0
//! Handlers for the reusable Behaviours (doctrine DATA-03, ADR 0310 to 0315).
//!
//! `nuah-author` expands the short form a plugin writes under `behaviours` into ordinary operations and stored fields, and writes
//! `behaviours.json`, which names what these handlers may read and write. The plugin binds them itself ([`bind`]), so they run with its
//! rights and in its transactions. The kernel knows nothing of this crate, and a running plugin does not need the authoring tool.
//!
//! Every handler works on documents the Core keeps per person, so nobody reaches another person's. A field is written, shown or
//! transferred only when `behaviours.json` lists it for exactly that. Nothing here deletes a document: that is another decision.

use nuah_kernel::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;

pub const SOURCE: &str = "@nuah/behaviours";
/// The version of what the Behaviours do. Raised when one means something else.
pub const VERSION: u64 = 1;
/// The fields the Behaviours keep in a document, beside the plugin's own.
pub const TOUCHED: &str = "touched_at";
pub const TRASHED: &str = "trashed_at";
/// How many titles Recent shows at most.
pub const RECENT: usize = 5;
/// How many documents one page of a list or an export holds at most.
pub const PAGE: usize = 100;
/// How many documents an export covers at most.
pub const EXPORT_MOST: usize = 10_000;
/// How large an imported file may be, in bytes of JSON.
pub const IMPORT_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Behaviour {
    Create,
    Read,
    List,
    Edit,
    Trash,
    Restore,
    Recent,
    Export,
    Import,
}
impl Behaviour {
    /// The operations it makes, without the resource's name in front.
    pub fn operations(self) -> &'static [&'static str] {
        match self {
            Behaviour::Create => &["create"],
            Behaviour::Read => &["get"],
            Behaviour::List => &["list"],
            Behaviour::Edit => &["edit"],
            Behaviour::Trash => &["trash"],
            Behaviour::Restore => &["restore"],
            Behaviour::Recent => &["recent"],
            Behaviour::Export => &["export"],
            Behaviour::Import => &["import.preview", "import"],
        }
    }
}

/// What goes in and out of the instance, chosen apart from what is shown and written.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transfer {
    /// The name and version of the format, such as `bookmarks/1`.
    pub format: String,
    pub fields: Vec<String>,
    /// Two documents with the same value here are the same one.
    pub same: String,
    /// How many rows a file may hold.
    pub most: usize,
}

/// What the handlers of one resource work with.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resource {
    pub collection: String,
    #[serde(rename = "use")]
    pub uses: Vec<Behaviour>,
    /// The fields a caller may write.
    pub input: Vec<String>,
    /// The fields a caller is shown.
    pub view: Vec<String>,
    /// The one field Recent shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer: Option<Transfer>,
    /// The shape of one transferred row.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub row: Value,
}

/// `behaviours.json`: what the handlers do, and where each part of the Manifest came from.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Made {
    pub source: String,
    pub version: u64,
    pub resources: BTreeMap<String, Resource>,
    pub made: Vec<Part>,
}
/// One part of the Manifest a Behaviour made.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Part {
    pub path: String,
    pub behaviour: String,
    /// The file and line that asked for it.
    pub at: String,
}

/// Bind the handlers that `behaviours.json` names. Panics when the file is not one this version understands: it is built into the
/// plugin, so that is a mistake in the build and not in any input.
pub fn bind(b: &mut Bindings, behaviours: &str) {
    let made: Made = serde_json::from_str(behaviours).expect("behaviours.json");
    assert!(
        made.source == SOURCE && made.version == VERSION,
        "behaviours.json was made for {} {}, this is {SOURCE} {VERSION}",
        made.source,
        made.version
    );
    for (name, r) in made.resources {
        let r = Arc::new(Own { name, r });
        for u in r.r.uses.clone() {
            for op in u.operations() {
                let (me, op) = (r.clone(), *op);
                b.op(&format!("{}.{op}", me.name.clone()), move |tx, i| {
                    me.run(op, tx, i)
                });
            }
        }
    }
}

struct Own {
    name: String,
    r: Resource,
}

fn text<'v>(i: &'v Value, k: &str) -> &'v str {
    i[k].as_str().unwrap_or("")
}
fn pick(from: &Value, fields: &[String]) -> Map<String, Value> {
    fields
        .iter()
        .filter_map(|f| Some((f.clone(), from.get(f)?.clone())))
        .collect()
}
fn digest(v: &Value) -> String {
    let h = Sha256::digest(v.to_string().as_bytes());
    format!("{h:x}")[..32].to_string()
}

impl Own {
    fn run(&self, op: &str, tx: &mut Tx, i: Value) -> Result<Value> {
        match op {
            "create" => self.create(tx, &i),
            "get" => Ok(self.shown(&self.find(tx, text(&i, "id"))?)),
            "list" => self.list(tx, &i),
            "edit" => self.edit(tx, &i),
            "trash" => self.mark(tx, &i, true).map(|_| json!({})),
            "restore" => self.mark(tx, &i, false).map(|d| self.shown(&d)),
            "recent" => self.recent(tx),
            "export" => self.export(tx, &i),
            "import.preview" => self.preview(tx, &i).map(|p| p.answer),
            _ => self.import(tx, &i),
        }
    }
    fn conflict(&self, reason: &str, message: &str) -> Error {
        Error::conflict(&format!("{}.{reason}", self.name), message)
    }
    fn trashes(&self) -> bool {
        self.r.uses.contains(&Behaviour::Trash)
    }
    fn find(&self, tx: &Tx, id: &str) -> Result<Doc> {
        tx.get(&self.r.collection, id)?
            .ok_or_else(|| Error::not_found(&self.name))
    }
    fn shown(&self, d: &Doc) -> Value {
        let mut o = pick(&d.body, &self.r.view);
        o.insert("id".into(), json!(d.id));
        o.insert("rev".into(), json!(d.rev));
        if self.trashes() {
            o.insert("trashed".into(), json!(!d.body[TRASHED].is_null()));
        }
        Value::Object(o)
    }
    fn active(&self) -> Query {
        match self.trashes() {
            true => Query::new().eq(TRASHED, Value::Null),
            false => Query::new(),
        }
    }
    fn store(&self, tx: &mut Tx, fields: Map<String, Value>) -> Result<Doc> {
        let mut body = fields;
        body.insert(TOUCHED.into(), json!(tx.now()));
        if self.trashes() {
            body.insert(TRASHED.into(), Value::Null);
        }
        tx.create(&self.r.collection, Value::Object(body))
    }
    fn create(&self, tx: &mut Tx, i: &Value) -> Result<Value> {
        let d = self.store(tx, pick(i, &self.r.input))?;
        Ok(self.shown(&d))
    }
    fn list(&self, tx: &Tx, i: &Value) -> Result<Value> {
        let q = match i["trashed"] == true {
            true => Query::new().ne(TRASHED, Value::Null),
            false => self.active(),
        };
        let q = q
            .desc(TOUCHED)
            .limit(i["limit"].as_u64().unwrap_or(50) as usize)
            .offset(i["after"].as_u64().unwrap_or(0) as usize);
        let p = tx.query(&self.r.collection, &q)?;
        Ok(
            json!({"items": p.items.iter().map(|d| self.shown(d)).collect::<Vec<_>>(), "next": p.next}),
        )
    }
    fn edit(&self, tx: &mut Tx, i: &Value) -> Result<Value> {
        let d = self.find(tx, text(i, "id"))?;
        if !d.body[TRASHED].is_null() {
            return Err(self.conflict("trashed", "this is in the trash; restore it first"));
        }
        if i["rev"].as_u64() != Some(d.rev) {
            return Err(Tx::stale(&format!("{}.changed", self.name), "this"));
        }
        let mut body = d.body;
        for (k, v) in pick(i, &self.r.input) {
            body[k] = v;
        }
        for k in i["clear"].as_array().into_iter().flatten() {
            if let (Some(o), Some(k)) = (body.as_object_mut(), k.as_str()) {
                o.remove(k);
            }
        }
        body[TOUCHED] = json!(tx.now());
        let d = tx.put(&self.r.collection, &d.id, body, Expect::Rev(d.rev))?;
        Ok(self.shown(&d))
    }
    /// Into the trash or out of it. Its references and its id stay; doing it twice changes nothing.
    fn mark(&self, tx: &mut Tx, i: &Value, trash: bool) -> Result<Doc> {
        let d = self.find(tx, text(i, "id"))?;
        if d.body[TRASHED].is_null() != trash {
            return Ok(d);
        }
        let mut body = d.body;
        body[TRASHED] = match trash {
            true => json!(tx.now()),
            false => Value::Null,
        };
        tx.put(&self.r.collection, &d.id, body, Expect::Rev(d.rev))
    }
    fn recent(&self, tx: &Tx) -> Result<Value> {
        let q = self.active().desc(TOUCHED).limit(RECENT);
        let title = self.r.title.as_deref().unwrap_or("");
        let items: Vec<Value> = tx
            .query(&self.r.collection, &q)?
            .items
            .iter()
            .map(|d| json!({"title": d.body[title], "ref": {"to": self.r.collection, "id": d.id}}))
            .collect();
        Ok(json!({"items": items}))
    }

    /// One page of the caller's documents. `next` names the state the first page was taken from, so the pages together are one moment;
    /// every page is a call of its own and asks for the right again.
    fn export(&self, tx: &Tx, i: &Value) -> Result<Value> {
        let t = self.r.transfer.as_ref().expect("checked when it was made");
        let mut all: Vec<Doc> = vec![];
        let mut q = self.active().asc(TOUCHED).limit(500);
        loop {
            let p = tx.query(&self.r.collection, &q)?;
            all.extend(p.items);
            if all.len() > EXPORT_MOST {
                return Err(self.conflict(
                    "export_too_large",
                    "this is more than an export holds; ask for a backup",
                ));
            }
            match p.next {
                Some(n) => q = q.offset(n),
                None => break,
            }
        }
        let state = digest(&json!(all
            .iter()
            .map(|d| (&d.id, d.rev))
            .collect::<Vec<_>>()));
        let mut at = 0;
        if let Some(after) = i.get("after").filter(|a| !a.is_null()) {
            if after["state"] != state.as_str() {
                return Err(self.conflict(
                    "export_changed",
                    "something changed since the first page; start again",
                ));
            }
            at = after["at"].as_u64().unwrap_or(0) as usize;
        }
        let items: Vec<_> = all
            .iter()
            .skip(at)
            .take(PAGE)
            .map(|d| pick(&d.body, &t.fields))
            .collect();
        at = at.saturating_add(items.len());
        let next = (at < all.len()).then(|| json!({"at": at, "state": state}));
        Ok(json!({"file": {"format": t.format, "items": items}, "total": all.len(), "next": next}))
    }

    /// Work out what an import would do. Reads only.
    fn preview(&self, tx: &Tx, i: &Value) -> Result<Preview> {
        let t = self.r.transfer.as_ref().expect("checked when it was made");
        let file = &i["file"];
        if file.to_string().len() > IMPORT_BYTES {
            return Err(Error::invalid("file", "is larger than 1 MB"));
        }
        if file["format"] != t.format.as_str() {
            return Err(Error::invalid(
                "file",
                &format!("is not in the format {}", t.format),
            ));
        }
        let rows = file["items"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        if rows.len() > t.most {
            return Err(Error::invalid(
                "file",
                &format!("holds more than {} rows", t.most),
            ));
        }
        let (mut wrong, mut add, mut seen, mut same) = (vec![], vec![], vec![], vec![]);
        for (n, row) in rows.iter().enumerate() {
            if let Err(e) = nuah_kernel::schema::validate(&self.r.row, row) {
                wrong.push(json!({"row": n + 1, "why": e.message}));
                continue;
            }
            let key = &row[&t.same];
            let there = !key.is_null() && {
                let mut q = self.active();
                q = q.eq(&t.same, key.clone()).limit(1);
                seen.contains(&key) || !tx.query(&self.r.collection, &q)?.items.is_empty()
            };
            seen.push(key);
            match there {
                true => same.push(n + 1),
                false => add.push(row.clone()),
            }
        }
        let preview = digest(&json!([
            tx.who().subject,
            self.name,
            i["duplicates"],
            file,
            wrong,
            same
        ]));
        Ok(Preview {
            answer: json!({"adds": add.len(), "duplicates": same.len(), "wrong": wrong, "preview": preview}),
            add,
            preview,
            duplicates: same.len(),
            wrong: wrong.len(),
        })
    }
    /// Do exactly what a preview said, or nothing. The preview is worked out again here: another file, another person, another choice
    /// or something new in the store makes it a different one. New ids; the Core sets whose they are.
    fn import(&self, tx: &mut Tx, i: &Value) -> Result<Value> {
        let p = self.preview(tx, i)?;
        if i["preview"] != p.preview.as_str() {
            return Err(self.conflict(
                "preview_changed",
                "this is not what the preview showed; look at a new one",
            ));
        }
        if p.wrong > 0 {
            return Err(self.conflict("rows_wrong", "some rows are wrong; nothing was imported"));
        }
        if p.duplicates > 0 && i["duplicates"] != "skip" {
            return Err(self.conflict(
                "duplicates",
                "some rows are there already; nothing was imported",
            ));
        }
        let fields = &self
            .r
            .transfer
            .as_ref()
            .expect("checked when it was made")
            .fields;
        for row in &p.add {
            self.store(tx, pick(row, fields))?;
        }
        Ok(json!({"added": p.add.len(), "skipped": p.duplicates}))
    }
}

struct Preview {
    answer: Value,
    preview: String,
    add: Vec<Value>,
    duplicates: usize,
    wrong: usize,
}
