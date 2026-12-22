// SPDX-License-Identifier: Apache-2.0
//! For whoever writes a plugin (doctrine BUILD-02 to BUILD-04, ADR 0288, 0292 to 0296): read `plugin.yaml` or `plugin.json`, expand the short
//! forms, check the whole, and write one normalized Manifest. From that Manifest come typed handlers and typed clients of what it imports.
//! Nothing here runs the plugin, reads a secret or reaches the network, and no running instance needs this crate.

pub mod behaviours;
pub mod rust;
pub mod shape;
pub mod source;
pub mod typescript;

use nuah_kernel::Manifest;
use serde_json::Value;
use std::path::Path;

/// The generators' own version: raised when the same Manifest gives other code.
pub const GENERATOR: u32 = 1;

/// A declaration that was read, expanded and checked.
#[derive(Debug)]
pub struct Built {
    pub manifest: Manifest,
    /// The normalized Manifest: keys in order, short forms gone.
    pub json: String,
    /// `behaviours.json`, for the handlers of the Behaviours the plugin chose; none when it chose none.
    pub behaviours: Option<String>,
    /// `rules.json`, for what decides the rules the plugin wrote; none when it wrote none.
    pub rules: Option<String>,
}

impl Built {
    /// The Manifest without the operations a Behaviour or a rule answers: what the plugin still has to write handlers for.
    pub fn to_write(&self) -> Manifest {
        let mut m = self.manifest.clone();
        let made: Option<nuah_behaviours::Made> = self
            .behaviours
            .as_ref()
            .and_then(|b| serde_json::from_str(b).ok());
        for p in made.iter().flat_map(|b| &b.made) {
            if let Some(op) = p.path.strip_prefix("operations/") {
                m.operations.remove(op);
            }
        }
        let rules: Option<nuah_rules::Made> = self
            .rules
            .as_ref()
            .and_then(|r| serde_json::from_str(r).ok());
        for (op, d) in rules.iter().flat_map(|r| &r.operations) {
            if d.check {
                m.operations.remove(&format!("{op}.check"));
            }
        }
        m
    }
}

/// Read the declaration in `dir`. Every mistake found comes back, each with its file and line when it is known.
pub fn build(dir: &Path) -> Result<Built, Vec<String>> {
    let read = source::read(dir)?;
    let placed = |e: Vec<(String, String)>| -> Vec<String> {
        e.into_iter()
            .map(|(at, what)| read.at(&at, &what))
            .collect()
    };
    let mut value = shape::expand(read.value.clone()).map_err(placed)?;
    let at = |p: &str| read.at(p, "").trim_end_matches(": ").to_string();
    let made = behaviours::expand(&mut value, &at).map_err(placed)?;
    let behaviours = made.map(|m| serde_json::to_string_pretty(&m).unwrap_or_default() + "\n");
    let rules = nuah_rules::write::expand(&mut value, &at).map_err(placed)?;
    let rules = rules.map(|m| serde_json::to_string_pretty(&m).unwrap_or_default() + "\n");
    let json = serde_json::to_string_pretty(&value).unwrap_or_default() + "\n";
    let manifest = Manifest::parse(&json).map_err(|e| vec![read.at("", &e)])?;
    let wrong = nuah_kernel::review(&manifest);
    if wrong.is_empty() {
        Ok(Built {
            manifest,
            json,
            behaviours,
            rules,
        })
    } else {
        Err(wrong.iter().map(|w| read.near(w)).collect())
    }
}

/// The Manifests of the plugins `m` imports by name, read from their normalized files.
pub fn known(files: &[impl AsRef<Path>]) -> Result<Vec<Manifest>, Vec<String>> {
    let (mut out, mut wrong) = (vec![], vec![]);
    for f in files {
        let f = f.as_ref();
        match std::fs::read_to_string(f)
            .map_err(|e| e.to_string())
            .and_then(|t| Manifest::parse(&t))
        {
            Ok(m) => out.push(m),
            Err(e) => wrong.push(format!("{}: {e}", f.display())),
        }
    }
    if wrong.is_empty() {
        Ok(out)
    } else {
        Err(wrong)
    }
}

/// One member of an import, with the shapes its provider promises.
pub(crate) struct Member<'a> {
    pub name: &'a str,
    pub kind: nuah_kernel::OpKind,
    pub description: &'a str,
    pub input: &'a Value,
    pub output: &'a Value,
    pub reasons: Vec<&'a str>,
}

/// What each import of `m` offers it: only the members it asked for.
pub(crate) fn imports<'a>(
    m: &'a Manifest,
    known: &'a [Manifest],
) -> Result<Vec<(&'a str, Vec<Member<'a>>)>, String> {
    let mut out = vec![];
    for (alias, i) in &m.imports {
        let range = nuah_kernel::version_range(&i.version)?;
        let everyone = || std::iter::once(m).chain(known);
        let mut members = vec![];
        for name in &i.operations {
            let found = match (&i.contract, &i.plugin) {
                (Some(id), _) => everyone()
                    .flat_map(|k| &k.contracts)
                    .filter(|c| c.id == *id && range(&c.version))
                    .find_map(|c| c.operations.get(name))
                    .map(|o| Member {
                        name,
                        kind: o.kind,
                        description: &o.description,
                        input: &o.input,
                        output: &o.output,
                        reasons: o.reasons.keys().map(String::as_str).collect(),
                    }),
                (_, Some(id)) => everyone()
                    .filter(|k| k.id == *id && range(&k.version))
                    .find_map(|k| k.operations.get(name))
                    .map(|o| Member {
                        name,
                        kind: o.kind,
                        description: &o.description,
                        input: &o.input,
                        output: &o.output,
                        reasons: o.reasons.keys().map(String::as_str).collect(),
                    }),
                _ => None,
            };
            let what = i
                .contract
                .as_ref()
                .or(i.plugin.as_ref())
                .map_or("", String::as_str);
            members.push(found.ok_or_else(|| format!("{alias} imports {name} of {what} {}, whose text is not here; carry the contract in `contracts` or name the provider's manifest", i.version))?);
        }
        out.push((alias.as_str(), members));
    }
    Ok(out)
}

/// `shop.item.add` -> `item_add`: the plugin's own prefix says nothing inside the plugin.
pub(crate) fn short(m: &Manifest, name: &str) -> String {
    let own = m
        .namespaces
        .iter()
        .filter_map(|ns| name.strip_prefix(&format!("{ns}.")))
        .min_by_key(|s| s.len())
        .unwrap_or(name);
    own.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect()
}

/// `item_add` -> `ItemAdd`
pub(crate) fn pascal(name: &str) -> String {
    let mut up = true;
    let mut out = String::new();
    for c in name.chars() {
        if !c.is_ascii_alphanumeric() {
            up = true;
        } else if up {
            out.push(c.to_ascii_uppercase());
            up = false;
        } else {
            out.push(c);
        }
    }
    if out.starts_with(|c: char| c.is_ascii_digit()) {
        format!("N{out}")
    } else {
        out
    }
}

/// Names that become the same in the generated code are refused rather than numbered.
pub(crate) fn distinct(names: impl Iterator<Item = String>, what: &str) -> Result<(), String> {
    let mut seen = std::collections::BTreeSet::new();
    for n in names {
        if !seen.insert(n.clone()) {
            return Err(format!(
                "two {what} would both be called {n} in the generated code"
            ));
        }
    }
    Ok(())
}

/// What the compiler must accept, and what it must refuse. The first shows that the others fail for the reason they name.
///
/// ```
/// mod shelf { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/shelf/generated.rs")); }
/// fn read(tx: &mut nuah_kernel::Tx<'_>, id: String) -> nuah_kernel::Result<String> {
///     Ok(shelf::Documents(tx).get(shelf::DocumentsGetInput { id })?.title)
/// }
/// ```
///
/// A member that was not imported:
/// ```compile_fail,E0599
/// mod shelf { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/shelf/generated.rs")); }
/// fn read(tx: &mut nuah_kernel::Tx<'_>, id: String) -> nuah_kernel::Result<()> {
///     shelf::Documents(tx).delete(shelf::DocumentsGetInput { id }).map(|_| ())
/// }
/// ```
///
/// A handler written for an older declaration:
/// ```compile_fail,E0053
/// mod shelf { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/shelf/generated.rs")); }
/// use nuah_kernel::{Delivery, Result, Tx};
/// struct Old;
/// impl shelf::Handlers for Old {
///     fn lend(&self, _: &mut Tx<'_>, _: String) -> Result<shelf::LendOutput> { todo!() }
///     fn r#type(&self, _: &mut Tx<'_>, _: shelf::TypeInput) -> Result<shelf::TypeOutput> { todo!() }
///     fn on_new(&self, _: &mut Tx<'_>, _: &Delivery) -> Result<()> { Ok(()) }
/// }
/// ```
#[cfg(doctest)]
pub struct Compiles;
