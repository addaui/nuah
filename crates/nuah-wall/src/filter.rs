// SPDX-License-Identifier: Apache-2.0
//! Which system calls a room may not make. It closes what Landlock does not watch, and what would outlive the room.
//! Written with names to jump to, never with counted jumps: a counted jump that is one off is a hole nobody sees.

use libc::{c_long, sock_filter};

const LOAD: u16 = 0x20; // a 32-bit word of what the kernel tells about the call
const EQUAL: u16 = 0x15;
const ANY_BIT: u16 = 0x45;
const AND: u16 = 0x54;
const RETURN: u16 = 0x06;

const NUMBER: u32 = 0;
const MACHINE: u32 = 4;
/// The low half of an argument. The kernel reads only that half of the ones looked at here.
const fn argument(n: u32) -> u32 {
    16 + 8 * n
}

const ALLOW: u32 = 0x7fff_0000;
const KILL: u32 = 0x8000_0000;
const fn refuse(errno: i32) -> u32 {
    0x0005_0000 | errno as u32
}

#[cfg(target_arch = "x86_64")]
const THIS_MACHINE: u32 = 0xc000_003e;
#[cfg(target_arch = "aarch64")]
const THIS_MACHINE: u32 = 0xc000_00b7;

const FAST_OPEN: u32 = libc::MSG_FASTOPEN as u32;
const NEW_NAMESPACES: u32 = (libc::CLONE_NEWNS
    | libc::CLONE_NEWCGROUP
    | libc::CLONE_NEWUTS
    | libc::CLONE_NEWIPC
    | libc::CLONE_NEWUSER
    | libc::CLONE_NEWPID
    | libc::CLONE_NEWNET) as u32;

/// Never, whatever the arguments.
const CLOSED: &[c_long] = &[
    // other programs
    libc::SYS_ptrace,
    libc::SYS_process_vm_readv,
    libc::SYS_process_vm_writev,
    libc::SYS_pidfd_getfd,
    libc::SYS_kcmp,
    // ways around this filter and Landlock
    libc::SYS_io_uring_setup,
    libc::SYS_io_uring_enter,
    libc::SYS_io_uring_register,
    // a server: Landlock watches `bind`, but `listen` alone takes a free port by itself
    libc::SYS_listen,
    // what stays when the room is gone, and is shared by all rooms
    libc::SYS_shmget,
    libc::SYS_shmat,
    libc::SYS_shmctl,
    libc::SYS_semget,
    libc::SYS_semop,
    libc::SYS_semtimedop,
    libc::SYS_semctl,
    libc::SYS_msgget,
    libc::SYS_msgsnd,
    libc::SYS_msgrcv,
    libc::SYS_msgctl,
    libc::SYS_mq_open,
    libc::SYS_mq_unlink,
    libc::SYS_keyctl,
    libc::SYS_add_key,
    libc::SYS_request_key,
    // parts of the kernel that no ordinary program needs and that had many holes
    libc::SYS_bpf,
    libc::SYS_perf_event_open,
    libc::SYS_userfaultfd,
    libc::SYS_fanotify_init,
    libc::SYS_open_by_handle_at,
    libc::SYS_quotactl,
    libc::SYS_syslog,
    libc::SYS_acct,
    // the shape of the computer
    libc::SYS_unshare,
    libc::SYS_setns,
    libc::SYS_mount,
    libc::SYS_umount2,
    libc::SYS_pivot_root,
    libc::SYS_chroot,
    libc::SYS_open_tree,
    libc::SYS_move_mount,
    libc::SYS_fsopen,
    libc::SYS_fsconfig,
    libc::SYS_fsmount,
    libc::SYS_fspick,
    libc::SYS_mount_setattr,
    libc::SYS_init_module,
    libc::SYS_finit_module,
    libc::SYS_delete_module,
    libc::SYS_kexec_load,
    libc::SYS_reboot,
    libc::SYS_swapon,
    libc::SYS_swapoff,
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Place {
    Next,
    Socket,
    Stream,
    Pair,
    Clone,
    FlagsOfSendTo,
    FlagsOfSendMsg,
    FlagsOfSendMmsg,
    Yes,
    No,
    Unknown,
    Kill,
}

struct Line {
    code: u16,
    k: u32,
    yes: Place,
    no: Place,
}
#[derive(Default)]
struct Writer {
    lines: Vec<Line>,
    places: Vec<(Place, usize)>,
}
impl Writer {
    fn put(&mut self, code: u16, k: u32, yes: Place, no: Place) {
        self.lines.push(Line { code, k, yes, no });
    }
    fn load(&mut self, at: u32) {
        self.put(LOAD, at, Place::Next, Place::Next);
    }
    fn end(&mut self, name: Place, answer: u32) {
        self.here(name);
        self.put(RETURN, answer, Place::Next, Place::Next);
    }
    fn here(&mut self, name: Place) {
        self.places.push((name, self.lines.len()));
    }
    fn done(self) -> Vec<sock_filter> {
        let far = |from: usize, to: Place| -> u8 {
            if to == Place::Next {
                return 0;
            }
            let at = self.places.iter().find(|(n, _)| *n == to);
            let at = at.unwrap_or_else(|| panic!("no place {to:?}")).1;
            u8::try_from(at - from - 1).expect("a jump of at most 255 lines")
        };
        self.lines
            .iter()
            .enumerate()
            .map(|(n, l)| sock_filter {
                code: l.code,
                jt: far(n, l.yes),
                jf: far(n, l.no),
                k: l.k,
            })
            .collect()
    }
}

/// `net`: the room may open TCP connections. Where to is up to Landlock.
pub fn program(net: bool) -> Vec<sock_filter> {
    use Place::*;
    let mut w = Writer::default();
    // the numbers below mean something else in a 32-bit call, so such a call ends the program
    w.load(MACHINE);
    w.put(EQUAL, THIS_MACHINE, Next, Kill);
    w.load(NUMBER);
    #[cfg(target_arch = "x86_64")]
    w.put(ANY_BIT, 0x4000_0000, Kill, Next); // x32

    for (call, to) in [
        (libc::SYS_socket, Socket),
        (libc::SYS_socketpair, Pair),
        (libc::SYS_clone, Clone),
        (libc::SYS_sendto, FlagsOfSendTo),
        (libc::SYS_sendmsg, FlagsOfSendMsg),
        (libc::SYS_sendmmsg, FlagsOfSendMmsg),
        // its flags lie in memory, where a filter cannot look. “Not known here” makes every C library use `clone`
        (libc::SYS_clone3, Unknown),
    ] {
        w.put(EQUAL, call as u32, to, Next);
    }
    for call in CLOSED {
        w.put(EQUAL, *call as u32, No, Next);
    }
    w.put(RETURN, ALLOW, Next, Next);

    // only plain TCP: Landlock does not see multipath TCP (protocol 262), UDP, raw or unix sockets
    w.here(Socket);
    if net {
        w.load(argument(0));
        w.put(EQUAL, libc::AF_INET as u32, Stream, Next);
        w.put(EQUAL, libc::AF_INET6 as u32, Stream, No);
        w.here(Stream);
        w.load(argument(1));
        w.put(AND, 0xf, Next, Next);
        w.put(EQUAL, libc::SOCK_STREAM as u32, Next, No);
        w.load(argument(2));
        w.put(EQUAL, 0, Yes, Next);
        w.put(EQUAL, libc::IPPROTO_TCP as u32, Yes, No);
    } else {
        w.put(RETURN, refuse(libc::EPERM), Next, Next);
    }
    // two ends inside the room. Not datagrams: such an end can also send to any other socket of the computer
    w.here(Pair);
    w.load(argument(1));
    w.put(AND, 0xf, Next, Next);
    w.put(EQUAL, libc::SOCK_STREAM as u32, Yes, Next);
    w.put(EQUAL, libc::SOCK_SEQPACKET as u32, Yes, No);
    w.here(Clone);
    w.load(argument(0));
    w.put(ANY_BIT, NEW_NAMESPACES, No, Yes);
    // “fast open” connects while sending, which Landlock does not see
    for (name, flags) in [
        (FlagsOfSendTo, 3),
        (FlagsOfSendMsg, 2),
        (FlagsOfSendMmsg, 3),
    ] {
        w.here(name);
        w.load(argument(flags));
        w.put(ANY_BIT, FAST_OPEN, No, Yes);
    }
    w.end(Yes, ALLOW);
    w.end(No, refuse(libc::EPERM));
    w.end(Unknown, refuse(libc::ENOSYS));
    w.end(Kill, KILL);
    w.done()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What the kernel would answer, worked out here so that calls nobody can make in a test are looked at too.
    fn ask(net: bool, machine: u32, number: c_long, args: [u32; 6]) -> u32 {
        let p = program(net);
        let (mut a, mut n) = (0u32, 0usize);
        loop {
            let l = p[n];
            n += 1;
            let jump = |yes: bool| (if yes { l.jt } else { l.jf }) as usize;
            match l.code {
                LOAD => {
                    a = match l.k {
                        NUMBER => number as u32,
                        MACHINE => machine,
                        at => args[(at as usize - 16) / 8],
                    }
                }
                AND => a &= l.k,
                EQUAL => n += jump(a == l.k),
                ANY_BIT => n += jump(a & l.k != 0),
                RETURN => return l.k,
                other => panic!("{other:x}"),
            }
        }
    }
    const NO: u32 = refuse(libc::EPERM);

    #[test]
    fn a_call_of_another_machine_type_ends_the_program() {
        assert_eq!(ask(true, 0x4000_0003, 1, [0; 6]), KILL);
        #[cfg(target_arch = "x86_64")]
        assert_eq!(ask(true, THIS_MACHINE, 0x4000_0000 | 1, [0; 6]), KILL);
    }
    #[test]
    fn each_closed_call_is_refused_and_ordinary_ones_pass() {
        for net in [true, false] {
            for c in CLOSED {
                assert_eq!(ask(net, THIS_MACHINE, *c, [0; 6]), NO, "{c}");
            }
            for c in [
                libc::SYS_read,
                libc::SYS_execve,
                libc::SYS_mmap,
                libc::SYS_futex,
            ] {
                assert_eq!(ask(net, THIS_MACHINE, c, [0; 6]), ALLOW, "{c}");
            }
        }
    }
    #[test]
    fn only_plain_tcp_and_only_with_a_way_out() {
        let socket = |net, family: i32, kind: i32, protocol| {
            let a = [family as u32, kind as u32, protocol, 0, 0, 0];
            ask(net, THIS_MACHINE, libc::SYS_socket, a) == ALLOW
        };
        let kind = libc::SOCK_STREAM | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK;
        for f in [libc::AF_INET, libc::AF_INET6] {
            assert!(socket(true, f, kind, 0) && socket(true, f, kind, 6));
            assert!(!socket(true, f, kind, 262) && !socket(true, f, libc::SOCK_DGRAM, 0));
            assert!(!socket(false, f, kind, 0));
        }
        for f in [libc::AF_UNIX, libc::AF_NETLINK, libc::AF_PACKET] {
            assert!(!socket(true, f, kind, 0));
        }
    }
    #[test]
    fn a_thread_is_fine_and_a_namespace_is_not() {
        let clone = |f: i32| {
            ask(
                true,
                THIS_MACHINE,
                libc::SYS_clone,
                [f as u32, 0, 0, 0, 0, 0],
            )
        };
        assert_eq!(clone(libc::CLONE_VM | libc::CLONE_THREAD), ALLOW);
        for f in [libc::CLONE_NEWUSER, libc::CLONE_NEWNET, libc::CLONE_NEWNS] {
            assert_eq!(clone(f | libc::SIGCHLD), NO);
        }
    }
}
