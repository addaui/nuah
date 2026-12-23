// SPDX-License-Identifier: Apache-2.0
//! Plugins in processes of their own (doctrine RUNTIME-05, FACE-03; ADR 0234, 0248).
//!
//! A [`Guest`] is a plugin read from files. The kernel sees an ordinary plugin with an ordinary Manifest: the grants, the transaction, the
//! budget and the schemas are checked where they always are. Only the handlers are elsewhere: each call is sent as a message to a process
//! that sees nothing of the computer ([`Boundary`]), and whatever the handler wants, it asks for by message, through the same [`Tx`] a
//! plugin in the program has. A guest therefore holds no right of its own and can be stopped at any moment without leaving half a change.
//!
//! One process serves one call at a time and is used again for the next, also for another person: a guest is kept from the computer and
//! from other plugins, not from what it is itself given.
//!
//! The protocol, one JSON object per line:
//!
//! | from | message |
//! |---|---|
//! | Host | `{"type":"hello","protocol":1,"plugin":id}` |
//! | guest | `{"type":"ready","protocol":1,"handlers":["operation:x.y", ...]}` |
//! | Host | `{"type":"invoke","id":n,"kind":"operation","name":"x.y","input":..,"context":{..}}` |
//! | guest | `{"type":"ask","id":n,"n":m,"do":"get","with":{..}}` |
//! | Host | `{"type":"answer","n":m,"ok":..}` or `{"type":"answer","n":m,"error":{"category","reason","message"}}` |
//! | guest | `{"type":"result","id":n,"output":..}` or `{"type":"failed","id":n,"error":{..}}` |

pub mod boundary;
mod package;
mod process;
pub mod release;
mod runtimes;
mod serve;

pub use boundary::{Boundary, Limits, Room};
pub use package::{digest, Package, Worker, PROTOCOL};
pub use runtimes::{Runtime, Runtimes};

use nuah_kernel::{
    budget, Bindings, Category, Error, Manifest, OpKind, Plugin, Provide, Result, Stage,
};
use process::{Lost, Process};
use serde_json::{json, Value};
use serve::Ask;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Processes of one guest kept for the next call.
const KEPT: usize = 4;
/// Processes of one guest at the same time.
const MOST: usize = 32;
const TO_START: Duration = Duration::from_secs(10);

/// A plugin whose code runs in a process of its own.
pub struct Guest(Arc<Inner>);

struct Inner {
    package: Package,
    runtime: Option<Runtime>,
    boundary: Mutex<Option<std::result::Result<Boundary, String>>>,
    /// A copy of the package only this program can write, made when the plugin is prepared: what was checked is what runs.
    room: Mutex<Option<(Folder, Room)>>,
    idle: Mutex<Vec<Process>>,
    running: AtomicUsize,
    calls: AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Guest {
    /// Read a package. Nothing of it runs.
    pub fn open(dir: &Path, runtimes: &Runtimes) -> std::result::Result<Guest, String> {
        let package = Package::read(dir)?;
        Ok(Guest(Arc::new(Inner {
            runtime: runtimes.get(&package.worker.runtime).cloned(),
            package,
            boundary: Mutex::new(None),
            room: Mutex::new(None),
            idle: Mutex::new(vec![]),
            running: AtomicUsize::new(0),
            calls: AtomicU64::new(0),
        })))
    }
    /// Use this answer to "can this computer isolate?" instead of finding out.
    pub fn with_boundary(self, b: std::result::Result<Boundary, String>) -> Guest {
        *lock(&self.0.boundary) = Some(b);
        self
    }
    /// How many processes of this guest there are now.
    pub fn running(&self) -> usize {
        self.0.running.load(Ordering::SeqCst)
    }
}

/// A folder of this program that is gone when it is dropped.
struct Folder(PathBuf);
impl Folder {
    fn new() -> std::io::Result<Folder> {
        static N: AtomicU64 = AtomicU64::new(0);
        let name = format!(
            "nuah-guest-{}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        );
        let path = std::env::temp_dir().join(name);
        let mut b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        // it fails when the name is taken, so nobody can put a folder of theirs there first
        b.create(&path)?;
        Ok(Folder(path))
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Copy a folder of plain files; `to` must not be there yet.
pub fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir(to)?;
    for e in std::fs::read_dir(from)? {
        let e = e?;
        let to = to.join(e.file_name());
        match e.file_type()? {
            t if t.is_dir() => copy(&e.path(), &to)?,
            t if t.is_file() => std::fs::copy(e.path(), to).map(|_| ())?,
            _ => return Err(std::io::Error::other("a link or a special file")),
        }
    }
    Ok(())
}

/// One of the processes, counted while it lives.
struct Counted<'a>(&'a Inner, Option<Process>);
impl Drop for Counted<'_> {
    fn drop(&mut self) {
        if let Some(p) = self.1.take() {
            drop(p);
            self.0.running.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl Inner {
    fn id(&self) -> &str {
        &self.package.manifest.id
    }

    /// The names the Manifest says the code answers to.
    fn declared(&self) -> BTreeSet<String> {
        let m = &self.package.manifest;
        let hooks = m.hooks.iter().map(|h| match h.stage {
            Stage::After => format!("after:{}", h.handler),
            _ => format!("before:{}", h.handler),
        });
        m.operations
            .keys()
            .map(|o| format!("operation:{o}"))
            .chain(hooks)
            .chain(m.listeners.iter().map(|l| format!("listener:{}", l.id)))
            .chain(
                m.provides
                    .iter()
                    .filter(|p| answers(p))
                    .map(|p| format!("provider:{}", p.extension_point)),
            )
            .collect()
    }

    fn prepare(&self) -> std::result::Result<(), String> {
        let boundary = lock(&self.boundary)
            .get_or_insert_with(Boundary::check)
            .clone()?;
        let mut room = lock(&self.room);
        if room.is_none() {
            *room = Some(self.furnish()?);
        }
        let ready = room.as_ref().map(|(_, r)| r.clone());
        drop(room);
        if let Some(r) = ready {
            let p = self.start(&boundary, &r)?;
            self.keep(p);
        }
        Ok(())
    }

    fn furnish(&self) -> std::result::Result<(Folder, Room), String> {
        let w = &self.package.worker;
        let rt = self.runtime.clone().ok_or_else(|| {
            format!(
                "it is written for {}, which this computer does not have",
                w.runtime
            )
        })?;
        let io = |e: std::io::Error| format!("its files could not be copied: {e}");
        let folder = Folder::new().map_err(io)?;
        let files = folder.0.join("plugin");
        copy(&self.package.dir, &files).map_err(io)?;
        if Some(digest(&files)?) != self.package.manifest.artifact {
            return Err("its files were changed after they were read".into());
        }
        let mut shows = rt.shows;
        shows.push((files, "/plugin".into()));
        if let Some((text, at)) = rt.host_part {
            let file = folder.0.join("host-part");
            std::fs::write(&file, text).map_err(io)?;
            shows.push((file, at.into()));
        }
        let mut command = rt.command;
        command.push(format!("/plugin/{}", w.entry));
        let mut limits = Limits::default();
        limits.memory_mb = w
            .memory_mb
            .unwrap_or(limits.memory_mb)
            .clamp(16, limits.memory_mb)
            + rt.reserves_mb;
        Ok((
            folder,
            Room {
                command,
                shows,
                env: rt.env,
                limits,
            },
        ))
    }

    /// A new process that has said what it can do, which must be exactly what was declared.
    fn start(&self, boundary: &Boundary, room: &Room) -> std::result::Result<Process, String> {
        let taken = self
            .running
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                (n < MOST).then_some(n + 1)
            });
        if taken.is_err() {
            return Err(format!("{MOST} of its processes are at work already"));
        }
        let made = boundary.start(room).and_then(Process::new);
        let p = match made {
            Ok(p) => Counted(self, Some(p)),
            Err(e) => {
                self.running.fetch_sub(1, Ordering::SeqCst);
                return Err(e);
            }
        };
        let process = p.1.as_ref().ok_or("no process")?;
        let until = Some(Instant::now() + TO_START);
        let ready = process
            .send(&json!({"type": "hello", "protocol": PROTOCOL, "plugin": self.id()}))
            .and_then(|_| process.receive(until))
            .map_err(|e| match e {
                Lost::Late => "it did not get ready in time".to_string(),
                Lost::Broken(why) => format!("{why} before it was ready. {}", process.said()),
            })?;
        if ready["type"] != "ready" || ready["protocol"] != PROTOCOL {
            return Err(format!("it does not speak protocol {PROTOCOL}"));
        }
        let has: BTreeSet<String> = serde_json::from_value(ready["handlers"].clone())
            .map_err(|_| "it does not say what it can do")?;
        let declared = self.declared();
        let odd: Vec<&String> = declared.symmetric_difference(&has).collect();
        if !odd.is_empty() {
            return Err(format!(
                "what it declares and what its code has differ: {}",
                odd.iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        let mut p = p;
        p.1.take().ok_or_else(|| "no process".into())
    }

    fn keep(&self, p: Process) {
        let mut idle = lock(&self.idle);
        if idle.len() < KEPT {
            idle.push(p);
        } else {
            drop(idle);
            drop(Counted(self, Some(p)));
        }
    }

    fn take(&self) -> std::result::Result<Process, String> {
        if let Some(p) = lock(&self.idle).pop() {
            return Ok(p);
        }
        let boundary = lock(&self.boundary)
            .clone()
            .ok_or("it was never prepared")??;
        let room = lock(&self.room)
            .as_ref()
            .map(|(_, r)| r.clone())
            .ok_or("it was never prepared")?;
        self.start(&boundary, &room)
    }

    fn stop(&self) {
        let idle = std::mem::take(&mut *lock(&self.idle));
        for p in idle {
            drop(Counted(self, Some(p)));
        }
    }

    /// Hand one call to a process and serve what it asks for until it is done.
    fn run(
        &self,
        kind: &str,
        name: &str,
        reasons: &BTreeSet<String>,
        input: &Value,
        output: Option<&Value>,
        host: &mut dyn Ask,
    ) -> Result<Value> {
        let until = budget::left().map(|l| Instant::now() + l);
        let failed = |why: String| Error::internal(format!("{} failed: {why}", self.id()));
        // dropped, and with it ended, unless the call comes to a proper end
        let mut held = Counted(self, Some(self.take().map_err(failed)?));
        let Some(p) = held.1.as_ref() else {
            return Err(failed("no process".into()));
        };
        let id = self.calls.fetch_add(1, Ordering::SeqCst);
        let mut told: Vec<(Value, Error)> = vec![];
        let mut go = || -> std::result::Result<Result<Value>, Lost> {
            let mut m = json!({"type": "invoke", "id": id, "kind": kind, "name": name, "input": input, "context": host.context()});
            if let Some(o) = output {
                m["output"] = o.clone();
            }
            p.send(&m)?;
            loop {
                let mut m = p.receive(until)?;
                if m["id"] != id {
                    return Err(Lost::Broken("it answered a call it was not given".into()));
                }
                match m["type"].as_str() {
                    Some("ask") => {
                        let (n, what) =
                            (m["n"].clone(), m["do"].as_str().unwrap_or("").to_string());
                        let mut answer = json!({"type": "answer", "n": n});
                        match host.ask(&what, m["with"].take()) {
                            Ok(v) => answer["ok"] = v,
                            Err(e) => {
                                let seen = seen(&e);
                                answer["error"] = seen.clone();
                                told.push((seen, e));
                            }
                        }
                        p.send(&answer)?;
                    }
                    Some("result") => return Ok(Ok(m["output"].take())),
                    Some("failed") => return Ok(Err(self.believed(&m["error"], reasons, &told))),
                    _ => return Err(Lost::Broken("it wrote a message nobody knows".into())),
                }
            }
        };
        match go() {
            Ok(answer) => {
                if let Some(p) = held.1.take() {
                    self.keep(p);
                }
                answer
            }
            Err(Lost::Late) => Err(budget::late()),
            Err(Lost::Broken(why)) => {
                host.note(json!({"why": why, "said": p.said()}));
                Err(failed(why))
            }
        }
    }

    /// The refusal a guest gives. It may pass on what the Host told it, or refuse for a reason it declared; it cannot speak for others.
    fn believed(&self, e: &Value, reasons: &BTreeSet<String>, told: &[(Value, Error)]) -> Error {
        if let Some((_, e)) = told.iter().rev().find(|(seen, _)| seen == e) {
            return e.clone();
        }
        let wrong = |why: &str| Error::internal(format!("{} failed: {why}", self.id()));
        let message: String = e["message"]
            .as_str()
            .unwrap_or("")
            .chars()
            .take(500)
            .collect();
        let category = match serde_json::from_value(e["category"].clone()) {
            Ok(
                c @ (Category::Invalid
                | Category::NotFound
                | Category::Denied
                | Category::Conflict
                | Category::Unsupported),
            ) => c,
            _ => return wrong(&message),
        };
        match e["reason"].as_str() {
            Some(r) if reasons.contains(r) => Error::reason(category, r, &message),
            Some(_) => wrong("it refused for a reason it does not declare"),
            None => {
                let kind = json!(category);
                Error::new(
                    category,
                    &format!("plugin.{}", kind.as_str().unwrap_or("")),
                    message,
                )
            }
        }
    }
}

/// What a guest learns of a refusal. Why the Host itself failed is not its business.
fn seen(e: &Error) -> Value {
    let message = match e.category {
        Category::Internal => "the Host failed",
        _ => &e.message,
    };
    json!({"category": e.category, "reason": e.reason, "message": message})
}

/// Does this Provider have code? One that only hands over data or Operations has none.
fn answers(p: &Provide) -> bool {
    p.data.is_none() && p.operations.is_empty()
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Plugin for Guest {
    fn manifest(&self) -> Manifest {
        self.0.package.manifest.clone()
    }
    fn isolated(&self) -> bool {
        true
    }
    fn prepare(&self) -> Result<()> {
        self.0.prepare().map_err(Error::internal)
    }
    fn bind(&self, b: &mut Bindings) {
        let m = &self.0.package.manifest;
        for (name, d) in &m.operations {
            let (g, n) = (self.0.clone(), name.clone());
            let reasons: BTreeSet<String> = d.reasons.keys().cloned().collect();
            if d.kind == OpKind::Outbound {
                b.outbound(name, move |out, i| {
                    g.run("operation", &n, &reasons, &i, None, out)
                });
            } else {
                b.op(name, move |tx, i| {
                    g.run("operation", &n, &reasons, &i, None, tx)
                });
            }
        }
        for h in &m.hooks {
            let (g, n) = (self.0.clone(), h.handler.clone());
            let reasons: BTreeSet<String> = m
                .hooks
                .iter()
                .filter(|o| o.handler == h.handler)
                .flat_map(|h| h.reasons.keys().cloned())
                .collect();
            match h.stage {
                Stage::Before => b.before(&h.handler, move |tx, op, i| {
                    let mut at = serve::At(tx, op);
                    let changed = g.run("before", &n, &reasons, i, None, &mut at)?;
                    if !changed.is_null() {
                        *i = changed;
                    }
                    Ok(())
                }),
                Stage::After => b.after(&h.handler, move |tx, op, i, o| {
                    let mut at = serve::At(tx, op);
                    g.run("after", &n, &reasons, i, Some(o), &mut at)
                        .map(|_| ())
                }),
                // refused by the Resolver
                Stage::Around => {}
            }
        }
        for l in &m.listeners {
            let (g, n) = (self.0.clone(), l.id.clone());
            b.listener(&l.id, move |tx, d| {
                g.run("listener", &n, &BTreeSet::new(), &json!(d), None, tx)
                    .map(|_| ())
            });
        }
        for p in m.provides.iter().filter(|p| answers(p)) {
            let (g, n) = (self.0.clone(), p.extension_point.clone());
            b.provide(&p.extension_point, move |tx, i| {
                g.run("provider", &n, &BTreeSet::new(), &i, None, tx)
            });
        }
        let g = self.0.clone();
        b.on_stop(move || g.stop());
    }
}
