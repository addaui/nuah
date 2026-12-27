// SPDX-License-Identifier: Apache-2.0
//! The boundary around a guest (doctrine RUNTIME-05, ADR 0234). It is not taken on trust: before a guest is told anything, the Host asks
//! the operating system, from outside, whether the process really is where it should be.
//!
//! Built on Linux with `bwrap` (bubblewrap). The guest sees its own files, the files of its language and an empty `/tmp`; no network, no
//! other process, no environment, no way to gain rights. Elsewhere, or where the system does not allow it, there is no boundary and
//! nothing is started.
//!
//! What is not limited is said too ([`Boundary::gaps`]): system calls are not filtered, and a flaw in the operating system's own kernel
//! would be a way out.

use std::path::PathBuf;

/// How much of the computer one process of a guest may take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub memory_mb: u64,
    pub processes: u64,
    pub files: u64,
    /// Of `/tmp`, in megabytes.
    pub scratch_mb: u64,
}
impl Default for Limits {
    fn default() -> Self {
        Limits {
            memory_mb: 512,
            processes: 64,
            files: 64,
            scratch_mb: 16,
        }
    }
}

/// What runs and what it can see.
#[derive(Debug, Clone, Default)]
pub struct Room {
    /// The command, as seen inside.
    pub command: Vec<String>,
    /// Outside -> inside, read-only.
    pub shows: Vec<(PathBuf, String)>,
    pub env: Vec<(String, String)>,
    pub limits: Limits,
}

/// Proof that this computer can isolate.
#[derive(Debug, Clone)]
pub struct Boundary {
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    tools: linux::Tools,
}

impl Boundary {
    /// Try the boundary out once with a harmless program. The answer is kept for as long as this program runs.
    pub fn check() -> Result<Boundary, String> {
        static ONCE: std::sync::OnceLock<Result<Boundary, String>> = std::sync::OnceLock::new();
        ONCE.get_or_init(|| {
            let tools = linux::tools()?;
            linux::probe(&tools)?;
            Ok(Boundary { tools })
        })
        .clone()
    }
    /// What it does not stop.
    pub fn gaps(&self) -> Vec<&'static str> {
        vec![
            "system calls are not filtered",
            "processor time is limited per call, not shared out",
        ]
    }
    /// Start a program in its room, with its input and output piped, and make sure of the room before anybody talks to it.
    pub fn start(&self, room: &Room) -> Result<std::process::Child, String> {
        linux::start(&self.tools, room)
    }
}

/// The libraries a program of this computer needs, so they can be shown to it. Only for a program that is trusted: finding out may run it.
pub fn libraries(program: &std::path::Path) -> Vec<(PathBuf, String)> {
    let Ok(out) = std::process::Command::new("ldd").arg(program).output() else {
        return vec![];
    };
    if !out.status.success() {
        return vec![]; // built without any
    }
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .filter(|w| w.starts_with('/'))
        .filter_map(|w| Some((std::fs::canonicalize(w).ok()?, w.to_string())))
        .collect()
}

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    #[derive(Debug, Clone)]
    pub struct Tools {
        bwrap: PathBuf,
        prlimit: PathBuf,
        prlimit_needs: Vec<(PathBuf, String)>,
    }

    fn find(name: &str) -> Result<PathBuf, String> {
        // fixed places: a program of the same name earlier in somebody's PATH must not become the boundary
        [
            "/usr/bin",
            "/bin",
            "/usr/local/bin",
            "/run/current-system/sw/bin",
        ]
        .iter()
        .map(|d| Path::new(d).join(name))
        .find(|p| p.is_file())
        .ok_or_else(|| format!("this computer cannot isolate a plugin: {name} is not installed"))
    }
    pub fn tools() -> Result<Tools, String> {
        let prlimit = find("prlimit")?;
        Ok(Tools {
            bwrap: find("bwrap")?,
            prlimit_needs: libraries(&prlimit),
            prlimit,
        })
    }

    /// `cat`, waiting for a line that never comes, is the harmless program.
    pub fn probe(t: &Tools) -> Result<(), String> {
        // under its own name: where one program does the work of many (Ubuntu 26.04), it goes by the name it is called by
        let cat = find("cat")?;
        let mut room = Room {
            command: vec!["/runtime/cat".into()],
            shows: vec![(cat.clone(), "/runtime/cat".into())],
            ..Room::default()
        };
        room.shows.extend(libraries(&cat));
        let mut c = start(t, &room)?;
        end(&mut c);
        Ok(())
    }

    pub fn start(t: &Tools, room: &Room) -> Result<Child, String> {
        let mut c = Command::new(&t.bwrap);
        c.args(["--unshare-user", "--unshare-all", "--disable-userns"]);
        c.args(["--die-with-parent", "--new-session", "--clearenv"]);
        c.args(["--cap-drop", "ALL", "--hostname", "guest"]);
        c.args(["--proc", "/proc", "--dev", "/dev"]);
        c.args(["--size", &(room.limits.scratch_mb << 20).to_string()]);
        c.args(["--tmpfs", "/tmp"]);
        let own = [(t.prlimit.clone(), "/runtime/prlimit".to_string())];
        let mut seen = std::collections::BTreeSet::new();
        for (from, to) in own.iter().chain(&t.prlimit_needs).chain(&room.shows) {
            if seen.insert(to) {
                c.arg("--ro-bind").arg(from).arg(to);
            }
        }
        for (k, v) in &room.env {
            c.args(["--setenv", k, v]);
        }
        c.args(["--remount-ro", "/", "--chdir", "/tmp", "--"]);
        c.arg("/runtime/prlimit");
        c.arg(format!("--data={}", room.limits.memory_mb << 20));
        c.arg(format!("--nproc={}", room.limits.processes));
        c.arg(format!("--nofile={}", room.limits.files));
        c.arg(format!("--fsize={}", room.limits.scratch_mb << 20));
        c.args(["--core=0", "--"]);
        c.args(&room.command);
        c.env_clear();
        c.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = spawn(c).map_err(|e| format!("the boundary could not be started: {e}"))?;
        match verify(&mut child, room) {
            Ok(()) => Ok(child),
            Err(why) => {
                end(&mut child);
                let mut said = String::new();
                if let Some(mut e) = child.stderr.take() {
                    use std::io::Read;
                    let _ = e.by_ref().take(500).read_to_string(&mut said);
                }
                Err(format!(
                    "this computer cannot isolate a plugin: {why} {}",
                    said.trim()
                )
                .trim()
                .into())
            }
        }
    }

    /// `--die-with-parent` means the thread that started it, so one thread that lives as long as the program starts them all.
    fn spawn(c: Command) -> std::io::Result<Child> {
        use std::sync::mpsc::{channel, Sender};
        type Order = (Command, Sender<std::io::Result<Child>>);
        static STARTER: std::sync::OnceLock<Option<Sender<Order>>> = std::sync::OnceLock::new();
        let gone = || std::io::Error::other("the thread that starts guests is gone");
        let starter = STARTER.get_or_init(|| {
            let (tx, rx) = channel::<Order>();
            std::thread::Builder::new()
                .name("nuah-guest-starter".into())
                .spawn(move || {
                    for (mut c, back) in rx {
                        let _ = back.send(c.spawn());
                    }
                })
                .ok()
                .map(|_| tx)
        });
        let (back, answer) = channel();
        let sent = starter.as_ref().map(|s| s.send((c, back)));
        sent.and_then(|s| s.ok()).ok_or_else(gone)?;
        answer.recv().map_err(|_| gone())?
    }

    fn end(c: &mut Child) {
        let _ = c.kill();
        let _ = c.wait();
    }

    /// Only what the operating system says counts, never what the process says of itself.
    fn verify(child: &mut Child, room: &Room) -> Result<(), String> {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(Some(status)) = child.try_wait() {
                return Err(format!("it ended at once ({status})."));
            }
            match look(child.id(), room) {
                Ok(true) => return Ok(()),
                Ok(false) if Instant::now() < until => std::thread::sleep(Duration::from_millis(1)),
                Ok(false) => return Err("the program did not start in time.".into()),
                Err(why) => return Err(why),
            }
        }
    }

    /// `false` while the room is still being built.
    fn look(outer: u32, room: &Room) -> Result<bool, String> {
        let mut at = outer;
        while let Some(next) = children(at).first() {
            at = *next;
        }
        let Ok(status) = std::fs::read_to_string(format!("/proc/{at}/status")) else {
            return Ok(false);
        };
        let field = |k: &str| {
            status
                .lines()
                .find_map(|l| l.strip_prefix(k))
                .map(str::trim)
                .unwrap_or("")
                .to_string()
        };
        // the helpers are gone once their place is taken by the program itself
        if at == outer || ["bwrap", "prlimit"].contains(&field("Name:").as_str()) {
            return Ok(false);
        }
        for ns in ["net", "pid", "mnt", "user", "ipc", "uts"] {
            let of = |p: &str| std::fs::read_link(format!("/proc/{p}/ns/{ns}"));
            match (of(&at.to_string()), of("self")) {
                (Ok(theirs), Ok(ours)) if theirs != ours => {}
                _ => return Err(format!("it shares the {ns} namespace with the Host.")),
            }
        }
        for (k, want) in [
            ("NoNewPrivs:", "1"),
            ("CapEff:", "0000000000000000"),
            ("CapPrm:", "0000000000000000"),
            ("CapBnd:", "0000000000000000"),
        ] {
            if field(k) != want {
                return Err(format!("{k} is {}.", field(k)));
            }
        }
        let limits = std::fs::read_to_string(format!("/proc/{at}/limits")).unwrap_or_default();
        for (name, want) in [
            ("Max data size", room.limits.memory_mb << 20),
            ("Max processes", room.limits.processes),
            ("Max open files", room.limits.files),
        ] {
            let ok = limits
                .lines()
                .find_map(|l| l.strip_prefix(name))
                .and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok())
                .is_some_and(|hard| hard <= want);
            if !ok {
                return Err(format!("{name} is not limited."));
            }
        }
        Ok(true)
    }
    fn children(pid: u32) -> Vec<u32> {
        std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
            .unwrap_or_default()
            .split_whitespace()
            .filter_map(|p| p.parse().ok())
            .collect()
    }
}

#[cfg(not(target_os = "linux"))]
mod linux {
    use super::*;
    #[derive(Debug, Clone)]
    pub struct Tools;
    const NO: &str = "this computer cannot isolate a plugin: only Linux is supported";
    pub fn tools() -> Result<Tools, String> {
        Err(NO.into())
    }
    pub fn probe(_: &Tools) -> Result<(), String> {
        Err(NO.into())
    }
    pub fn start(_: &Tools, _: &Room) -> Result<std::process::Child, String> {
        Err(NO.into())
    }
}
