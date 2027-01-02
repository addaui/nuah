// SPDX-License-Identifier: Apache-2.0
//! What a plugin is in code: a Manifest plus handlers attached to the names the Manifest declares,
//! and the [`Tx`] a handler works through.

use crate::core::Inner;
use crate::db::*;
use crate::error::{Category, Error, Result};
use crate::manifest::{Manifest, OpKind};
use crate::ports::{Auth, Clock, Ids, Net, Policy};
use crate::references::{RefKind, Reference};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

pub type OpFn = Arc<dyn Fn(&mut Tx, Value) -> Result<Value> + Send + Sync>;
pub type OutboundFn = Arc<dyn Fn(&mut Outbound, Value) -> Result<Value> + Send + Sync>;
pub type RulesFn = Arc<dyn Fn(&mut Tx, &Value) -> Result<()> + Send + Sync>;
pub type BeforeFn = Arc<dyn Fn(&mut Tx, &str, &mut Value) -> Result<()> + Send + Sync>;
pub type Next<'a> = &'a mut dyn FnMut(&mut Tx, Value) -> Result<Value>;
pub type AroundFn = Arc<
    dyn for<'a, 'b, 'c> Fn(&'a mut Tx<'b>, &str, Value, Next<'c>) -> Result<Value> + Send + Sync,
>;
pub type AfterFn = Arc<dyn Fn(&mut Tx, &str, &Value, &Value) -> Result<()> + Send + Sync>;
pub type ListenerFn = Arc<dyn Fn(&mut Tx, &Delivery) -> Result<()> + Send + Sync>;
pub type ScopeFn = Arc<dyn Fn(&dyn DbRead, &str, &str) -> Result<bool> + Send + Sync>;
pub type ResourceFn = Arc<
    dyn Fn(&dyn DbRead, &crate::ports::Identity, &str) -> Result<Option<Vec<String>>> + Send + Sync,
>;

/// An Event handed to a Listener, with where it came from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Delivery {
    pub seq: u64,
    pub at: Millis,
    pub actor: String,
    pub operation: String,
    pub event: Event,
    /// The member of the import it came through, when the Listener names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member: Option<String>,
}

/// The implementation a core-Port Adapter hands the kernel.
#[derive(Clone)]
pub enum PortImpl {
    Db(Arc<dyn Db>),
    Auth(Arc<dyn Auth>),
    Policy(Arc<dyn Policy>),
    Clock(Arc<dyn Clock>),
    Ids(Arc<dyn Ids>),
    Net(Arc<dyn Net>),
    Secrets(Arc<dyn crate::ports::Secrets>),
    Log(Arc<dyn crate::telemetry::LogAdapter>),
    Trace(Arc<dyn crate::telemetry::TraceAdapter>),
    Metric(Arc<dyn crate::telemetry::MetricAdapter>),
    Heartbeat(Arc<dyn crate::telemetry::HeartbeatAdapter>),
}

#[derive(Default)]
pub struct Bindings {
    pub(crate) ops: BTreeMap<String, OpFn>,
    pub(crate) outbound: BTreeMap<String, OutboundFn>,
    pub(crate) rules: BTreeMap<String, RulesFn>,
    pub(crate) before: BTreeMap<String, BeforeFn>,
    pub(crate) around: BTreeMap<String, AroundFn>,
    pub(crate) after: BTreeMap<String, AfterFn>,
    pub(crate) listeners: BTreeMap<String, ListenerFn>,
    pub(crate) scopes: BTreeMap<String, ScopeFn>,
    pub(crate) resources: BTreeMap<String, ResourceFn>,
    pub(crate) provides: BTreeMap<String, OpFn>,
    pub(crate) disposers: Vec<Arc<dyn Fn() + Send + Sync>>,
}

impl Bindings {
    /// What this plugin closes when the Core stops (an open file, a connection, a thread it started). Run after the services
    /// have stopped, in the reverse of the order plugins are started, each with a time limit ([ADR 0135]).
    ///
    /// [ADR 0135]: https://madar.addaui.com/#/p/c732d1c1f2a8405da02ddc3cf964557c?tab=knowledge&page=423f1889730140fa86c845229cc0f610
    pub fn on_stop<F>(&mut self, f: F)
    where
        F: Fn() + Send + Sync + 'static,
    {
        self.disposers.push(Arc::new(f));
    }
    pub fn op<F>(&mut self, name: &str, f: F)
    where
        F: Fn(&mut Tx, Value) -> Result<Value> + Send + Sync + 'static,
    {
        self.ops.insert(name.into(), Arc::new(f));
    }
    /// The handler of an Operation declared with kind `outbound` ([ADR 0040]): it has no transaction.
    ///
    /// [ADR 0040]: https://docs.addaui.com/nuah/adr/0040-outbound-operations-run-outside-the-transaction-and-reach-the-network-through-a-net-port/
    pub fn outbound<F>(&mut self, name: &str, f: F)
    where
        F: Fn(&mut Outbound, Value) -> Result<Value> + Send + Sync + 'static,
    {
        self.outbound.insert(name.into(), Arc::new(f));
    }
    /// What decides the `rules` an Operation declares. It is asked just before the handler, about the input the handler gets, after every
    /// Hook that may change it. It only reads. When it refuses, no Hook can make the work go on.
    pub fn rules<F>(&mut self, op: &str, f: F)
    where
        F: Fn(&mut Tx, &Value) -> Result<()> + Send + Sync + 'static,
    {
        self.rules.insert(op.into(), Arc::new(f));
    }
    pub fn before<F>(&mut self, name: &str, f: F)
    where
        F: Fn(&mut Tx, &str, &mut Value) -> Result<()> + Send + Sync + 'static,
    {
        self.before.insert(name.into(), Arc::new(f));
    }
    pub fn around<F>(&mut self, name: &str, f: F)
    where
        F: for<'a, 'b, 'c> Fn(&'a mut Tx<'b>, &str, Value, Next<'c>) -> Result<Value>
            + Send
            + Sync
            + 'static,
    {
        self.around.insert(name.into(), Arc::new(f));
    }
    pub fn after<F>(&mut self, name: &str, f: F)
    where
        F: Fn(&mut Tx, &str, &Value, &Value) -> Result<()> + Send + Sync + 'static,
    {
        self.after.insert(name.into(), Arc::new(f));
    }
    pub fn listener<F>(&mut self, name: &str, f: F)
    where
        F: Fn(&mut Tx, &Delivery) -> Result<()> + Send + Sync + 'static,
    {
        self.listeners.insert(name.into(), Arc::new(f));
    }
    /// Answer whether a Subject is in a Scope (an Event's audience).
    ///
    /// The resolver gets the database whole, not filtered by the plugin's Read declaration (it answers with grants, never
    /// with data). Every field of another plugin's Collection it reads must still be named in the plugin's `data.reads`,
    /// so the owner cannot rename or remove it without the Resolver saying so ([ADR 0091]).
    ///
    /// [ADR 0091]: https://docs.addaui.com/nuah/adr/0091-plugins-declare-one-schema-nuah-upgrades-their-data-from-it-and-refuses-changes-that-would-lose-data/
    pub fn scope<F>(&mut self, name: &str, f: F)
    where
        F: Fn(&dyn DbRead, &str, &str) -> Result<bool> + Send + Sync + 'static,
    {
        self.scopes.insert(name.into(), Arc::new(f));
    }
    /// Answer for a resource type: the permissions this Identity holds on the resource, or `None` when
    /// it does not exist for them.
    ///
    /// The resolver gets the database whole, not filtered by the plugin's Read declaration (it answers with grants, never
    /// with data). Every field of another plugin's Collection it reads must still be named in the plugin's `data.reads`,
    /// so the owner cannot rename or remove it without the Resolver saying so ([ADR 0091]).
    ///
    /// [ADR 0091]: https://docs.addaui.com/nuah/adr/0091-plugins-declare-one-schema-nuah-upgrades-their-data-from-it-and-refuses-changes-that-would-lose-data/
    pub fn resource<F>(&mut self, kind: &str, f: F)
    where
        F: Fn(&dyn DbRead, &crate::ports::Identity, &str) -> Result<Option<Vec<String>>>
            + Send
            + Sync
            + 'static,
    {
        self.resources.insert(kind.into(), Arc::new(f));
    }
    /// Fill an Extension point.
    pub fn provide<F>(&mut self, extension_point: &str, f: F)
    where
        F: Fn(&mut Tx, Value) -> Result<Value> + Send + Sync + 'static,
    {
        self.provides.insert(extension_point.into(), Arc::new(f));
    }
}

/// What a service gets when the Core starts it: the Link (a `Core` handle) and its own Settings.
pub struct ServiceContext {
    /// The Core as this plugin may use it: calls that carry a credential, calls as the plugin itself, and calls under a delegation.
    pub core: crate::core::Core,
    pub settings: Value,
}

/// A plugin's long-running part, for example a Projection listening on a socket. It runs in the Core's
/// process, on threads of its own ([ADR 0031]). The kernel stops it when the Core's services stop.
///
/// [ADR 0031]: https://docs.addaui.com/nuah/adr/0031-products-add-to-nuah-and-never-edit-it-ports-declare-cardinality-projections-are-plugins/
pub trait Service: Send {
    /// Stop and wait until it has. Called once; must not hang.
    fn stop(self: Box<Self>);
    /// How to ask this service whether it is well, from any thread, while it runs ([ADR 0135]). The Core lists the answer
    /// among its health checks, under the plugin's id, and reports `degraded` when it says not ok. The default is "no probe".
    ///
    /// [ADR 0135]: https://madar.addaui.com/#/p/c732d1c1f2a8405da02ddc3cf964557c?tab=knowledge&page=423f1889730140fa86c845229cc0f610
    fn health_probe(&self) -> Option<HealthProbe> {
        None
    }
}

/// Answers whether a service is well, with a short detail.
pub type HealthProbe = Arc<dyn Fn() -> (bool, String) + Send + Sync>;

pub trait Plugin: Send + Sync {
    fn manifest(&self) -> Manifest;
    /// The built files of this plugin's Browser modules, by the path the Manifest's `browser` map names (`index.js`) and
    /// any file they load. Served at `/plugins/<scope>/<name>/<path>` while the plugin is enabled ([ADR 0095]).
    ///
    /// [ADR 0095]: https://docs.addaui.com/nuah/adr/0095-plugins-ship-browser-modules-for-another-plugins-host-and-require-an-extension-point-at-a-version-never-a-plugin-by-id/
    fn browser_files(&self) -> &'static [(&'static str, &'static [u8])] {
        &[]
    }
    /// Attach handlers to the names the Manifest declares. Must not touch the outside world.
    fn bind(&self, _b: &mut Bindings) {}
    /// Does its code run in a process of its own, behind a boundary the Host enforces? Asked when the Manifest says `runtime: worker`:
    /// code in the program must not pass for it.
    fn isolated(&self) -> bool {
        false
    }
    /// Called once the choices resolve, before anything is opened: make sure this plugin can run as declared. An error stops the start.
    fn prepare(&self) -> Result<()> {
        Ok(())
    }
    /// For an Adapter: build what fills the Port, from the plugin's Settings.
    fn fill(&self, _settings: &Value) -> Result<Option<PortImpl>> {
        Ok(None)
    }
    /// Start the plugin's long-running part. Called once the Core is ready, and only for a plugin whose
    /// Manifest asks for the capability `serve` (which the Profile must grant). Return `None` to run nothing.
    fn serve(&self, _ctx: ServiceContext) -> Result<Option<Box<dyn Service>>> {
        Ok(None)
    }
    /// Called once, when this plugin's data is new (nothing stored yet): put what a first start needs (seed accounts
    /// from the Settings, for example). Not called on an upgrade.
    fn init_data(&self, _tx: &mut Tx) -> Result<()> {
        Ok(())
    }
    /// The references in `body` that the schema cannot mark, for a Collection that declares `x-extracts` (ADR 0244): the pictures
    /// inside a rich text, for example. Called on every write and when the record is made again; it must depend on `body` alone,
    /// and name only the targets `x-extracts` lists. Raise its `version` when this reads differently.
    fn references(&self, _collection: &str, _body: &Value) -> Vec<crate::references::Reference> {
        vec![]
    }
    /// An Upgrade step ([ADR 0091]): called for every batch of every Collection when the data moves past a Data version
    /// listed in `steps`, after the kernel applied the declared renames, removals and defaults. `batch` holds the
    /// Documents (id, body) under their new Collection name `collection`; change bodies in place, remove an entry to
    /// delete that Document, push one to create it. The kernel writes the batch afterwards and checks each body against
    /// the new schema. The work for one batch and the runner's progress commit together.
    ///
    /// [ADR 0091]: https://docs.addaui.com/nuah/adr/0091-plugins-declare-one-schema-nuah-upgrades-their-data-from-it-and-refuses-changes-that-would-lose-data/
    fn upgrade(
        &self,
        _to: u32,
        _collection: &str,
        _batch: &mut Vec<(String, Value)>,
        _tx: &mut Tx,
    ) -> Result<()> {
        Ok(())
    }
}

pub(crate) enum Handle<'a> {
    R(&'a dyn DbRead),
    W(&'a mut dyn DbWrite),
}

/// What a plugin works through while it handles one request: the data it owns (and may read), the
/// Events it may emit, other plugins it may call. The kernel builds it; a plugin cannot forge one.
pub struct Tx<'a> {
    pub(crate) inner: &'a Inner,
    pub(crate) plugin: String,
    pub(crate) who: &'a crate::ports::Identity,
    pub(crate) request: &'a str,
    pub(crate) h: Handle<'a>,
    pub(crate) events: &'a mut Vec<Event>,
    pub(crate) docs: &'a mut Vec<DocRef>,
    /// Signals sent in this transaction: handed to Pulse after the commit, never stored.
    pub(crate) signals: Vec<Event>,
    pub(crate) depth: u32,
    /// Values this plugin read or wrote in fields its schema marks `x-secret`: kept out of Events, Signals and logs.
    pub(crate) secrets: std::sync::Mutex<Vec<String>>,
    /// The data of the `provides` entry a Provider is being called for; `Null` outside such a call.
    pub(crate) provide_data: Value,
    /// The kernel's own work (first data, an upgrade), done for nobody: what is there may be pointed at and seen.
    pub(crate) system: bool,
}

/// The body field the Core keeps the person in for a `per_subject` Collection. A plugin can neither set nor see it.
const SUBJECT: &str = "_subject";

impl Tx<'_> {
    /// Remove sealed credentials bound to the closed person. Installation
    /// credentials use a separate, empty subject and cannot match this scope.
    pub fn remove_account_secrets(&mut self, subject: &str) -> Result<usize> {
        self.check_account_lifecycle(subject)?;
        let query = Query::new().eq("subject", subject).limit(200);
        let now = self.now();
        let mut removed = 0;
        loop {
            let page = self.rd().query(SECRETS, &query)?;
            if page.items.is_empty() {
                return Ok(removed);
            }
            for row in page.items {
                self.wr()?.delete(SECRETS, &row.id, Expect::Rev(row.rev), now)?;
                removed += 1;
            }
        }
    }

    /// Summarize declared account-owned data without returning document IDs or values.
    /// Collection ownership and schemas come from stored metadata, including for
    /// disabled plugins. Shared collections require a separate steward decision.
    pub fn account_data_coverage(&self, subject: &str) -> Result<Value> {
        self.check_account_lifecycle(subject)?;
        let stored = crate::cleanup::meta_with(self.rd(), "schema:")?
            .into_iter()
            .collect::<BTreeMap<_, _>>();
        let mut known = Vec::new();
        let mut unclassified = BTreeMap::<String, usize>::new();
        for (collection, meta) in crate::cleanup::meta_with(self.rd(), "collection:")? {
            let plugin = meta["owner"].as_str().unwrap_or_default();
            let schema = stored.get(plugin)
                .and_then(|value| value["file"]["collections"].get(&collection));
            let Some(schema) = schema.filter(|schema| crate::upgrade::is_per_subject(schema)) else {
                *unclassified.entry(plugin.to_owned()).or_default() += 1;
                continue;
            };
            let query = Query::new().eq(SUBJECT, subject).limit(200);
            let mut count = 0;
            let mut offset = 0;
            let mut more = false;
            loop {
                let page = self.rd().query(&collection, &query.clone().offset(offset))?;
                count += page.items.len();
                let Some(next) = page.next.filter(|next| *next > offset) else { break; };
                if count >= 1000 {
                    more = true;
                    break;
                }
                offset = next;
            }
            if count > 0 {
                known.push(json!({"plugin":plugin,"collection":collection,"documents":count,"more":more,
                    "active":self.inner.plan.active.contains_key(plugin),
                    "lifecycle":schema["x-lifecycle"],"keep_days":schema["x-keep-days"]}));
            }
        }
        Ok(json!({"collections":known,"unclassified":unclassified}))
    }
}

// An empty subject cannot be used by the per-person secret methods.
fn instance_secret_id(plugin: &str, setting: &str) -> String {
    format!("{plugin}\u{1f}\u{1f}{setting}")
}

fn environment_setting<'a>(inner: &'a Inner, plugin: &str, key: &str) -> Result<&'a Value> {
    let spec = inner.plan.active.get(plugin)
        .and_then(|part| part.manifest.settings_schema["properties"].get(key))
        .filter(|spec| spec["x-environment"].as_str().is_some_and(|name| !name.is_empty()));
    spec.ok_or_else(|| Error::not_found("declared environment setting"))
}

impl<'a> Tx<'a> {
    pub fn who(&self) -> &crate::ports::Identity {
        self.who
    }
    pub fn request_id(&self) -> &str {
        self.request
    }
    /// Look into the running composition for this person. The plugin decides who may see everything and asks that first
    /// ([`Tx::holds`]); everybody else is shown `Sight::Own`.
    pub fn inspection(
        &self,
        sight: crate::inspection::Sight,
    ) -> Result<crate::inspection::Inspection<'_>> {
        self.inner.check_capability(&self.plugin, "inspect")?;
        Ok(crate::inspection::Inspection {
            inner: self.inner,
            who: self.who,
            sight,
        })
    }
    /// Does this person hold a permission of this plugin, by their Roles and within the key they came in with?
    pub fn holds(&self, permission: &str) -> Result<bool> {
        let own = self.inner.plan.active.get(&self.plugin);
        if !own.is_some_and(|a| a.manifest.permissions.contains_key(permission)) {
            return Err(Error::internal(format!(
                "{permission} is no permission of {}",
                self.plugin
            )));
        }
        Ok(self.inner.holds(self.who, permission, None))
    }

    /// The data of the `provides` entry this Provider is being called for ([ADR 0167]): a plugin that declares several entries for
    /// one Extension point has one handler, called once per entry. `Null` when the entry declares none, and outside a Provider call.
    ///
    /// [ADR 0167]: https://madar.addaui.com/#/p/c732d1c1f2a8405da02ddc3cf964557c?tab=knowledge&page=4e86f3afc3ed4305a890c533e9526a4d
    pub fn provide_data(&self) -> Value {
        self.provide_data.clone()
    }
    pub fn plugin_id(&self) -> &str {
        &self.plugin
    }
    pub fn now(&self) -> Millis {
        self.inner.clock.now()
    }
    pub fn new_id(&self) -> String {
        self.inner.ids.new_id()
    }
    /// Write a log record under this plugin's id, with the request id. The level is checked first.
    pub fn log(&self, level: crate::telemetry::Level, key: &str, fields: Value) {
        let t = &self.inner.telemetry;
        if t.enabled(level, &self.plugin) {
            let fields = self.redacted(fields);
            t.log(crate::telemetry::record(
                self.inner.clock.now(),
                level,
                &self.plugin,
                key,
                fields,
                None,
                Some(self.request),
            ));
        }
    }
    /// The Core's counters, gauges and histograms. Name a metric after the plugin (`tasks_created_total`).
    pub fn metrics(&self) -> &crate::telemetry::Metrics {
        &self.inner.telemetry.metrics
    }
    /// The Settings the operator gave this plugin in the Profile (null when none).
    pub fn settings(&self) -> Value {
        self.inner
            .settings
            .get(&self.plugin)
            .cloned()
            .unwrap_or(Value::Null)
    }
    /// Does the data Adapter provide this feature (see [`feature`](crate::feature))? For a plugin that
    /// `prefers` a feature and takes another path without it.
    /// The font data of every enabled font plugin (ADR 0090), for an operation that describes fonts to a reader.
    pub fn font_data(&self) -> Vec<Value> {
        self.inner
            .plan
            .active
            .values()
            .filter_map(|a| a.manifest.fonts.clone())
            .collect()
    }
    /// The personal settings the active plugins declare, as [`Core::person_settings`] lists them. Read only.
    pub fn person_settings(&self) -> Vec<Value> {
        self.inner.person_settings()
    }
    /// What the active Face called `face` says it can show, when it says.
    pub fn face_offers(&self, face: &str) -> Option<crate::face::FaceOffers> {
        self.inner.face_offers(face)
    }
    /// The ids of the active themes, so a chosen one can be checked.
    pub fn theme_ids(&self) -> Vec<String> {
        self.inner.theme_ids()
    }
    pub fn has_feature(&self, name: &str) -> bool {
        self.inner.features.has(name)
    }
    /// Who signs in under this name, with the stable `subject` other plugins store ([`Auth::find`](crate::ports::Auth::find)).
    pub fn find_person(&self, name: &str) -> Result<Option<crate::ports::Identity>> {
        self.inner.auth.find(self.rd(), name)
    }
    /// Does this instance have accounts people sign in to (see [`Auth::has_accounts`](crate::ports::Auth::has_accounts))?
    pub fn has_accounts(&self) -> bool {
        self.inner.auth.has_accounts()
    }
    pub fn is_query(&self) -> bool {
        matches!(self.h, Handle::R(_))
    }

    pub(crate) fn rd(&self) -> &dyn DbRead {
        match &self.h {
            Handle::R(r) => *r,
            Handle::W(w) => &**w,
        }
    }
    pub(crate) fn wr(&mut self) -> Result<&mut dyn DbWrite> {
        match &mut self.h {
            Handle::R(_) => Err(Error::internal("a Query may not write")),
            Handle::W(w) => Ok(&mut **w),
        }
    }

    /// For a `per_subject` Collection, the signed-in person; `None` for any other. A caller with no subject is refused.
    fn subject_for(&self, collection: &str) -> Result<Option<String>> {
        if self.plugin.is_empty()
            || !self
                .inner
                .plan
                .active
                .values()
                .any(|a| a.manifest.data.per_subject.contains(collection))
        {
            return Ok(None);
        }
        let subject = &self.who().subject;
        if subject.is_empty() {
            return Err(Error::unauthenticated());
        }
        Ok(Some(subject.clone()))
    }
    /// Conditions and ordering may not name the reserved field.
    fn refuse_subject_paths<'p>(&self, mut paths: impl Iterator<Item = &'p str>) -> Result<()> {
        if paths.any(|f| f.split('.').next() == Some(SUBJECT)) {
            return Err(Error::internal(format!(
                "{SUBJECT} is kept by the Core; a plugin may not name it"
            )));
        }
        Ok(())
    }
    /// Take the person out of a document a plugin is about to see; `None` if the document is another person's.
    fn mine(&self, subject: &Option<String>, mut d: Doc) -> Option<Doc> {
        let Some(s) = subject else { return Some(d) };
        let o = d.body.as_object_mut()?;
        (o.remove(SUBJECT)
            .and_then(|v| v.as_str().map(String::from))
            .as_deref()
            == Some(s.as_str()))
        .then_some(d)
    }
    fn with_subject(subject: &Option<String>, conds: &[Cond]) -> Vec<Cond> {
        let mut v = conds.to_vec();
        if let Some(s) = subject {
            v.push(Cond {
                field: SUBJECT.into(),
                op: Cmp::Eq,
                value: Value::String(s.clone()),
            });
        }
        v
    }
    /// Remember the values of the `x-secret` fields of a document of `collection`.
    /// Where a person's secret of this plugin is kept ([ADR 0138]); needs the capability `secrets`.
    ///
    /// [ADR 0138]: https://madar.addaui.com/#/p/c732d1c1f2a8405da02ddc3cf964557c?tab=knowledge&page=12864c0f5dba4225887439c5714e66a0
    fn secret_id(&self, name: &str) -> Result<String> {
        self.inner.check_capability(&self.plugin, "secrets")?;
        let subject = &self.who().subject;
        if subject.is_empty() || name.is_empty() {
            return Err(Error::unauthenticated());
        }
        Ok(format!("{}\u{1f}{}\u{1f}{}", self.plugin, subject, name))
    }
    /// Keep a secret of the signed-in person for this plugin, replacing an earlier one. No Operation can read it back: only
    /// this plugin's own outbound work can use it ([`Outbound::secret`]). It is hidden from Events and logs from now on.
    pub fn set_secret(&mut self, name: &str, value: &str) -> Result<()> {
        let id = self.secret_id(name)?;
        let (now, plugin, subject) = (self.now(), self.plugin.clone(), self.who().subject.clone());
        // of a short secret the last four characters would tell too much
        let length = value.chars().count();
        let hint: String = match length >= 8 {
            true => value.chars().skip(length - 4).collect(),
            false => String::new(),
        };
        crate::hush::note(value);
        let sealed = self.inner.vault.seal(&id, value)?;
        self.wr()?.put(SECRETS, &id, &plugin, json!({"plugin": plugin, "subject": subject, "name": name, "sealed": sealed, "hint": hint}), Expect::Any, now)?;
        let mut seen = self.secrets.lock().unwrap_or_else(|e| e.into_inner());
        if !value.is_empty() && !seen.iter().any(|x| x == value) {
            seen.push(value.to_string());
        }
        Ok(())
    }
    /// Remove the person's secret; true when there was one.
    pub fn delete_secret(&mut self, name: &str) -> Result<bool> {
        let id = self.secret_id(name)?;
        let now = self.now();
        Ok(self.wr()?.delete(SECRETS, &id, Expect::Any, now)?.is_some())
    }
    /// Whether the person has this secret, and its last four characters: all a plugin can show of it.
    pub fn secret_hint(&self, name: &str) -> Result<Option<String>> {
        let id = self.secret_id(name)?;
        Ok(self
            .rd()
            .get(SECRETS, &id)?
            .filter(|d| !d.deleted)
            .map(|d| d.body["hint"].as_str().unwrap_or("").to_string()))
    }

    /// Inspect status only for environment settings declared by the active plugins.
    pub fn environment_overview(&self) -> Result<Value> {
        self.inner.check_capability(&self.plugin, "environment")?;
        let mut entries = Vec::new();
        for (plugin, part) in &self.inner.plan.active {
            let schema = &part.manifest.settings_schema;
            let Some(properties) = schema["properties"].as_object() else { continue; };
            for (key, spec) in properties {
                let Some(variable) = spec["x-environment"].as_str().filter(|value| !value.is_empty()) else { continue; };
                let writable = spec["x-secret"] == true && spec["type"] == "string"
                    && self.inner.check_capability(plugin, "secrets").is_ok();
                let saved = writable && self.rd().get(SECRETS, &instance_secret_id(plugin, key))?
                    .is_some_and(|doc| !doc.deleted);
                let configured = self.inner.settings.get(plugin).and_then(|settings| settings.get(key))
                    .is_some_and(|value| !value.is_null() && value.as_str() != Some(""));
                let required = spec["x-environment-required"] == true
                    || schema["required"].as_array().is_some_and(|fields| fields.iter().any(|field| field == key.as_str()));
                entries.push(json!({"plugin":plugin,"plugin_name":part.manifest.name,
                    "key":key,"variable":variable,"label":spec["title"].as_str().unwrap_or(key),
                    "required":required,"secret":spec["x-secret"] == true,"writable":writable,
                    "source":if saved { "vault" } else if configured { "profile" } else { "missing" }}));
            }
        }
        Ok(json!({"items":entries}))
    }

    /// Set a declared installation-wide credential without exposing its value to the Console.
    pub fn set_instance_secret(&mut self, plugin: &str, key: &str, value: Option<&str>) -> Result<bool> {
        self.inner.check_capability(&self.plugin, "environment")?;
        if self.who.subject.is_empty() || self.who.via.is_some() || self.who.limits.is_some() || self.who.acting_for.is_some()
            || self.who.roles.iter().any(|role| role.starts_with("plugin:")) {
            return Err(Error::denied("An installation credential must be changed by a signed-in person"));
        }
        self.inner.check_capability(plugin, "secrets")?;
        let spec = environment_setting(self.inner, plugin, key)?;
        if spec["x-secret"] != true || spec["type"] != "string" {
            return Err(Error::denied("This environment setting cannot be saved as a credential"));
        }
        let id = instance_secret_id(plugin, key);
        let now = self.now();
        if let Some(value) = value {
            crate::hush::note(value);
            crate::schema::validate(spec, &json!(value))?;
            let sealed = self.inner.vault.seal(&id, value)?;
            self.wr()?.put(SECRETS, &id, plugin, json!({"plugin":plugin,"subject":"",
                "name":key,"sealed":sealed,"hint":""}), Expect::Any, now)?;
            Ok(true)
        } else {
            Ok(self.wr()?.delete(SECRETS, &id, Expect::Any, now)?.is_some())
        }
    }

    /// Check whether this plugin's declared credential is available, without reading its value.
    pub fn instance_secret_configured(&self, name: &str) -> Result<bool> {
        self.inner.check_capability(&self.plugin, "secrets")?;
        let spec = environment_setting(self.inner, &self.plugin, name)?;
        if spec["x-secret"] != true {
            return Err(Error::denied("This environment setting is not a credential"));
        }
        Ok(self.rd().get(SECRETS, &instance_secret_id(&self.plugin, name))?
            .is_some_and(|doc| !doc.deleted)
            || self.settings()[name].as_str().is_some_and(|value| !value.is_empty()))
    }
    fn note_secrets(&self, collection: &str, body: &Value) {
        let Some(fields) = self
            .inner
            .plan
            .active
            .values()
            .find_map(|a| a.manifest.data.secrets.get(collection))
        else {
            return;
        };
        let mut seen = self.secrets.lock().unwrap_or_else(|e| e.into_inner());
        for f in fields {
            if let Some(v) = body
                .get(f)
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
            {
                if !seen.iter().any(|x| x == v) {
                    crate::hush::note(v);
                    seen.push(v.to_string());
                }
            }
        }
    }
    /// `data` with every remembered secret replaced, for an Event, a Signal or a log line.
    fn redacted(&self, data: Value) -> Value {
        let seen = self.secrets.lock().unwrap_or_else(|e| e.into_inner());
        if seen.is_empty() {
            return data;
        }
        fn go(v: Value, secrets: &[String]) -> Value {
            match v {
                Value::String(mut s) => {
                    for x in secrets {
                        if s.contains(x.as_str()) {
                            s = s.replace(x.as_str(), "[secret]");
                        }
                    }
                    Value::String(s)
                }
                Value::Array(a) => Value::Array(a.into_iter().map(|x| go(x, secrets)).collect()),
                Value::Object(o) => {
                    Value::Object(o.into_iter().map(|(k, x)| (k, go(x, secrets))).collect())
                }
                other => other,
            }
        }
        go(data, &seen)
    }
    fn seen(&self, collection: &str, d: Doc) -> Doc {
        self.note_secrets(collection, &d.body);
        d
    }

    fn may_read(&self, collection: &str) -> Result<()> {
        crate::budget::check()?;
        if self.plugin.is_empty() {
            return Ok(());
        }
        let m = self.inner.manifest(&self.plugin);
        let ok = m.is_some_and(|m| {
            m.data.collections.iter().any(|c| c == collection)
                || m.data.reads.contains_key(collection)
        });
        if ok {
            Ok(())
        } else {
            Err(Error::internal(format!(
                "plugin {} did not declare collection {collection}",
                self.plugin
            )))
        }
    }
    fn may_write(&self, collection: &str) -> Result<()> {
        crate::budget::check()?;
        let ok = self
            .inner
            .manifest(&self.plugin)
            .is_some_and(|m| m.data.collections.iter().any(|c| c == collection));
        if ok {
            Ok(())
        } else {
            Err(Error::internal(format!(
                "plugin {} does not own collection {collection}",
                self.plugin
            )))
        }
    }

    /// The fields this plugin declared it reads from another plugin's Collection (its Read declaration), or `None`
    /// for a Collection it owns (or kernel work), which it sees whole ([ADR 0091]).
    ///
    /// [ADR 0091]: https://docs.addaui.com/nuah/adr/0091-plugins-declare-one-schema-nuah-upgrades-their-data-from-it-and-refuses-changes-that-would-lose-data/
    fn read_fields(&self, collection: &str) -> Option<&Vec<String>> {
        let m = self.inner.manifest(&self.plugin)?;
        if m.data.collections.iter().any(|c| c == collection) {
            return None;
        }
        m.data.reads.get(collection)
    }
    /// A reader may filter and order only by fields it declared.
    fn check_read_paths<'p>(
        &self,
        collection: &str,
        paths: impl Iterator<Item = &'p str>,
    ) -> Result<()> {
        if let Some(fields) = self.read_fields(collection) {
            for f in paths {
                let top = f.split('.').next().unwrap_or("");
                if !fields.iter().any(|x| x == top) {
                    return Err(Error::internal(format!("plugin {} reads {collection} by the field {f}, which its Read declaration does not name", self.plugin)));
                }
            }
        }
        Ok(())
    }
    fn only_declared(&self, collection: &str, mut d: Doc) -> Doc {
        if let (Some(fields), Some(o)) = (self.read_fields(collection), d.body.as_object_mut()) {
            o.retain(|k, _| fields.iter().any(|f| f == k));
        }
        d
    }
    /// A live document, or `None`. From another plugin's Collection, only the declared fields.
    pub fn get(&self, collection: &str, id: &str) -> Result<Option<Doc>> {
        self.may_read(collection)?;
        let subject = self.subject_for(collection)?;
        Ok(self
            .rd()
            .get(collection, id)?
            .filter(|d| !d.deleted)
            .and_then(|d| self.mine(&subject, d))
            .map(|d| self.only_within_reach(collection, vec![d]))
            .transpose()?
            .and_then(|mut d| d.pop())
            .map(|d| self.seen(collection, self.only_declared(collection, d))))
    }
    /// Without the derived documents whose sources the caller may not see, or whose rights nobody can answer for (doctrine DATA-02).
    fn only_within_reach(&self, collection: &str, docs: Vec<Doc>) -> Result<Vec<Doc>> {
        if !self.guards_sources(collection) {
            return Ok(docs);
        }
        let mut out = vec![];
        for d in docs {
            let sources = crate::references::from(self.rd(), collection, &d.id)?;
            let mut open = true;
            for s in sources.iter().filter(|s| s.kind == RefKind::DerivedFrom) {
                open &= self.inner.reaches(self.rd(), self.who, &s.to, &s.id)?;
            }
            if open {
                out.push(d);
            }
        }
        Ok(out)
    }
    fn guards_sources(&self, collection: &str) -> bool {
        !self.system
            && self
                .inner
                .information(collection)
                .is_some_and(|(_, i)| i.made_from())
    }
    pub fn query(&self, collection: &str, q: &Query) -> Result<Page> {
        self.may_read(collection)?;
        for c in &q.conds {
            if !valid_field(&c.field) {
                return Err(Error::internal(format!("bad field path {}", c.field)));
            }
        }
        self.check_read_paths(
            collection,
            q.conds
                .iter()
                .map(|c| c.field.as_str())
                .chain(q.order.iter().map(|(f, _)| f.as_str())),
        )?;
        let subject = self.subject_for(collection)?;
        let mut q = q.clone();
        if subject.is_some() {
            self.refuse_subject_paths(
                q.conds
                    .iter()
                    .map(|c| c.field.as_str())
                    .chain(q.order.iter().map(|(f, _)| f.as_str())),
            )?;
            q.conds = Self::with_subject(&subject, &q.conds);
        }
        let mut page = self.rd().query(collection, &q)?;
        page.items = self
            .only_within_reach(collection, page.items)?
            .into_iter()
            .filter_map(|d| self.mine(&subject, d))
            .map(|d| self.seen(collection, self.only_declared(collection, d)))
            .collect();
        Ok(page)
    }
    pub fn count(&self, collection: &str, conds: &[Cond]) -> Result<u64> {
        self.may_read(collection)?;
        self.check_read_paths(collection, conds.iter().map(|c| c.field.as_str()))?;
        let subject = self.subject_for(collection)?;
        if subject.is_some() {
            self.refuse_subject_paths(conds.iter().map(|c| c.field.as_str()))?;
        }
        if self.guards_sources(collection) {
            let mut q = Query {
                conds: Self::with_subject(&subject, conds),
                limit: 500,
                ..Query::new()
            };
            let mut n = 0;
            loop {
                let page = self.rd().query(collection, &q)?;
                n += self.only_within_reach(collection, page.items)?.len() as u64;
                match page.next {
                    Some(next) => q.offset = next,
                    None => return Ok(n),
                }
            }
        }
        self.rd()
            .count(collection, &Self::with_subject(&subject, conds))
    }
    /// Live documents of a Collection this plugin owns whose search fields (`"search": true` in its schema) hold
    /// every word of `q`, folded as the index folds text, and that meet `conds`; newest first, at most `limit`
    /// ([ADR 0092]). A query with no words finds nothing.
    ///
    /// [ADR 0092]: https://docs.addaui.com/nuah/adr/0092-one-index-of-entities-plugins-announce-them-in-their-events-the-data-port-searches-text-and-permissions-follow-the-events-audience/
    pub fn search(
        &self,
        collection: &str,
        q: &str,
        conds: &[Cond],
        limit: usize,
    ) -> Result<Vec<Doc>> {
        let owned = self
            .inner
            .manifest(&self.plugin)
            .is_some_and(|m| m.data.searches.contains_key(collection));
        if !owned {
            return Err(Error::internal(format!("plugin {} searches {collection}, which is not one of its Collections with search fields", self.plugin)));
        }
        for c in conds {
            if !valid_field(&c.field) {
                return Err(Error::internal(format!("bad field path {}", c.field)));
            }
        }
        let words = crate::text::words(q);
        if words.is_empty() {
            return Ok(vec![]);
        }
        let subject = self.subject_for(collection)?;
        if subject.is_some() {
            self.refuse_subject_paths(conds.iter().map(|c| c.field.as_str()))?;
        }
        let found = self.rd().search(
            collection,
            &words,
            &Self::with_subject(&subject, conds),
            limit,
        )?;
        Ok(self
            .only_within_reach(collection, found)?
            .into_iter()
            .filter_map(|d| self.mine(&subject, d))
            .map(|d| self.seen(collection, d))
            .collect())
    }
    /// Is the account of this person, who need not be the one calling, still open? For what goes on in somebody's name while they are away:
    /// a link they shared, a rule they made. Ask each time and stop when it is not. `None` when the way people sign in here keeps no
    /// list of them. It says nothing about what they may do: the keeper of an item answers that.
    pub fn is_active(&self, subject: &str) -> Result<Option<bool>> {
        if !self.has_accounts() {
            return Ok(None);
        }
        match self.inner.auth.person(self.rd(), subject) {
            Ok(p) => Ok(Some(p.is_some())),
            Err(e) if e.category == Category::Unsupported => Ok(None),
            Err(e) => Err(e),
        }
    }
    /// Would the caller receive an Event addressed to `audience`? Resolved now, as Pulse resolves it: a Scope asks the
    /// plugin that declares it; an unknown Scope holds no one.
    pub fn may_see(&self, audience: &Audience) -> Result<bool> {
        self.inner.visible(self.rd(), audience, &self.who().subject)
    }
    /// Create or replace a document in a collection this plugin owns.
    pub fn put(&mut self, collection: &str, id: &str, body: Value, expect: Expect) -> Result<Doc> {
        self.may_write(collection)?;
        if !body.is_object() {
            return Err(Error::internal("documents are JSON objects"));
        }
        if let Some(schema) = self
            .inner
            .manifest(&self.plugin)
            .and_then(|m| m.data.schemas.get(collection))
        {
            crate::schema::validate(schema, &body).map_err(|e| {
                Error::internal(format!(
                    "a document of {collection} breaks the schema the plugin declared: {}",
                    e.message
                ))
            })?;
        }
        let now = self.now();
        let owner = self.plugin.clone();
        self.note_secrets(collection, &body);
        let subject = self.subject_for(collection)?;
        let points_at = self.may_point(collection, id, &body)?;
        let mut body = body;
        if let Some(s) = &subject {
            if let Some(old) = self.rd().get(collection, id)?.filter(|d| !d.deleted) {
                if old.body.get(SUBJECT).and_then(|v| v.as_str()) != Some(s.as_str()) {
                    return Err(Error::denied("this document belongs to another person"));
                }
            }
            body[SUBJECT] = Value::String(s.clone());
        }
        let limits = self.inner.information(collection).map(|(_, i)| &i.limits);
        if let Some(limits) = limits.filter(|l| !l.is_empty()) {
            let before = self.rd().get(collection, id)?.filter(|d| !d.deleted);
            crate::quota::check(
                self.rd(),
                collection,
                limits,
                before.as_ref().map(|d| &d.body),
                &body,
                subject.as_ref().map(|_| SUBJECT),
                self.inner.settings.get(&owner),
            )?;
        }
        let doc = self.wr()?.put(collection, id, &owner, body, expect, now)?;
        if let Some(refs) = points_at {
            crate::references::set(self.wr()?, collection, id, &refs, now)?;
        }
        let kind = if doc.rev == 1 {
            ChangeKind::Created
        } else {
            ChangeKind::Updated
        };
        self.docs.push(DocRef {
            collection: collection.into(),
            id: id.into(),
            rev: doc.rev,
            kind,
        });
        self.mine(&subject, doc)
            .ok_or_else(|| Error::internal("a stored document lost its person"))
    }
    /// The references of a body about to be written; `None` when the Collection has none. A new one that holds its target, or makes
    /// this document part of it, needs the caller to reach the target; one that was there already stays as it is.
    fn may_point(
        &self,
        collection: &str,
        id: &str,
        body: &Value,
    ) -> Result<Option<std::collections::BTreeSet<Reference>>> {
        let Some((_, info)) = self.inner.information(collection) else {
            return Ok(None);
        };
        if info.targets().is_empty() {
            return Ok(None);
        }
        let refs = self.inner.references_in(collection, body)?;
        if info.made_from() && !refs.iter().any(|r| r.kind == RefKind::DerivedFrom) {
            return Err(Error::internal(format!(
                "a document of {collection} is made from others and must name them"
            )));
        }
        if self.system {
            return Ok(Some(refs));
        }
        let before = crate::references::from(self.rd(), collection, id)?;
        for r in refs.difference(&before) {
            if !matches!(r.kind, RefKind::Retains | RefKind::PartOf) {
                continue;
            }
            let own = self.inner.information(&r.to).is_some_and(|(o, i)| {
                o == self.plugin
                    && i.resource.is_none()
                    && matches!(self.subject_for(&r.to), Ok(None))
            });
            // with no one to ask, a plugin answers for its own documents
            let ok = if own {
                self.rd().get(&r.to, &r.id)?.is_some_and(|d| !d.deleted)
            } else {
                self.inner.reaches(self.rd(), self.who, &r.to, &r.id)?
            };
            if !ok {
                return Err(crate::references::out_of_reach(&r.to));
            }
        }
        Ok(Some(refs))
    }
    /// Create with a fresh id; fails if the id exists.
    pub fn create(&mut self, collection: &str, body: Value) -> Result<Doc> {
        let id = self.new_id();
        self.put(collection, &id, body, Expect::Absent)
    }
    /// Delete a document this plugin owns, with what is part of it or made from it in this plugin's Collections. Refused with a
    /// `conflict` while another document still needs it (`kernel.still_used`), while it is on hold (`kernel.on_hold`) or while it
    /// must be kept (`kernel.kept`); then nothing is deleted.
    pub fn delete(&mut self, collection: &str, id: &str) -> Result<bool> {
        self.may_write(collection)?;
        let now = self.now();
        if let Some(s) = self.subject_for(collection)? {
            let theirs = self
                .rd()
                .get(collection, id)?
                .filter(|d| !d.deleted)
                .is_some_and(|d| d.body.get(SUBJECT).and_then(|v| v.as_str()) != Some(s.as_str()));
            if theirs {
                return Ok(false);
            }
        }
        if self.rd().get(collection, id)?.is_none_or(|d| d.deleted) {
            return Ok(false);
        }
        let all = self
            .inner
            .goes_with(self.rd(), &self.plugin, collection, id)?;
        for (c, i) in &all {
            if let Some(b) = self
                .inner
                .blockers(self.rd(), c, i, &all, now)?
                .into_iter()
                .next()
            {
                return Err(b.error());
            }
        }
        for (c, i) in &all {
            self.finish_delete(c, i)?;
        }
        Ok(true)
    }

    /// Delete one document whose deletion was checked, and forget what it pointed at.
    pub(crate) fn finish_delete(&mut self, collection: &str, id: &str) -> Result<()> {
        let now = self.now();
        if let Some(t) = self.wr()?.delete(collection, id, Expect::Any, now)? {
            crate::references::set(self.wr()?, collection, id, &Default::default(), now)?;
            self.docs.push(DocRef {
                collection: collection.into(),
                id: id.into(),
                rev: t.rev,
                kind: ChangeKind::Deleted,
            });
        }
        Ok(())
    }

    /// Record that something happened, in the same commit as the work that caused it.
    pub fn emit(&mut self, kind: &str, audience: Audience, data: Value) -> Result<()> {
        if self.is_query() {
            return Err(Error::internal("a Query may not emit Events"));
        }
        self.inner.check_capability(&self.plugin, "emit")?;
        let decl = self.inner.event_decl(kind, &self.plugin)?;
        if !decl.data.is_null() {
            crate::schema::validate(&decl.data, &data)
                .map_err(|e| Error::internal(format!("event {kind}: {}", e.message)))?;
        }
        let data = self.redacted(data);
        self.events.push(Event {
            kind: kind.into(),
            audience,
            data,
            causes: crate::delegation::causes(),
        });
        Ok(())
    }

    /// Tell an Audience something that matters only now (a [Signal](https://docs.addaui.com/nuah/references/glossary/#signal), such
    /// as Presence): Pulse delivers it to whoever is following when the Command commits, and it is never stored. The kind is in one of
    /// the plugin's namespaces; the data is at most 16 kB.
    pub fn signal(&mut self, kind: &str, audience: Audience, data: Value) -> Result<()> {
        if self.is_query() {
            return Err(Error::internal("a Query may not send Signals"));
        }
        self.inner.check_capability(&self.plugin, "emit")?;
        let owned = self.inner.plan.active.get(&self.plugin).is_some_and(|a| {
            a.manifest
                .namespaces
                .iter()
                .any(|n| kind.starts_with(&format!("{n}.")))
        });
        if !owned {
            return Err(Error::internal(format!(
                "signal {kind} is outside the namespaces of {}",
                self.plugin
            )));
        }
        if serde_json::to_vec(&data)
            .map(|b| b.len())
            .unwrap_or(usize::MAX)
            > crate::pulse::SIGNAL_MAX
        {
            return Err(Error::internal(format!(
                "signal {kind} is larger than 16 kB"
            )));
        }
        let data = self.redacted(data);
        self.signals.push(Event {
            kind: kind.into(),
            audience,
            data,
            causes: vec![],
        });
        Ok(())
    }

    /// Do something that only reads, within a limit of its own: in here nothing can be written, sent or commanded. It sees what this
    /// transaction has written so far.
    pub fn reading<T>(
        &mut self,
        limit: crate::budget::Budget,
        f: impl FnOnce(&mut Tx) -> Result<T>,
    ) -> Result<T> {
        let _own = crate::budget::open(limit);
        crate::budget::check()?;
        let mut tx = Tx {
            inner: self.inner,
            plugin: self.plugin.clone(),
            who: self.who,
            request: self.request,
            h: Handle::R(match &self.h {
                Handle::R(r) => *r,
                Handle::W(w) => &**w,
            }),
            events: &mut *self.events,
            docs: &mut *self.docs,
            signals: vec![],
            depth: self.depth,
            secrets: Default::default(),
            provide_data: self.provide_data.clone(),
            system: self.system,
        };
        let out = f(&mut tx);
        let seen = std::mem::take(&mut *tx.secrets.lock().unwrap());
        self.secrets.lock().unwrap().extend(seen);
        crate::budget::check()?;
        out
    }

    /// Roll back failed nested work before giving its caller the error, including signals in memory.
    pub(crate) fn with_savepoint<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        if self.is_query() {
            return f(self);
        }
        let lengths = (self.events.len(), self.docs.len(), self.signals.len());
        self.wr()?.begin_nested()?;
        let result = f(self);
        self.wr()?.end_nested(result.is_ok())?;
        if result.is_err() {
            self.events.truncate(lengths.0);
            self.docs.truncate(lengths.1);
            self.signals.truncate(lengths.2);
        }
        result
    }

    /// Call another plugin's Operation as the same Subject: same permission check, same transaction.
    pub fn call(&mut self, op: &str, input: Value) -> Result<Value> {
        self.inner.check_call(&self.plugin, op)?;
        if self.depth >= 8 {
            return Err(Error::internal("operations call each other too deeply"));
        }
        let decl = self
            .inner
            .op_decl(op)
            .ok_or_else(|| Error::internal(format!("unknown operation {op}")))?;
        if self.is_query() && decl.kind == OpKind::Command {
            return Err(Error::internal("a Query may not call a Command"));
        }
        if decl.kind == OpKind::Outbound {
            return Err(Error::internal("an outbound Operation holds no transaction, so it cannot be called from inside one"));
        }
        crate::budget::spend()?;
        let caller = std::mem::replace(&mut self.plugin, String::new());
        let data = std::mem::take(&mut self.provide_data);
        self.depth += 1;
        // a Query only reads, also when a Command asks it
        let out = match decl.kind {
            OpKind::Query => self.reading(
                crate::budget::Budget {
                    ms: None,
                    calls: None,
                },
                |tx| tx.inner.execute(tx, op, input),
            ),
            _ => self.with_savepoint(|tx| tx.inner.execute(tx, op, input)),
        };
        self.depth -= 1;
        self.plugin = caller;
        self.provide_data = data;
        out
    }

    /// The Operations of other plugins this one was granted to call and this person may be allowed, as each owner declares them. An
    /// Operation whose plugin looks after the instance itself is marked `platform`.
    pub fn callable(&self) -> Vec<Value> {
        let plan = &self.inner.plan;
        let granted = plan.grants.get(&self.plugin);
        plan.ops
            .iter()
            .filter(|(op, owner)| {
                **owner != self.plugin
                    && granted.is_some_and(|g| g.contains(&format!("call:{owner}:{op}")))
                    && self.inner.offered(self.who, op)
            })
            .map(|(op, owner)| {
                let m = &plan.active[owner].manifest;
                let d = &m.operations[op];
                json!({"operation": op, "plugin": owner, "kind": d.kind, "description": d.description, "input": d.input,
                    "output": d.output, "effects": d.effects, "platform": m.class().class == crate::PluginClass::Platform})
            })
            .collect()
    }

    /// What the enabled Providers of a point declared (ADR 0095): for each `provides` entry its plugin, its data and, for a browser point,
    /// the address of the plugin's Browser module (with the file's hash), in the order the point calls them (ADR 0167). Only for a point
    /// this plugin defines or requires.
    pub fn provided(&mut self, point: &str) -> Result<Vec<Value>> {
        let m = self
            .inner
            .manifest(&self.plugin)
            .ok_or_else(|| Error::internal("no manifest for the calling plugin"))?;
        let defines = m.defines.extension_points.contains_key(point);
        let requires = m.requires.extension_points.iter().any(|p| {
            crate::manifest::point_requirement(p)
                .map(|(n, _)| n)
                .unwrap_or(p)
                == point
        });
        if !defines && !requires {
            return Err(Error::internal(format!(
                "plugin {} neither defines nor requires {point}",
                self.plugin
            )));
        }
        Ok(self
            .inner
            .entries_of(point)
            .into_iter()
            .filter_map(|(id, entry)| {
                let pm = self.inner.manifest(id)?;
                let module = pm.browser.get(point).and_then(|f| {
                    self.inner
                        .browser
                        .get(&(id.to_string(), f.clone()))
                        .map(|(_, h)| format!("/plugins/{}/{f}?v={h}", id.trim_start_matches('@')))
                });
                Some(json!({"plugin": id, "data": entry.data, "module": module}))
            })
            .collect())
    }

    /// Make a conflict out of a plain failure of a stale-state check.
    pub fn stale(reason: &str, what: &str) -> Error {
        Error::new(
            Category::Conflict,
            reason,
            format!("{what} changed since you read it"),
        )
        .with_reason(reason)
    }
}

/// What an `outbound` Operation's handler works with ([ADR 0040]): who is asking, the plugin's settings, the
/// clock, the `net` Port, and other Operations as the same person. There is no database handle: reading and
/// writing data is done by calling Operations, each in a transaction of its own.
///
/// [ADR 0040]: https://docs.addaui.com/nuah/adr/0040-outbound-operations-run-outside-the-transaction-and-reach-the-network-through-a-net-port/
/// The collection of the Core's own where people's secrets are kept (ADR 0138).
pub(crate) const SECRETS: &str = "_secrets";

pub struct Outbound<'a> {
    pub(crate) core: &'a crate::core::Core,
    pub(crate) plugin: String,
    pub(crate) who: &'a crate::ports::Identity,
    pub(crate) request: &'a str,
    pub(crate) correlation: Option<&'a str>,
    /// What the person signed in with, so work that takes long can see that they still may.
    pub(crate) credential: Option<crate::delegation::Proof<'a>>,
}

/// What the program running the Core offers a plugin that was granted `shell` ([ADR 0041]). There is one way to change the configuration:
/// plan it, have the plan approved, apply that very plan. Each step is given who asks, and the Host decides what that person may do.
///
/// [ADR 0041]: https://docs.addaui.com/nuah/adr/0041-the-console-edits-the-identity-file-through-a-host-capability-and-an-operator-can-recover-a-locked-out-instance/
pub trait ShellServices: Send + Sync {
    /// The catalog and the stored Profile (secrets hidden), and the Problems of the stored Profile.
    fn state(&self) -> std::result::Result<Value, String>;
    /// The Problems of a draft Profile (secrets the draft did not retype are kept from the stored one).
    fn check(&self, draft: &Value) -> std::result::Result<Vec<crate::resolver::Problem>, String>;
    /// Work out a change and what it would do. Nothing is written. `change` is one of `{"profile": draft}`,
    /// `{"without": plugin}` and `{"go_back": revision, "with_grants": bool}`; a draft that establishes the first administrator names the
    /// sign-in plugin in `first_account`.
    fn plan(&self, change: &Value, who: &crate::ports::Identity) -> Result<Value>;
    /// A plan that waits, as `plan` answered it.
    fn show(&self, plan: &str) -> Result<Value>;
    /// A person agrees to exactly this plan. `permission` let them; without it the approval no longer counts when the plan is applied.
    fn approve(&self, plan: &str, who: &crate::ports::Identity, permission: &str) -> Result<Value>;
    /// Write what the plan says, if nothing it was made from has changed. It runs from the next start.
    fn apply(&self, plan: &str, who: &crate::ports::Identity) -> Result<Value>;
    /// What was chosen, what that resolves to, and what is seen running: three different things.
    fn status(&self) -> Result<Value>;
    /// The saved revisions and the times one was started; with `from` and `to`, what differs between two revisions.
    fn history(&self, input: &Value) -> Result<Value>;
    /// Work out a change like `plan`, and keep nothing: there is no plan to approve afterwards.
    fn preview(&self, _change: &Value, _who: &crate::ports::Identity) -> Result<Value> {
        Err(Error::unsupported("a preview of a change", "this program"))
    }
    /// How the composition of a revision (`{"revision": n}`), of a change (as for `plan`) or of the choices saved now (`{}`) is put
    /// together, worked out from declarations.
    fn composition(&self, _of: &Value) -> Result<crate::inspection::ArchitectureSnapshot> {
        Err(Error::unsupported("a map of saved choices", "this program"))
    }
    /// Try a change (as for `plan`) out with these cases, given as text, in processes that reach nothing, beside the same cases on the
    /// configuration as it is. Answers the report.
    fn simulate(
        &self,
        _change: &Value,
        _cases: &str,
        _who: &crate::ports::Identity,
    ) -> Result<Value> {
        Err(Error::unsupported("trying a change out", "this program"))
    }
    /// Stop the services, read the identity file again and start a new Core. Returns at once.
    fn restart(&self);
}

impl<'a> Outbound<'a> {
    /// Whether the Core has begun to stop. It waits for calls at work, so one that lasts as long as a line stays open asks this and ends.
    pub fn is_stopping(&self) -> bool {
        self.core.is_stopping()
    }

    pub fn who(&self) -> &crate::ports::Identity {
        self.who
    }
    pub fn request_id(&self) -> &str {
        self.request
    }
    pub fn plugin_id(&self) -> &str {
        &self.plugin
    }
    pub fn now(&self) -> Millis {
        self.core.inner.clock.now()
    }
    pub fn new_id(&self) -> String {
        self.core.inner.ids.new_id()
    }
    /// The Settings the operator gave this plugin in the Profile (null when none).
    pub fn settings(&self) -> Value {
        self.core
            .inner
            .settings
            .get(&self.plugin)
            .cloned()
            .unwrap_or(Value::Null)
    }
    pub fn log(&self, level: crate::telemetry::Level, key: &str, fields: Value) {
        let t = &self.core.inner.telemetry;
        if t.enabled(level, &self.plugin) {
            t.log(crate::telemetry::record(
                self.now(),
                level,
                &self.plugin,
                key,
                fields,
                None,
                Some(self.request),
            ));
        }
    }
    /// The network. Needs the capability `net`, granted in the Profile.
    pub fn net(&self) -> Result<&dyn Net> {
        self.core.inner.check_capability(&self.plugin, "net")?;
        Ok(&*self.core.inner.net)
    }
    /// Call an Operation as this plugin itself, not as the person asking: the Subject is the plugin's id and its only Role is
    /// `plugin:<id>`, so a Permission whose default Roles are exactly that is held by this plugin and by nobody else. For writes a plugin
    /// must make after checking something a person cannot be trusted to (a file it just fetched). Needs the capability `call`.
    pub fn call_as_self(&self, op: &str, input: Value) -> Result<Value> {
        self.core.inner.check_call(&self.plugin, op)?;
        let mut me = crate::ports::Identity::plugin(&self.plugin);
        // who set this off stays on the record, through further plugins too
        me.acting_for = self
            .who
            .acting_for
            .clone()
            .or_else(|| Some(self.who.subject.clone()));
        self.core
            .run_call(&me, op, input, None, self.correlation, None)
            .map(|r| r.output)
    }
    /// The font data of every enabled font plugin: what an outbound Operation that stores fonts may fetch (ADR 0090).
    pub fn font_data(&self) -> Vec<Value> {
        self.core.font_data()
    }
    /// The personal settings the active plugins declare, as [`Core::person_settings`] lists them.
    pub fn person_settings(&self) -> Vec<Value> {
        self.core.person_settings()
    }
    /// What the active Face called `face` says it can show, when it says.
    pub fn face_offers(&self, face: &str) -> Option<crate::face::FaceOffers> {
        self.core.face_offers(face)
    }
    /// The ids of the active themes.
    pub fn theme_ids(&self) -> Vec<String> {
        self.core.theme_ids()
    }
    /// The shell's services. Needs the capability `shell`, granted in the Profile.
    pub fn shell(&self) -> Result<Arc<dyn ShellServices>> {
        self.core.inner.check_capability(&self.plugin, "shell")?;
        self.core
            .inner
            .shell
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| Error::unsupported("shell", "none"))
    }
    /// The secret the person this work is for gave this plugin ([ADR 0138]), or None. Needs the capability `secrets`.
    ///
    /// [ADR 0138]: https://madar.addaui.com/#/p/c732d1c1f2a8405da02ddc3cf964557c?tab=knowledge&page=12864c0f5dba4225887439c5714e66a0
    pub fn secret(&self, name: &str) -> Result<Option<String>> {
        self.core.inner.check_capability(&self.plugin, "secrets")?;
        if self.who.subject.is_empty() || name.is_empty() {
            return Err(Error::unauthenticated());
        }
        let id = format!("{}\u{1f}{}\u{1f}{}", self.plugin, self.who.subject, name);
        let mut found = None;
        self.core.inner.db.read(&mut |r| {
            if let Some(proof) = self.credential {
                if self.core.inner.prove(r, proof)?.subject != self.who.subject {
                    return Err(Error::unauthenticated());
                }
            }
            found = r
                .get(SECRETS, &id)?
                .filter(|d| !d.deleted)
                .and_then(|d| d.body["sealed"].as_str().map(String::from));
            Ok(())
        })?;
        let value = found
            .map(|sealed| self.core.inner.vault.open(&id, &sealed))
            .transpose()?;
        if let Some(v) = &value {
            crate::hush::note(v);
        }
        Ok(value)
    }

    /// Read the installation credential declared by this plugin.
    pub fn instance_secret(&self, name: &str) -> Result<Option<String>> {
        let inner = &self.core.inner;
        inner.check_capability(&self.plugin, "secrets")?;
        let spec = environment_setting(inner, &self.plugin, name)?;
        if spec["x-secret"] != true {
            return Err(Error::denied("This environment setting is not a credential"));
        }
        let id = instance_secret_id(&self.plugin, name);
        let mut found = None;
        inner.db.read(&mut |reader| {
            if let Some(proof) = self.credential {
                if inner.prove(reader, proof)?.subject != self.who.subject {
                    return Err(Error::unauthenticated());
                }
            }
            found = reader.get(SECRETS, &id)?.filter(|doc| !doc.deleted)
                .and_then(|doc| doc.body["sealed"].as_str().map(String::from));
            Ok(())
        })?;
        let value = match found {
            Some(sealed) => Some(inner.vault.open(&id, &sealed)?),
            None => self.settings()[name].as_str().filter(|value| !value.is_empty()).map(String::from),
        };
        if let Some(value) = &value {
            crate::hush::note(value);
        }
        Ok(value)
    }
    /// Call an Operation as the same Subject, with the same checks as from outside, in a transaction of its own.
    pub fn call(&self, op: &str, input: Value) -> Result<Value> {
        self.core.inner.check_call(&self.plugin, op)?;
        self.core
            .call_nested(self.who, op, input, None, self.correlation, self.credential)
            .map(|r| r.output)
    }
    /// Like [`Outbound::call`], for a Command or outbound work that must not happen twice: the same key and input answer what the first
    /// call answered. The keys are this plugin's own, for each person; derive one from what the work is for (the id of an order), not
    /// from the time. When it is not known how the first attempt ended the call is refused with `kernel.outcome_unknown`.
    pub fn call_with_key(&self, op: &str, input: Value, key: &str) -> Result<Value> {
        self.core.inner.check_call(&self.plugin, op)?;
        let key = format!("{}\u{1}{key}", self.plugin);
        self.core
            .call_nested(
                self.who,
                op,
                input,
                Some(&key),
                self.correlation,
                self.credential,
            )
            .map(|r| r.output)
    }

    /// Like [`Outbound::call`], but gives up after `within`. The call keeps running on a thread of its own, holding its own
    /// clone of the Core and the Identity, so nothing it borrows can go while it runs. Work a plugin adds at the end of a
    /// turn is not something the person waits for: this keeps a slow or stuck one from holding the turn open for good.
    pub fn call_within(
        &self,
        op: &str,
        input: Value,
        within: std::time::Duration,
    ) -> Result<Value> {
        self.core.inner.check_call(&self.plugin, op)?;
        let (core, who) = (self.core.clone(), self.who.clone());
        let (op, correlation) = (op.to_string(), self.correlation.map(str::to_string));
        use crate::delegation::Proof;
        let credential = self.credential.map(|p| match p {
            Proof::Token(t) => (true, t.to_string()),
            Proof::Delegation(d) => (false, d.to_string()),
        });
        // the new thread goes on counting where this one is, so a plugin cannot call itself without end this way
        let depth = crate::pipeline::DEPTH.with(|d| d.get());
        let (budget, heard) = (crate::budget::current(), crate::hush::current());
        let causes = crate::delegation::causes();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("nuah-call-within".into())
            .spawn(move || {
                crate::pipeline::DEPTH.with(|d| d.set(depth));
                let _budget = crate::budget::go_on(budget);
                let _heard = crate::hush::go_on(heard);
                let _because = crate::delegation::because(causes);
                let r = core
                    .call_nested(
                        &who,
                        &op,
                        input,
                        None,
                        correlation.as_deref(),
                        credential.as_ref().map(|(token, text)| match token {
                            true => Proof::Token(text),
                            false => Proof::Delegation(text),
                        }),
                    )
                    .map(|r| r.output);
                let _ = tx.send(r);
            })
            .map_err(|e| Error::internal(format!("the call could not be started: {e}")))?;
        match rx.recv_timeout(within) {
            Ok(r) => r,
            Err(_) => Err(Error::new(
                Category::Internal,
                "kernel.timeout",
                "the call did not answer in time",
            )
            .with_reason("kernel.timeout")),
        }
    }
}
