// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The seccomp filter the thumbnailers' sandbox gives bubblewrap (VIEW-12): gnome-desktop's, call for call.
//!
//! gnome-desktop 51.0 (the version Arch ships, built there with libseccomp), `libgnome-desktop/
//! gnome-desktop-thumbnail-script.c`, `setup_seccomp` (lines 337-642, itself Flatpak's `flatpak-run.c` filter),
//! called at lines 879-895 with the build's own architecture, `PER_LINUX`, no multiarch and no development mode. The
//! filter it builds, as libseccomp builds it (the same library, so the same program):
//!
//! - everything is allowed (`seccomp_init (SCMP_ACT_ALLOW)`, line 466) but the calls of [`BLOCKED`] (lines 366-429),
//!   each refused with its error and never run: the kernel log, the kernel keyring, quotas, accounting, NUMA and
//!   page moves, new namespaces and mounts (a `clone` only with `CLONE_NEWUSER`), typing into the terminal
//!   (`TIOCSTI`, `TIOCLINUX`), and `clone3` and the new mount calls with `ENOSYS` (seccomp cannot see `clone3`'s
//!   flags; a C library falls back to `clone` on `ENOSYS`);
//! - `modify_ldt`, refused without multiarch (lines 550-565);
//! - [`BLOCKED_OUTSIDE_DEVELOPMENT`] (lines 431-444, 567-588): `perf_event_open`, `ptrace`, and `personality` but to
//!   ask for or set `PER_LINUX`;
//! - a socket of any family but `AF_UNSPEC`, `AF_LOCAL`, `AF_INET`, `AF_INET6` and `AF_NETLINK`: `EAFNOSUPPORT`
//!   (lines 445-459, 590-613);
//! - the architecture: the filter holds the build's own only (lines 470-520 add it, which libseccomp's context
//!   already holds; the other architectures, lines 290-294, only with multiarch). A call through any other ABI (a
//!   32-bit `int 0x80` on x86-64, or x32's) gets libseccomp's bad-architecture action: the thread is killed.
//!
//! A rule libseccomp cannot place (`-EFAULT`: a call it does not know on this architecture) is skipped and said in
//! debug, as gnome-desktop does (lines 538-547); any other failure means no filter, and then no thumbnailer runs
//! ([`crate::thumbnailing`]). The program is made once: it depends on nothing but this build.
//!
//! Licence: gnome-desktop is LGPL-2.0-or-later and its filter LGPL-2.1-or-later (Flatpak), and File Explorer's
//! crates are MIT or MPL-2.0 (`tests/explorer_provenance.py` takes no other licence). So no code is translated: what
//! is taken is the filter's content, which calls with which error under which condition, read from gnome-desktop's
//! source as a specification (facts about the kernel's interface, given here as libseccomp's own names and
//! numbers), and this file is NeoDesk's own code around libseccomp's documented interface.
//!
//! libseccomp (2.6, a dependency of systemd) is used rather than a hand-made BPF program because the filter is
//! libseccomp's program: its architecture checks, the x32 check, its bad-architecture action and its 64-bit
//! argument comparisons. Built by hand, each would be a second implementation to keep equal to it.

#![allow(unsafe_code)] // calls into libseccomp, and one between fork and exec; every call site states why it is sound

use std::ffi::{CString, c_char, c_int, c_uint, c_void};
use std::fmt;
use std::io::{Seek, Write};
use std::os::fd::{AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};

use rustix::fs::MemfdFlags;
use rustix::io::{Errno, FdFlags};

/// The name of the anonymous file the program is given to bubblewrap in (it shows in `/proc/PID/fd`).
const PROGRAM_FILE: &str = "neodesk-thumbnailer-seccomp";

/// The log domain.
const LOG_DOMAIN: &str = "neodesk-explorer";

/// `SCMP_ACT_ALLOW` (`seccomp.h`).
const ACT_ALLOW: u32 = 0x7fff_0000;
/// `SCMP_ACT_ERRNO(0)` (`seccomp.h`): the call is not run and returns the error in the low 16 bits.
const ACT_ERRNO: u32 = 0x0005_0000;
const ERRNO_MASK: u32 = 0x0000_ffff;
/// `__NR_SCMP_ERROR` (`seccomp.h`): a name libseccomp does not know.
const NR_SCMP_ERROR: c_int = -1;

/// `enum scmp_compare` (`seccomp.h`).
const CMP_NE: c_uint = 1;
const CMP_EQ: c_uint = 4;
const CMP_GE: c_uint = 5;
const CMP_MASKED_EQ: c_uint = 7;

/// `AUDIT_ARCH_*` (`linux/audit.h`: the ELF machine, `__AUDIT_ARCH_64BIT` `0x8000_0000`, `__AUDIT_ARCH_LE`
/// `0x4000_0000`), which libseccomp's `SCMP_ARCH_*` are.
const ARCH_X86: u32 = 0x4000_0003;
const ARCH_X86_64: u32 = 0xc000_003e;
const ARCH_ARM: u32 = 0x4000_0028;
const ARCH_AARCH64: u32 = 0xc000_00b7;

/// The architecture gnome-desktop's `flatpak_get_arch` (lines 265-287) names for this build, as the token its
/// `setup_seccomp` adds for it (lines 474-498): i386, x86-64, little-endian Arm and `AArch64`; none for the others
/// (big-endian Arm is "armeb", which it does not map).
const ARCH: Option<u32> = if cfg!(target_arch = "x86") {
    Some(ARCH_X86)
} else if cfg!(target_arch = "x86_64") {
    Some(ARCH_X86_64)
} else if cfg!(all(target_arch = "arm", target_endian = "little")) {
    Some(ARCH_ARM)
} else if cfg!(target_arch = "aarch64") {
    Some(ARCH_AARCH64)
} else {
    None
};

/// `CLONE_NEWUSER` (`linux/sched.h`).
const CLONE_NEWUSER: u64 = 0x1000_0000;
/// Which of `clone`'s arguments has the flags: the second on s390 (`CONFIG_CLONE_BACKWARDS2`, lines 396-399), else
/// the first.
const CLONE_FLAGS_ARG: c_uint = if cfg!(target_arch = "s390x") { 1 } else { 0 };
/// `TIOCSTI` and `TIOCLINUX` (`asm-generic/ioctls.h`), compared in the request's low 32 bits.
const TIOCSTI: u64 = 0x5412;
const TIOCLINUX: u64 = 0x541c;
const LOW_32_BITS: u64 = 0xffff_ffff;
/// `PER_LINUX` (`sys/personality.h`): the one personality allowed (the caller gives it, line 890).
const PER_LINUX: u64 = 0;

/// The socket families allowed, in numerical order (lines 445-459): `AF_UNSPEC`, `AF_LOCAL`, `AF_INET`,
/// `AF_INET6`, `AF_NETLINK` (`bits/socket.h`). Every other family is refused.
const ALLOWED_FAMILIES: [u64; 5] = [0, 1, 2, 10, 16];

/// `struct scmp_arg_cmp` (`seccomp.h`): argument `arg` compared by `op` with `datum_a` (and `datum_b`).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArgCmp {
    arg: c_uint,
    op: c_uint,
    datum_a: u64,
    datum_b: u64,
}

/// One call refused: its name, its error and the condition on its arguments (none: always).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    /// The call, as libseccomp names it.
    pub name: &'static str,
    /// What it returns instead of running.
    pub errno: Errno,
    /// Refused only when this holds.
    pub only: Option<ArgCmp>,
}

const fn always(name: &'static str, errno: Errno) -> Rule {
    Rule { name, errno, only: None }
}

const fn when(name: &'static str, errno: Errno, only: ArgCmp) -> Rule {
    Rule { name, errno, only: Some(only) }
}

/// gnome-desktop's `syscall_blocklist` (lines 366-429), in its order, then `modify_ldt`, which it refuses next
/// (lines 550-565). `umount` is not a call on x86-64: libseccomp gives it a pseudo number no call has.
pub const BLOCKED: [Rule; 31] = [
    always("syslog", Errno::PERM),
    always("uselib", Errno::PERM),
    always("acct", Errno::PERM),
    always("quotactl", Errno::PERM),
    always("add_key", Errno::PERM),
    always("keyctl", Errno::PERM),
    always("request_key", Errno::PERM),
    always("move_pages", Errno::PERM),
    always("mbind", Errno::PERM),
    always("get_mempolicy", Errno::PERM),
    always("set_mempolicy", Errno::PERM),
    always("migrate_pages", Errno::PERM),
    always("unshare", Errno::PERM),
    always("setns", Errno::PERM),
    always("mount", Errno::PERM),
    always("umount", Errno::PERM),
    always("umount2", Errno::PERM),
    always("pivot_root", Errno::PERM),
    always("chroot", Errno::PERM),
    when(
        "clone",
        Errno::PERM,
        ArgCmp { arg: CLONE_FLAGS_ARG, op: CMP_MASKED_EQ, datum_a: CLONE_NEWUSER, datum_b: CLONE_NEWUSER },
    ),
    when("ioctl", Errno::PERM, ArgCmp { arg: 1, op: CMP_MASKED_EQ, datum_a: LOW_32_BITS, datum_b: TIOCSTI }),
    when("ioctl", Errno::PERM, ArgCmp { arg: 1, op: CMP_MASKED_EQ, datum_a: LOW_32_BITS, datum_b: TIOCLINUX }),
    always("clone3", Errno::NOSYS),
    always("open_tree", Errno::NOSYS),
    always("move_mount", Errno::NOSYS),
    always("fsopen", Errno::NOSYS),
    always("fsconfig", Errno::NOSYS),
    always("fsmount", Errno::NOSYS),
    always("fspick", Errno::NOSYS),
    always("mount_setattr", Errno::NOSYS),
    // without multiarch (lines 550-565)
    always("modify_ldt", Errno::PERM),
];

/// gnome-desktop's `syscall_nondevel_blocklist` (lines 431-444): it runs thumbnailers outside development mode.
pub const BLOCKED_OUTSIDE_DEVELOPMENT: [Rule; 3] = [
    always("perf_event_open", Errno::PERM),
    when("personality", Errno::PERM, ArgCmp { arg: 0, op: CMP_NE, datum_a: PER_LINUX, datum_b: 0 }),
    always("ptrace", Errno::PERM),
];

/// The socket rules (lines 590-613): each family between two allowed ones, then every family past the last.
#[must_use]
pub fn socket_rules() -> Vec<ArgCmp> {
    let mut rules = Vec::new();
    let mut next = 0;
    for family in ALLOWED_FAMILIES {
        rules.extend((next..family).map(|refused| ArgCmp { arg: 0, op: CMP_EQ, datum_a: refused, datum_b: 0 }));
        next = family + 1;
    }
    rules.push(ArgCmp { arg: 0, op: CMP_GE, datum_a: next, datum_b: 0 });
    rules
}

/// Why no filter was made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// A libseccomp error (a negative errno) in words, as gnome-desktop's `flatpak_seccomp_strerror` (lines 296-326)
/// gives them: three errors libseccomp uses for its own meanings, the others as the system says them.
fn strerror(negative: c_int) -> String {
    match Errno::from_raw_os_error(negative.saturating_neg()) {
        Errno::DOM => "Architecture specific failure".to_owned(),
        Errno::FAULT => "Internal libseccomp failure (unknown syscall?)".to_owned(),
        Errno::CANCELED => "System failure beyond the control of libseccomp".to_owned(),
        errno => std::io::Error::from(errno).to_string(),
    }
}

#[link(name = "seccomp")]
unsafe extern "C" {
    fn seccomp_init(def_action: u32) -> *mut c_void;
    fn seccomp_release(ctx: *mut c_void);
    fn seccomp_arch_add(ctx: *mut c_void, arch_token: u32) -> c_int;
    fn seccomp_syscall_resolve_name(name: *const c_char) -> c_int;
    fn seccomp_rule_add_array(
        ctx: *mut c_void,
        action: u32,
        syscall: c_int,
        arg_cnt: c_uint,
        arg_array: *const ArgCmp,
    ) -> c_int;
    fn seccomp_rule_add_exact_array(
        ctx: *mut c_void,
        action: u32,
        syscall: c_int,
        arg_cnt: c_uint,
        arg_array: *const ArgCmp,
    ) -> c_int;
    fn seccomp_export_bpf_mem(ctx: *const c_void, buf: *mut c_void, len: *mut usize) -> c_int;
}

/// A libseccomp filter context, released when dropped.
struct Context(*mut c_void);

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: the context came from seccomp_init, is not null, and is released once, here.
        unsafe { seccomp_release(self.0) };
    }
}

impl Context {
    fn new() -> Result<Self, Error> {
        // SAFETY: seccomp_init takes an action by value and returns a new context or null.
        let ctx = unsafe { seccomp_init(ACT_ALLOW) };
        if ctx.is_null() { Err(Error("Initialize seccomp failed".to_owned())) } else { Ok(Self(ctx)) }
    }

    fn arch_add(&self, token: u32) -> c_int {
        // SAFETY: the context is live; the token is a value.
        unsafe { seccomp_arch_add(self.0, token) }
    }

    /// `seccomp_rule_add` (`exact`: `seccomp_rule_add_exact`) with the condition `only`, if any.
    fn rule_add(&self, action: u32, syscall: c_int, only: Option<&ArgCmp>, exact: bool) -> c_int {
        let (count, array) = only.map_or((0, std::ptr::null()), |only| (1, std::ptr::from_ref(only)));
        let add = if exact { seccomp_rule_add_exact_array } else { seccomp_rule_add_array };
        // SAFETY: the context is live; `array` is null with a count of 0, or points to one ArgCmp (laid out as
        // `struct scmp_arg_cmp`) that outlives the call, which libseccomp only reads.
        unsafe { add(self.0, action, syscall, count, array) }
    }

    fn export(&self) -> Result<Vec<u8>, Error> {
        let failed = |rc: c_int| Error(format!("Failed to export bpf: {}", strerror(rc)));
        let mut len = 0usize;
        // SAFETY: the context is live; with a null buffer libseccomp only writes the program's size to `len`.
        let rc = unsafe { seccomp_export_bpf_mem(self.0, std::ptr::null_mut(), &raw mut len) };
        if rc != 0 {
            return Err(failed(rc));
        }
        let mut program = vec![0u8; len];
        // SAFETY: `program` has `len` writable bytes, and libseccomp writes at most `len` (it fails with -ERANGE
        // otherwise) and sets `len` to what it wrote.
        let rc = unsafe { seccomp_export_bpf_mem(self.0, program.as_mut_ptr().cast(), &raw mut len) };
        if rc != 0 {
            return Err(failed(rc));
        }
        program.truncate(len);
        Ok(program)
    }
}

/// The number of the call `name` on this architecture (a pseudo number for one it does not have), as gnome-desktop's
/// `SCMP_SYS (name)` gives it.
fn syscall(name: &str) -> Result<c_int, Error> {
    let unknown = || Error(format!("libseccomp does not know the call {name}"));
    let c_name = CString::new(name).map_err(|_| unknown())?;
    // SAFETY: a NUL-terminated name that outlives the call.
    match unsafe { seccomp_syscall_resolve_name(c_name.as_ptr()) } {
        NR_SCMP_ERROR => Err(unknown()),
        number => Ok(number),
    }
}

const fn errno_action(errno: Errno) -> u32 {
    // the errors here are positive and small
    #[allow(clippy::cast_sign_loss)]
    let raw = errno.raw_os_error() as u32;
    ACT_ERRNO | (raw & ERRNO_MASK)
}

/// Add `rules`, skipping (said in debug) one libseccomp cannot place on this architecture, as gnome-desktop does.
fn add_rules(ctx: &Context, rules: &[Rule]) -> Result<(), Error> {
    for rule in rules {
        let number = syscall(rule.name)?;
        let rc = ctx.rule_add(errno_action(rule.errno), number, rule.only.as_ref(), false);
        if rc == Errno::FAULT.raw_os_error().saturating_neg() {
            glib::g_debug!(LOG_DOMAIN, "Unable to block syscall {number}: syscall not known to libseccomp?");
        } else if rc < 0 {
            return Err(Error(format!("Failed to block syscall {number}: {}", strerror(rc))));
        }
    }
    Ok(())
}

/// The compiled filter (a `struct sock_filter` program, as `bwrap --seccomp FD` reads it).
///
/// # Errors
///
/// When libseccomp cannot make it: then no thumbnailer may run.
pub fn thumbnailer_filter() -> Result<Vec<u8>, Error> {
    let ctx = Context::new()?;
    if let Some(token) = ARCH {
        let rc = ctx.arch_add(token);
        if rc < 0 && rc != Errno::EXIST.raw_os_error().saturating_neg() {
            return Err(Error(format!("Failed to add architecture to seccomp filter: {}", strerror(rc))));
        }
    }
    add_rules(&ctx, &BLOCKED)?;
    add_rules(&ctx, &BLOCKED_OUTSIDE_DEVELOPMENT)?;
    // as gnome-desktop: exact rules (libseccomp would rewrite them on i386's socketcall), their failures ignored
    let socket = syscall("socket")?;
    for only in socket_rules() {
        let _ = ctx.rule_add(errno_action(Errno::AFNOSUPPORT), socket, Some(&only), true);
    }
    ctx.export()
}

/// A compiled filter in an anonymous file, read from its start, for `bwrap --seccomp FD` (gnome-desktop writes it
/// to a temporary file it unlinks at once, lines 617-636). It is closed on exec but in the one child
/// [`ProgramFile::spawn`] starts.
#[derive(Debug)]
pub struct ProgramFile(OwnedFd);

impl ProgramFile {
    /// The file holding `program`.
    ///
    /// # Errors
    ///
    /// When the file cannot be made or written.
    pub fn new(program: &[u8]) -> std::io::Result<Self> {
        let mut file = std::fs::File::from(rustix::fs::memfd_create(PROGRAM_FILE, MemfdFlags::CLOEXEC)?);
        file.write_all(program)?;
        file.rewind()?;
        Ok(Self(file.into()))
    }

    /// Its number, as bubblewrap is told it (the child has it under the same number).
    #[must_use]
    pub fn fd(&self) -> RawFd {
        self.0.as_raw_fd()
    }

    /// Start `command` with this file left open in it, as gnome-desktop's `child_setup` does (lines 948-961): only
    /// that child has it (another thread's children do not, the file is closed on exec for them).
    ///
    /// # Errors
    ///
    /// When `command` does not start.
    pub fn spawn(&self, command: &mut Command) -> std::io::Result<Child> {
        let fd = self.fd();
        // SAFETY: the hook runs in the child between fork and exec, where only async-signal-safe work is allowed:
        // it makes one fcntl system call (rustix makes it directly: no allocation, no lock) and converts its error,
        // which allocates nothing. The number is open in the child, which is forked while `self`, its owner, is
        // borrowed by this call.
        unsafe {
            command.pre_exec(move || {
                let fd = BorrowedFd::borrow_raw(fd);
                rustix::io::fcntl_setfd(fd, FdFlags::empty()).map_err(std::io::Error::from)
            });
        }
        command.spawn()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One `struct sock_filter` instruction (`linux/filter.h`): 8 bytes.
    const INSTRUCTION: usize = 8;
    /// `BPF_LD | BPF_W | BPF_ABS`, `BPF_JMP | BPF_JEQ | BPF_K`, `BPF_RET | BPF_K` (`linux/bpf_common.h`).
    const LOAD_WORD: u16 = 0x20;
    const JUMP_IF_EQUAL: u16 = 0x15;
    const RETURN: u16 = 0x06;
    /// `offsetof(struct seccomp_data, arch)` (`linux/seccomp.h`).
    const ARCH_OFFSET: u32 = 4;
    /// `SECCOMP_RET_KILL_THREAD`: libseccomp's default bad-architecture action.
    const KILL_THREAD: u32 = 0;

    fn instructions(program: &[u8]) -> Vec<(u16, u8, u8, u32)> {
        program
            .as_chunks::<INSTRUCTION>()
            .0
            .iter()
            .map(|i| {
                let code = u16::from_ne_bytes([i[0], i[1]]);
                (code, i[2], i[3], u32::from_ne_bytes([i[4], i[5], i[6], i[7]]))
            })
            .collect()
    }

    #[test]
    fn the_socket_rules_refuse_every_family_but_gnome_desktops_five() {
        let rules = socket_rules();
        let equal: Vec<u64> = rules.iter().filter(|r| r.op == CMP_EQ).map(|r| r.datum_a).collect();
        assert_eq!(equal, [3, 4, 5, 6, 7, 8, 9, 11, 12, 13, 14, 15], "the families between the allowed ones");
        assert_eq!(rules.last(), Some(&ArgCmp { arg: 0, op: CMP_GE, datum_a: 17, datum_b: 0 }), "and past AF_NETLINK");
        assert_eq!(rules.len(), 13);
        assert!(rules.iter().all(|r| r.arg == 0), "the family is the first argument");
    }

    #[test]
    fn every_call_is_known_to_libseccomp_and_the_errors_are_gnome_desktops() {
        for rule in BLOCKED.iter().chain(&BLOCKED_OUTSIDE_DEVELOPMENT) {
            assert!(syscall(rule.name).is_ok(), "{}", rule.name);
            assert!([Errno::PERM, Errno::NOSYS].contains(&rule.errno), "{}", rule.name);
        }
        assert!(syscall("no_such_call").is_err());
        assert_eq!(errno_action(Errno::PERM), 0x0005_0001);
        assert_eq!(errno_action(Errno::NOSYS), 0x0005_0026);
        assert_eq!(errno_action(Errno::AFNOSUPPORT), 0x0005_0061);
    }

    #[test]
    fn the_program_holds_this_architecture_only_and_kills_any_other() {
        let program = thumbnailer_filter().expect("a filter");
        assert!(!program.is_empty() && program.len().is_multiple_of(INSTRUCTION), "{} bytes", program.len());
        let code = instructions(&program);
        // libseccomp's start: load the call's architecture, jump on to the rules if it is this one, else the
        // bad-architecture action
        assert_eq!((code[0].0, code[0].3), (LOAD_WORD, ARCH_OFFSET), "{code:?}");
        let arches: Vec<u32> = code.iter().filter(|i| i.0 == JUMP_IF_EQUAL).map(|i| i.3).collect();
        let native = ARCH.expect("a mapped architecture");
        assert!(arches.contains(&native), "{arches:x?}");
        for other in [ARCH_X86, ARCH_X86_64, ARCH_ARM, ARCH_AARCH64].into_iter().filter(|a| *a != native) {
            assert!(!arches.contains(&other), "{other:x} is not let through: {arches:x?}");
        }
        let (jump, _, otherwise, _) = code[1];
        assert_eq!(jump, JUMP_IF_EQUAL);
        assert_eq!(code[2 + usize::from(otherwise)], (RETURN, 0, 0, KILL_THREAD), "another architecture: killed");
        // the actions it returns: allow, and the three errors
        let returned: std::collections::BTreeSet<u32> = code.iter().filter(|i| i.0 == RETURN).map(|i| i.3).collect();
        for action in [ACT_ALLOW, errno_action(Errno::PERM), errno_action(Errno::NOSYS)] {
            assert!(returned.contains(&action), "{action:x} in {returned:x?}");
        }
        assert!(returned.contains(&errno_action(Errno::AFNOSUPPORT)), "{returned:x?}");
        assert_eq!(thumbnailer_filter().expect("again"), program, "the same program each time");
    }

    #[test]
    fn libseccomps_errors_are_said_as_gnome_desktop_says_them() {
        assert_eq!(strerror(-Errno::FAULT.raw_os_error()), "Internal libseccomp failure (unknown syscall?)");
        assert_eq!(strerror(-Errno::DOM.raw_os_error()), "Architecture specific failure");
        assert!(strerror(-Errno::NOMEM.raw_os_error()).contains("memory"));
    }
}
