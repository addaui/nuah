// SPDX-License-Identifier: Apache-2.0
//! Plugins a product takes from a registry (doctrine PLAN-01, PLAN-02, BIND-03): discover, resolve, review, prepare, verify, activate.
//!
//! `product.yaml`, beside the Profile, says which registries are approved, who may publish in them, and which packages are wanted:
//!
//! ```yaml
//! product: 1
//! registries:
//!   proof:
//!     folder: ../registry
//!     publishers:
//!       proof: {publisher: proof, key: 5f0c…}
//! packages:
//!   "@proof/shelf": {from: proof, version: ^1.0}
//! ```
//!
//! `packages` lists what is on offer, from declarations alone. `prepare` copies the exact files that were signed to a folder of the
//! instance and notes them. Neither runs anything, gives a right or switches anything on: a prepared package is one more plugin in the
//! Catalog, off. It is switched on by a change like any other, planned and approved, and the lock then names its artifact.

use crate::edit::ProfileStore;
use crate::ledger::write_private;
use nuah_kernel::resolver::asks;
use nuah_kernel::{Catalog, Error, Manifest, Origin, Plugin, Problem, Result};
use nuah_worker::release::{is_id, Approved, Offer, Registry};
use nuah_worker::{digest, Guest, Runtimes};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProductFile {
    product: u32,
    #[serde(default)]
    registries: BTreeMap<String, Source>,
    #[serde(default)]
    packages: BTreeMap<String, Wish>,
}
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    folder: PathBuf,
    publishers: BTreeMap<String, Approved>,
}
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct Wish {
    from: String,
    version: String,
}

/// One prepared package: exactly which files, and whose.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Kept {
    version: String,
    publisher: String,
    registry: String,
    key: String,
    artifact: String,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Noted {
    format: u32,
    packages: BTreeMap<String, Kept>,
}

/// The prepared packages, as plugins of the Catalog.
#[derive(Clone, Default)]
pub struct Packages {
    guests: Vec<(String, Arc<dyn Plugin>)>,
    origins: BTreeMap<String, Origin>,
    /// Those that may not be used, and why.
    problems: Vec<Problem>,
}

fn origin(k: &Kept) -> Origin {
    Origin {
        publisher: k.publisher.clone(),
        source: format!("registry {}, key {}", k.registry, k.key),
    }
}
fn problem(code: &str, id: Option<&str>, message: String) -> Problem {
    Problem {
        code: code.into(),
        plugins: id.into_iter().map(String::from).collect(),
        message,
        details: Value::Null,
    }
}
fn beside(profile: &Path, name: &str) -> PathBuf {
    profile.parent().unwrap_or(Path::new("")).join(name)
}
/// Where the files of prepared packages are, each under the digest of its content.
fn shelves(profile: &Path) -> PathBuf {
    profile.with_extension("packages")
}
fn place(profile: &Path, artifact: &str) -> PathBuf {
    shelves(profile).join(artifact.trim_start_matches("sha256:"))
}

/// `product.yaml` or `product.json`; `None` when there is neither.
fn product_file(profile: &Path) -> std::result::Result<Option<ProductFile>, String> {
    let found: Vec<&str> = ["product.yaml", "product.json"]
        .into_iter()
        .filter(|f| beside(profile, f).exists())
        .collect();
    let name = match found[..] {
        [] => return Ok(None),
        [f] => f,
        _ => return Err("there are both product.yaml and product.json; keep one".into()),
    };
    let path = beside(profile, name);
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let (v, _) = nuah_author::source::parse(name, &text)?;
    let mut p: ProductFile = serde_json::from_value(v).map_err(|e| format!("{name}: {e}"))?;
    if p.product != 1 {
        return Err(format!(
            "{name} has format {}, and this program reads 1",
            p.product
        ));
    }
    for (id, w) in &p.packages {
        if !is_id(id) {
            return Err(format!("{name}: {id} cannot be the name of a plugin"));
        }
        if !p.registries.contains_key(&w.from) {
            return Err(format!(
                "{name}: {id} is wanted from {}, which is not one of the registries",
                w.from
            ));
        }
        let _ = nuah_kernel::version_range(&w.version).map_err(|e| format!("{name}: {id}: {e}"))?;
    }
    for r in p.registries.values_mut() {
        r.folder = beside(profile, "").join(&r.folder);
    }
    Ok(Some(p))
}
impl ProductFile {
    fn registry(&self, name: &str) -> Option<Registry> {
        self.registries.get(name).map(|s| Registry {
            name: name.into(),
            folder: s.folder.clone(),
            publishers: s.publishers.clone(),
        })
    }
    /// Is whoever published this still approved?
    fn approves(&self, id: &str, k: &Kept) -> bool {
        let scope = id.trim_start_matches('@').split('/').next().unwrap_or("");
        self.registries
            .get(&k.registry)
            .and_then(|r| r.publishers.get(scope))
            .is_some_and(|a| {
                a.publisher == k.publisher && a.key.trim().eq_ignore_ascii_case(&k.key)
            })
    }
}

fn noted(profile: &Path) -> std::result::Result<BTreeMap<String, Kept>, String> {
    let path = shelves(profile).join("prepared.json");
    match std::fs::read_to_string(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
        Ok(t) => match serde_json::from_str::<Noted>(&t) {
            Ok(n) if n.format == 1 => Ok(n.packages),
            Ok(n) => Err(format!("{} has format {}", path.display(), n.format)),
            Err(e) => Err(format!("{}: {e}", path.display())),
        },
    }
}

/// The files that were prepared, if they still are those.
fn open(profile: &Path, id: &str, k: &Kept) -> std::result::Result<(Guest, Manifest), String> {
    let g = Guest::open(&place(profile, &k.artifact), &Runtimes::installed())?;
    let m = g.manifest();
    let same = m.id == id
        && m.version == k.version
        && m.publisher == k.publisher
        && m.artifact.as_ref() == Some(&k.artifact);
    same.then_some((g, m))
        .ok_or_else(|| "its files are not the ones that were prepared".into())
}

impl Packages {
    /// Read what was prepared for the instance of this Profile. Nothing of it runs. A package that was changed on disk, whose publisher is no
    /// longer approved, or that has the name of a plugin of the program itself is left out.
    pub fn read(profile: &Path, own: &Catalog) -> Packages {
        let mut out = Packages::default();
        let (kept, product) = match (noted(profile), product_file(profile)) {
            (Ok(k), Ok(p)) => (k, p),
            (Err(e), _) | (_, Err(e)) => {
                out.problems.push(problem("bad_packages", None, e));
                return out;
            }
        };
        let own: BTreeSet<String> = own.0.iter().map(|p| p.manifest().id).collect();
        for (id, k) in kept {
            if own.contains(&id) {
                out.problems.push(problem(
                    "package_refused",
                    Some(&id),
                    format!("{id} is part of this program; a package cannot take its name"),
                ));
            } else if !product.as_ref().is_some_and(|p| p.approves(&id, &k)) {
                out.problems.push(problem("package_refused", Some(&id), format!("{id} was prepared from {}, and product.yaml no longer approves its publisher and key", k.registry)));
            } else {
                match open(profile, &id, &k) {
                    Ok((g, _)) => {
                        out.origins.insert(id.clone(), origin(&k));
                        out.guests.push((id, Arc::new(g)));
                    }
                    Err(e) => out.problems.push(problem(
                        "package_damaged",
                        Some(&id),
                        format!("{id} {}: {e}. Prepare it again with `prepare`.", k.version),
                    )),
                }
            }
        }
        out
    }
    /// The program's own plugins, and these.
    pub fn with(&self, mut own: Catalog) -> Catalog {
        own.0.extend(self.guests.iter().map(|(_, g)| g.clone()));
        own
    }
    pub(crate) fn origin(&self, id: &str) -> Option<&Origin> {
        self.origins.get(id)
    }
    /// What keeps an instance with these plugins on from starting. When the notes could not be read at all, that is any plugin nobody knows.
    pub(crate) fn problems_for(&self, on: &[String], known: &Catalog) -> Vec<Problem> {
        let unknown = || {
            let known: BTreeSet<String> = known.0.iter().map(|p| p.manifest().id).collect();
            on.iter().any(|id| !known.contains(id))
        };
        self.problems
            .iter()
            .filter(|p| match p.plugins.first() {
                Some(id) => on.contains(id),
                None => unknown(),
            })
            .cloned()
            .collect()
    }
}

/// One offer, as a person or an agent reviews it before anything is copied. Its texts are the publisher's.
fn told(
    o: &Offer,
    catalog: &[Manifest],
    offers: &[Offer],
    wanted: bool,
    kept: Option<&Kept>,
    on: bool,
) -> Value {
    let m = &o.package.manifest;
    let beside = || catalog.iter().filter(|x| x.id != m.id);
    let imports: BTreeMap<&String, Value> = m
        .imports
        .iter()
        .map(|(alias, i)| {
            let here: Vec<&String> = beside()
                .filter(|x| nuah_kernel::agreement::fits(x, i))
                .map(|x| &x.id)
                .collect();
            let there: BTreeSet<String> = offers
                .iter()
                .map(|x| &x.package.manifest)
                .filter(|x| x.id != m.id && nuah_kernel::agreement::fits(x, i))
                .map(|x| format!("{} {}", x.id, x.version))
                .collect();
            (alias, json!({"of": i.contract.as_ref().or(i.plugin.as_ref()), "version": i.version, "optional": i.optional, "here": here, "on_offer": there}))
        })
        .collect();
    json!({
        "id": m.id, "version": m.version, "registry": o.registry, "publisher": o.release.publisher, "key": o.key, "artifact": o.release.artifact,
        "name": m.name, "description": m.description,
        "wanted": wanted, "prepared": kept.is_some_and(|k| k.artifact == o.release.artifact), "on": on,
        "asks": asks(m, catalog.iter()), "reads": m.data.reads, "operations": m.operations.keys().collect::<Vec<_>>(),
        "keeps": m.implements.iter().map(|i| (&i.contract, &i.version)).collect::<BTreeMap<_, _>>(), "imports": imports,
        "guarantees": m.guarantees(), "not_offered_here": m.unsupported(),
        "runs_on": {"language": o.package.worker.runtime, "here": Runtimes::installed().get(&o.package.worker.runtime).is_some()},
    })
}

fn wrong(e: String) -> Error {
    Error::invalid("product", &e)
}

impl ProfileStore {
    fn product(&self) -> Result<ProductFile> {
        product_file(&self.path).map_err(wrong)?.ok_or_else(|| {
            Error::invalid("product", "there is no product.yaml beside the Profile: it names the registries this product trusts and the packages it wants")
        })
    }
    fn on(&self) -> Vec<String> {
        self.stored().ok().flatten().map_or(vec![], |p| p.enabled)
    }

    /// What the approved registries offer, and what was refused there. Writes nothing and runs nothing.
    pub fn find_packages(&self) -> Result<Value> {
        let product = self.product()?;
        let kept = noted(&self.path).map_err(wrong)?;
        let (mut offers, mut refused) = (vec![], vec![]);
        for name in product.registries.keys() {
            if let Some(r) = product.registry(name) {
                let (o, w) = r.offers();
                offers.extend(o);
                refused.extend(w);
            }
        }
        let (catalog, on) = (self.catalog.descriptors().manifests, self.on());
        let wants = |o: &Offer| {
            product.packages.get(&o.release.id).is_some_and(|w| {
                w.from == o.registry
                    && nuah_kernel::version_range(&w.version).is_ok_and(|r| r(&o.release.version))
            })
        };
        let shown: Vec<Value> = offers
            .iter()
            .map(|o| {
                let k = kept.get(&o.release.id);
                told(
                    o,
                    &catalog,
                    &offers,
                    wants(o),
                    k,
                    on.contains(&o.release.id),
                )
            })
            .collect();
        let missing: Vec<&String> = product
            .packages
            .keys()
            .filter(|id| !offers.iter().any(|o| o.release.id == **id && wants(o)))
            .collect();
        Ok(
            json!({"format": 1, "packages": shown, "refused": refused, "wanted_and_not_offered": missing, "problems": self.packages.problems,
            "next": "Nothing was copied or run. `prepare` copies the wanted ones; a planned change switches one on."}),
        )
    }

    /// Copy the wanted packages here, exactly as they were signed. One that was prepared stays as it is while it is still wanted, unless
    /// `update` asks for the newest that fits. All of them, or none.
    pub fn prepare_packages(&self, update: bool) -> Result<Value> {
        let _lock = self.lock_profile().map_err(Error::internal)?;
        let product = self.product()?;
        let before = noted(&self.path).map_err(wrong)?;
        let on = self.on();
        let own: BTreeSet<String> = self
            .catalog
            .0
            .iter()
            .map(|p| p.manifest().id)
            .filter(|id| self.packages.origin(id).is_none())
            .collect();
        let (mut after, mut take, mut no) = (BTreeMap::new(), vec![], vec![]);
        for (id, w) in &product.packages {
            if own.contains(id) {
                no.push(format!(
                    "{id} is part of this program; a package cannot take its name"
                ));
                continue;
            }
            let fits = nuah_kernel::version_range(&w.version).map_err(wrong)?;
            let had = before
                .get(id)
                .filter(|k| k.registry == w.from && fits(&k.version) && product.approves(id, k));
            if let (Some(k), false) = (had, update) {
                if open(&self.path, id, k).is_ok() {
                    after.insert(id.clone(), k.clone());
                    continue;
                }
            }
            let Some(registry) = product.registry(&w.from) else {
                continue;
            };
            let (offers, refused) = registry.versions(id);
            // what was damaged here is taken again as it was, not as it is by now
            let same = had.filter(|_| !update).map(|k| k.artifact.as_str());
            match offers
                .into_iter()
                .find(|o| fits(&o.release.version) && same.is_none_or(|a| a == o.release.artifact))
            {
                None => no.push(
                    format!(
                        "{} has no {id} {} that may be used here. {}",
                        w.from,
                        w.version,
                        refused.join(" ")
                    )
                    .trim()
                    .into(),
                ),
                Some(o) => {
                    let lacks = o.package.manifest.unsupported();
                    if !lacks.is_empty() {
                        no.push(format!(
                            "{id} {} needs {}, which this program does not offer",
                            o.release.version,
                            lacks.join(", ")
                        ));
                        continue;
                    }
                    after.insert(
                        id.clone(),
                        Kept {
                            version: o.release.version.clone(),
                            publisher: o.release.publisher.clone(),
                            registry: o.registry.clone(),
                            key: o.key.clone(),
                            artifact: o.release.artifact.clone(),
                        },
                    );
                    take.push(o);
                }
            }
        }
        let dropped: Vec<&String> = before
            .keys()
            .filter(|id| !after.contains_key(*id))
            .collect();
        for id in dropped.iter().filter(|id| on.contains(id)) {
            if !product.packages.contains_key(id.as_str()) {
                no.push(format!(
                    "{id} is on. Switch it off first, then take it out of product.yaml"
                ));
            }
        }
        if !no.is_empty() {
            return Err(Error::reason(
                nuah_kernel::Category::Conflict,
                "packages.refused",
                &format!("Nothing was prepared. {}", no.join(" ")),
            ));
        }
        let shelves = shelves(&self.path);
        let io = |e: std::io::Error| Error::internal(format!("{}: {e}", shelves.display()));
        let mut b = std::fs::DirBuilder::new();
        b.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        b.create(&shelves).map_err(io)?;
        for o in &take {
            self.shelve(&shelves, o)?;
        }
        write_private(
            &shelves.join("prepared.json"),
            &(serde_json::to_string_pretty(&Noted {
                format: 1,
                packages: after.clone(),
            })
            .unwrap_or_default()
                + "\n"),
        )
        .map_err(Error::internal)?;
        let changed: Vec<Value> = after
            .iter()
            .filter(|(id, k)| before.get(*id) != Some(k))
            .map(|(id, k)| json!({"id": id, "version": k.version, "artifact": k.artifact, "was": before.get(id).map(|k| &k.version), "needs_review": on.contains(id)}))
            .collect();
        let review = changed.iter().any(|c| c["needs_review"] == true);
        Ok(
            json!({"format": 1, "prepared": after, "changed": changed, "dropped": dropped,
            "next": if review { "A package that is on has other files now. The next start is refused until a change that accepts them is approved: look at `plan --accept-release`." }
                else { "Nothing was switched on and no right was given. Plan a change that switches a package on, look at it, and approve it." }}),
        )
    }

    /// Copy, check the copy, and only then give it its name.
    fn shelve(&self, shelves: &Path, o: &Offer) -> Result<()> {
        let to = place(&self.path, &o.release.artifact);
        if digest(&to).is_ok_and(|d| d == o.release.artifact) {
            return Ok(());
        }
        let half = shelves.join(format!(".half-{}", uuid::Uuid::new_v4()));
        let done = nuah_worker::copy(&o.package.dir, &half)
            .map_err(|e| e.to_string())
            .and_then(|_| digest(&half))
            .and_then(|d| match d == o.release.artifact {
                true => Ok(()),
                false => Err("its files were changed while they were copied".into()),
            })
            .and_then(|_| {
                if to.exists() {
                    std::fs::remove_dir_all(&to).map_err(|e| e.to_string())?;
                }
                std::fs::rename(&half, &to).map_err(|e| e.to_string())
            });
        done.map_err(|e| {
            let _ = std::fs::remove_dir_all(&half);
            Error::internal(format!("{} was not prepared: {e}", o.release.id))
        })
    }
}
