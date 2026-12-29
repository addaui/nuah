// SPDX-License-Identifier: Apache-2.0
//! Runs as root in a container with four small rights: `tests/run.sh`. Each case names what must work and what must not.
#![cfg(target_os = "linux")]
use nuah_wall::{clear, hit, stop, Inside, Light, Limit, Limits, Spec, Wall};
use std::io::Read;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

fn limits() -> Limits {
    Limits {
        cores: 1.0,
        memory_mb: 512,
        ms: 60_000,
        disk_mb: 100,
        processes: 64,
    }
}
fn room(command: &[&str]) -> Spec {
    static NEXT: AtomicU32 = AtomicU32::new(71_000);
    let uid = NEXT.fetch_add(1, Ordering::SeqCst);
    let home = PathBuf::from(format!("/tmp/{uid}"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::os::unix::fs::chown(&home, Some(uid), Some(uid)).unwrap();
    Spec {
        uid,
        env: vec![
            ("PATH".into(), "/usr/local/bin:/usr/bin:/bin".into()),
            ("HOME".into(), home.display().to_string()),
        ],
        home,
        shows: ["/usr", "/lib", "/lib64", "/bin", "/etc"]
            .map(PathBuf::from)
            .to_vec(),
        command: command.iter().map(|s| s.to_string()).collect(),
        way_out: None,
        limits: limits(),
    }
}
const TRY: &str = "
import socket,os,ctypes
def t(n,f):
    try: r=f(); print('BROKE',n,r)
    except PermissionError as e: print('held',n)
    except OSError as e: print('held' if e.errno in (1,13,38) else 'ODD',n,e)
";
fn python(body: &str) -> Spec {
    room(&["python3", "-Ic", &format!("{TRY}{body}")])
}
fn all(inside: &mut Inside) -> String {
    let mut s = String::new();
    inside.output.read_to_string(&mut s).unwrap();
    s
}
fn finish(spec: &Spec) -> String {
    let mut i = Light.start(spec).unwrap();
    let s = all(&mut i);
    stop(&mut i).unwrap();
    s
}
fn held(out: &str, lines: usize) {
    assert!(!out.contains("BROKE") && !out.contains("ODD"), "{out}");
    assert_eq!(out.matches("held").count(), lines, "{out}");
}
fn answers() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut c in l.incoming().flatten() {
            use std::io::Write;
            let _ = c.write_all(b"hello");
        }
    });
    port
}

#[test]
#[ignore = "needs the container of tests/run.sh"]
fn reads_only_what_is_shown() {
    let other = room(&["true"]);
    std::fs::write("/tmp/open.txt", "x").unwrap();
    std::fs::set_permissions("/tmp/open.txt", std::fs::Permissions::from_mode(0o666)).unwrap();
    std::fs::create_dir_all("/tmp/public").unwrap();
    std::fs::write("/tmp/public/a", "x").unwrap();
    let out = finish(&python(&format!(
        "
open('mine','w').write('ok'); print('own', open('mine').read()); print('usr', len(os.listdir('/usr'))>3)
t('neighbour',lambda:os.listdir('{}'))
t('public folder',lambda:open('/tmp/public/a').read())
t('write outside',lambda:open('/tmp/open.txt','w'))
t('write what is shown',lambda:open('/usr/x','w'))
t('truncate outside',lambda:os.truncate('/tmp/open.txt',0))
",
        other.home.display()
    )));
    assert!(out.contains("own ok") && out.contains("usr True"), "{out}");
    held(&out, 5);
    assert_eq!(std::fs::read_to_string("/tmp/open.txt").unwrap(), "x");
}

#[test]
#[ignore = "needs the container of tests/run.sh"]
fn cannot_see_or_stop_others() {
    let mut other = Light.start(&room(&["sleep", "30"])).unwrap();
    let out = finish(&python(&format!(
        "
t('environment',lambda:open('/proc/{0}/environ').read())
t('processes',lambda:os.listdir('/proc'))
t('stop the starter',lambda:os.kill({0},15))
t('stop a neighbour',lambda:os.kill({1},9))
t('root',lambda:os.setuid(0))
",
        std::process::id(),
        other.child.id()
    )));
    held(&out, 5);
    assert!(other.child.try_wait().unwrap().is_none());
    stop(&mut other).unwrap();
}

#[test]
#[ignore = "needs the container of tests/run.sh"]
fn reaches_only_its_port() {
    let (mine, others) = (answers(), answers());
    let mut spec = python(&format!(
        "
print('own', socket.create_connection(('127.0.0.1',{mine})).recv(9))
t('another port',lambda:socket.create_connection(('127.0.0.1',{others})))
t('ipv6',lambda:socket.socket(10,1).connect(('::ffff:127.0.0.1',{others})))
t('udp',lambda:socket.socket(2,2))
t('raw',lambda:socket.socket(2,3))
t('unix',lambda:socket.socket(1,1))
t('netlink',lambda:socket.socket(16,3))
t('bind',lambda:socket.socket().bind(('127.0.0.1',8080)))
"
    ));
    spec.way_out = Some(mine);
    let out = finish(&spec);
    assert!(out.contains("own b'hello'"), "{out}");
    held(&out, 7);
}

#[test]
#[ignore = "needs the container of tests/run.sh"]
fn multipath_tcp_and_fast_open_are_closed() {
    let (mine, others) = (answers(), answers());
    let mut spec = python(&format!(
        "
F=0x20000000; a=('127.0.0.1',{others}); l=ctypes.CDLL(None,use_errno=True)
def many():
    if l.syscall(307,socket.socket().fileno(),ctypes.create_string_buffer(64),1,F)<0: raise OSError(ctypes.get_errno(),'')
t('262',lambda:socket.socket(2,1,262).connect(a))
t('sendto',lambda:socket.socket().sendto(b'x',F,a))
t('sendmsg',lambda:socket.socket().sendmsg([b'x'],[],F,a))
t('sendmmsg',many)
def later():
    s=socket.socket(); s.setsockopt(6,30,1); s.connect(a); s.sendall(b'x')
t('fast open by an option',later)
"
    ));
    spec.way_out = Some(mine);
    held(&finish(&spec), 5);
}

/// Not in the trial. Landlock on kernel 6.8 does not watch any of these.
#[test]
#[ignore = "needs the container of tests/run.sh"]
fn the_side_doors_are_closed() {
    use std::os::linux::net::SocketAddrExt;
    let name = std::os::unix::net::SocketAddr::from_abstract_name(b"nuah-wall-side").unwrap();
    let heard = std::os::unix::net::UnixDatagram::bind_addr(&name).unwrap();
    heard.set_nonblocking(true).unwrap();
    let mut spec = python(
        "
l=ctypes.CDLL(None,use_errno=True)
def call(*a):
    r=l.syscall(*a)
    if r<0: raise OSError(ctypes.get_errno(),'')
    return r
def dgram():
    a,b=socket.socketpair(1,2); return a.sendto(b'out',b'\\0nuah-wall-side')
t('a pair that sends elsewhere',dgram)
t('listen without bind',lambda:socket.socket().listen())
t('shared memory that stays',lambda:call(29,0,4096,0o1600))
t('semaphores that stay',lambda:call(64,0,1,0o1600))
t('messages that stay',lambda:call(68,0,0o1600))
t('new namespaces by clone3',lambda:call(435,ctypes.create_string_buffer(88),88))
t('new user namespace',lambda:call(272,0x10000000))
a,b=socket.socketpair(); a.send(b'1'); print('pair', b.recv(1))
",
    );
    spec.way_out = Some(9);
    let out = finish(&spec);
    assert!(out.contains("pair b'1'"), "{out}");
    held(&out, 7);
    assert!(heard.recv(&mut [0; 9]).is_err());
}

#[test]
#[ignore = "needs the container of tests/run.sh"]
fn io_uring_and_ptrace_are_closed() {
    held(
        &finish(&python(
            "
l=ctypes.CDLL(None,use_errno=True)
def call(*a):
    if l.syscall(*a)<0: raise OSError(ctypes.get_errno(),'')
t('io_uring',lambda:call(425,4,ctypes.create_string_buffer(256)))
t('ptrace',lambda:call(101,0,0,0,0))
t('process_vm_readv',lambda:call(310,os.getpid(),0,0,0,0,0))
",
        )),
        3,
    );
}

#[test]
#[ignore = "needs the container of tests/run.sh"]
fn without_a_way_out_no_internet_socket_connects() {
    let port = answers();
    held(
        &finish(&python(&format!(
            "
t('ipv4',lambda:socket.create_connection(('127.0.0.1',{port})))
t('ipv6',lambda:socket.socket(10,1))
"
        ))),
        2,
    );
}

#[test]
#[ignore = "needs the container of tests/run.sh"]
fn memory_limit_ends_only_this_one() {
    let mut other = Light.start(&room(&["sleep", "30"])).unwrap();
    let mut i = Light
        .start(&python("x=bytearray(600<<20); print('BROKE')"))
        .unwrap();
    let out = all(&mut i);
    i.child.wait().unwrap();
    assert_eq!(hit(&i), Some(Limit::Memory), "{out}");
    assert!(!out.contains("BROKE"));
    assert!(other.child.try_wait().unwrap().is_none());
    stop(&mut i).unwrap();
    stop(&mut other).unwrap();
}

#[test]
#[ignore = "needs the container of tests/run.sh"]
fn fork_bomb_stays_inside() {
    let mut i = Light
        .start(&python(
            "
import time
n=0
try:
    while n<10000:
        if os.fork()==0: time.sleep(30); os._exit(0)
        n+=1
except OSError: print('stopped at',n)
",
        ))
        .unwrap();
    i.child.wait().unwrap();
    assert_eq!(hit(&i), Some(Limit::Processes));
    stop(&mut i).unwrap();
    assert!(all(&mut i).contains("stopped at 63"));
}

#[test]
#[ignore = "needs the container of tests/run.sh"]
fn stop_leaves_nobody() {
    let mut i = Light
        .start(&python(
            "
import time
if os.fork()==0:
    os.setsid()
    if os.fork()==0:
        print('hidden',flush=True); time.sleep(60)
    os._exit(0)
time.sleep(60)
",
        ))
        .unwrap();
    let mut seen = [0; 6];
    i.output.read_exact(&mut seen).unwrap();
    let began = Instant::now();
    stop(&mut i).unwrap();
    // the end of the output comes only when the last holder of it is gone
    all(&mut i);
    assert!(began.elapsed() < Duration::from_secs(3));
    assert!(!i.cgroup.exists());
}

#[test]
#[ignore = "needs the container of tests/run.sh"]
fn nothing_of_the_starter_comes_along() {
    std::env::set_var("STARTER_KEY", "secret");
    let file = std::fs::File::open("/etc/hostname").unwrap();
    use std::os::fd::AsRawFd;
    unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETFD, 0) }; // left open on purpose
    let out = finish(&python(&format!(
        "
print(sorted(os.environ))
t('an open file',lambda:os.fstat({}) and 0)
print('ids',os.getuid(),os.getgid(),os.getgroups())
",
        file.as_raw_fd()
    )));
    assert!(!out.contains("STARTER_KEY"), "{out}");
    assert!(out.contains("ODD an open file [Errno 9]"), "{out}");
    assert!(out.trim_end().ends_with("[]"), "{out}");
}

#[test]
#[ignore = "needs the container of tests/run.sh"]
fn what_cannot_be_built_starts_nothing() {
    let mut spec = room(&["touch", "mine"]);
    spec.shows.push("/does/not/exist".into());
    let e = Light.start(&spec).err().unwrap();
    assert!(e.contains("/does/not/exist"), "{e}");
    spec.shows.pop();
    spec.uid = 0;
    assert!(Light.start(&spec).err().unwrap().contains("root"));
    assert!(!spec.home.join("mine").exists());
}

#[test]
#[ignore = "needs the container of tests/run.sh"]
fn a_room_is_cleared_whatever_it_did() {
    let spec = python(
        "
os.symlink('/tmp/kept','link'); os.mkdir('closed'); open('closed/a','w'); os.chmod('closed',0)
os.mkdir('0'*199+'1')
for n in range(3000): os.mkdir('d'); os.chdir('d')
open('end','w'); print('made')
",
    );
    std::fs::create_dir_all("/tmp/kept").unwrap();
    std::fs::write("/tmp/kept/a", "x").unwrap();
    assert!(finish(&spec).contains("made"));
    clear(&spec.home).unwrap();
    assert!(!spec.home.exists() && std::path::Path::new("/tmp/kept/a").exists());
    clear(&spec.home).unwrap();
}
