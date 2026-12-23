// SPDX-License-Identifier: Apache-2.0
//! What the Host remembers beside the Profile, in `<profile>.history/` (doctrine ADMIN-02, ADR 0349, 0352, 0362): the revisions of the
//! choices, the generations (each time one was started), the open plans, and the last file that worked. A revision holds no secret value;
//! only the last file that worked and an open plan do, in files private to the owner, like the Profile itself.

use nuah_kernel::lock::digest;
use nuah_kernel::{Identity, Lock};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Who did something, as far as the Host can tell. An API key or a plugin acts for a person; it is not that person deciding.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Actor {
    pub subject: String,
    pub display: String,
    /// `person`, `key`, `plugin`, `operator` (someone at the machine) or `host` (the program by itself, under a rule).
    pub by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acting_for: Option<String>,
}

impl Actor {
    /// Someone with access to the machine and its files.
    pub fn operator() -> Actor {
        Actor::named("operator", "The operator, at the machine")
    }
    pub(crate) fn host() -> Actor {
        Actor::named("host", "The program itself")
    }
    fn named(by: &str, display: &str) -> Actor {
        Actor {
            subject: by.into(),
            display: display.into(),
            by: by.into(),
            via: None,
            acting_for: None,
        }
    }
    /// Is it a person deciding here and now?
    pub fn in_person(&self) -> bool {
        self.by == "person" || self.by == "operator"
    }
}

impl From<&Identity> for Actor {
    fn from(who: &Identity) -> Actor {
        let plugin = who.acting_for.is_some()
            || who
                .roles
                .iter()
                .any(|r| r.starts_with(nuah_kernel::ports::PLUGIN_ROLE));
        Actor {
            subject: who.subject.clone(),
            display: who.display.clone(),
            by: if plugin {
                "plugin"
            } else if who.via.is_some() {
                "key"
            } else {
                "person"
            }
            .into(),
            via: who.via.clone(),
            acting_for: who.acting_for.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Approved {
    pub by: Actor,
    pub at: u64,
    /// The permission that let them, when they came in through the running instance and not at the machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub under: Option<String>,
}

/// One set of choices that was the Profile. Restarting it makes a new generation, not a new revision.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Revision {
    pub revision: u64,
    pub at: u64,
    /// `plan`, `setup`, `file` (somebody edited it), `release` (a new version of the program needed it) or `recovery`.
    pub source: String,
    #[serde(default)]
    pub why: Vec<String>,
    pub initiator: Actor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approved: Option<Approved>,
    /// Who wrote it, once it was approved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied: Option<Actor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    /// The earlier revision whose choices these are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recovered_from: Option<u64>,
    /// The digest of the file, under this instance's own key.
    pub digest: String,
    /// The choices, secret values hidden.
    pub profile: Value,
    pub lock: Lock,
}

/// One time the program was started with a revision.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Generation {
    pub generation: u64,
    pub revision: u64,
    pub at: u64,
    /// `starting`, `ready`, `failed` or `stopped`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub why: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct LastGood {
    pub revision: u64,
    pub file: String,
    pub lock: Lock,
}

pub(crate) struct Ledger {
    dir: PathBuf,
}

pub(crate) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Write to a sibling and rename, private to the owner.
pub(crate) fn write_private(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    let say = |e: std::io::Error| format!("could not write {}: {e}", path.display());
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
    let mut f = o.open(&tmp).map_err(say)?;
    f.write_all(text.as_bytes())
        .and_then(|_| f.sync_all())
        .map_err(say)?;
    std::fs::rename(&tmp, path).map_err(say)
}

fn read<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
    match std::fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
        Ok(t) => serde_json::from_str(&t)
            .map(Some)
            .map_err(|e| format!("{} is damaged: {e}", path.display())),
    }
}

impl Ledger {
    pub fn beside(profile: &Path) -> Ledger {
        let mut dir = profile.as_os_str().to_owned();
        dir.push(".history");
        Ledger { dir: dir.into() }
    }

    fn make(&self) -> Result<(), String> {
        for d in [
            self.dir.clone(),
            self.dir.join("revisions"),
            self.dir.join("plans"),
        ] {
            if !d.is_dir() {
                std::fs::create_dir_all(&d)
                    .map_err(|e| format!("could not make {}: {e}", d.display()))?;
                #[cfg(unix)]
                let _ = std::fs::set_permissions(
                    &d,
                    std::os::unix::fs::PermissionsExt::from_mode(0o700),
                );
            }
        }
        Ok(())
    }

    /// The key this instance's digests are made with, so that a digest shown to someone gives no way to guess a setting. None before the
    /// first write.
    pub fn key(&self, make: bool) -> Result<String, String> {
        let path = self.dir.join("key");
        if let Ok(k) = std::fs::read_to_string(&path) {
            return Ok(k);
        }
        if !make {
            return Ok(String::new());
        }
        self.make()?;
        let k = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        write_private(&path, &k)?;
        Ok(k)
    }

    pub fn digest_of(&self, text: &str, make: bool) -> Result<String, String> {
        Ok(digest(&(self.key(make)?, text)))
    }

    fn revision_path(&self, n: u64) -> PathBuf {
        self.dir.join("revisions").join(format!("{n:06}.json"))
    }
    pub fn revision(&self, n: u64) -> Result<Option<Revision>, String> {
        read(&self.revision_path(n))
    }
    pub fn revisions(&self) -> Vec<u64> {
        let mut out: Vec<u64> = std::fs::read_dir(self.dir.join("revisions"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.strip_suffix(".json")?.parse().ok())
            .collect();
        out.sort_unstable();
        out
    }
    pub fn last(&self) -> Result<Option<Revision>, String> {
        self.revisions()
            .last()
            .map_or(Ok(None), |n| self.revision(*n))
    }

    /// Written before the Profile is replaced; [`Ledger::settle`] keeps it only when the Profile was.
    pub fn intend(&self, r: &Revision) -> Result<(), String> {
        self.make()?;
        write_private(
            &self.dir.join("intended.json"),
            &serde_json::to_string_pretty(r).unwrap_or_default(),
        )
    }
    /// Finish or forget a change that was cut short: the Profile on disk decides which.
    pub fn settle(&self, file_digest: &str) -> Result<(), String> {
        let path = self.dir.join("intended.json");
        let Some(r) = read::<Revision>(&path)? else {
            return Ok(());
        };
        if r.digest == file_digest {
            std::fs::rename(&path, self.revision_path(r.revision))
                .map_err(|e| format!("could not record revision {}: {e}", r.revision))
        } else {
            std::fs::remove_file(&path).map_err(|e| e.to_string())
        }
    }

    pub fn generations(&self) -> Vec<Generation> {
        let mut out: Vec<Generation> = vec![];
        for line in std::fs::read_to_string(self.dir.join("generations.jsonl"))
            .unwrap_or_default()
            .lines()
        {
            // a line cut short by a crash is not a generation
            let Ok(g) = serde_json::from_str::<Generation>(line) else {
                continue;
            };
            match out.iter_mut().find(|x| x.generation == g.generation) {
                Some(x) => *x = g,
                None => out.push(g),
            }
        }
        out
    }
    pub fn note(&self, g: &Generation) -> Result<(), String> {
        use std::io::Write;
        self.make()?;
        let mut o = std::fs::OpenOptions::new();
        o.append(true).create(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        // a line of its own, also after one that was cut short
        o.open(self.dir.join("generations.jsonl"))
            .and_then(|mut f| {
                f.write_all(
                    format!("\n{}\n", serde_json::to_string(g).unwrap_or_default()).as_bytes(),
                )
            })
            .map_err(|e| format!("could not record generation {}: {e}", g.generation))
    }

    fn plan_path(&self, id: &str) -> Option<PathBuf> {
        (!id.is_empty() && id.chars().all(|c| c.is_ascii_hexdigit()))
            .then(|| self.dir.join("plans").join(format!("{id}.json")))
    }
    pub fn plan<T: DeserializeOwned>(&self, id: &str) -> Result<Option<T>, String> {
        self.plan_path(id).map_or(Ok(None), |p| read(&p))
    }
    pub fn keep_plan(&self, id: &str, plan: &impl Serialize) -> Result<(), String> {
        self.make()?;
        let p = self.plan_path(id).ok_or("not the name of a plan")?;
        write_private(&p, &serde_json::to_string(plan).unwrap_or_default())
    }
    pub fn drop_plan(&self, id: &str) {
        if let Some(p) = self.plan_path(id) {
            let _ = std::fs::remove_file(p);
        }
    }
    pub fn plans(&self) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(self.dir.join("plans"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| Some(e.file_name().to_str()?.strip_suffix(".json")?.to_string()))
            .collect();
        out.sort();
        out
    }

    // Bind the source snapshot to this installation without opening its database at rehearsal.
    pub fn record_backup(&self, source: &crate::restore::Source) -> Result<(), String> {
        self.keep("backup-source.json", source)
    }
    pub fn backup_source(&self) -> Result<Option<crate::restore::Source>, String> {
        read(&self.dir.join("backup-source.json"))
    }
    /// What the last rehearsal stands on. It names a place on this machine, so it is never shown.
    pub fn keep_ground(&self, g: &crate::restore::Ground) -> Result<(), String> {
        self.keep("rehearsal-ground.json", g)
    }
    pub fn ground(&self) -> Result<Option<crate::restore::Ground>, String> {
        read(&self.dir.join("rehearsal-ground.json"))
    }
    /// The name of the database that was seen running last.
    pub fn keep_dataset(&self, id: &str) -> Result<(), String> {
        self.keep("dataset.json", &id)
    }
    pub fn dataset(&self) -> Result<Option<String>, String> {
        read(&self.dir.join("dataset.json"))
    }
    fn keep(&self, name: &str, it: &impl Serialize) -> Result<(), String> {
        self.make()?;
        let text = serde_json::to_string(it).map_err(|e| e.to_string())?;
        write_private(&self.dir.join(name), &text)
    }

    pub fn rehearsal(&self) -> Result<Option<crate::restore::Rehearsal>, String> {
        read(&self.dir.join("rehearsal.json"))
    }
    pub fn keep_rehearsal(&self, r: &crate::restore::Rehearsal) -> Result<(), String> {
        self.make()?;
        write_private(
            &self.dir.join("rehearsal.json"),
            &serde_json::to_string(r).unwrap_or_default(),
        )
    }
    pub fn simulation(&self) -> Result<Option<crate::simulate::Simulation>, String> {
        read(&self.dir.join("simulation.json"))
    }
    pub fn keep_simulation(&self, s: &crate::simulate::Simulation) -> Result<(), String> {
        self.make()?;
        write_private(
            &self.dir.join("simulation.json"),
            &serde_json::to_string(s).unwrap_or_default(),
        )
    }
    /// A new folder only the owner can open, for a copy of the database.
    pub fn place_for_a_copy(&self) -> Result<PathBuf, String> {
        self.make()?;
        let d = self.dir.join(format!("copy-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&d).map_err(|e| format!("could not make {}: {e}", d.display()))?;
        #[cfg(unix)]
        let _ = std::fs::set_permissions(&d, std::os::unix::fs::PermissionsExt::from_mode(0o700));
        Ok(d)
    }

    pub fn last_good(&self) -> Result<Option<LastGood>, String> {
        read(&self.dir.join("last-good.json"))
    }
    pub fn keep_last_good(&self, g: &LastGood) -> Result<(), String> {
        self.make()?;
        write_private(
            &self.dir.join("last-good.json"),
            &serde_json::to_string(g).unwrap_or_default(),
        )
    }
}
