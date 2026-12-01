// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! A thumbnailer for the tests of the thumbnailers' sandbox (`thumbnailing.rs`): run as `sandbox_probe OUTPUT`, it
//! makes the system calls the sandbox's seccomp filter refuses (`seccomp.rs`), and some it lets through, and writes
//! to OUTPUT one line per call: its name, a colon and what it returned (`ok`, or `E` and the error's number). Each call is
//! made with arguments that would fail harmlessly, and differently, if the filter let it through, so the line says
//! who answered. A call through another ABI (i386's `int 0x80`, x32's) is made in a child, and its line says how the
//! child ended (`killed` and the signal, or `exited` and the code). The calls are made directly (x86-64's `syscall`
//! instruction), not through the C library, which may answer some itself. It also copies its `Seccomp:` line of
//! `/proc/self/status` (2: a filter is on).
//!
//! Never installed; x86-64 only.

#![cfg_attr(target_arch = "x86_64", allow(unsafe_code))] // the raw system calls; see `call`

#[cfg(target_arch = "x86_64")]
mod probe {
    use std::fmt::Write as _;

    /// x86-64's call numbers (`asm/unistd_64.h`).
    mod nr {
        pub const CLOSE: usize = 3;
        pub const IOCTL: usize = 16;
        pub const SOCKET: usize = 41;
        pub const CLONE: usize = 56;
        pub const WAIT4: usize = 61;
        pub const PTRACE: usize = 101;
        pub const SYSLOG: usize = 103;
        pub const USELIB: usize = 134;
        pub const PERSONALITY: usize = 135;
        pub const MODIFY_LDT: usize = 154;
        pub const PIVOT_ROOT: usize = 155;
        pub const CHROOT: usize = 161;
        pub const ACCT: usize = 163;
        pub const MOUNT: usize = 165;
        pub const UMOUNT2: usize = 166;
        pub const QUOTACTL: usize = 179;
        pub const EXIT_GROUP: usize = 231;
        pub const MBIND: usize = 237;
        pub const SET_MEMPOLICY: usize = 238;
        pub const GET_MEMPOLICY: usize = 239;
        pub const ADD_KEY: usize = 248;
        pub const REQUEST_KEY: usize = 249;
        pub const KEYCTL: usize = 250;
        pub const MIGRATE_PAGES: usize = 256;
        pub const UNSHARE: usize = 272;
        pub const MOVE_PAGES: usize = 279;
        pub const PERF_EVENT_OPEN: usize = 298;
        pub const SETNS: usize = 308;
        pub const OPEN_TREE: usize = 428;
        pub const MOVE_MOUNT: usize = 429;
        pub const FSOPEN: usize = 430;
        pub const FSCONFIG: usize = 431;
        pub const FSMOUNT: usize = 432;
        pub const FSPICK: usize = 433;
        pub const CLONE3: usize = 435;
        pub const MOUNT_SETATTR: usize = 442;
        /// i386's `getpid` (`asm/unistd_32.h`), and x32's (`asm/unistd_x32.h`: `__X32_SYSCALL_BIT` + 39).
        pub const I386_GETPID: usize = 20;
        pub const X32_GETPID: usize = 0x4000_0000 + 39;
    }

    /// `SIGCHLD`, `CLONE_NEWUSER` (`linux/sched.h`), `TIOCSTI`, `TIOCLINUX`, `FIONREAD` (`asm-generic/ioctls.h`).
    const SIGCHLD: usize = 17;
    const CLONE_NEWUSER: usize = 0x1000_0000;
    const TIOCSTI: usize = 0x5412;
    const TIOCLINUX: usize = 0x541c;
    const FIONREAD: usize = 0x541b;
    /// A request with bits above the 32 the kernel reads (`ioctl`'s command is an `unsigned int`).
    const HIGH_BIT: usize = 1 << 32;
    /// No file.
    const NO_FD: usize = usize::MAX;
    /// `personality(0xffffffff)` only asks; `PER_LINUX` (0) sets the usual one.
    const QUERY_PERSONALITY: usize = 0xffff_ffff;
    /// `syslog`'s and `keyctl`'s and `ptrace`'s requests that exist nowhere.
    const NO_REQUEST: usize = 0x7fff;
    /// Address families (`bits/socket.h`) and socket types.
    const AF_UNIX: usize = 1;
    const AF_INET: usize = 2;
    const AF_AX25: usize = 3;
    const AF_INET6: usize = 10;
    const AF_KEY: usize = 15;
    const AF_NETLINK: usize = 16;
    const AF_PACKET: usize = 17;
    const AF_BLUETOOTH: usize = 31;
    const AF_XDP: usize = 44;
    const SOCK_STREAM: usize = 1;
    const SOCK_DGRAM: usize = 2;
    const SOCK_RAW: usize = 3;
    /// `PF_KEY_V2` (`linux/pfkeyv2.h`).
    const PF_KEY_V2: usize = 2;
    /// How a waited-for child ended (`sys/wait.h`): the low 7 bits are the signal that killed it.
    const SIGNAL_BITS: i32 = 0x7f;

    /// A system call with six arguments; a negative result is the error's number.
    fn call(number: usize, args: [usize; 6]) -> isize {
        let result: isize;
        // SAFETY: every call made here takes plain numbers or null pointers (the kernel checks each pointer), and
        // the instruction changes only rax, rcx and r11, which are declared.
        unsafe {
            std::arch::asm!(
                "syscall",
                inlateout("rax") number => result,
                in("rdi") args[0], in("rsi") args[1], in("rdx") args[2],
                in("r10") args[3], in("r8") args[4], in("r9") args[5],
                lateout("rcx") _, lateout("r11") _,
                options(nostack),
            );
        }
        result
    }

    fn said(result: isize) -> String {
        if result < 0 { format!("E{}", -result) } else { "ok".to_owned() }
    }

    /// A child made with a plain `clone` (as `fork`), which calls `make` and exits 0 if it returned a process
    /// number (its own), 1 if not: how it ended.
    fn in_child(make: fn() -> isize) -> String {
        let pid = call(nr::CLONE, [SIGCHLD, 0, 0, 0, 0, 0]);
        if pid == 0 {
            let own = make();
            call(nr::EXIT_GROUP, [usize::from(own <= 0), 0, 0, 0, 0, 0]);
            std::process::abort(); // exit_group does not return
        }
        if pid < 0 {
            return format!("no child: E{}", -pid);
        }
        let mut status: i32 = 0;
        #[allow(clippy::cast_sign_loss)] // a process number is positive
        let waited = call(nr::WAIT4, [pid as usize, std::ptr::from_mut(&mut status) as usize, 0, 0, 0, 0]);
        if waited != pid {
            return format!("not waited for: {waited}");
        }
        match status & SIGNAL_BITS {
            0 => format!("exited {}", (status >> 8) & 0xff),
            signal => format!("killed {signal}"),
        }
    }

    fn i386_getpid() -> isize {
        let result: isize;
        // SAFETY: i386's getpid takes no argument; `int 0x80` in 64-bit mode changes only eax (and, on the way,
        // r8 to r11, declared).
        unsafe {
            std::arch::asm!(
                "int 0x80",
                inlateout("rax") nr::I386_GETPID => result,
                lateout("r8") _, lateout("r9") _, lateout("r10") _, lateout("r11") _,
                options(nostack),
            );
        }
        result
    }

    fn x32_getpid() -> isize {
        call(nr::X32_GETPID, [0; 6])
    }

    /// A child made with `clone` and `flags`, which exits at once: whether it was made.
    fn clone(flags: usize) -> String {
        let pid = call(nr::CLONE, [flags | SIGCHLD, 0, 0, 0, 0, 0]);
        if pid == 0 {
            call(nr::EXIT_GROUP, [0; 6]);
        }
        if pid > 0 {
            let mut status: i32 = 0;
            #[allow(clippy::cast_sign_loss)] // a process number is positive
            call(nr::WAIT4, [pid as usize, std::ptr::from_mut(&mut status) as usize, 0, 0, 0, 0]);
        }
        said(pid)
    }

    /// A socket of `family`, `kind` and `protocol`, closed at once: whether it was made.
    fn socket(family: usize, kind: usize, protocol: usize) -> String {
        let fd = call(nr::SOCKET, [family, kind, protocol, 0, 0, 0]);
        if fd >= 0 {
            #[allow(clippy::cast_sign_loss)] // checked
            call(nr::CLOSE, [fd as usize, 0, 0, 0, 0, 0]);
        }
        said(fd)
    }

    /// Every probe: its name and what it found.
    pub fn report() -> String {
        let none = [0; 6];
        let calls: [(&str, usize, [usize; 6]); 30] = [
            ("syslog", nr::SYSLOG, [NO_REQUEST, 0, 0, 0, 0, 0]),
            ("uselib", nr::USELIB, none),
            ("acct", nr::ACCT, none),
            ("quotactl", nr::QUOTACTL, none),
            ("add_key", nr::ADD_KEY, none),
            ("keyctl", nr::KEYCTL, [NO_REQUEST, 0, 0, 0, 0, 0]),
            ("request_key", nr::REQUEST_KEY, none),
            ("move_pages", nr::MOVE_PAGES, none),
            ("mbind", nr::MBIND, none),
            ("get_mempolicy", nr::GET_MEMPOLICY, none),
            ("set_mempolicy", nr::SET_MEMPOLICY, none),
            ("migrate_pages", nr::MIGRATE_PAGES, none),
            ("unshare", nr::UNSHARE, none),
            ("setns", nr::SETNS, [NO_FD, 0, 0, 0, 0, 0]),
            ("mount", nr::MOUNT, none),
            ("umount2", nr::UMOUNT2, none),
            ("pivot_root", nr::PIVOT_ROOT, none),
            ("chroot", nr::CHROOT, none),
            ("ioctl TIOCSTI", nr::IOCTL, [NO_FD, TIOCSTI, 0, 0, 0, 0]),
            ("ioctl TIOCLINUX", nr::IOCTL, [NO_FD, TIOCLINUX, 0, 0, 0, 0]),
            ("ioctl TIOCSTI high", nr::IOCTL, [NO_FD, TIOCSTI | HIGH_BIT, 0, 0, 0, 0]),
            ("ioctl FIONREAD", nr::IOCTL, [NO_FD, FIONREAD, 0, 0, 0, 0]),
            ("clone3", nr::CLONE3, none),
            ("open_tree", nr::OPEN_TREE, [NO_FD, 0, 0, 0, 0, 0]),
            ("move_mount", nr::MOVE_MOUNT, [NO_FD, 0, NO_FD, 0, 0, 0]),
            ("fsopen", nr::FSOPEN, none),
            ("fsconfig", nr::FSCONFIG, [NO_FD, 0, 0, 0, 0, 0]),
            ("fsmount", nr::FSMOUNT, [NO_FD, 0, 0, 0, 0, 0]),
            ("fspick", nr::FSPICK, [NO_FD, 0, 0, 0, 0, 0]),
            ("mount_setattr", nr::MOUNT_SETATTR, [NO_FD, 0, 0, 0, 0, 0]),
        ];
        let refused_outside_development: [(&str, usize, [usize; 6]); 5] = [
            ("modify_ldt", nr::MODIFY_LDT, none),
            ("perf_event_open", nr::PERF_EVENT_OPEN, none),
            ("personality query", nr::PERSONALITY, [QUERY_PERSONALITY, 0, 0, 0, 0, 0]),
            ("personality PER_LINUX", nr::PERSONALITY, none),
            ("ptrace", nr::PTRACE, [NO_REQUEST, 0, 0, 0, 0, 0]),
        ];
        let mut out = String::new();
        for (name, number, args) in calls.iter().chain(&refused_outside_development) {
            let _ = writeln!(out, "{name}: {}", said(call(*number, *args)));
        }
        let _ = writeln!(out, "clone CLONE_NEWUSER: {}", clone(CLONE_NEWUSER));
        let _ = writeln!(out, "clone: {}", clone(0));
        for (name, family, kind, protocol) in [
            ("AF_UNIX", AF_UNIX, SOCK_STREAM, 0),
            ("AF_INET", AF_INET, SOCK_STREAM, 0),
            ("AF_INET6", AF_INET6, SOCK_DGRAM, 0),
            ("AF_NETLINK", AF_NETLINK, SOCK_RAW, 0),
            ("AF_AX25", AF_AX25, SOCK_DGRAM, 0),
            ("AF_KEY", AF_KEY, SOCK_RAW, PF_KEY_V2),
            ("AF_PACKET", AF_PACKET, SOCK_RAW, 0),
            ("AF_BLUETOOTH", AF_BLUETOOTH, SOCK_STREAM, 0),
            ("AF_XDP", AF_XDP, SOCK_RAW, 0),
        ] {
            let _ = writeln!(out, "socket {name}: {}", socket(family, kind, protocol));
        }
        let _ = writeln!(out, "i386 getpid: {}", in_child(i386_getpid));
        let _ = writeln!(out, "x32 getpid: {}", in_child(x32_getpid));
        let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let mode = status.lines().find_map(|l| l.strip_prefix("Seccomp:")).map_or("none", str::trim);
        let _ = writeln!(out, "seccomp: {mode}");
        out
    }
}

#[cfg(target_arch = "x86_64")]
fn main() -> std::process::ExitCode {
    let Some(output) = std::env::args_os().nth(1) else { return std::process::ExitCode::from(2) };
    match std::fs::write(output, probe::report()) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(_) => std::process::ExitCode::FAILURE,
    }
}

#[cfg(not(target_arch = "x86_64"))]
fn main() -> std::process::ExitCode {
    std::process::ExitCode::from(2) // the probe's calls are x86-64's
}
