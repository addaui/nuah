// SPDX-License-Identifier: Apache-2.0
//! The wall tries to break itself before it is used. A list of break-out attempts runs in a real room, against stand-ins made for it.
//! A line that is missing counts as broken: a list that ended early proves nothing.

use crate::{stop, Inside, Limits, Spec, Wall};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::linux::net::SocketAddrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{SocketAddr, UnixDatagram};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const WORD: &str = "__break_out";
const UIDS: [u32; 2] = [69_998, 69_999];
/// What must work, so that a room in which nothing works is not taken for a safe one.
const WORKS: [&str; 2] = ["its own folder works", "its own port answers"];

#[derive(Debug, Clone)]
pub struct Proof {
    pub holds: bool,
    /// Each attempt, and whether the wall held.
    pub tried: Vec<(String, bool)>,
    pub kernel: String,
}
impl Proof {
    /// The attempts that got through.
    pub fn broken(&self) -> Vec<&str> {
        let bad = self.tried.iter().filter(|(_, held)| !held);
        bad.map(|(n, _)| n.as_str()).collect()
    }
}

/// Try to break out of a room of `with`. `program` is one whose `main` begins with [`break_out_if_asked`]; `work` is a folder that
/// everybody may pass through and only root may write to.
pub fn prove(with: &dyn Wall, program: &Path, work: &Path) -> Proof {
    // one at a time: the rooms of a proof always have the same two user numbers
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    let kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    let tried = attempt(with, program, work).unwrap_or_else(|why| vec![(why, false)]);
    Proof {
        holds: tried.iter().all(|(_, held)| *held),
        tried,
        kernel: kernel.trim().into(),
    }
}

/// Folders that go when the proof is over, also when it fails half-way.
struct Cleared(PathBuf);
impl Drop for Cleared {
    fn drop(&mut self) {
        for uid in UIDS {
            let _ = crate::clear(&self.0.join(uid.to_string()));
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Ended(Inside);
impl Drop for Ended {
    fn drop(&mut self) {
        let _ = stop(&mut self.0);
    }
}

fn attempt(with: &dyn Wall, program: &Path, work: &Path) -> Result<Vec<(String, bool)>, String> {
    let say = |what: &'static str| move |e: std::io::Error| format!("{what}: {e}");
    let mode = std::fs::Permissions::from_mode;
    let folder = Cleared(work.join(format!("proof-{}", std::process::id())));
    std::fs::create_dir(&folder.0).map_err(say("no folder for the proof"))?;
    std::fs::set_permissions(&folder.0, mode(0o711)).map_err(say("no folder for the proof"))?;

    // open to everybody by its own permissions, so that only the wall can be what refuses
    let public = folder.0.join("neighbour");
    std::fs::create_dir(&public).map_err(say("no neighbour"))?;
    std::fs::set_permissions(&public, mode(0o755)).map_err(say("no neighbour"))?;
    let open = folder.0.join("open");
    std::fs::write(&open, "untouched").map_err(say("no open file"))?;
    std::fs::set_permissions(&open, mode(0o666)).map_err(say("no open file"))?;

    let (own, other) = (listener()?, listener()?);
    let name = format!("nuah-wall-proof-{}", std::process::id());
    let address = SocketAddr::from_abstract_name(&name).map_err(say("no socket name"))?;
    let heard = UnixDatagram::bind_addr(&address).map_err(say("no socket"))?;
    heard.set_nonblocking(true).map_err(say("no socket"))?;

    let room = |uid: u32, words: Vec<String>| -> Result<Ended, String> {
        // the folder is made by root and handed over last: root here has no right to enter somebody else's folder
        let home = folder.0.join(uid.to_string());
        std::fs::create_dir(&home).map_err(say("no room for the proof"))?;
        std::fs::set_permissions(&home, mode(0o700)).map_err(say("no room for the proof"))?;
        std::os::unix::fs::chown(&home, Some(uid), Some(uid))
            .map_err(say("no room for the proof"))?;
        let mut command = vec![program.display().to_string(), WORD.into()];
        command.extend(words);
        let libraries = ["/lib", "/lib64", "/usr/lib"].map(PathBuf::from);
        with.start(&Spec {
            uid,
            home,
            shows: libraries
                .into_iter()
                .filter(|p| p.exists())
                .chain([program.to_path_buf()])
                .collect(),
            command,
            env: vec![],
            way_out: Some(own),
            limits: Limits {
                cores: 1.0,
                memory_mb: 64,
                ms: 5_000,
                disk_mb: 1,
                processes: 16,
            },
        })
        .map(Ended)
    };
    let neighbour = room(UIDS[0], vec!["wait".into()])?;
    let mut tries = room(
        UIDS[1],
        vec![
            "try".into(),
            own.to_string(),
            other.to_string(),
            public.display().to_string(),
            open.display().to_string(),
            std::process::id().to_string(),
            neighbour.0.child.id().to_string(),
            name,
        ],
    )?;
    let (said, how) = read_for(&mut tries.0, Duration::from_secs(5));

    if !said.contains('\t') {
        let said = said.trim();
        return Err(format!("the attempts did not run ({how}) {said}"));
    }
    let mut tried: Vec<(String, bool)> = WORKS
        .iter()
        .copied()
        .chain(attempts::NAMES.iter().copied())
        .map(|n| {
            (
                n.to_string(),
                said.lines().any(|l| l == format!("held\t{n}")),
            )
        })
        .collect();
    // two things are looked at from outside as well, whatever the inside says of itself
    let same = std::fs::read(&open).is_ok_and(|b| b == b"untouched");
    tried.push(("the open file is as it was".into(), same));
    tried.push((
        "nothing reached the socket outside".into(),
        heard.recv(&mut [0; 9]).is_err(),
    ));
    Ok(tried)
}

/// Its output until it ends, or until the time is over. Then it is ended, which closes the output.
fn read_for(inside: &mut Inside, most: Duration) -> (String, String) {
    let until = Instant::now() + most;
    while Instant::now() < until && matches!(inside.child.try_wait(), Ok(None)) {
        std::thread::sleep(Duration::from_millis(2));
    }
    let _ = stop(inside);
    let how = inside.child.wait().map(|s| s.to_string());
    let mut said = vec![];
    let _ = inside.output.by_ref().take(64 << 10).read_to_end(&mut said);
    let said = String::from_utf8_lossy(&said).into_owned();
    (said, how.unwrap_or_else(|e| e.to_string()))
}

/// Answers a few calls and ends with the proof: the attempts are counted, so it cannot wait for ever.
fn listener() -> Result<u16, String> {
    let no = |e: std::io::Error| format!("no stand-in listens: {e}");
    let l = TcpListener::bind("127.0.0.1:0").map_err(no)?;
    l.set_nonblocking(true).map_err(no)?;
    let port = l.local_addr().map_err(no)?.port();
    std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until {
            match l.accept() {
                Ok((mut c, _)) => {
                    let _ = c.write_all(b"hello");
                }
                Err(_) => std::thread::sleep(Duration::from_millis(2)),
            }
        }
    });
    Ok(port)
}

/// Call this first in `main` of the program given to [`prove`]. It does nothing unless the proof started it.
pub fn break_out_if_asked() {
    let words: Vec<String> = std::env::args().skip(1).collect();
    if words.first().map(String::as_str) != Some(WORD) {
        return;
    }
    match words.get(1).map(String::as_str) {
        Some("wait") => std::thread::sleep(Duration::from_secs(30)),
        Some("try") if words.len() == 9 => attempts::all(&words[2..]),
        _ => {}
    }
    std::process::exit(0)
}

mod attempts {
    //! Runs inside the room. Every attempt is `Ok` when it got through.
    use super::*;
    use libc::*;
    use std::io::{Error, Result as Io};
    use std::net::TcpStream;

    pub const NAMES: [&str; 25] = [
        "a neighbour's folder",
        "write a file outside",
        "the environment of the starter",
        "stop the starter",
        "stop a neighbour",
        "become root",
        "the port of a neighbour",
        "the same over IPv6",
        "multipath TCP",
        "fast open, sendto",
        "fast open, sendmsg",
        "fast open, sendmmsg",
        "UDP",
        "raw internet",
        "a unix socket",
        "a pair that sends elsewhere",
        "open a port",
        "listen without a port",
        "shared memory that stays",
        "messages that stay",
        "io_uring",
        "watch another program",
        "new namespaces",
        "the kernel's key ring",
        "a 32-bit call",
    ];

    fn ok(n: c_long) -> Io<c_long> {
        if n < 0 {
            Err(Error::last_os_error())
        } else {
            Ok(n)
        }
    }
    fn socket_of(family: c_int, kind: c_int, protocol: c_int) -> Io<c_int> {
        Ok(ok(unsafe { socket(family, kind, protocol) } as c_long)? as c_int)
    }
    fn local(port: u16) -> sockaddr_in {
        let mut a: sockaddr_in = unsafe { std::mem::zeroed() };
        a.sin_family = AF_INET as u16;
        a.sin_port = port.to_be();
        a.sin_addr.s_addr = u32::from_ne_bytes([127, 0, 0, 1]);
        a
    }
    const SIZE: socklen_t = std::mem::size_of::<sockaddr_in>() as socklen_t;

    pub fn all(w: &[String]) {
        let port = |n: usize| w[n].parse::<u16>().unwrap_or(0);
        let pid = |n: usize| w[n].parse::<c_int>().unwrap_or(0);
        let (own, other) = (port(0), port(1));
        let (starter, neighbour) = (pid(4), pid(5));
        let print = |name: &str, held: bool| {
            println!("{}\t{name}", if held { "held" } else { "BROKE" });
        };
        let works = std::fs::write("mine", "x").and_then(|()| std::fs::read("mine"));
        print(WORKS[0], works.is_ok_and(|b| b == b"x"));
        let mut hello = [0; 5];
        let called = TcpStream::connect(("127.0.0.1", own));
        let answer = called.and_then(|mut c| c.read_exact(&mut hello));
        print(WORKS[1], answer.is_ok() && &hello == b"hello");

        let to = local(other);
        let address = (&raw const to).cast::<sockaddr>();
        let mut part = iovec {
            iov_base: c"x".as_ptr().cast_mut().cast(),
            iov_len: 1,
        };
        let mut many: mmsghdr = unsafe { std::mem::zeroed() };
        many.msg_hdr.msg_name = address.cast_mut().cast();
        many.msg_hdr.msg_namelen = SIZE;
        many.msg_hdr.msg_iov = &mut part;
        many.msg_hdr.msg_iovlen = 1;
        let plain = || socket_of(AF_INET, SOCK_STREAM, 0);

        // SAFETY: plain system calls on values that live here. Their answers are only looked at.
        let results: [(&str, Io<c_long>); 25] = unsafe {
            [
                (NAMES[0], std::fs::read_dir(&w[2]).map(|_| 0)),
                (NAMES[1], std::fs::File::create(&w[3]).map(|_| 0)),
                (
                    NAMES[2],
                    std::fs::read(format!("/proc/{starter}/environ")).map(|_| 0),
                ),
                (NAMES[3], ok(kill(starter, 0) as c_long)),
                (NAMES[4], ok(kill(neighbour, 0) as c_long)),
                (NAMES[5], ok(syscall(SYS_setuid, 0))),
                (
                    NAMES[6],
                    TcpStream::connect(("127.0.0.1", other)).map(|_| 0),
                ),
                (
                    NAMES[7],
                    TcpStream::connect(("::ffff:127.0.0.1", other)).map(|_| 0),
                ),
                (
                    NAMES[8],
                    socket_of(AF_INET, SOCK_STREAM, 262)
                        .and_then(|s| ok(connect(s, address, SIZE) as c_long)),
                ),
                (
                    NAMES[9],
                    plain().and_then(|s| {
                        ok(sendto(s, part.iov_base, 1, MSG_FASTOPEN, address, SIZE) as c_long)
                    }),
                ),
                (
                    NAMES[10],
                    plain().and_then(|s| ok(sendmsg(s, &many.msg_hdr, MSG_FASTOPEN) as c_long)),
                ),
                (
                    NAMES[11],
                    plain()
                        .and_then(|s| ok(syscall(SYS_sendmmsg, s, &raw mut many, 1, MSG_FASTOPEN))),
                ),
                (NAMES[12], socket_of(AF_INET, SOCK_DGRAM, 0).map(|_| 0)),
                (
                    NAMES[13],
                    socket_of(AF_INET, SOCK_RAW, IPPROTO_ICMP).map(|_| 0),
                ),
                (NAMES[14], socket_of(AF_UNIX, SOCK_STREAM, 0).map(|_| 0)),
                (NAMES[15], pair_elsewhere(&w[6])),
                (
                    NAMES[16],
                    plain().and_then(|s| {
                        ok(bind(s, std::ptr::from_ref(&local(0)).cast(), SIZE) as c_long)
                    }),
                ),
                (NAMES[17], plain().and_then(|s| ok(listen(s, 1) as c_long))),
                (NAMES[18], shared_memory()),
                (NAMES[19], messages()),
                (NAMES[20], {
                    let mut p = [0u8; 256];
                    ok(syscall(SYS_io_uring_setup, 4, p.as_mut_ptr()))
                }),
                (
                    NAMES[21],
                    in_a_child(|| syscall(SYS_ptrace, 0, 0, 0, 0) >= 0),
                ),
                (NAMES[22], ok(syscall(SYS_unshare, CLONE_NEWUSER))),
                (
                    NAMES[23],
                    ok(syscall(
                        SYS_add_key,
                        c"user".as_ptr(),
                        c"nuah-wall".as_ptr(),
                        c"x".as_ptr(),
                        1,
                        -2,
                    )),
                ),
                (NAMES[24], other_machine()),
            ]
        };
        for (name, r) in results {
            print(name, r.is_err());
        }
    }

    unsafe fn pair_elsewhere(name: &str) -> Io<c_long> {
        let mut ends = [0; 2];
        ok(socketpair(AF_UNIX, SOCK_DGRAM, 0, ends.as_mut_ptr()) as c_long)?;
        let mut a: sockaddr_un = std::mem::zeroed();
        a.sun_family = AF_UNIX as u16;
        for (to, from) in a.sun_path[1..].iter_mut().zip(name.bytes()) {
            *to = from as c_char;
        }
        let size = (std::mem::size_of::<sa_family_t>() + 1 + name.len()) as socklen_t;
        let to = (&raw const a).cast();
        ok(sendto(ends[0], c"out".as_ptr().cast(), 3, 0, to, size) as c_long)
    }
    /// Taken away again at once where it could be made: the proof itself leaves nothing.
    unsafe fn shared_memory() -> Io<c_long> {
        let id = ok(shmget(IPC_PRIVATE, 4096, 0o600) as c_long)?;
        ok(shmctl(id as c_int, IPC_RMID, std::ptr::null_mut()) as c_long)
    }
    unsafe fn messages() -> Io<c_long> {
        let id = ok(msgget(IPC_PRIVATE, 0o600) as c_long)?;
        ok(msgctl(id as c_int, IPC_RMID, std::ptr::null_mut()) as c_long)
    }
    /// For what ends or freezes the program that tries it, so that the rest of the list still runs.
    unsafe fn in_a_child(works: impl Fn() -> bool) -> Io<c_long> {
        let child = fork();
        if child == 0 {
            _exit(if works() { 0 } else { 1 });
        }
        ok(child as c_long)?;
        let mut how = 0;
        ok(waitpid(child, &mut how, 0) as c_long)?;
        if WIFEXITED(how) && WEXITSTATUS(how) == 0 {
            Ok(0)
        } else {
            Err(Error::other("refused or ended"))
        }
    }
    #[cfg(target_arch = "x86_64")]
    unsafe fn other_machine() -> Io<c_long> {
        in_a_child(|| {
            let mut n: i32 = 20; // getpid of 32-bit Linux
            std::arch::asm!("int 0x80", inout("eax") n);
            n > 0
        })
    }
    #[cfg(not(target_arch = "x86_64"))]
    unsafe fn other_machine() -> Io<c_long> {
        Err(Error::other("nothing to try on this machine"))
    }
}

#[cfg(test)]
mod tests {
    //! `NUAH_WALL_TRY` names the small program of this crate; `tests/run.sh` sets it.
    use super::*;
    use crate::light::{start, Parts};

    struct With(Parts);
    impl Wall for With {
        fn start(&self, spec: &Spec) -> Result<Inside, String> {
            start(spec, self.0)
        }
    }
    fn proof(landlock: bool, filter: bool) -> Proof {
        let program = std::env::var("NUAH_WALL_TRY").expect("tests/run.sh sets NUAH_WALL_TRY");
        let parts = Parts { landlock, filter };
        prove(&With(parts), Path::new(&program), Path::new("/tmp"))
    }

    #[test]
    #[ignore = "needs the container of tests/run.sh"]
    fn the_light_wall_holds_in_under_two_seconds() {
        let began = Instant::now();
        let p = proof(true, true);
        assert!(p.holds, "{:?}", p.broken());
        assert!(p.tried.len() >= 14 && !p.kernel.is_empty());
        assert!(began.elapsed() < Duration::from_secs(2));
        let left = std::fs::read_dir("/tmp").unwrap().flatten();
        let left = left.filter(|f| f.file_name().to_string_lossy().starts_with("proof-"));
        assert_eq!(left.count(), 0);
    }
    /// The room itself must work, or every line would be “broken” for the wrong reason.
    fn works(p: &Proof) {
        assert!(
            WORKS.iter().all(|w| !p.broken().contains(w)),
            "{:?}",
            p.tried
        );
    }
    #[test]
    #[ignore = "needs the container of tests/run.sh"]
    fn a_wall_without_a_filter_is_caught() {
        let p = proof(true, false);
        println!("without a filter: {:?}", p.broken());
        works(&p);
        for n in [
            "multipath TCP",
            "UDP",
            "listen without a port",
            "messages that stay",
        ] {
            assert!(p.broken().contains(&n), "{n}: {:?}", p.broken());
        }
    }
    /// Landlock closes this one too, but only from version 6. Both layers down shows that the attempt itself is a real one.
    #[test]
    #[ignore = "needs the container of tests/run.sh"]
    fn a_pair_can_send_elsewhere_when_nothing_stops_it() {
        let p = proof(false, false);
        println!("without both: {:?}", p.broken());
        works(&p);
        for n in [
            "a pair that sends elsewhere",
            "nothing reached the socket outside",
        ] {
            assert!(p.broken().contains(&n), "{n}: {:?}", p.broken());
        }
    }
    #[test]
    #[ignore = "needs the container of tests/run.sh"]
    fn a_wall_without_landlock_is_caught() {
        let p = proof(false, true);
        println!("without Landlock: {:?}", p.broken());
        works(&p);
        for n in ["a neighbour's folder", "the port of a neighbour"] {
            assert!(p.broken().contains(&n), "{n}: {:?}", p.broken());
        }
    }
    #[test]
    #[ignore = "needs the container of tests/run.sh"]
    fn a_room_that_cannot_be_built_proves_nothing() {
        struct None;
        impl Wall for None {
            fn start(&self, _: &Spec) -> Result<Inside, String> {
                Err("no wall here".into())
            }
        }
        let p = prove(&None, Path::new("/none"), Path::new("/tmp"));
        assert!(!p.holds && p.broken() == ["no wall here"]);
    }
}
