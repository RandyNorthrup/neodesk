//! The hand-over: the surfaces that are not native yet keep running in the Python implementation, behind this
//! process.
//!
//! Settings, the key OSD, the power menu and the window switcher stay Python until their wave of the native
//! rewrite. This process serves the warm socket alone (the native command and every test talk only to it) and hands
//! those requests to one Python helper process it starts and supervises (`python3 -m neodesk.handover`):
//!
//! - It creates the helper's socket itself (`neodesk-handover.sock`, 0600) and passes the listening socket in as
//!   the helper's standard input, so nothing can race for it: a request handed over before the helper is ready
//!   waits in the socket's queue and is answered once it is.
//! - Requests go to the helper one at a time, in the order they came, on a worker thread: the dock and the
//!   launcher keep answering while Settings opens.
//! - A theme request restyles this process's surfaces, then the helper's; `stats` joins both processes' figures.
//! - The helper dies with this process (`PR_SET_PDEATHSIG`, and systemd stops the whole service), and is started
//!   again if it ends on its own, waiting longer each time it fails quickly.
//! - It is started once this process's own start-up work is done ([`Handover::launch`]), or at once for a request
//!   it must answer: started with this process, its Python start (about a second of a core) took the processor from
//!   this process's start-up on the owner's two cores, while keys came in.

use std::cell::{Cell, RefCell};
use std::ffi::OsStr;
use std::io::Write;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use neodesk_core::ipc::{self, IpcError, Listening, Request};
use neodesk_core::paths::XdgDirs;
use serde_json::{Map, Value};

/// The helper's socket name.
pub const SOCKET_NAME: &str = "handover";
/// The requests the helper answers.
pub const HANDED_OVER: [&str; 1] = ["settings"];
/// The interpreter the Python implementation runs with.
pub const PYTHON: &str = "/usr/bin/python3";
/// The helper's module.
pub const MODULE: &str = "neodesk.handover";
/// Opening a surface may read app lists first: the helper gets as long as the command gives the host.
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// The helper's figures are asked for with the command's own default timeout.
pub const STATS_TIMEOUT: Duration = Duration::from_secs(1);
const RESTART_FIRST: Duration = Duration::from_secs(1);
const RESTART_MOST: Duration = Duration::from_secs(60);
/// A helper that ran this long before ending is restarted at once (it was not failing at start-up).
const RAN_WELL: Duration = Duration::from_secs(60);

/// What the worker thread does, in order.
enum Job {
    /// Hand the request to the helper and its answer to the client.
    Forward(UnixStream, Request),
    /// The theme was applied here (`reply`); apply it in the helper too, then answer.
    Theme(UnixStream, Request, Vec<u8>),
    /// Join the helper's figures to these (if it was started) and answer.
    Stats(UnixStream, Map<String, Value>, bool),
}

fn send(mut client: UnixStream, reply: &[u8]) {
    let _ = client.write_all(reply); // the client gave up waiting: nothing else to tell it
}

fn not_running(cmd: &str) -> Vec<u8> {
    ipc::reply_error(&format!("{cmd}: the Python part of NeoDesk is not running (it is restarted by itself)"))
}

fn forward(socket: &std::path::Path, request: &Request) -> Vec<u8> {
    match ipc::call(socket, request, REQUEST_TIMEOUT) {
        Ok(result) => ipc::reply_ok(&result).unwrap_or_else(|err| ipc::reply_error(&err.to_string())),
        Err(IpcError::Remote(message) | IpcError::Protocol(message)) => ipc::reply_error(&message),
        Err(IpcError::Io(_)) => not_running(&request.cmd),
    }
}

fn work(socket: &std::path::Path, jobs: &mpsc::Receiver<Job>) {
    for job in jobs {
        match job {
            Job::Forward(client, request) => send(client, &forward(socket, &request)),
            Job::Theme(client, request, reply) => {
                if let Err(err) = ipc::call(socket, &request, REQUEST_TIMEOUT) {
                    glib::g_warning!("neodesk-shell", "the Python part of NeoDesk kept its theme: {err}");
                }
                send(client, &reply);
            }
            Job::Stats(client, own, started) => {
                let theirs = started.then(|| ipc::call(socket, &Request::new("stats"), STATS_TIMEOUT).ok()).flatten();
                let latency = crate::latency::merged(own, theirs.as_ref().and_then(|t| t.get("latency")));
                let mut result = Map::new();
                result.insert("latency".to_owned(), Value::Object(latency));
                send(client, &ipc::reply_ok(&Value::Object(result)).unwrap_or_default());
            }
        }
    }
}

struct Supervisor {
    listening: Listening,
    process: RefCell<Option<gio::Subprocess>>,
    launched: Cell<bool>,
    stopping: Cell<bool>,
    delay: Cell<Duration>,
}

/// The Python helper and the worker that talks to it.
pub struct Handover {
    jobs: mpsc::Sender<Job>,
    supervisor: Rc<Supervisor>,
}

impl Handover {
    /// Create the helper's socket and start the worker; the helper starts with [`Handover::launch`] (or its
    /// first request).
    ///
    /// # Errors
    /// The socket cannot be created (another desktop process serves it), or the worker cannot start.
    pub fn start(dirs: &XdgDirs) -> std::io::Result<Self> {
        let path = dirs.socket(SOCKET_NAME).map_err(|err| std::io::Error::other(err.to_string()))?;
        let listening = Listening::at(&path)?;
        let (jobs, received) = mpsc::channel();
        std::thread::Builder::new().name("neodesk-handover".to_owned()).spawn(move || work(&path, &received))?;
        let supervisor = Rc::new(Supervisor {
            listening,
            process: RefCell::new(None),
            launched: Cell::new(false),
            stopping: Cell::new(false),
            delay: Cell::new(RESTART_FIRST),
        });
        Ok(Self { jobs, supervisor })
    }

    /// Start the helper, unless it was started already. A request handed over before it is ready waits in its
    /// socket's queue.
    pub fn launch(&self) {
        if !self.supervisor.launched.replace(true) {
            launch(&self.supervisor);
        }
    }

    /// Start the helper once this process's start-up work is done ([`crate::ui::warmup::after_all`]).
    pub fn launch_after_start_up(&self) {
        let weak = Rc::downgrade(&self.supervisor);
        crate::ui::warmup::after_all(move || {
            if let Some(supervisor) = weak.upgrade()
                && !supervisor.launched.replace(true)
            {
                launch(&supervisor);
            }
        });
    }

    /// Whether `cmd` is one of the requests the helper answers.
    #[must_use]
    pub fn hands_over(cmd: &str) -> bool {
        HANDED_OVER.contains(&cmd)
    }

    /// Hand `request` to the helper; its answer goes to `client`.
    pub fn forward(&self, client: UnixStream, request: Request) {
        self.launch();
        self.queue(Job::Forward(client, request));
    }

    /// The theme `request` was applied here with `reply`: apply it in the helper, then answer `client`.
    pub fn theme(&self, client: UnixStream, request: Request, reply: Vec<u8>) {
        self.launch();
        self.queue(Job::Theme(client, request, reply));
    }

    /// Answer `stats` with these figures and the helper's.
    pub fn stats(&self, client: UnixStream, own: Map<String, Value>) {
        self.queue(Job::Stats(client, own, self.supervisor.launched.get()));
    }

    fn queue(&self, job: Job) {
        if let Err(mpsc::SendError(job)) = self.jobs.send(job) {
            let (client, cmd) = match job {
                Job::Forward(client, request) | Job::Theme(client, request, _) => (client, request.cmd),
                Job::Stats(client, _, _) => (client, "stats".to_owned()),
            };
            send(client, &not_running(&cmd));
        }
    }

    /// Stop the helper (this process is ending).
    pub fn stop(&self) {
        self.supervisor.stopping.set(true);
        if let Some(process) = self.supervisor.process.take() {
            process.send_signal(nix::sys::signal::Signal::SIGTERM as i32);
        }
    }
}

impl Drop for Handover {
    fn drop(&mut self) {
        self.stop();
    }
}

fn launch(supervisor: &Rc<Supervisor>) {
    let started = Instant::now();
    let spawned = (|| -> Result<gio::Subprocess, glib::Error> {
        let socket: OwnedFd = supervisor.listening.listener.try_clone().map(OwnedFd::from).map_err(|err| {
            glib::Error::new(gio::IOErrorEnum::Failed, &format!("cannot hand the socket over: {err}"))
        })?;
        let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::NONE);
        launcher.take_stdin_fd(Some(socket));
        launcher.set_child_setup(|| {
            // The helper goes with this process, even if it is killed outright.
            let _ = nix::sys::prctl::set_pdeathsig(nix::sys::signal::Signal::SIGTERM);
        });
        launcher.spawn(&[OsStr::new(PYTHON), OsStr::new("-m"), OsStr::new(MODULE)])
    })();
    let process = match spawned {
        Ok(process) => process,
        Err(err) => {
            glib::g_critical!("neodesk-shell", "cannot start the Python part of NeoDesk: {err}");
            restart_later(supervisor, started);
            return;
        }
    };
    let weak = Rc::downgrade(supervisor);
    process.wait_async(gio::Cancellable::NONE, move |_| {
        let Some(supervisor) = weak.upgrade() else { return };
        supervisor.process.take();
        if supervisor.stopping.get() {
            return;
        }
        glib::g_warning!("neodesk-shell", "the Python part of NeoDesk ended; starting it again");
        restart_later(&supervisor, started);
    });
    supervisor.process.replace(Some(process));
}

fn restart_later(supervisor: &Rc<Supervisor>, started: Instant) {
    let delay = if started.elapsed() >= RAN_WELL { RESTART_FIRST } else { supervisor.delay.get() };
    supervisor.delay.set((delay * 2).min(RESTART_MOST));
    let weak = Rc::downgrade(supervisor);
    glib::timeout_add_local_once(delay, move || {
        if let Some(supervisor) = weak.upgrade()
            && !supervisor.stopping.get()
        {
            launch(&supervisor);
        }
    });
}
