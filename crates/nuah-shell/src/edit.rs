// SPDX-License-Identifier: Apache-2.0
//! The identity file: reading it, and what a start may have to rewrite in it ([ADR 0041]). Every change a person or an agent asks for
//! goes through a Change Plan ([`crate::change`]).
//!
//! [ADR 0041]: https://docs.addaui.com/nuah/adr/0041-the-console-edits-the-identity-file-through-a-host-capability-and-an-operator-can-recover-a-locked-out-instance/

use nuah_kernel::setup::{profile_from_json, restore_profile};
use nuah_kernel::{Catalog, Distribution, Profile};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub struct ProfileStore {
    pub product: String,
    pub catalog: Catalog,
    /// What a draft starts from when there is no file yet.
    pub starting_point: Profile,
    pub path: PathBuf,
    /// Told when a save has been written (setup waits on it) or a restart is asked for (the shell loop waits on it).
    pub saved: Arc<tokio::sync::Notify>,
    pub restart: Arc<tokio::sync::Notify>,
    /// What the console should tell the operator after a restart that went back to the earlier file.
    pub(crate) notice: std::sync::Mutex<Option<String>>,
    pub(crate) ledger: crate::ledger::Ledger,
    pub(crate) program: crate::change::Program,
    /// The packages prepared for this instance; their plugins are in `catalog` too.
    pub packages: crate::packages::Packages,
    /// Held while a change is tried out.
    pub(crate) simulating: std::sync::Mutex<()>,
    /// The Core that runs now and its generation, to say what is seen rather than what was chosen.
    pub(crate) observed: std::sync::Mutex<Option<(u64, nuah_kernel::Core)>>,
    /// Who can reach the instance when the Profile does not say ([ADR 0087]): what the address it listens on suggests.
    ///
    /// [ADR 0087]: https://docs.addaui.com/nuah/adr/0087-the-operator-says-who-can-reach-the-instance-plugins-declare-how-far-they-are-safe-and-going-past-it-is-allowed-once-acknowledged/
    default_reach: std::sync::Mutex<Option<nuah_kernel::Reach>>,
}

impl ProfileStore {
    pub fn new(product: &str, catalog: Catalog, starting_point: Profile, path: PathBuf) -> Self {
        ProfileStore {
            product: product.into(),
            catalog,
            starting_point,
            ledger: crate::ledger::Ledger::beside(&path),
            program: Default::default(),
            packages: Default::default(),
            simulating: Default::default(),
            observed: std::sync::Mutex::new(None),
            path,
            saved: Arc::new(tokio::sync::Notify::new()),
            restart: Arc::new(tokio::sync::Notify::new()),
            notice: std::sync::Mutex::new(None),
            default_reach: std::sync::Mutex::new(None),
        }
    }

    /// What the program says about itself and who publishes its plugins, for the lock.
    pub fn with_program(mut self, program: crate::change::Program) -> Self {
        self.program = program;
        self
    }

    /// Add the packages that were prepared for this instance to what can be chosen.
    pub fn with_packages(mut self) -> Self {
        self.packages = crate::packages::Packages::read(&self.path, &self.catalog);
        self.catalog = self.packages.with(std::mem::take(&mut self.catalog));
        self
    }

    /// The store of the next start, in the same process as `last`.
    pub(crate) fn after(self, last: &ProfileStore) -> Self {
        self.set_default_reach(last.default_reach());
        let notice = last.notice.lock().unwrap_or_else(|e| e.into_inner()).take();
        *self.notice.lock().unwrap_or_else(|e| e.into_inner()) = notice;
        self
    }

    /// Remember a message for the next `state` (the shell sets it when a saved file did not start).
    pub fn set_notice(&self, text: Option<String>) {
        *self.notice.lock().unwrap_or_else(|e| e.into_inner()) = text;
    }

    pub fn set_default_reach(&self, reach: Option<nuah_kernel::Reach>) {
        *self.default_reach.lock().unwrap_or_else(|e| e.into_inner()) = reach;
    }

    pub fn default_reach(&self) -> Option<nuah_kernel::Reach> {
        *self.default_reach.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn dist(&self, mut profile: Profile) -> Distribution {
        // a draft is checked as the next start would check it; the file keeps only what the operator chose
        profile.reach = profile.reach.or_else(|| self.default_reach());
        Distribution {
            name: self.product.clone(),
            catalog: self.catalog.clone(),
            profile,
        }
    }

    /// The Profile on disk, or why it could not be read.
    pub fn stored(&self) -> Result<Option<Profile>, String> {
        match std::fs::read_to_string(&self.path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("cannot read {}: {e}", self.path.display())),
            Ok(text) => {
                let v: Value = nuah_kernel::strict_json(&text)
                    .map_err(|e| format!("{} is not JSON: {e}", self.path.display()))?;
                profile_from_json(&v).map(Some)
            }
        }
    }

    /// A draft from JSON, with the secrets it did not retype put back from the stored Profile.
    pub fn draft(&self, body: &Value) -> Result<Profile, String> {
        let mut p = profile_from_json(body)?;
        let stored = self.stored().ok().flatten().unwrap_or_default();
        let dist = self.dist(p.clone());
        restore_profile(&mut p, &stored, &dist);
        Ok(p)
    }

    pub(crate) fn lock_profile(&self) -> Result<std::fs::File, String> {
        let mut path = self.path.as_os_str().to_owned();
        path.push(".lock");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
            .map_err(|e| format!("could not open the Profile lock: {e}"))?;
        file.lock()
            .map_err(|e| format!("could not acquire the Profile lock: {e}"))?;
        Ok(file)
    }
}

/// The file's text for this Profile.
pub(crate) fn profile_text(p: &Profile) -> String {
    let mut text = serde_json::to_string_pretty(p).expect("a Profile serialises");
    text.push('\n');
    text
}

/// Write to a sibling file and rename, so a crash never leaves half a Profile. A new file is
/// private to the owner; an existing one keeps its permissions.
pub fn write_profile(path: &Path, p: &Profile) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("json.tmp");
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&tmp)?;
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = f.set_permissions(meta.permissions());
    }
    f.write_all(profile_text(p).as_bytes())?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)
}

/// The Profile with `plugin` switched off, and every enabled plugin that needs it (directly or through another) switched
/// off too; returns the new Profile and the plugins taken out besides `plugin`, in the order found. Their data is kept:
/// switching them back on finds it ([ADR 0091]).
///
/// [ADR 0091]: https://docs.addaui.com/nuah/adr/0091-plugins-declare-one-schema-nuah-upgrades-their-data-from-it-and-refuses-changes-that-would-lose-data/
pub fn without(catalog: &Catalog, p: &Profile, plugin: &str) -> (Profile, Vec<String>) {
    let (candidate, impact) = crate::impact::disablement_impact(&catalog.descriptors(), p, plugin);
    (
        candidate,
        impact
            .dependants
            .into_iter()
            .map(|dependant| dependant.plugin)
            .collect(),
    )
}

/// Moves the saved Profile off plugins the catalog no longer has onto their successors (`replaces`, and the product's own renames),
/// and saves it, so the console and a product's settings edit the Profile as it now is. Returns each move; with none, the file is not
/// touched.
pub fn move_to_successors(
    catalog: &Catalog,
    path: &Path,
    also: &[(String, String)],
) -> std::io::Result<Vec<(String, String)>> {
    let text = std::fs::read_to_string(path)?;
    let v: serde_json::Value = nuah_kernel::strict_json(&text).map_err(std::io::Error::other)?;
    let mut p = nuah_kernel::setup::profile_from_json(&v).map_err(std::io::Error::other)?;
    let moved = nuah_kernel::successors(catalog, &mut p, also);
    if !moved.is_empty() {
        write_profile(path, &p)?;
    }
    Ok(moved)
}

/// Lets the product bring an older saved Profile up to what this version needs ([`crate::Product::upgrade_profile`]). When it
/// changed something the earlier file is kept as `<file>.before-upgrade` and the new one saved; with nothing to do the file is not
/// touched. Returns what the product said it did.
pub fn upgrade_saved(
    path: &Path,
    f: &mut dyn FnMut(&mut Profile) -> Vec<String>,
) -> std::io::Result<Vec<String>> {
    let text = std::fs::read_to_string(path)?;
    let v: serde_json::Value = nuah_kernel::strict_json(&text).map_err(std::io::Error::other)?;
    let mut p = nuah_kernel::setup::profile_from_json(&v).map_err(std::io::Error::other)?;
    let notes = f(&mut p);
    if !notes.is_empty() {
        let mut backup = path.as_os_str().to_owned();
        backup.push(".before-upgrade");
        std::fs::copy(path, std::path::PathBuf::from(backup))?;
        write_profile(path, &p)?;
    }
    Ok(notes)
}
