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
//! (it is said once): a thumbnailer is never run unsandboxed. gnome-desktop also gives the sandbox a seccomp filter;
//! here the network is closed by the sandbox's own network namespace instead.
//!
//! The work is done by two threads (Files lets eight thumbnails be made at once, `ShellViewModel`'s
//! `loadThumbnailSemaphore`; this machine class has two cores, and the window must stay responsive), in the order
//! asked; a request is dropped when its item is no longer shown, and a running thumbnailer is stopped then. A file
//! that could not be thumbnailed is recorded as failed ([`crate::thumbnails::failure_png`]) and not tried again
//! until it changes.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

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
    ROOT_FOLDERS
        .iter()
        .filter_map(|name| {
            let path = Path::new("/").join(name);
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

/// bubblewrap's arguments to run `command` on `input` (seen at `inside`), writing into `output_folder`.
#[must_use]
pub fn sandbox_args(
    root: &[(String, RootFolder)],
    input: &Path,
    inside: &str,
    output_folder: &Path,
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

/// What the workers need, found once.
struct Setup {
    cache_home: PathBuf,
    thumbnailers: Vec<Thumbnailer>,
    sandbox: Option<PathBuf>,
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
        let thumbnailers = thumbnailers::load(&folders, installed, |path, err| {
            glib::g_message!(LOG_DOMAIN, "{}: {err}", path.display());
        });
        let missing = std::env::var_os(MISSING_SANDBOX_VARIABLE);
        let sandbox = sandbox_program(missing.as_deref(), Path::exists);
        if sandbox.is_none() {
            glib::g_warning!(
                LOG_DOMAIN,
                "{BWRAP} is missing: no thumbnails are made (thumbnailers run only sandboxed)"
            );
        }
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
    fn run(&self, sandbox: &Path, thumbnailer: &Thumbnailer, request: &Request, run: &Path, wanted: &Wanted) -> Ran {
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
        let child = Command::new(sandbox)
            .args(sandbox_args(&self.setup.root, &request.path, &inside, &output_folder, &command))
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(errors)
            .spawn();
        let mut child = match child {
            Ok(child) => child,
            Err(err) => return Ran::Failed(format!("{} did not start: {err}", sandbox.display()), String::new()),
        };
        let started = Instant::now();
        let status: std::io::Result<ExitStatus> = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Ok(status),
                Ok(None) => {}
                Err(err) => break Err(err),
            }
            let late = started.elapsed() > TIMEOUT;
            if late || !wanted() {
                // bubblewrap takes everything in the sandbox with it (--die-with-parent)
                let _ = child.kill(); // it may have ended just now
                let _ = child.wait();
                if !late {
                    return Ran::Dropped;
                }
                return Ran::Failed(format!("stopped after {} s", TIMEOUT.as_secs()), said(&errors_path));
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
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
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
        let setup = |exec: &[&str], sandbox: Option<PathBuf>| Setup {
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
        let made = outcome(&Thumbnailing::with(setup(copying, Some(BWRAP.into()))), &request).expect("made");
        assert_eq!(made, thumbnails::cache_path(&cache, Bucket::Normal, &uri));
        assert!(thumbnails::is_valid(&std::fs::read(&made).expect("read"), &uri, mtime));
        std::fs::remove_file(&made).expect("removed");

        // a failure is recorded, and not tried again while the file is as it was
        assert_eq!(outcome(&Thumbnailing::with(setup(failing, Some(BWRAP.into()))), &request), None);
        let record = thumbnails::fail_path(&cache, &uri);
        assert!(thumbnails::is_valid(&std::fs::read(&record).expect("a record"), &uri, mtime));
        let copying_now = Thumbnailing::with(setup(copying, Some(BWRAP.into())));
        assert_eq!(outcome(&copying_now, &request), None, "not tried again");
        // once the file has changed, it is
        let later = std::time::SystemTime::now() + Duration::from_secs(10);
        std::fs::File::options().write(true).open(&picture).expect("opened").set_modified(later).expect("touched");
        assert_eq!(outcome(&copying_now, &request), Some(made));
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
}
