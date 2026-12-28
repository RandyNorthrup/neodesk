// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Making the thumbnails the shared cache does not have yet (VIEW-12), as GNOME makes them.
//!
//! A thumbnailer reads a file nobody vouches for (a picture downloaded, a document mailed), so it is never run as
//! it is: like gnome-desktop's `gnome-desktop-thumbnail-script.c`, each runs inside bubblewrap (`/usr/bin/bwrap`)
//! with only the system read-only (`/usr` and the root's links into it, the loader cache, the font configuration),
//! a private `/proc`, `/dev` and an empty private `/tmp`, every namespace of its own (no network, no other
//! process), its own session (no terminal to type into), an empty environment, killed with this process, and of
//! the user's files only the one being thumbnailed, read-only. It writes into a private folder, and what it wrote
//! is checked (a regular file, not too large, a well-formed PNG no larger than asked) before it is put into the
//! cache under the standard's text ([`crate::thumbnails::thumbnail_png`]). Without bubblewrap no thumbnail is made
//! (it is said once): a thumbnailer is never run unsandboxed. bubblewrap also gives the thumbnailer gnome-desktop's
//! seccomp filter ([`crate::seccomp`], `--seccomp FD` as gnome-desktop gives it), which refuses the system calls a
//! thumbnailer never needs (new namespaces and mounts, `ptrace`, the kernel's keyring and log, typing into a
//! terminal, sockets but local, IP and netlink ones) and any call through another ABI; without the filter no
//! thumbnail is made either.
//!
//! The work is done by two threads (Files lets eight thumbnails be made at once, `ShellViewModel`'s
//! `loadThumbnailSemaphore`; this machine class has two cores, and the window must stay responsive), in the order
//! asked; a request is dropped when its item is no longer shown, and a running thumbnailer is stopped then. A file
//! that could not be thumbnailed is recorded as failed ([`crate::thumbnails::failure_png`]) and not tried again
//! until it changes.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::Read;
use std::os::fd::RawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use crate::seccomp::{self, ProgramFile};
use crate::thumbnailers::{self, Inputs, Thumbnailer};
use crate::thumbnails::{self, Bucket};

/// The sandbox every thumbnailer runs in.
pub const BWRAP: &str = "/usr/bin/bwrap";
/// For tests: a path that does not exist here makes bubblewrap count as missing. Any other value is ignored, so
/// [`BWRAP`] stays the only sandbox that ever runs.
pub const MISSING_SANDBOX_VARIABLE: &str = "NEODESK_THUMBNAILER_SANDBOX";
/// The log domain.
const LOG_DOMAIN: &str = "neodesk-explorer";
/// How many thumbnailers run at once.
const WORKERS: usize = 2;
/// How long a thumbnailer may take: one that hangs on a crafted file would hold a worker for good. It is stopped
/// then and the file recorded as failed.
const TIMEOUT: Duration = Duration::from_secs(30);
/// How often a running thumbnailer is looked at (has it ended, is its item still shown).
const POLL: Duration = Duration::from_millis(50);
/// The largest output taken (an xx-large RGBA picture stored uncompressed is 4 MiB).
const MOST_OUTPUT_BYTES: u64 = 16 * 1024 * 1024;
/// How much of a failed thumbnailer's error output is logged.
const MOST_LOGGED_BYTES: u64 = 4096;
/// The private folder a run uses, in the system's temporary folder.
const RUN_FOLDER_TEMPLATE: &str = "neodesk-thumbnailer-XXXXXX";
/// In it: the folder the thumbnailer writes to, and its error output (outside the sandbox).
const OUTPUT_FOLDER: &str = "output";
const ERRORS_FILE: &str = "errors";
/// Folders and files only for the owner (the standard's 0700 and 0600).
const PRIVATE_FOLDER: u32 = 0o700;
const PRIVATE_FILE: u32 = 0o600;

/// Inside the sandbox: the private temporary folder, the output folder in it and the thumbnail's name there, and the file
/// to thumbnail (its extension kept, as GNOME keeps it: a thumbnailer may go by it).
const INSIDE_TMP: &str = "/tmp";
const INSIDE_OUTPUT_FOLDER: &str = "/tmp/output";
/// The thumbnail's name in the output folder.
const OUTPUT_NAME: &str = "thumbnail.png";
const INSIDE_INPUT: &str = "/tmp/file-to-thumbnail";
/// The root's folders that are links into `/usr` on a merged system (copied as links), or else bound read-only.
const ROOT_FOLDERS: [&str; 4] = ["bin", "lib", "lib64", "sbin"];
/// The system, read-only.
const SYSTEM: &str = "/usr";
/// System files bound read-only where they exist: the loader's cache, and the font configuration and its cache
/// (a document's text is drawn with the system's fonts).
const SYSTEM_FILES: [&str; 3] = ["/etc/ld.so.cache", "/etc/fonts", "/var/cache/fontconfig"];
/// The environment inside: programs from the system only, the private folder as home (no user's home), GIO on
/// local files only (no `GVfs` daemon to ask).
const ENVIRONMENT: [(&str, &str); 3] = [("PATH", "/usr/bin"), ("HOME", INSIDE_TMP), ("GIO_USE_VFS", "local")];

/// The sandbox program, or None when there is none: [`BWRAP`] if it is installed, and none when `missing` (the
/// value of [`MISSING_SANDBOX_VARIABLE`]) names a path that does not exist.
#[must_use]
pub fn sandbox_program(missing: Option<&std::ffi::OsStr>, exists: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    if missing.is_some_and(|path| !path.is_empty() && !exists(Path::new(path))) {
        return None;
    }
    Some(PathBuf::from(BWRAP)).filter(|bwrap| exists(bwrap))
}

/// A folder of the root: a link (to where) or a real folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RootFolder {
    /// A link, to this target.
    Link(PathBuf),
    /// A folder.
    Folder,
}

/// The root's [`ROOT_FOLDERS`] as they are on this system (those that exist).
#[must_use]
pub fn root_folders() -> Vec<(String, RootFolder)> {
    root_folders_in(Path::new("/"))
}

fn root_folders_in(root: &Path) -> Vec<(String, RootFolder)> {
    ROOT_FOLDERS
        .iter()
        .filter_map(|name| {
            let path = root.join(name);
            match std::fs::read_link(&path) {
                Ok(target) => Some(((*name).to_owned(), RootFolder::Link(target))),
                Err(_) if path.is_dir() => Some(((*name).to_owned(), RootFolder::Folder)),
                Err(_) => None,
            }
        })
        .collect()
}

/// Where the file `path` is seen inside the sandbox: [`INSIDE_INPUT`] with its extension, if it has a plain one.
#[must_use]
pub fn inside_input(path: &Path) -> String {
    match path.extension().and_then(|e| e.to_str()).filter(|e| e.chars().all(|c| c.is_ascii_alphanumeric())) {
        Some(extension) if !extension.is_empty() => format!("{INSIDE_INPUT}.{extension}"),
        _ => INSIDE_INPUT.to_owned(),
    }
}

/// bubblewrap's arguments to run `command` on `input` (seen at `inside`), writing into `output_folder`, under the
/// seccomp filter it reads from the file `filter` (left open for it).
#[must_use]
pub fn sandbox_args(
    root: &[(String, RootFolder)],
    input: &Path,
    inside: &str,
    output_folder: &Path,
    filter: RawFd,
    command: &[String],
) -> Vec<OsString> {
    let mut args: Vec<OsString> = Vec::new();
    let mut add = |parts: &[&std::ffi::OsStr]| args.extend(parts.iter().map(|p| (*p).to_owned()));
    add(&["--ro-bind".as_ref(), SYSTEM.as_ref(), SYSTEM.as_ref()]);
    for (name, folder) in root {
        let at = format!("/{name}");
        match folder {
            RootFolder::Link(target) => add(&["--symlink".as_ref(), target.as_os_str(), at.as_ref()]),
            RootFolder::Folder => add(&["--ro-bind".as_ref(), at.as_ref(), at.as_ref()]),
        }
    }
    for file in SYSTEM_FILES {
        add(&["--ro-bind-try".as_ref(), file.as_ref(), file.as_ref()]);
    }
    add(&["--proc".as_ref(), "/proc".as_ref(), "--dev".as_ref(), "/dev".as_ref()]);
    add(&["--tmpfs".as_ref(), INSIDE_TMP.as_ref()]);
    add(&["--bind".as_ref(), output_folder.as_os_str(), INSIDE_OUTPUT_FOLDER.as_ref()]);
    add(&["--ro-bind".as_ref(), input.as_os_str(), inside.as_ref()]);
    add(&["--chdir".as_ref(), "/".as_ref()]);
    add(&["--unshare-all".as_ref(), "--die-with-parent".as_ref(), "--new-session".as_ref(), "--clearenv".as_ref()]);
    for (name, value) in ENVIRONMENT {
        add(&["--setenv".as_ref(), name.as_ref(), value.as_ref()]);
    }
    let filter = filter.to_string();
    add(&["--seccomp".as_ref(), filter.as_ref()]);
    add(&["--".as_ref()]);
    args.extend(command.iter().map(OsString::from));
    args
}

/// The items shown, by URI (how many times each): a request for an item no longer shown is dropped.
#[derive(Debug, Clone, Default)]
pub struct Shown(Arc<Mutex<HashMap<String, usize>>>);

impl Shown {
    /// `uri` is shown once more.
    pub fn show(&self, uri: &str) {
        *lock(&self.0).entry(uri.to_owned()).or_default() += 1;
    }

    /// `uri` is shown once less.
    pub fn hide(&self, uri: &str) {
        let mut shown = lock(&self.0);
        if let Some(count) = shown.get_mut(uri) {
            *count -= 1;
            if *count == 0 {
                shown.remove(uri);
            }
        }
    }

    /// Whether `uri` is shown.
    #[must_use]
    pub fn contains(&self, uri: &str) -> bool {
        lock(&self.0).contains_key(uri)
    }
}

/// A thumbnail asked for.
#[derive(Debug, Clone)]
pub struct Request {
    /// The file.
    pub path: PathBuf,
    /// Its URI (what the cache is keyed by).
    pub uri: String,
    /// Its type.
    pub content_type: String,
    /// The size wanted.
    pub bucket: Bucket,
}

/// What became of a request.
enum Outcome {
    /// The thumbnail is here.
    Thumbnail(PathBuf),
    /// There is none (no thumbnailer, a failure now or before).
    None,
    /// Its item is no longer shown.
    Dropped,
}

type Wanted = Box<dyn Fn() -> bool + Send>;
type Done = Box<dyn FnOnce(Option<PathBuf>) + Send>;

struct Job {
    request: Request,
    wanted: Wanted,
    done: Done,
}

/// The sandbox: bubblewrap, and the compiled seccomp filter it gives each thumbnailer.
struct Sandbox {
    program: PathBuf,
    filter: Vec<u8>,
}

/// What the workers need, found once.
struct Setup {
    cache_home: PathBuf,
    thumbnailers: Vec<Thumbnailer>,
    sandbox: Option<Sandbox>,
    root: Vec<(String, RootFolder)>,
}

/// The thumbnail makers.
pub struct Thumbnailing {
    jobs: Mutex<VecDeque<Job>>,
    ready: Condvar,
    setup: Setup,
}

/// Names temporary files apart.
static TEMPORARY: AtomicU64 = AtomicU64::new(0);

fn log_thumbnailer_error(path: &Path, err: &thumbnailers::FileError) {
    glib::g_message!(LOG_DOMAIN, "{}: {err}", path.display());
}

fn build_sandbox<E: std::fmt::Display>(
    program: Option<PathBuf>,
    build_filter: impl FnOnce() -> Result<Vec<u8>, E>,
) -> Option<Sandbox> {
    let Some(program) = program else {
        glib::g_warning!(LOG_DOMAIN, "{BWRAP} is missing: no thumbnails are made (thumbnailers run only sandboxed)");
        return None;
    };
    match build_filter() {
        Ok(filter) => Some(Sandbox { program, filter }),
        Err(err) => {
            glib::g_warning!(LOG_DOMAIN, "no seccomp filter for the thumbnailers ({err}): no thumbnails are made");
            None
        }
    }
}

impl Thumbnailing {
    /// The one set of workers, started at first use.
    pub fn shared() -> &'static Self {
        static SHARED: OnceLock<&'static Thumbnailing> = OnceLock::new();
        SHARED.get_or_init(|| {
            let shared: &'static Self = Box::leak(Box::new(Self::new()));
            for _ in 0..WORKERS {
                std::thread::spawn(move || shared.work());
            }
            shared
        })
    }

    fn new() -> Self {
        let folders = thumbnailers::folders(&glib::user_data_dir(), &glib::system_data_dirs());
        let installed = |program: &str| glib::find_program_in_path(program).is_some();
        let thumbnailers = thumbnailers::load(&folders, installed, log_thumbnailer_error);
        let missing = std::env::var_os(MISSING_SANDBOX_VARIABLE);
        let sandbox = build_sandbox(sandbox_program(missing.as_deref(), Path::exists), seccomp::thumbnailer_filter);
        Self::with(Setup { cache_home: glib::user_cache_dir(), thumbnailers, sandbox, root: root_folders() })
    }

    fn with(setup: Setup) -> Self {
        Self { jobs: Mutex::new(VecDeque::new()), ready: Condvar::new(), setup }
    }

    /// Make the thumbnail `request` asks for, while `wanted()` says it still is; `done` is told where it is, or that
    /// there is none (not told when it is no longer wanted).
    pub fn submit(&self, request: Request, wanted: Wanted, done: Done) {
        if self.setup.sandbox.is_none() {
            done(None);
            return;
        }
        lock(&self.jobs).push_back(Job { request, wanted, done });
        self.ready.notify_one();
    }

    fn work(&self) {
        loop {
            let job = {
                let mut jobs = lock(&self.jobs);
                loop {
                    if let Some(job) = jobs.pop_front() {
                        break job;
                    }
                    jobs = self.ready.wait(jobs).unwrap_or_else(PoisonError::into_inner);
                }
            };
            if !(job.wanted)() {
                continue;
            }
            match self.make(&job.request, &job.wanted) {
                Outcome::Thumbnail(path) => (job.done)(Some(path)),
                Outcome::None => (job.done)(None),
                Outcome::Dropped => {}
            }
        }
    }

    fn make(&self, request: &Request, wanted: &Wanted) -> Outcome {
        let Some(sandbox) = &self.setup.sandbox else { return Outcome::None };
        // the file as it is now: a thumbnail made of it says this time
        let Ok(metadata) = std::fs::metadata(&request.path) else { return Outcome::None };
        if !metadata.is_file() {
            return Outcome::None;
        }
        let mtime = metadata.mtime();
        let target = thumbnails::cache_path(&self.setup.cache_home, request.bucket, &request.uri);
        if std::fs::read(&target).is_ok_and(|png| thumbnails::is_valid(&png, &request.uri, mtime)) {
            return Outcome::Thumbnail(target); // made meanwhile (another window asked too)
        }
        let failure = thumbnails::fail_path(&self.setup.cache_home, &request.uri);
        if std::fs::read(&failure).is_ok_and(|png| thumbnails::is_valid(&png, &request.uri, mtime)) {
            return Outcome::None;
        }
        let is_a = |mime: &str, other: &str| gio::content_type_is_a(mime, other);
        let Some(thumbnailer) = thumbnailers::find(&self.setup.thumbnailers, &request.content_type, is_a) else {
            return Outcome::None;
        };
        // g_mkdtemp: a new folder only the owner can open
        let Some(run) = glib::mkdtemp(glib::tmp_dir().join(RUN_FOLDER_TEMPLATE)) else {
            glib::g_message!(LOG_DOMAIN, "no private folder for a thumbnailer in {}", glib::tmp_dir().display());
            return Outcome::None;
        };
        let ran = self.run(sandbox, thumbnailer, request, &run, wanted);
        let outcome = match ran {
            Ran::Output(png) => match thumbnails::thumbnail_png(&png, request.bucket, &request.uri, mtime)
                .map_err(|e| e.to_string())
                .and_then(|png| write_private(&target, &png).map_err(|e| e.to_string()))
            {
                Ok(()) => Outcome::Thumbnail(target),
                Err(why) => self.failed(request, thumbnailer, mtime, &why, ""),
            },
            Ran::Failed(why, errors) => self.failed(request, thumbnailer, mtime, &why, &errors),
            Ran::Dropped => Outcome::Dropped,
        };
        if let Err(err) = std::fs::remove_dir_all(&run) {
            glib::g_message!(LOG_DOMAIN, "{}: {err}", run.display());
        }
        outcome
    }

    /// Run `thumbnailer` sandboxed on `request`'s file, in the private folder `run`.
    fn run(&self, sandbox: &Sandbox, thumbnailer: &Thumbnailer, request: &Request, run: &Path, wanted: &Wanted) -> Ran {
        self.run_with_timeout(sandbox, thumbnailer, request, run, wanted, TIMEOUT)
    }

    fn run_with_timeout(
        &self,
        sandbox: &Sandbox,
        thumbnailer: &Thumbnailer,
        request: &Request,
        run: &Path,
        wanted: &Wanted,
        timeout: Duration,
    ) -> Ran {
        let output_folder = run.join(OUTPUT_FOLDER);
        if let Err(err) = std::fs::DirBuilder::new().mode(PRIVATE_FOLDER).create(&output_folder) {
            return Ran::Failed(format!("no output folder: {err}"), String::new());
        }
        let inside = inside_input(&request.path);
        let uri = glib::filename_to_uri(&inside, None).map_or_else(|_| inside.clone(), |u| u.to_string());
        let output = format!("{INSIDE_OUTPUT_FOLDER}/{OUTPUT_NAME}");
        let inputs = Inputs { path: &inside, uri: &uri, output: &output, size: request.bucket.pixels() };
        let command = match thumbnailers::expand(&thumbnailer.exec, &inputs) {
            Ok(command) => command,
            Err(err) => return Ran::Failed(err.to_string(), String::new()),
        };
        let errors_path = run.join(ERRORS_FILE);
        let errors =
            match std::fs::OpenOptions::new().write(true).create_new(true).mode(PRIVATE_FILE).open(&errors_path) {
                Ok(file) => file,
                Err(err) => return Ran::Failed(format!("no error file: {err}"), String::new()),
            };
        let filter = match ProgramFile::new(&sandbox.filter) {
            Ok(filter) => filter,
            Err(err) => return Ran::Failed(format!("no file for the seccomp filter: {err}"), String::new()),
        };
        let mut bwrap = Command::new(&sandbox.program);
        bwrap
            .args(sandbox_args(&self.setup.root, &request.path, &inside, &output_folder, filter.fd(), &command))
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(errors)
            .process_group(0);
        let mut child = match filter.spawn(&mut bwrap) {
            Ok(child) => child,
            Err(err) => {
                return Ran::Failed(format!("{} did not start: {err}", sandbox.program.display()), String::new());
            }
        };
        drop(filter); // bubblewrap has its own
        let started = Instant::now();
        let status: std::io::Result<ExitStatus> = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => {}
                Err(err) => break Err(err),
            }
            let late = started.elapsed() > timeout;
            if late || !wanted() {
                // Kill the whole bubblewrap process group first to cover the brief startup window
                // before bubblewrap finishes calling `prctl(PR_SET_PDEATHSIG)` (`--die-with-parent`),
                // then reap the direct child cleanly.
                if let Ok(raw_pid) = i32::try_from(child.id())
                    && let Some(pgid) = rustix::process::Pid::from_raw(raw_pid)
                {
                    let _ = rustix::process::kill_process_group(pgid, rustix::process::Signal::KILL);
                }
                let _ = child.kill(); // it may have ended just now
                let _ = child.wait();
                if !late {
                    return Ran::Dropped;
                }
                return Ran::Failed(format!("stopped after {} s", timeout.as_secs()), said(&errors_path));
            }
            std::thread::sleep(POLL);
        };
        match status {
            Ok(status) if status.success() => match read_output(&output_folder.join(OUTPUT_NAME)) {
                Ok(png) => Ran::Output(png),
                Err(why) => Ran::Failed(why, said(&errors_path)),
            },
            Ok(status) => Ran::Failed(format!("ended with {status}"), said(&errors_path)),
            Err(err) => Ran::Failed(err.to_string(), said(&errors_path)),
        }
    }

    /// Say why `request`'s thumbnail could not be made, and record the failure.
    fn failed(&self, request: &Request, thumbnailer: &Thumbnailer, mtime: i64, why: &str, errors: &str) -> Outcome {
        glib::g_message!(
            LOG_DOMAIN,
            "no thumbnail of {} by {}: {why}{}{}",
            request.uri,
            thumbnailer.source.display(),
            if errors.is_empty() { "" } else { ": " },
            errors.escape_debug()
        );
        let failure = thumbnails::fail_path(&self.setup.cache_home, &request.uri);
        if let Err(err) = thumbnails::failure_png(&request.uri, mtime)
            .map_err(|e| e.to_string())
            .and_then(|png| write_private(&failure, &png).map_err(|e| e.to_string()))
        {
            glib::g_message!(LOG_DOMAIN, "{}: the failure is not recorded: {err}", failure.display());
        }
        Outcome::None
    }
}

/// How a thumbnailer's run went.
enum Ran {
    /// It wrote this.
    Output(Vec<u8>),
    /// It failed: why, and what it said.
    Failed(String, String),
    /// Its item is no longer shown: it was stopped.
    Dropped,
}

/// The thumbnailer's output: a regular file (not a link out of the folder), not too large.
fn read_output(path: &Path) -> Result<Vec<u8>, String> {
    let metadata = std::fs::symlink_metadata(path).map_err(|_| "no thumbnail written".to_owned())?;
    if !metadata.is_file() {
        return Err("the thumbnail is not a regular file".to_owned());
    }
    if metadata.len() > MOST_OUTPUT_BYTES {
        return Err(format!("a thumbnail of {} bytes", metadata.len()));
    }
    std::fs::read(path).map_err(|e| e.to_string())
}

/// The start of what a thumbnailer wrote to its error output.
fn said(path: &Path) -> String {
    let mut text = Vec::new();
    match std::fs::File::open(path).and_then(|f| f.take(MOST_LOGGED_BYTES).read_to_end(&mut text)) {
        Ok(_) => String::from_utf8_lossy(&text).trim().to_owned(),
        Err(_) => String::new(),
    }
}

/// Write `bytes` to `path` as the standard asks: in folders and a file only the owner can read, all at once (a
/// finished file renamed into place, so a reader never sees half of it).
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let folder = path.parent().ok_or_else(|| std::io::Error::other("no folder"))?;
    std::fs::DirBuilder::new().recursive(true).mode(PRIVATE_FOLDER).create(folder)?;
    let name = path.file_name().map_or_default(|n| n.to_string_lossy().into_owned());
    let temporary =
        folder.join(format!(".{name}.{}.{}", std::process::id(), TEMPORARY.fetch_add(1, Ordering::Relaxed)));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(PRIVATE_FILE)
        .open(&temporary)
        .and_then(|mut file| file.write_all(bytes))
        .and_then(|()| std::fs::rename(&temporary, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temporary); // it may not have been made
    }
    written
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bubblewrap_is_the_only_sandbox_and_the_override_only_takes_it_away() {
        let installed = |p: &Path| p == Path::new(BWRAP) || p == Path::new("/usr/bin/sh");
        assert_eq!(sandbox_program(None, installed), Some(PathBuf::from(BWRAP)));
        assert_eq!(sandbox_program(None, |_| false), None, "not installed: none");
        assert_eq!(sandbox_program(Some("/nowhere/bwrap".as_ref()), installed), None, "a missing path: none");
        // a program that exists is never run in its place
        assert_eq!(sandbox_program(Some("/usr/bin/sh".as_ref()), installed), Some(PathBuf::from(BWRAP)));
        assert_eq!(sandbox_program(Some("".as_ref()), installed), Some(PathBuf::from(BWRAP)));
    }

    #[test]
    fn the_sandbox_has_the_system_read_only_and_only_the_one_file() {
        let root = [("bin".to_owned(), RootFolder::Link("usr/bin".into())), ("lib".to_owned(), RootFolder::Folder)];
        let command = ["/usr/bin/t".to_owned(), "--in".to_owned(), "/tmp/file-to-thumbnail.png".to_owned()];
        let args = sandbox_args(
            &root,
            Path::new("/home/u/My Pictures/a.png"),
            "/tmp/file-to-thumbnail.png",
            Path::new("/run/x/output"),
            7,
            &command,
        );
        let args: Vec<String> = args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
        let has = |part: &[&str]| args.windows(part.len()).any(|w| w == part);
        assert!(has(&["--ro-bind", "/usr", "/usr"]));
        assert!(has(&["--symlink", "usr/bin", "/bin"]));
        assert!(has(&["--ro-bind", "/lib", "/lib"]));
        assert!(has(&["--ro-bind-try", "/etc/ld.so.cache", "/etc/ld.so.cache"]));
        assert!(has(&["--tmpfs", "/tmp"]));
        assert!(has(&["--bind", "/run/x/output", "/tmp/output"]), "only the output folder is writable");
        assert!(has(&["--ro-bind", "/home/u/My Pictures/a.png", "/tmp/file-to-thumbnail.png"]), "the file read-only");
        for flag in ["--unshare-all", "--die-with-parent", "--new-session", "--clearenv"] {
            assert!(args.contains(&flag.to_owned()), "{flag}");
        }
        assert!(has(&["--setenv", "HOME", "/tmp"]));
        // the home folder is bound nowhere but as that one file
        assert_eq!(args.iter().filter(|a| a.starts_with("/home")).count(), 1);
        // the command comes last, after the end of the options, as it was given
        let end = args.iter().position(|a| a == "--").expect("--");
        assert_eq!(args[end + 1..], command);
        // the seccomp filter, from the file bubblewrap is given, among the options
        assert!(args[..end].windows(2).any(|w| w == ["--seccomp", "7"]), "{args:?}");
        // the private folder is mounted before the paths inside it
        let at = |a: &str| args.iter().position(|x| x == a).expect(a);
        assert!(at("--tmpfs") < at("/tmp/output") && at("--tmpfs") < at("/tmp/file-to-thumbnail.png"));
    }

    #[test]
    fn the_file_keeps_a_plain_extension_inside() {
        assert_eq!(inside_input(Path::new("/h/a.JPG")), "/tmp/file-to-thumbnail.JPG");
        assert_eq!(inside_input(Path::new("/h/noext")), "/tmp/file-to-thumbnail");
        assert_eq!(inside_input(Path::new("/h/odd.p g")), "/tmp/file-to-thumbnail");
        assert_eq!(inside_input(Path::new("/h/dot.")), "/tmp/file-to-thumbnail");
    }

    #[test]
    fn an_item_is_shown_until_its_last_showing_ends() {
        let shown = Shown::default();
        shown.show("file:///a");
        shown.show("file:///a");
        shown.hide("file:///a");
        assert!(shown.contains("file:///a"));
        shown.hide("file:///a");
        assert!(!shown.contains("file:///a"));
        shown.hide("file:///b"); // never shown: nothing
        assert!(!shown.contains("file:///b"));
    }

    /// A thumbnailer that runs `exec` (a command with its codes) on PNG files.
    fn thumbnailer(exec: &[&str]) -> Thumbnailer {
        Thumbnailer {
            source: PathBuf::from("/test/fixture.thumbnailer"),
            try_exec: None,
            exec: exec.iter().map(|a| (*a).to_owned()).collect(),
            mime_types: vec!["image/png".to_owned()],
        }
    }

    /// bubblewrap with gnome-desktop's filter, as the workers have it.
    fn bubblewrap() -> Sandbox {
        Sandbox { program: BWRAP.into(), filter: seccomp::thumbnailer_filter().expect("the filter") }
    }

    fn outcome(thumbnailing: &Thumbnailing, request: &Request) -> Option<PathBuf> {
        let wanted: Wanted = Box::new(|| true);
        match thumbnailing.make(request, &wanted) {
            Outcome::Thumbnail(path) => Some(path),
            Outcome::None => None,
            Outcome::Dropped => panic!("dropped though wanted"),
        }
    }

    /// A real run in bubblewrap (as the test session allows: a user namespace of its own).
    #[test]
    fn a_thumbnail_is_made_in_the_sandbox_and_a_failure_is_not_tried_again() {
        let root = tempfile::tempdir().expect("a folder");
        let picture = root.path().join("a picture.png");
        let png = thumbnails::failure_png("file:///whatever", 0).expect("a 1x1 PNG");
        std::fs::write(&picture, &png).expect("written");
        let uri = glib::filename_to_uri(&picture, None).expect("a URI").to_string();
        let request = Request {
            path: picture.clone(),
            uri: uri.clone(),
            content_type: "image/png".to_owned(),
            bucket: Bucket::Normal,
        };
        let cache = root.path().join("cache");
        let setup = |exec: &[&str], sandbox: Option<Sandbox>| Setup {
            cache_home: cache.clone(),
            thumbnailers: vec![thumbnailer(exec)],
            sandbox,
            root: root_folders(),
        };
        let copying: &[&str] = &["/usr/bin/cp", "%i", "%o"];
        let failing: &[&str] = &["/usr/bin/sh", "-c", "echo cannot >&2; exit 3", "probe", "%i", "%o"];
        let mtime = std::fs::metadata(&picture).expect("metadata").mtime();

        // without bubblewrap nothing is run
        assert_eq!(outcome(&Thumbnailing::with(setup(copying, None)), &request), None);
        assert!(!cache.exists(), "nothing written");

        // a thumbnail, in the cache, with the standard's text
        let made = outcome(&Thumbnailing::with(setup(copying, Some(bubblewrap()))), &request).expect("made");
        assert_eq!(made, thumbnails::cache_path(&cache, Bucket::Normal, &uri));
        assert!(thumbnails::is_valid(&std::fs::read(&made).expect("read"), &uri, mtime));
        std::fs::remove_file(&made).expect("removed");

        // a failure is recorded, and not tried again while the file is as it was
        assert_eq!(outcome(&Thumbnailing::with(setup(failing, Some(bubblewrap()))), &request), None);
        let record = thumbnails::fail_path(&cache, &uri);
        assert!(thumbnails::is_valid(&std::fs::read(&record).expect("a record"), &uri, mtime));
        let copying_now = Thumbnailing::with(setup(copying, Some(bubblewrap())));
        assert_eq!(outcome(&copying_now, &request), None, "not tried again");
        // once the file has changed, it is
        let later = std::time::SystemTime::now() + Duration::from_secs(10);
        std::fs::File::options().write(true).open(&picture).expect("opened").set_modified(later).expect("touched");
        assert_eq!(outcome(&copying_now, &request), Some(made));
    }

    /// The probe thumbnailer (`examples/sandbox_probe.rs`), which `cargo test` builds with the tests, beside them.
    #[cfg(target_arch = "x86_64")]
    fn probe() -> PathBuf {
        // target/<profile>/examples/sandbox_probe, with this test program below target/<profile>: in deps/ (Cargo up
        // to 1.99), or in build/<package>/<hash>/out/ (Cargo 1.100's build directory layout)
        let tests = std::env::current_exe().expect("the test program");
        let probe = tests.ancestors().map(|folder| folder.join("examples").join("sandbox_probe")).find(|p| p.is_file());
        probe.unwrap_or_else(|| {
            panic!(
                "no examples/sandbox_probe above {} (`cargo test` builds the examples; `--lib` does not)",
                tests.display()
            )
        })
    }

    /// A real run in bubblewrap of a thumbnailer that makes the calls gnome-desktop's filter refuses
    /// (`gnome-desktop-thumbnail-script.c` 51.0, lines 366-613) and reports what each returned. The expected
    /// answers are the filter's (gnome-desktop's list). The probe's arguments make the kernel answer otherwise
    /// without the filter (they fail harmlessly then, with another error, or succeed), but for three here: `syslog`
    /// and `acct` (refused with EPERM anyway: `dmesg_restrict`, no `CAP_SYS_PACCT`) and the families whose module is
    /// not loaded (EAFNOSUPPORT anyway); `AF_XDP`, built into the kernel, tells the families' rule apart.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn a_thumbnailer_is_refused_the_calls_gnome_desktop_refuses() {
        use std::collections::BTreeMap;
        const EPERM: &str = "E1";
        const EBADF: &str = "E9";
        const ENOSYS: &str = "E38";
        const EAFNOSUPPORT: &str = "E97";
        const SIGSYS_KILLED: &str = "killed 31";
        let root = tempfile::tempdir().expect("a folder");
        let thumbnailing = Thumbnailing::with(Setup {
            cache_home: root.path().join("cache"),
            thumbnailers: Vec::new(),
            sandbox: Some(bubblewrap()),
            root: root_folders(),
        });
        // the file to thumbnail is the probe itself, and the thumbnailer runs it: `%i %o`
        let path = probe();
        let uri = glib::filename_to_uri(&path, None).expect("a URI").to_string();
        let request =
            Request { path, uri, content_type: "application/x-executable".to_owned(), bucket: Bucket::Normal };
        let run = root.path().join("run");
        std::fs::create_dir(&run).expect("a run folder");
        let wanted: Wanted = Box::new(|| true);
        let sandbox = thumbnailing.setup.sandbox.as_ref().expect("sandboxed");
        let report = match thumbnailing.run(sandbox, &thumbnailer(&["%i", "%o"]), &request, &run, &wanted) {
            Ran::Output(report) => String::from_utf8(report).expect("the report is text"),
            Ran::Failed(why, said) => panic!("the probe failed: {why}: {said}"),
            Ran::Dropped => panic!("dropped though wanted"),
        };
        let found: BTreeMap<&str, &str> = report.lines().filter_map(|line| line.split_once(": ")).collect();
        let mut expected: BTreeMap<&str, &str> = BTreeMap::new();
        let mut answer = |calls: &[&'static str], answer: &'static str| {
            expected.extend(calls.iter().map(|call| (*call, answer)));
        };
        answer(
            &[
                "syslog",
                "uselib",
                "acct",
                "quotactl",
                "add_key",
                "keyctl",
                "request_key",
                "move_pages",
                "mbind",
                "get_mempolicy",
                "set_mempolicy",
                "migrate_pages",
                "unshare",
                "setns",
                "mount",
                "umount2",
                "pivot_root",
                "chroot",
                "clone CLONE_NEWUSER",
                "ioctl TIOCSTI",
                "ioctl TIOCLINUX",
                "ioctl TIOCSTI high", // only the request's low 32 bits count, as the kernel reads it
                "modify_ldt",
                "perf_event_open",
                "personality query", // any personality but PER_LINUX
                "ptrace",
            ],
            EPERM,
        );
        answer(
            &["clone3", "open_tree", "move_mount", "fsopen", "fsconfig", "fsmount", "fspick", "mount_setattr"],
            ENOSYS,
        );
        answer(
            &["socket AF_AX25", "socket AF_KEY", "socket AF_PACKET", "socket AF_BLUETOOTH", "socket AF_XDP"],
            EAFNOSUPPORT,
        );
        // let through: a plain clone (fork), PER_LINUX, the allowed families (AF_UNSPEC makes no socket), another
        // ioctl (no such file)
        answer(&["clone", "personality PER_LINUX"], "ok");
        answer(&["socket AF_UNIX", "socket AF_INET", "socket AF_INET6", "socket AF_NETLINK"], "ok");
        answer(&["ioctl FIONREAD"], EBADF);
        // another ABI: the thread is killed (SIGSYS), libseccomp's bad-architecture action
        answer(&["i386 getpid", "x32 getpid"], SIGSYS_KILLED);
        answer(&["seccomp"], "2"); // /proc/self/status: a filter is on
        assert_eq!(found, expected, "the report:\n{report}");
    }

    #[test]
    fn a_file_is_written_privately_and_whole() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().expect("a folder");
        let path = root.path().join("thumbnails/large/x.png");
        write_private(&path, b"png").expect("written");
        assert_eq!(std::fs::read(&path).expect("read"), b"png");
        let mode = |p: &Path| std::fs::metadata(p).expect("metadata").permissions().mode() & 0o777;
        assert_eq!(mode(&path), PRIVATE_FILE);
        assert_eq!(mode(&root.path().join("thumbnails/large")), PRIVATE_FOLDER);
        assert_eq!(std::fs::read_dir(path.parent().expect("folder")).expect("listed").count(), 1, "no temporary left");
    }

    #[test]
    fn root_folders_in_distinguishes_symlinks_directories_and_missing_entries() {
        let root = tempfile::tempdir().expect("tempdir");
        std::os::unix::fs::symlink("usr/bin", root.path().join("bin")).expect("symlink");
        std::fs::create_dir(root.path().join("lib")).expect("dir");
        std::fs::write(root.path().join("lib64"), b"regular").expect("file");

        assert_eq!(
            root_folders_in(root.path()),
            vec![
                ("bin".to_owned(), RootFolder::Link(PathBuf::from("usr/bin"))),
                ("lib".to_owned(), RootFolder::Folder)
            ]
        );
    }

    #[test]
    fn build_sandbox_handles_missing_program_filter_error_and_success() {
        assert!(build_sandbox::<&str>(None, || Ok(Vec::new())).is_none());
        assert!(build_sandbox(Some(PathBuf::from(BWRAP)), || Err("seccomp unavailable")).is_none());
        let built = build_sandbox::<&str>(Some(PathBuf::from(BWRAP)), || Ok(vec![1, 2, 3])).expect("sandbox");
        assert_eq!(built.program, PathBuf::from(BWRAP));
        assert_eq!(built.filter, vec![1, 2, 3]);
        log_thumbnailer_error(Path::new("/test/bad.thumbnailer"), &thumbnailers::FileError::NoMimeType);
    }

    #[test]
    fn read_output_said_write_private_and_lock_cover_error_and_edge_paths() {
        let root = tempfile::tempdir().expect("tempdir");

        assert_eq!(read_output(&root.path().join("absent.png")), Err("no thumbnail written".to_owned()));

        let real = root.path().join("real.png");
        std::fs::write(&real, b"hello").expect("write");
        assert_eq!(read_output(&real), Ok(b"hello".to_vec()));

        let link = root.path().join("link.png");
        std::os::unix::fs::symlink(&real, &link).expect("symlink");
        assert_eq!(read_output(&link), Err("the thumbnail is not a regular file".to_owned()));

        let subdir = root.path().join("folder");
        std::fs::create_dir(&subdir).expect("dir");
        assert_eq!(read_output(&subdir), Err("the thumbnail is not a regular file".to_owned()));

        let huge = root.path().join("huge.png");
        std::fs::File::create(&huge).expect("create").set_len(MOST_OUTPUT_BYTES + 1).expect("sparse len");
        assert!(read_output(&huge).unwrap_err().starts_with("a thumbnail of "));

        assert_eq!(said(&root.path().join("no-errors")), "");
        let err_log = root.path().join("errors.log");
        let long_msg = format!("  {}  \n", "x".repeat(usize::try_from(MOST_LOGGED_BYTES).unwrap() + 128));
        std::fs::write(&err_log, &long_msg).expect("write log");
        let captured = said(&err_log);
        assert!(captured.len() <= usize::try_from(MOST_LOGGED_BYTES).unwrap());
        assert_ne!(captured, "");

        assert!(write_private(Path::new("/"), b"x").is_err());
        let conflict_dir = root.path().join("conflict");
        std::fs::create_dir(&conflict_dir).expect("dir");
        assert!(write_private(&conflict_dir, b"data").is_err());
        let leftovers: Vec<_> = std::fs::read_dir(root.path())
            .expect("list")
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(".conflict."))
            .collect();
        assert!(leftovers.is_empty(), "temporary file cleaned up on rename error");

        let poisoned = Arc::new(Mutex::new(42_u32));
        let poisoned_ref = Arc::clone(&poisoned);
        let _ = std::thread::spawn(move || {
            let mut guard = poisoned_ref.lock().expect("lock");
            *guard = 99;
            panic!("intentional poison");
        })
        .join();
        assert_eq!(*lock(&poisoned), 99);
    }

    fn png_request(dir: &Path, filename: &str) -> (PathBuf, Request, i64) {
        let picture = dir.join(filename);
        let png = thumbnails::failure_png("file:///seed", 0).expect("1x1 png");
        std::fs::write(&picture, &png).expect("write png");
        let uri = glib::filename_to_uri(&picture, None).expect("uri").to_string();
        let mtime = std::fs::metadata(&picture).expect("meta").mtime();
        let request =
            Request { path: picture.clone(), uri, content_type: "image/png".to_owned(), bucket: Bucket::Normal };
        (picture, request, mtime)
    }

    #[test]
    fn make_handles_missing_files_directories_cache_hits_unmatched_mime_and_invalid_png() {
        let root = tempfile::tempdir().expect("tempdir");
        let cache = root.path().join("cache");
        let (_picture, request, mtime) = png_request(root.path(), "sample.png");

        let no_match = Thumbnailing::with(Setup {
            cache_home: cache.clone(),
            thumbnailers: Vec::new(),
            sandbox: Some(bubblewrap()),
            root: root_folders(),
        });

        let missing_req = Request { path: root.path().join("absent.png"), ..request.clone() };
        assert_eq!(outcome(&no_match, &missing_req), None);

        let dir_req = Request { path: root.path().to_path_buf(), ..request.clone() };
        assert_eq!(outcome(&no_match, &dir_req), None);

        // No thumbnailer registered for image/png.
        assert_eq!(outcome(&no_match, &request), None);

        // Pre-existing valid cached thumbnail short-circuits before thumbnailer lookup.
        let cached_path = thumbnails::cache_path(&cache, Bucket::Normal, &request.uri);
        let valid_png = thumbnails::failure_png(&request.uri, mtime).expect("valid png");
        write_private(&cached_path, &valid_png).expect("write cache");
        assert_eq!(outcome(&no_match, &request), Some(cached_path.clone()));
        std::fs::remove_file(&cached_path).expect("remove cache");

        // Thumbnailer writes invalid PNG bytes -> thumbnail_png fails -> records failure PNG.
        let bad_png = Thumbnailing::with(Setup {
            cache_home: cache.clone(),
            thumbnailers: vec![thumbnailer(&["/usr/bin/sh", "-c", "printf bad > \"$2\"", "bad", "%i", "%o"])],
            sandbox: Some(bubblewrap()),
            root: root_folders(),
        });
        assert_eq!(outcome(&bad_png, &request), None);
        let fail_record = thumbnails::fail_path(&cache, &request.uri);
        assert!(thumbnails::is_valid(&std::fs::read(&fail_record).expect("fail record"), &request.uri, mtime));

        // Failure recording error path when cache_home is a regular file rather than a directory.
        let blocked_cache = root.path().join("not-a-dir");
        std::fs::write(&blocked_cache, b"blocker").expect("blocker");
        let unwritable = Thumbnailing::with(Setup {
            cache_home: blocked_cache,
            thumbnailers: Vec::new(),
            sandbox: None,
            root: root_folders(),
        });
        assert!(matches!(
            unwritable.failed(&request, &thumbnailer(&["/usr/bin/true", "%i", "%o"]), mtime, "boom", "stderr"),
            Outcome::None
        ));
    }

    #[test]
    fn run_handles_setup_errors_spawn_failure_no_output_drop_and_timeout() {
        let root = tempfile::tempdir().expect("tempdir");
        let (_picture, request, _mtime) = png_request(root.path(), "run-test.png");
        let sandbox = bubblewrap();
        let wanted_yes: Wanted = Box::new(|| true);
        let runner = Thumbnailing::with(Setup {
            cache_home: root.path().join("cache"),
            thumbnailers: vec![thumbnailer(&["/usr/bin/sh", "-c", "sleep 0.5", "waiter", "%i", "%o"])],
            sandbox: Some(bubblewrap()),
            root: root_folders(),
        });

        // Output folder already exists.
        let run_existing_out = root.path().join("run-out");
        std::fs::create_dir_all(run_existing_out.join(OUTPUT_FOLDER)).expect("dir");
        assert!(matches!(
            runner.run(&sandbox, &thumbnailer(&["/usr/bin/cp", "%i", "%o"]), &request, &run_existing_out, &wanted_yes),
            Ran::Failed(why, _) if why.starts_with("no output folder:")
        ));

        // Exec missing %o causes expand failure.
        let run_bad_exec = root.path().join("run-exec");
        std::fs::create_dir(&run_bad_exec).expect("dir");
        assert!(matches!(
            runner.run(&sandbox, &thumbnailer(&["/usr/bin/true"]), &request, &run_bad_exec, &wanted_yes),
            Ran::Failed(_, _)
        ));

        // Pre-existing errors file causes create_new failure.
        let run_existing_err = root.path().join("run-err");
        std::fs::create_dir(&run_existing_err).expect("dir");
        std::fs::write(run_existing_err.join(ERRORS_FILE), b"").expect("file");
        assert!(matches!(
            runner.run(&sandbox, &thumbnailer(&["/usr/bin/cp", "%i", "%o"]), &request, &run_existing_err, &wanted_yes),
            Ran::Failed(why, _) if why.starts_with("no error file:")
        ));

        // Nonexistent sandbox binary fails to spawn.
        let run_no_bwrap = root.path().join("run-bwrap");
        std::fs::create_dir(&run_no_bwrap).expect("dir");
        let missing_sandbox =
            Sandbox { program: PathBuf::from("/nonexistent-neodesk-bwrap"), filter: sandbox.filter.clone() };
        assert!(matches!(
            runner.run(&missing_sandbox, &thumbnailer(&["/usr/bin/cp", "%i", "%o"]), &request, &run_no_bwrap, &wanted_yes),
            Ran::Failed(why, _) if why.contains("did not start:")
        ));

        // Thumbnailer exits 0 without writing output.
        let run_no_out = root.path().join("run-no-out");
        std::fs::create_dir(&run_no_out).expect("dir");
        let noop = thumbnailer(&["/usr/bin/sh", "-c", "echo silent >&2; exit 0", "noop", "%i", "%o"]);
        assert!(matches!(
            runner.run(&sandbox, &noop, &request, &run_no_out, &wanted_yes),
            Ran::Failed(why, err) if why == "no thumbnail written" && err.contains("silent")
        ));

        // Dropping while running stops the sandboxed child and returns Ran::Dropped / Outcome::Dropped.
        let wanted_no: Wanted = Box::new(|| false);
        assert!(matches!(runner.make(&request, &wanted_no), Outcome::Dropped));

        // Exceeding timeout kills the hanging child and reports stopped-after.
        let run_timeout = root.path().join("run-timeout");
        std::fs::create_dir(&run_timeout).expect("dir");
        let hanger = thumbnailer(&["/usr/bin/sh", "-c", "sleep 0.5", "hang", "%i", "%o"]);
        assert!(matches!(
            runner.run_with_timeout(&sandbox, &hanger, &request, &run_timeout, &wanted_yes, Duration::from_millis(120)),
            Ran::Failed(why, _) if why.starts_with("stopped after ")
        ));
    }

    #[test]
    fn submit_and_worker_loop_handle_sandboxless_dropped_success_and_failure_jobs() {
        use std::sync::atomic::{AtomicBool, AtomicUsize};
        use std::sync::mpsc;

        let root = tempfile::tempdir().expect("tempdir");
        let cache = root.path().join("cache");
        let (_ok_pic, ok_req, _mtime) = png_request(root.path(), "ok.png");
        let (_drop_pic, drop_req, _) = png_request(root.path(), "drop.png");

        // Without a sandbox, submit completes immediately with None.
        let unsandboxed = Thumbnailing::with(Setup {
            cache_home: cache.clone(),
            thumbnailers: Vec::new(),
            sandbox: None,
            root: root_folders(),
        });
        let (tx, rx) = mpsc::channel();
        unsandboxed.submit(
            ok_req.clone(),
            Box::new(|| true),
            Box::new(move |res| {
                let _ = tx.send(res);
            }),
        );
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).expect("done"), None);

        // Single-worker pool exercises wait, pre-run drop, Thumbnail, None, and mid-run Dropped.
        let copying = thumbnailer(&["/usr/bin/cp", "%i", "%o"]);
        let mut slow = thumbnailer(&["/usr/bin/sh", "-c", "sleep 0.5", "slow", "%i", "%o"]);
        slow.mime_types = vec!["image/x-neodesk-slow".to_owned()];
        let pool = Arc::new(Thumbnailing::with(Setup {
            cache_home: cache.clone(),
            thumbnailers: vec![copying, slow],
            sandbox: Some(bubblewrap()),
            root: root_folders(),
        }));
        let worker = Arc::clone(&pool);
        std::thread::spawn(move || worker.work());

        // Job 1: already unwanted before make() runs.
        let skipped_called = Arc::new(AtomicBool::new(false));
        let skipped_flag = Arc::clone(&skipped_called);
        pool.submit(
            ok_req.clone(),
            Box::new(|| false),
            Box::new(move |_| {
                skipped_flag.store(true, Ordering::SeqCst);
            }),
        );

        // Job 2: succeeds and produces a cached thumbnail.
        let (ok_tx, ok_rx) = mpsc::channel();
        pool.submit(
            ok_req.clone(),
            Box::new(|| true),
            Box::new(move |res| {
                let _ = ok_tx.send(res);
            }),
        );
        let made = ok_rx.recv_timeout(Duration::from_secs(10)).expect("ok done").expect("thumbnail");
        assert_eq!(made, thumbnails::cache_path(&cache, Bucket::Normal, &ok_req.uri));

        // Job 3: nonexistent file returns None.
        let missing_req = Request { path: root.path().join("missing.png"), ..ok_req.clone() };
        let (miss_tx, miss_rx) = mpsc::channel();
        pool.submit(
            missing_req.clone(),
            Box::new(|| true),
            Box::new(move |res| {
                let _ = miss_tx.send(res);
            }),
        );
        assert_eq!(miss_rx.recv_timeout(Duration::from_secs(10)).expect("miss done"), None);

        // Job 4: wanted at dispatch (1st call), then dropped mid-run (2nd call) -> Outcome::Dropped.
        let slow_req = Request { content_type: "image/x-neodesk-slow".to_owned(), ..drop_req };
        let drop_done_called = Arc::new(AtomicBool::new(false));
        let drop_done_flag = Arc::clone(&drop_done_called);
        let checks = AtomicUsize::new(0);
        pool.submit(
            slow_req,
            Box::new(move || checks.fetch_add(1, Ordering::SeqCst) == 0),
            Box::new(move |_| {
                drop_done_flag.store(true, Ordering::SeqCst);
            }),
        );

        // Job 5 (sentinel): guarantees Jobs 1-4 finished and all children were reaped before TempDir drops.
        let (sync_tx, sync_rx) = mpsc::channel();
        pool.submit(
            missing_req.clone(),
            Box::new(|| true),
            Box::new(move |res| {
                let _ = sync_tx.send(res);
            }),
        );
        assert_eq!(sync_rx.recv_timeout(Duration::from_secs(10)).expect("sentinel done"), None);
        assert!(!skipped_called.load(Ordering::SeqCst));
        assert!(!drop_done_called.load(Ordering::SeqCst));

        // Shared singleton boots once and cleanly handles a harmless nonexistent request.
        let (shared_tx, shared_rx) = mpsc::channel();
        Thumbnailing::shared().submit(
            missing_req,
            Box::new(|| true),
            Box::new(move |res| {
                let _ = shared_tx.send(res);
            }),
        );
        assert_eq!(shared_rx.recv_timeout(Duration::from_secs(10)).expect("shared done"), None);
    }
}
