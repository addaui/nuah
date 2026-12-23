// SPDX-License-Identifier: Apache-2.0
//! The Hosts a suite can run on. All of them get the same composition, the same made-up people and the same calls.

use crate::run::About;
use crate::suite::Composition;
use nuah_adapters::{AdapterMemory, AdapterPostgres, AdapterSqlite, PolicyRoles, StdClock, StdIds};
use nuah_kernel::{
    guarantees, Auth, CallRequest, Catalog, Category, Core, DbRead, Distribution, Error, Identity,
    Manifest, Millis, Plugin, PortImpl, Problem, Profile, Services,
};
use nuah_worker::{Boundary, Guest, Runtimes};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Somebody made up for one scenario.
#[derive(Debug, Clone)]
pub struct Person {
    pub token: String,
    pub roles: Vec<String>,
}

pub struct Setup<'a> {
    pub name: &'a str,
    pub composition: &'a Composition,
    pub packages: Vec<PathBuf>,
    pub people: &'a BTreeMap<String, Person>,
    /// Only a simulation gives these answers; any other Host says that it cannot.
    pub outside: &'a [crate::suite::Answer],
}
impl Setup<'_> {
    fn no_outside(&self) -> Result<(), NoStart> {
        match self.outside.is_empty() {
            true => Ok(()),
            false => Err(NoStart::Unavailable(
                "answers from outside are given in a simulation only".into(),
            )),
        }
    }
}

pub enum NoStart {
    Refused(Vec<Problem>),
    /// It cannot be tried on this computer.
    Unavailable(String),
}

pub struct Call<'a> {
    pub who: Option<(&'a str, &'a Person)>,
    pub op: &'a str,
    pub input: &'a Value,
    pub key: Option<&'a str>,
    pub contract: Option<&'a str>,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    pub output: Value,
    pub replayed: bool,
}
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub category: Category,
    pub reason: Option<String>,
    pub message: String,
}
impl From<Error> for Refusal {
    /// What a caller outside learns: why the Host itself failed is not told.
    fn from(e: Error) -> Self {
        Refusal {
            reason: e.reason.filter(|_| e.category != Category::Internal),
            category: e.category,
            message: e.message,
        }
    }
}

/// A started composition. Dropping it ends it, with everything it kept.
pub trait Running {
    /// The outer error is a Host that did not answer at all.
    fn call(&self, c: &Call) -> Result<Result<Reply, Refusal>, String>;
}

pub trait Host {
    fn about(&self) -> About;
    fn start(&self, s: &Setup) -> Result<Box<dyn Running>, NoStart>;
}

/// Lets the made-up people of a run in, and nobody else.
pub struct MadeUpPeople(pub BTreeMap<String, Person>);
pub const MADE_UP: &str = "@nuah/auth-made-up";
impl Plugin for MadeUpPeople {
    fn manifest(&self) -> Manifest {
        serde_json::from_value(json!({"id": MADE_UP, "version": "0.1.0", "name": "Made-up people", "fills": "auth",
            "description": "Lets in the people a check made up for itself, for as long as it runs", "safe_reach": "this-computer"}))
        .expect("a Manifest")
    }
    fn fill(&self, _: &Value) -> nuah_kernel::Result<Option<PortImpl>> {
        Ok(Some(PortImpl::Auth(Arc::new(LetsIn(self.0.clone())))))
    }
}
struct LetsIn(BTreeMap<String, Person>);
impl LetsIn {
    fn identity(&self, name: &str) -> Option<Identity> {
        let p = self.0.get(name)?;
        let roles: Vec<&str> = p.roles.iter().map(String::as_str).collect();
        Some(Identity::new(name, name, &roles))
    }
}
/// Their sign-in, for a Host that puts it in the place of the one a Profile chose.
pub fn made_up_auth(people: &BTreeMap<String, Person>) -> Arc<dyn Auth> {
    Arc::new(LetsIn(people.clone()))
}
impl Auth for LetsIn {
    fn name(&self) -> &str {
        MADE_UP
    }
    fn authenticate(
        &self,
        _: &dyn DbRead,
        credential: &str,
        _: Millis,
    ) -> nuah_kernel::Result<Option<Identity>> {
        let found = self.0.iter().find(|(_, p)| p.token == credential);
        Ok(found.and_then(|(n, _)| self.identity(n)))
    }
    fn person(&self, _: &dyn DbRead, subject: &str) -> nuah_kernel::Result<Option<Identity>> {
        Ok(self.identity(subject))
    }
}

/// Where a Core keeps its data while it is checked.
#[derive(Debug, Clone, Default)]
pub enum Database {
    #[default]
    Memory,
    /// A SQLite file made for each composition and removed after it.
    File,
    /// A PostgreSQL server for tests, by its URL. Each composition has a schema of its own, which stays: drop the server afterwards.
    Postgres(String),
}
impl Database {
    /// The plugin, its settings, and what has to go when the composition ends.
    fn open(&self) -> (Arc<dyn Plugin>, Value, Option<Gone>) {
        let own = nuah_kernel::Ids::new_id(&nuah_adapters::RandomIds);
        match self {
            Database::Memory => (Arc::new(AdapterMemory), Value::Null, None),
            Database::File => {
                let dir = std::env::temp_dir().join(format!("nuah-verify-{own}"));
                let _ = std::fs::create_dir_all(&dir);
                let settings = json!({"path": dir.join("nuah.db")});
                (Arc::new(AdapterSqlite), settings, Some(Gone(dir)))
            }
            Database::Postgres(url) => {
                let schema: String = own.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
                let settings =
                    json!({"url": url, "schema": format!("nv_{}", schema.to_lowercase())});
                (Arc::new(AdapterPostgres), settings, None)
            }
        }
    }
    fn gap(&self) -> Option<String> {
        matches!(self, Database::Memory).then(|| {
            "data was kept in memory, not in a database of the kind an instance has".into()
        })
    }
}
struct Gone(PathBuf);
impl Drop for Gone {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn distribution(s: &Setup, db: &Database) -> Result<(Distribution, Option<Gone>), NoStart> {
    s.no_outside()?;
    Boundary::check().map_err(NoStart::Unavailable)?;
    let (keeps, how, gone) = db.open();
    let mut settings = s.composition.settings.clone();
    if !how.is_null() {
        settings.insert(keeps.manifest().id, how);
    }
    let mut plugins: Vec<Arc<dyn Plugin>> = vec![
        keeps,
        Arc::new(PolicyRoles),
        Arc::new(StdClock),
        Arc::new(StdIds),
        Arc::new(MadeUpPeople(s.people.clone())),
    ];
    let have = Runtimes::installed();
    for dir in &s.packages {
        let bad = |e| {
            NoStart::Refused(vec![Problem {
                code: "bad_package".into(),
                plugins: vec![],
                message: e,
                details: Value::Null,
            }])
        };
        let needs = nuah_worker::Package::read(dir).map_err(bad)?.worker.runtime;
        if have.get(&needs).is_none() {
            return Err(NoStart::Unavailable(format!("{needs} is not installed")));
        }
        plugins.push(Arc::new(Guest::open(dir, &have).map_err(bad)?));
    }
    let d = Distribution {
        name: s.name.into(),
        profile: Profile {
            name: s.name.into(),
            enabled: plugins.iter().map(|p| p.manifest().id).collect(),
            grants: s.composition.grants.clone(),
            settings,
            ..Default::default()
        },
        catalog: Catalog(plugins),
    };
    Ok((d, gone))
}
fn core_about(name: &str, db: &Database) -> About {
    About {
        name: name.into(),
        version: env!("CARGO_PKG_VERSION").into(),
        guarantees: guarantees::OFFERED.map(String::from).into(),
        gaps: db.gap().into_iter().collect(),
    }
}

/// The Rust Core, called directly.
#[derive(Default)]
pub struct InProcess;
impl Host for InProcess {
    fn about(&self) -> About {
        core_about("nuah core, called directly", &Database::Memory)
    }
    fn start(&self, s: &Setup) -> Result<Box<dyn Running>, NoStart> {
        let (d, _) = distribution(s, &Database::Memory)?;
        let core = Core::start(&d).map_err(NoStart::Refused)?;
        let services = up(&core)?;
        Ok(Box::new(Direct(core, Some(services))))
    }
}
fn up(core: &Core) -> Result<Services, NoStart> {
    core.start_services().map_err(|e| {
        NoStart::Refused(vec![Problem {
            code: "service".into(),
            plugins: vec![],
            message: e.message,
            details: Value::Null,
        }])
    })
}
/// A Core and what it runs beside it.
pub struct Direct(pub Core, pub Option<Services>);
impl Running for Direct {
    fn call(&self, c: &Call) -> Result<Result<Reply, Refusal>, String> {
        let r = self.0.call(CallRequest {
            credential: c.who.map(|(_, p)| p.token.clone()),
            op: c.op.into(),
            input: c.input.clone(),
            key: c.key.map(String::from),
            contract: c.contract.map(String::from),
        });
        Ok(r.map(|r| Reply {
            output: r.output,
            replayed: r.replayed,
        })
        .map_err(Refusal::from))
    }
}
impl Drop for Direct {
    fn drop(&mut self) {
        if let Some(s) = self.1.take() {
            s.stop();
        }
    }
}

/// The Rust Core behind the Link over HTTP.
#[derive(Default)]
pub struct OverHttp(Database);
impl OverHttp {
    /// The same, with its data in this database.
    pub fn on(db: Database) -> Self {
        OverHttp(db)
    }
}
impl Host for OverHttp {
    fn about(&self) -> About {
        core_about("nuah core, over HTTP", &self.0)
    }
    fn start(&self, s: &Setup) -> Result<Box<dyn Running>, NoStart> {
        let unable = |e: std::io::Error| NoStart::Unavailable(format!("no port: {e}"));
        let free = std::net::TcpListener::bind("127.0.0.1:0").map_err(unable)?;
        let port = free.local_addr().map_err(unable)?.port();
        let (mut d, gone) = distribution(s, &self.0)?;
        d.catalog.0.push(Arc::new(nuah_http::Http::new().on(free)));
        d.profile.enabled.push("@nuah/http".into());
        d.profile
            .grants
            .insert("@nuah/http".into(), vec!["serve".into()]);
        d.profile.settings.insert(
            "@nuah/http".into(),
            json!({"listen": format!("127.0.0.1:{port}")}),
        );
        let core = Core::start(&d).map_err(NoStart::Refused)?;
        let services = up(&core)?;
        Ok(Box::new(Served {
            link: Link::new(port),
            _host: Direct(core, Some(services)),
            _data: gone,
        }))
    }
}
struct Served {
    link: Link,
    _host: Direct,
    // after the Core, which closes it
    _data: Option<Gone>,
}
impl Running for Served {
    fn call(&self, c: &Call) -> Result<Result<Reply, Refusal>, String> {
        self.link.call(c)
    }
}

/// The Host written in JavaScript, in `runtimes/node`.
pub struct NodeHost {
    host: PathBuf,
    withhold: Vec<String>,
}
impl Default for NodeHost {
    fn default() -> Self {
        NodeHost {
            host: PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../runtimes/node/host.mjs"
            )),
            withhold: vec![],
        }
    }
}
impl NodeHost {
    pub fn at(host: PathBuf) -> Self {
        NodeHost {
            host,
            withhold: vec![],
        }
    }
    /// Let it offer less than it could.
    pub fn withholding(mut self, guarantees: &[&str]) -> Self {
        self.withhold = guarantees.iter().map(|g| g.to_string()).collect();
        self
    }
}
impl Host for NodeHost {
    fn about(&self) -> About {
        let said = Command::new("node").arg(&self.host).arg("--about").output();
        let v: Value = said
            .ok()
            .and_then(|o| serde_json::from_slice(&o.stdout).ok())
            .unwrap_or_default();
        let list =
            |k: &str| -> Vec<String> { serde_json::from_value(v[k].clone()).unwrap_or_default() };
        About {
            name: v["name"].as_str().unwrap_or("nuah on node").into(),
            version: v["version"].as_str().unwrap_or("").into(),
            guarantees: list("guarantees")
                .into_iter()
                .filter(|g| !self.withhold.contains(g))
                .collect(),
            gaps: list("gaps"),
        }
    }
    fn start(&self, s: &Setup) -> Result<Box<dyn Running>, NoStart> {
        s.no_outside()?;
        let gone = |e: String| NoStart::Unavailable(format!("the Host on node: {e}"));
        let mut child = Ended(
            Command::new("node")
                .arg(&self.host)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| gone(e.to_string()))?,
        );
        let people: BTreeMap<&str, Value> = s
            .people
            .iter()
            .map(|(n, p)| (p.token.as_str(), json!({"subject": n, "roles": p.roles})))
            .collect();
        // a run of a suite trusts the packages it names; the Host still refuses one that must be isolated
        let order = json!({"packages": s.packages, "grants": s.composition.grants, "settings": s.composition.settings,
            "people": people, "trust": true, "withhold": self.withhold});
        // kept open: the Host ends when it closes
        let mut stdin = child
            .0
            .stdin
            .take()
            .ok_or_else(|| gone("no input".into()))?;
        writeln!(stdin, "{order}").map_err(|e| gone(e.to_string()))?;
        child.0.stdin = Some(stdin);
        let mut line = String::new();
        let out = child
            .0
            .stdout
            .take()
            .ok_or_else(|| gone("no output".into()))?;
        BufReader::new(out)
            .read_line(&mut line)
            .map_err(|e| gone(e.to_string()))?;
        let v: Value =
            serde_json::from_str(&line).map_err(|_| gone(format!("it said {line:?}")))?;
        if let Some(ps) = v.get("refused") {
            let ps: Vec<Problem> =
                serde_json::from_value(ps.clone()).map_err(|e| gone(e.to_string()))?;
            return Err(NoStart::Refused(ps));
        }
        let port = v["port"]
            .as_u64()
            .ok_or_else(|| gone("it named no port".into()))?;
        Ok(Box::new(OnNode {
            link: Link::new(port as u16),
            _child: child,
        }))
    }
}
struct Ended(Child);
impl Drop for Ended {
    fn drop(&mut self) {
        // closing its input ends it, with its plugins; only one that does not listen is killed
        drop(self.0.stdin.take());
        for _ in 0..100 {
            if matches!(self.0.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
struct OnNode {
    link: Link,
    _child: Ended,
}
impl Running for OnNode {
    fn call(&self, c: &Call) -> Result<Result<Reply, Refusal>, String> {
        self.link.call(c)
    }
}

/// A caller of the Link over HTTP on this computer, with one connection it keeps.
pub struct Link {
    port: u16,
    line: Mutex<Option<BufReader<TcpStream>>>,
}
impl Link {
    pub fn new(port: u16) -> Link {
        Link {
            port,
            line: Mutex::new(None),
        }
    }
    pub fn call(&self, c: &Call) -> Result<Result<Reply, Refusal>, String> {
        let mut head = String::new();
        if let Some((_, p)) = c.who {
            head += &format!("Authorization: Bearer {}\r\n", p.token);
        }
        if let Some(k) = c.key {
            head += &format!("Idempotency-Key: {k}\r\n");
        }
        if let Some(k) = c.contract {
            head += &format!("X-Nuah-Contract: {k}\r\n");
        }
        let v = self
            .post(&format!("/link/call/{}", c.op), &head, &c.input.to_string())
            .map_err(|e| format!("the Host did not answer: {e}"))?;
        if v["ok"] == true {
            return Ok(Ok(Reply {
                output: v["output"].clone(),
                replayed: v["replayed"] == true,
            }));
        }
        let e: Error = serde_json::from_value(v["error"].clone())
            .map_err(|e| format!("it answered {v}: {e}"))?;
        Ok(Err(e.into()))
    }
    fn post(&self, path: &str, head: &str, body: &str) -> std::io::Result<Value> {
        let mut held = self.line.lock().unwrap_or_else(|e| e.into_inner());
        // a connection that fails is not used again, and nothing is sent twice
        let mut line = match held.take() {
            Some(l) => l,
            None => {
                let s = TcpStream::connect(("127.0.0.1", self.port))?;
                s.set_nodelay(true)?;
                s.set_read_timeout(Some(Duration::from_secs(60)))?;
                BufReader::new(s)
            }
        };
        let request = format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nX-Nuah-Face: verify\r\n{head}Content-Length: {}\r\n\r\n{body}",
            self.port,
            body.len()
        );
        line.get_mut().write_all(request.as_bytes())?;
        let (mut length, mut close, mut text) = (0usize, false, String::new());
        loop {
            text.clear();
            if line.read_line(&mut text)? == 0 {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            let l = text.trim().to_ascii_lowercase();
            if l.is_empty() {
                break;
            }
            if let Some(n) = l.strip_prefix("content-length:") {
                length = n.trim().parse().map_err(std::io::Error::other)?;
            }
            close |= l == "connection: close";
        }
        let mut answer = vec![0; length];
        line.read_exact(&mut answer)?;
        if !close {
            *held = Some(line);
        }
        serde_json::from_slice(&answer).map_err(std::io::Error::other)
    }
}
