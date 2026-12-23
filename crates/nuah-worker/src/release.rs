// SPDX-License-Identifier: Apache-2.0
//! Releases of packages, and the folders they are found in (doctrine BUILD-02, BIND-03, PLAN-02).
//!
//! A registry is a folder, copied or mounted here by whatever the operator uses; nothing in this crate reaches the network:
//!
//! ```text
//! @scope/name/1.2.0/package/…      the files, with the normalized plugin.json
//! @scope/name/1.2.0/release.json   what is released: id, version, publisher and the digest of the files
//! @scope/name/1.2.0/release.sig    the publisher's Ed25519 signature of release.json, in hex
//! ```
//!
//! Who may publish a scope, and with which key, the product says ([`Approved`]). A registry cannot say it about itself.

use crate::package::{Package, PROTOCOL};
use nuah_kernel::strict_json;
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

const FORMAT: u32 = 1;
/// A signature made for this is good for nothing else.
const SIGNED_AS: &[u8] = b"nuah release 1\n";
const MOST_VERSIONS: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    pub release: u32,
    pub id: String,
    pub version: String,
    pub publisher: String,
    /// The digest of every file with its name.
    pub artifact: String,
}

/// Who may publish the plugins of a scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approved {
    pub publisher: String,
    /// The publisher's public key, in hex.
    pub key: String,
}

#[derive(Debug, Clone)]
pub struct Registry {
    pub name: String,
    pub folder: PathBuf,
    /// Scope, without `@` -> who may publish it.
    pub publishers: BTreeMap<String, Approved>,
}

/// A release that was checked: the approved publisher signed exactly these files.
pub struct Offer {
    pub release: Release,
    pub package: Package,
    pub registry: String,
    pub key: String,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn unhex(text: &str) -> Option<Vec<u8>> {
    let t = text.trim();
    if t.len() % 2 != 0 || !t.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    (0..t.len() / 2)
        .map(|i| u8::from_str_radix(&t[2 * i..2 * i + 2], 16).ok())
        .collect()
}
fn signed(record: &[u8]) -> Vec<u8> {
    [SIGNED_AS, record].concat()
}

/// `@scope/name`, as lower-case words: nothing that could lead elsewhere in a folder.
pub fn is_id(id: &str) -> bool {
    let word = |w: &str| {
        !w.is_empty()
            && w.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    id.strip_prefix('@')
        .and_then(|r| r.split_once('/'))
        .is_some_and(|(s, n)| word(s) && word(n))
}

// ---- the publisher's side ----

/// A new key, in hex. Whoever has it can publish in the publisher's name.
pub fn make_key() -> Result<String, String> {
    Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
        .map(|k| hex(k.as_ref()))
        .map_err(|_| "this computer gives no random numbers".into())
}
fn pair(key: &str) -> Result<Ed25519KeyPair, String> {
    let bytes = unhex(key).ok_or("this is not a key made here")?;
    Ed25519KeyPair::from_pkcs8(&bytes).map_err(|_| "this is not a key made here".into())
}
pub fn public_key(key: &str) -> Result<String, String> {
    Ok(hex(pair(key)?.public_key().as_ref()))
}
/// Write a new key to a file only its owner can read. Answers the public key.
pub fn new_key_file(to: &Path) -> Result<String, String> {
    let key = make_key()?;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    o.open(to)
        .and_then(|mut f| writeln!(f, "{key}"))
        .map_err(|e| format!("{}: {e}", to.display()))?;
    public_key(&key)
}

/// Sign the package in `dir` and put it into the registry in `to`. A version is published once: other content needs another version.
pub fn publish(dir: &Path, key: &str, to: &Path) -> Result<Release, String> {
    let pair = pair(key)?;
    let package = Package::read(dir)?;
    let m = &package.manifest;
    if !is_id(&m.id) {
        return Err(format!("{} cannot be the name of a released plugin", m.id));
    }
    if m.publisher.is_empty() {
        return Err("plugin.json does not name its publisher".into());
    }
    let release = Release {
        release: FORMAT,
        id: m.id.clone(),
        version: m.version.clone(),
        publisher: m.publisher.clone(),
        artifact: m.artifact.clone().ok_or("the package has no digest")?,
    };
    let record = serde_json::to_string_pretty(&release).map_err(|e| e.to_string())? + "\n";
    let name = to.join(&m.id);
    let place = name.join(&m.version);
    let io = |e: std::io::Error| format!("{}: {e}", place.display());
    std::fs::create_dir_all(&name).map_err(io)?;
    if place.exists() {
        return Err(format!("{} {} is already published", m.id, m.version));
    }
    // made beside it and moved, so that nobody finds half a release
    let half = name.join(format!(".{}-{}", m.version, std::process::id()));
    let _ = std::fs::remove_dir_all(&half);
    let done = (|| {
        std::fs::create_dir(&half)?;
        crate::copy(&package.dir, &half.join("package"))?;
        std::fs::write(half.join("release.json"), &record)?;
        std::fs::write(
            half.join("release.sig"),
            hex(pair.sign(&signed(record.as_bytes())).as_ref()) + "\n",
        )?;
        std::fs::rename(&half, &place)
    })();
    if let Err(e) = done {
        let _ = std::fs::remove_dir_all(&half);
        return Err(io(e));
    }
    Ok(release)
}

// ---- the product's side ----

/// The plain folders in `dir`, and what is a link instead.
fn folders(dir: &Path, wrong: &mut Vec<String>) -> Vec<String> {
    let list = match std::fs::read_dir(dir) {
        Ok(l) => l,
        Err(e) => {
            wrong.push(format!("{}: {e}", dir.display()));
            return vec![];
        }
    };
    let mut out = vec![];
    for e in list.flatten().take(MOST_VERSIONS) {
        let Some(name) = e.file_name().to_str().map(String::from) else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        match e.file_type() {
            Ok(t) if t.is_dir() => out.push(name),
            Ok(t) if t.is_symlink() => {
                wrong.push(format!("{} is a link", e.path().display()));
            }
            _ => {}
        }
    }
    out.sort();
    out
}

impl Registry {
    /// Every release that may be used, by name and the newest first, and why the others may not. Nothing of them runs.
    pub fn offers(&self) -> (Vec<Offer>, Vec<String>) {
        let (mut out, mut wrong) = (vec![], vec![]);
        for scope in folders(&self.folder, &mut wrong) {
            for name in folders(&self.folder.join(&scope), &mut wrong) {
                let id = format!("{scope}/{name}");
                let (o, w) = self.versions(&id);
                out.extend(o);
                wrong.extend(w);
            }
        }
        (out, wrong)
    }

    /// The same for one plugin.
    pub fn versions(&self, id: &str) -> (Vec<Offer>, Vec<String>) {
        let (mut out, mut wrong) = (vec![], vec![]);
        if !is_id(id) {
            return (out, vec![format!("{id} cannot be the name of a plugin")]);
        }
        // the folder of the scope, too, has to be one
        let scope = id.split('/').next().unwrap_or("");
        let real = |p: PathBuf| std::fs::symlink_metadata(p).is_ok_and(|m| m.is_dir());
        if !real(self.folder.join(scope)) || !real(self.folder.join(id)) {
            return (out, wrong);
        }
        for version in folders(&self.folder.join(id), &mut wrong) {
            match self.offer(id, &version) {
                Ok(o) => out.push(o),
                Err(e) => wrong.push(format!("{id} {version} in {}: {e}", self.name)),
            }
        }
        out.sort_by(|a, b| nuah_kernel::newer(&a.release.version, &b.release.version));
        (out, wrong)
    }

    fn offer(&self, id: &str, version: &str) -> Result<Offer, String> {
        let place = self.folder.join(id).join(version);
        let scope = id.trim_start_matches('@').split('/').next().unwrap_or("");
        let approved = self
            .publishers
            .get(scope)
            .ok_or_else(|| format!("nobody is approved to publish @{scope} here"))?;
        let read = |f: &str| {
            let p = place.join(f);
            match std::fs::symlink_metadata(&p) {
                Ok(m) if m.is_file() && m.len() < 1 << 16 => {
                    std::fs::read(&p).map_err(|e| format!("{f}: {e}"))
                }
                Ok(_) => Err(format!("{f} is not a small plain file")),
                Err(e) => Err(format!("{f}: {e}")),
            }
        };
        let (record, sig) = (read("release.json")?, read("release.sig")?);
        let key = unhex(&approved.key)
            .filter(|k| k.len() == 32)
            .ok_or_else(|| format!("the key approved for @{scope} is not one"))?;
        let sig = unhex(&String::from_utf8_lossy(&sig)).unwrap_or_default();
        UnparsedPublicKey::new(&ED25519, key)
            .verify(&signed(&record), &sig)
            .map_err(|_| {
                format!(
                    "the signature is not from the publisher approved for @{scope}, or the record was changed"
                )
            })?;
        // from here on it is the publisher who speaks
        let r: Release = strict_json(&String::from_utf8_lossy(&record))
            .and_then(serde_json::from_value)
            .map_err(|e| format!("release.json: {e}"))?;
        if r.release != FORMAT {
            return Err(format!(
                "the record has format {}, and this program reads {FORMAT}",
                r.release
            ));
        }
        if r.id != id || r.version != version {
            return Err(format!(
                "{} {} stands under this name and version",
                r.id, r.version
            ));
        }
        if r.publisher != approved.publisher {
            return Err(format!(
                "it is published by {:?}, and only {:?} may publish @{scope}",
                r.publisher, approved.publisher
            ));
        }
        let dir = place.join("package");
        if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
            return Err("it has no folder with the files".into());
        }
        let package = Package::read(&dir)?;
        let m = &package.manifest;
        if m.artifact.as_ref() != Some(&r.artifact) {
            return Err("these are not the files that were signed".into());
        }
        if m.id != r.id || m.version != r.version || m.publisher != r.publisher {
            return Err("the record and the plugin's own declaration differ".into());
        }
        debug_assert_eq!(package.worker.protocol, PROTOCOL);
        Ok(Offer {
            release: r,
            package,
            registry: self.name.clone(),
            key: approved.key.trim().to_ascii_lowercase(),
        })
    }
}
