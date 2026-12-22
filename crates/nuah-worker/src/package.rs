// SPDX-License-Identifier: Apache-2.0
//! A plugin as files: `plugin.json` (the Manifest), `worker.json` (how it is run) and its code. Reading a package runs nothing.

use nuah_kernel::{strict_json, Manifest, Runtime};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

pub const PROTOCOL: u32 = 1;
const MOST_FILES: usize = 2000;
const MOST_BYTES: u64 = 64 << 20;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Worker {
    pub protocol: u32,
    /// What it is written for: `node`, `python` or another the program knows.
    pub runtime: String,
    /// The file to start, inside the package.
    pub entry: String,
    /// Megabytes; the Host allows at most what it gives everyone.
    #[serde(default)]
    pub memory_mb: Option<u64>,
}

pub struct Package {
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub worker: Worker,
}

impl Package {
    pub fn read(dir: &Path) -> Result<Package, String> {
        let dir = dir
            .canonicalize()
            .map_err(|e| format!("{}: {e}", dir.display()))?;
        let artifact = digest(&dir)?;
        let text = |f: &str| {
            std::fs::read_to_string(dir.join(f))
                .map_err(|e| format!("{}: {e}", dir.join(f).display()))
        };
        let mut manifest = Manifest::parse(&text("plugin.json")?)?;
        if manifest.artifact.is_some() {
            return Err("artifact is worked out by the Host; take it out of plugin.json".into());
        }
        if manifest.runtime != Runtime::Worker {
            return Err("the runtime of a package must be worker".into());
        }
        let worker: Worker = strict_json(&text("worker.json")?)
            .and_then(serde_json::from_value)
            .map_err(|e| format!("worker.json: {e}"))?;
        if worker.protocol != PROTOCOL {
            return Err(format!(
                "worker.json asks for protocol {}, and this Host speaks {PROTOCOL}",
                worker.protocol
            ));
        }
        let entry = Path::new(&worker.entry);
        if !entry
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
            || !dir.join(entry).is_file()
        {
            return Err(format!(
                "entry must be a file inside the package: {}",
                worker.entry
            ));
        }
        manifest.artifact = Some(artifact);
        Ok(Package {
            dir,
            manifest,
            worker,
        })
    }
}

/// The digest of every file with its name.
pub fn digest(dir: &Path) -> Result<String, String> {
    let (mut files, mut bytes) = (BTreeMap::new(), 0u64);
    let mut open = vec![dir.to_path_buf()];
    while let Some(d) = open.pop() {
        let at = |e: std::io::Error| format!("{}: {e}", d.display());
        for entry in std::fs::read_dir(&d).map_err(at)? {
            let entry = entry.map_err(at)?;
            let (path, kind) = (entry.path(), entry.file_type().map_err(at)?);
            if kind.is_dir() {
                open.push(path);
                continue;
            }
            let name = path
                .strip_prefix(dir)
                .ok()
                .and_then(|p| p.to_str())
                .ok_or("a file name in the package is not text")?
                .replace('\\', "/");
            if !kind.is_file() {
                return Err(format!(
                    "{name} is a link or a special file; a package holds plain files only"
                ));
            }
            bytes += entry.metadata().map_err(at)?.len();
            if files.len() >= MOST_FILES || bytes > MOST_BYTES {
                return Err(format!(
                    "a package holds at most {MOST_FILES} files and {} MB",
                    MOST_BYTES >> 20
                ));
            }
            files.insert(name, Sha256::digest(std::fs::read(&path).map_err(at)?));
        }
    }
    let mut all = Sha256::new();
    for (name, d) in files {
        all.update((name.len() as u64).to_le_bytes());
        all.update(name.as_bytes());
        all.update(d);
    }
    Ok(format!("sha256:{:x}", all.finalize()))
}
