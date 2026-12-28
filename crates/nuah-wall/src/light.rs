// SPDX-License-Identifier: Apache-2.0
//! The light wall. Everything is prepared before the new process exists; inside it there are only system calls, because memory asked
//! for between `fork` and `exec` can hang a program that has threads.

use crate::{filter, Inside, Limit, Spec, Wall};
use std::ffi::CString;
use std::fs::OpenOptions;
use std::io::{Error, Result as Io};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

const CGROUPS: &str = "/sys/fs/cgroup";

/// The light wall. Another wall is another type.
pub struct Light;
impl Wall for Light {
    fn start(&self, spec: &Spec) -> Result<Inside, String> {
        start(spec, Parts::ALL)
    }
}

pub fn strength() -> &'static str {
    "shared kernel"
}
/// What it does not stop.
pub fn gaps() -> Vec<&'static str> {
    vec![
        "it shares the kernel: a hole in Linux is a way out",
        "disk is counted and not fixed, so a full disk is noticed late",
        "it closes known doors and leaves other system calls to the container's own list",
        "no program is administrator inside, and /proc is not there: a few programs miss it",
    ]
}

/// Which layers are up. Only a test of the proof leaves one out.
#[derive(Clone, Copy)]
pub(crate) struct Parts {
    pub landlock: bool,
    pub filter: bool,
}
impl Parts {
    pub(crate) const ALL: Parts = Parts {
        landlock: true,
        filter: true,
    };
}

pub(crate) fn start(spec: &Spec, parts: Parts) -> Result<Inside, String> {
    if spec.uid == 0 {
        return Err("a room never belongs to root".into());
    }
    let program = spec.command.first().ok_or("a room needs a command")?;
    let rules = rules(spec)?;
    let filter = filter::program(spec.way_out.is_some());
    let home = CString::new(spec.home.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
    let (output, theirs) = std::io::pipe().map_err(|e| format!("no pipe: {e}"))?;
    let (cgroup, joins) = make_cgroup(spec)?;

    let mut c = Command::new(program);
    c.args(&spec.command[1..])
        .env_clear()
        .envs(spec.env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stderr(theirs.try_clone().map_err(|e| e.to_string())?)
        .stdout(theirs);
    let (uid, disk) = (spec.uid, spec.limits.disk_mb << 20);
    let (rules, joins) = (rules.as_raw_fd(), joins.as_raw_fd());
    // SAFETY: only system calls, on values made before the fork. The files behind the two numbers live until `spawn` is back.
    unsafe {
        c.pre_exec(move || enter(joins, rules, &filter, &home, uid, disk, parts));
    }
    match c.spawn() {
        Ok(child) => Ok(Inside {
            child,
            cgroup,
            output,
        }),
        Err(e) => {
            let _ = std::fs::remove_dir(&cgroup);
            Err(format!("the room could not be built: {e}"))
        }
    }
}

fn ok(answer: libc::c_long) -> Io<libc::c_long> {
    match answer {
        -1 => Err(Error::last_os_error()),
        n => Ok(n),
    }
}

/// In the new process, after `fork` and before `exec`. The order matters: the control group needs root, and Landlock would close it.
unsafe fn enter(
    joins: i32,
    rules: i32,
    filter: &[libc::sock_filter],
    home: &CString,
    uid: u32,
    disk: u64,
    parts: Parts,
) -> Io<()> {
    use libc::*;
    ok(write(joins, c"0".as_ptr().cast(), 1) as c_long)?;
    ok(setsid() as c_long)?;
    umask(0o077);
    for (what, most) in [
        (RLIMIT_CORE, 0),
        (RLIMIT_FSIZE, disk),
        (RLIMIT_NOFILE, 1024),
        (RLIMIT_MEMLOCK, 8 << 20),
        (RLIMIT_MSGQUEUE, 0),
    ] {
        let l = rlimit {
            rlim_cur: most,
            rlim_max: most,
        };
        ok(setrlimit(what, &l) as c_long)?;
    }
    // the plain calls, not those of the C library, which wants to tell threads that are not here
    ok(syscall(SYS_setgroups, 0, std::ptr::null::<gid_t>()))?;
    ok(syscall(SYS_setresgid, uid, uid, uid))?;
    ok(syscall(SYS_setresuid, uid, uid, uid))?;
    ok(chdir(home.as_ptr()) as c_long)?;
    ok(prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) as c_long)?;
    if parts.landlock {
        ok(syscall(SYS_landlock_restrict_self, rules, 0))?;
    }
    // a file the starter left open does not come along
    ok(syscall(
        SYS_close_range,
        3,
        c_uint::MAX,
        CLOSE_RANGE_CLOEXEC,
    ))?;
    if parts.filter {
        let p = sock_fprog {
            len: filter.len() as u16,
            filter: filter.as_ptr().cast_mut(),
        };
        ok(prctl(PR_SET_SECCOMP, SECCOMP_MODE_FILTER, &p) as c_long)?;
    }
    Ok(())
}

mod landlock {
    //! The numbers of the kernel's `linux/landlock.h`.
    pub const EXECUTE: u64 = 1;
    pub const WRITE_FILE: u64 = 1 << 1;
    pub const READ_FILE: u64 = 1 << 2;
    pub const READ_DIR: u64 = 1 << 3;
    const MAKE_CHAR: u64 = 1 << 6;
    const MAKE_SOCK: u64 = 1 << 9;
    const MAKE_BLOCK: u64 = 1 << 11;
    pub const TRUNCATE: u64 = 1 << 14;
    /// All that version 4 knows about files, and what version 5 adds: talking to devices.
    pub const V4: u64 = (1 << 15) - 1;
    pub const DEVICES: u64 = 1 << 15;
    pub const FOR_A_FILE: u64 = EXECUTE | WRITE_FILE | READ_FILE | TRUNCATE;
    pub const READ: u64 = EXECUTE | READ_FILE | READ_DIR;
    pub const OWN: u64 = V4 & !(MAKE_CHAR | MAKE_SOCK | MAKE_BLOCK);
    pub const BIND_AND_CONNECT: u64 = 3;
    pub const CONNECT: u64 = 2;
    /// Version 6: no abstract unix socket and no signal to anybody outside.
    pub const SCOPES: u64 = 3;

    #[repr(C)]
    pub struct Rules {
        pub files: u64,
        pub net: u64,
        pub scopes: u64,
    }
    #[repr(C, packed)]
    pub struct Under {
        pub allowed: u64,
        pub parent: i32,
    }
    #[repr(C)]
    pub struct Port {
        pub allowed: u64,
        pub port: u64,
    }
}

fn rules(spec: &Spec) -> Result<OwnedFd, String> {
    use landlock::*;
    // SAFETY: the kernel reads structs that live through each call and answers with a number or a new file.
    let version = unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<Rules>(),
            0,
            1,
        )
    };
    if version < 4 {
        return Err(format!("this kernel cannot build a wall: it has Landlock version {version}, and 4 is needed (Linux 6.7)"));
    }
    let all = Rules {
        files: V4 | if version >= 5 { DEVICES } else { 0 },
        net: BIND_AND_CONNECT,
        scopes: SCOPES,
    };
    let known = if version >= 6 { 24 } else { 16 };
    let fd = unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, &all, known, 0) };
    let fd = ok(fd).map_err(|e| format!("no Landlock rules: {e}"))?;
    let rules = unsafe { OwnedFd::from_raw_fd(fd as i32) };

    let own = [
        (Path::new("/dev/null"), READ_FILE | WRITE_FILE),
        (Path::new("/dev/zero"), READ_FILE),
        (Path::new("/dev/urandom"), READ_FILE),
        (spec.home.as_path(), OWN),
    ];
    for (path, allowed) in own
        .into_iter()
        .chain(spec.shows.iter().map(|p| (p.as_path(), READ)))
    {
        allow(&rules, path, allowed)
            .map_err(|e| format!("{} cannot be shown: {e}", path.display()))?;
    }
    if let Some(port) = spec.way_out {
        let rule = Port {
            allowed: CONNECT,
            port: port.into(),
        };
        ok(unsafe { libc::syscall(libc::SYS_landlock_add_rule, rules.as_raw_fd(), 2, &rule, 0) })
            .map_err(|e| format!("port {port} cannot be opened: {e}"))?;
    }
    Ok(rules)
}

fn allow(rules: &OwnedFd, path: &Path, allowed: u64) -> Io<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let at = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_PATH)
        .open(path)?;
    let folder = at.metadata()?.is_dir();
    let rule = landlock::Under {
        allowed: if folder {
            allowed
        } else {
            allowed & landlock::FOR_A_FILE
        },
        parent: at.as_raw_fd(),
    };
    ok(unsafe { libc::syscall(libc::SYS_landlock_add_rule, rules.as_raw_fd(), 1, &rule, 0) })?;
    Ok(())
}

/// Once for this program: it steps into a group of its own, because a group that hands limits on may hold no process itself.
fn cgroups() -> Result<&'static Path, String> {
    static READY: OnceLock<Result<(), String>> = OnceLock::new();
    READY
        .get_or_init(|| {
            let root = Path::new(CGROUPS);
            let go = || -> Io<()> {
                let keeper = root.join("keeper");
                if !keeper.is_dir() {
                    std::fs::create_dir(&keeper)?;
                }
                let mut last = Ok(());
                // somebody may start a program in the old place meanwhile
                for _ in 0..20 {
                    for p in std::fs::read_to_string(root.join("cgroup.procs"))?.lines() {
                        let _ = std::fs::write(keeper.join("cgroup.procs"), p);
                    }
                    last = std::fs::write(root.join("cgroup.subtree_control"), "+cpu +memory +pids");
                    if last.is_ok() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
                last
            };
            go().map_err(|e| {
                format!("no limits can be set: {CGROUPS}: {e}. The container needs writable control groups")
            })
        })
        .clone()
        .map(|()| Path::new(CGROUPS))
}

fn make_cgroup(spec: &Spec) -> Result<(PathBuf, std::fs::File), String> {
    let at = cgroups()?.join(format!("room-{}", spec.uid));
    let l = &spec.limits;
    let make = || -> Io<std::fs::File> {
        std::fs::create_dir(&at)?;
        let quota = ((l.cores * 100_000.0) as u64).max(1_000);
        for (file, value) in [
            ("cpu.max", format!("{quota} 100000")),
            ("memory.max", (l.memory_mb << 20).to_string()),
            ("memory.swap.max", "0".into()),
            ("memory.oom.group", "1".into()),
            ("pids.max", l.processes.to_string()),
        ] {
            std::fs::write(at.join(file), value)
                .map_err(|e| Error::new(e.kind(), format!("{file}: {e}")))?;
        }
        OpenOptions::new().write(true).open(at.join("cgroup.procs"))
    };
    match make() {
        Ok(joins) => Ok((at, joins)),
        Err(e) => {
            // one that exists already belongs to a room that is still there
            if e.kind() != std::io::ErrorKind::AlreadyExists {
                let _ = std::fs::remove_dir(&at);
            }
            Err(format!("no limits for the room: {e}"))
        }
    }
}

/// End everything in the room and take its control group away. Nobody is left when this is back. Twice is harmless.
pub fn stop(inside: &mut Inside) -> Io<()> {
    end(&inside.cgroup)?;
    inside.child.wait()?;
    Ok(())
}

fn end(cgroup: &Path) -> Io<()> {
    if !cgroup.exists() {
        return Ok(());
    }
    std::fs::write(cgroup.join("cgroup.kill"), "1")?;
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        let events = std::fs::read_to_string(cgroup.join("cgroup.events"))?;
        if events.contains("populated 0") {
            return std::fs::remove_dir(cgroup);
        }
        if Instant::now() > until {
            return Err(Error::other("a program in the room does not end"));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// End every room that an earlier life of this program left behind.
pub fn sweep() -> Result<(), String> {
    let say = |e: Error| format!("old rooms could not be ended: {e}");
    for at in std::fs::read_dir(cgroups()?).map_err(say)? {
        let at = at.map_err(say)?;
        if at.file_name().to_string_lossy().starts_with("room-") {
            end(&at.path()).map_err(say)?;
        }
    }
    Ok(())
}

/// Remove a folder that belonged to a room, whatever the room did to it. Only after [`stop`]: nobody may still change it.
///
/// Root in this container may not enter somebody else's folder, only take it over. Folders are brought up to the top one by one, so
/// ten thousand of them inside each other are no deeper than one.
pub fn clear(home: &Path) -> Io<()> {
    use std::os::unix::fs::{chown, PermissionsExt};
    if home.symlink_metadata().is_err() {
        return Ok(());
    }
    let take = |at: &Path| -> Io<()> {
        chown(at, Some(0), Some(0))?;
        std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o700))
    };
    take(home)?;
    let mut next = 0u64;
    let mut waiting = vec![home.to_path_buf()];
    while let Some(folder) = waiting.pop() {
        for entry in std::fs::read_dir(&folder)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                std::fs::remove_file(entry.path())?;
                continue;
            }
            take(&entry.path())?;
            if folder == home {
                waiting.push(entry.path());
                continue;
            }
            let up = loop {
                next += 1;
                let up = home.join(format!("{next:0>200}"));
                if up.symlink_metadata().is_err() {
                    break up;
                }
            };
            std::fs::rename(entry.path(), &up)?;
            waiting.push(up);
        }
        if folder != home {
            std::fs::remove_dir(&folder)?;
        }
    }
    std::fs::remove_dir(home)
}

/// The limit the kernel held it to, if any. Ask before [`stop`].
pub fn hit(inside: &Inside) -> Option<Limit> {
    let count = |file: &str, name: &str| {
        std::fs::read_to_string(inside.cgroup.join(file))
            .unwrap_or_default()
            .lines()
            .find_map(|l| l.strip_prefix(name)?.trim().parse::<u64>().ok())
            .unwrap_or(0)
    };
    if count("memory.events", "oom_kill ") > 0 {
        Some(Limit::Memory)
    } else if count("pids.events", "max ") > 0 {
        Some(Limit::Processes)
    } else {
        None
    }
}

/// The most memory it held at once. Ask before [`stop`].
pub fn peak_mb(inside: &Inside) -> Option<u64> {
    let bytes = std::fs::read_to_string(inside.cgroup.join("memory.peak")).ok()?;
    Some(bytes.trim().parse::<u64>().ok()?.div_ceil(1 << 20))
}
