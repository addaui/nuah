// SPDX-License-Identifier: Apache-2.0
//! The languages a guest may be written in, on this computer. The operator's programs, not the package's: a package only names one.

use crate::boundary::libraries;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The part of the Host that runs inside the room and turns messages into calls of the guest's functions.
pub const GUEST_JS: &str = include_str!("../guest/guest.mjs");
pub const GUEST_PY: &str = include_str!("../guest/guest.py");

#[derive(Debug, Clone)]
pub struct Runtime {
    /// What is started, as seen inside; the guest's entry comes after it.
    pub command: Vec<String>,
    pub shows: Vec<(PathBuf, String)>,
    pub env: Vec<(String, String)>,
    /// Memory the language sets aside at its start and does not use, in megabytes. It comes on top of a guest's limit, which would
    /// otherwise be spent before the guest does anything.
    pub reserves_mb: u64,
    /// The text of the Host's part and where the guest finds it.
    pub host_part: Option<(&'static str, &'static str)>,
}

#[derive(Debug, Clone, Default)]
pub struct Runtimes(BTreeMap<String, Runtime>);

impl Runtimes {
    pub fn get(&self, name: &str) -> Option<&Runtime> {
        self.0.get(name)
    }
    pub fn with(mut self, name: &str, r: Runtime) -> Self {
        self.0.insert(name.into(), r);
        self
    }
    /// What this computer has: `node` (22.15 or newer) and `python` (`python3`). A program can add others with [`Runtimes::with`].
    pub fn installed() -> Runtimes {
        static ONCE: std::sync::OnceLock<Runtimes> = std::sync::OnceLock::new();
        ONCE.get_or_init(|| {
            let mut all = Runtimes::default();
            if let Some(r) = node() {
                all = all.with("node", r);
            }
            if let Some(r) = python() {
                all = all.with("python", r);
            }
            all
        })
        .clone()
    }
}

/// What a program says when asked, one line each.
fn asked(program: &str, args: &[&str]) -> Option<Vec<String>> {
    let out = std::process::Command::new(program)
        .args(args)
        .output()
        .ok()?;
    out.status.success().then(|| {
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(String::from)
            .collect()
    })
}

fn node() -> Option<Runtime> {
    let said = asked(
        "node",
        &["-p", "process.execPath + '\\n' + process.versions.node + '\\n' + (/VmData:\\s+(\\d+)/.exec(process.platform === 'linux' ? fs.readFileSync('/proc/self/status', 'utf8') : '') ?? [0, 0])[1]"],
    )?;
    let program = Path::new(said.first()?).canonicalize().ok()?;
    let mut version = said
        .get(1)?
        .split('.')
        .map(|n| n.parse::<u32>().unwrap_or(0));
    if (version.next()?, version.next()?) < (22, 15) {
        return None;
    }
    // newer versions set 512 MB aside for compiled code
    let set_aside = said.get(2)?.parse::<u64>().unwrap_or(0) >> 10;
    let mut shows = libraries(&program);
    shows.push((program, "/runtime/node".into()));
    Some(Runtime {
        command: [
            "/runtime/node",
            "--max-old-space-size=256",
            "/runtime/guest.mjs",
        ]
        .map(String::from)
        .into(),
        shows,
        env: vec![],
        reserves_mb: if set_aside >= 512 { 512 } else { 0 },
        host_part: Some((GUEST_JS, "/runtime/guest.mjs")),
    })
}

fn python() -> Option<Runtime> {
    let said = asked("python3", &["-I", "-c", "import sys, sysconfig; print(sys.executable); print(sysconfig.get_path('stdlib')); print(sys.base_prefix)"])?;
    let program = Path::new(said.first()?).canonicalize().ok()?;
    let (stdlib, prefix) = (said.get(1)?.clone(), said.get(2)?.clone());
    let mut shows = libraries(&program);
    // what the standard library's own modules need
    if let Ok(dir) = std::fs::read_dir(Path::new(&stdlib).join("lib-dynload")) {
        let modules = dir.flatten().map(|e| e.path());
        let wanted = |p: &PathBuf| {
            let n = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            ["_json", "_struct", "math", "_decimal", "_datetime"]
                .iter()
                .any(|w| n.starts_with(&format!("{w}.")))
        };
        for m in modules.filter(wanted) {
            shows.extend(libraries(&m));
        }
    }
    shows.push((program, "/runtime/python3".into()));
    shows.push((PathBuf::from(&stdlib), stdlib));
    Some(Runtime {
        command: ["/runtime/python3", "-s", "-B", "/runtime/guest.py"]
            .map(String::from)
            .into(),
        shows,
        env: vec![("PYTHONHOME".into(), prefix)],
        reserves_mb: 0,
        host_part: Some((GUEST_PY, "/runtime/guest.py")),
    })
}
