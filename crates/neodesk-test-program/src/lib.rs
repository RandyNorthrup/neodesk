// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Programs that a test writes and then runs (a stand-in for `nmcli`, `wl-copy`, ...). For the tests only; nothing of
//! it is packaged.
//!
//! Linux refuses to run a file that any process still has open for writing ("Text file busy"). A test that writes the
//! file itself has closed it before it runs it, but `cargo test` runs the tests as threads of one process: when another
//! test starts a program at that moment, its child has a copy of every open file until it becomes that program, and so
//! it holds the half-written script open a little longer. [`write_program`] lets a process of its own write the file, so
//! that the tests' process never has it open.
//!
//! [`Background`] ends the processes that a program leaves running, when a test is about just that: nothing that a test
//! started may outlive the run (`tests/sandbox.py` checks it).

use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Write `text` to `path` as a program that can be run at once, whatever the other threads of this process do.
///
/// # Errors
/// If the file could not be written.
pub fn write_program(path: &Path, text: &str) -> io::Result<()> {
    let mut writer = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "write-program"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()?;
    let sent = writer.stdin.take().map_or(Ok(()), |mut input| input.write_all(text.as_bytes())); // and closed: cat ends
    let ended = writer.wait()?;
    if !ended.success() {
        return Err(io::Error::other(format!("{} was not written: {ended}", path.display())));
    }
    sent
}

/// How long an ended process may take to be gone.
const GONE: Duration = Duration::from_secs(10);

/// The processes that a test's shell scripts leave in the background on purpose. Dropping it ends them, however the
/// test ends.
#[derive(Debug)]
pub struct Background {
    /// Their process ids, one a line, written by the scripts.
    ids: PathBuf,
}

impl Background {
    /// Keep the list of processes in `folder`.
    #[must_use]
    pub fn new(folder: &Path) -> Self {
        Self { ids: folder.join("background-processes") }
    }

    /// Shell text that starts the simple command `command` in the background and leaves it running.
    #[must_use]
    pub fn leave(&self, command: &str) -> String {
        format!("{command} & echo $! >> '{}'", self.ids.display())
    }
}

impl Drop for Background {
    fn drop(&mut self) {
        let ids = std::fs::read_to_string(&self.ids).unwrap_or_default(); // none was started
        let ids: Vec<&str> = ids.split_whitespace().collect();
        if ids.is_empty() {
            return;
        }
        // One that ended by itself is an error for `kill`, which goes on with the others.
        let _ = Command::new("/bin/sh").args(["-c", "kill \"$@\" 2> /dev/null", "kill"]).args(&ids).status();
        let start = Instant::now();
        while ids.iter().any(|id| is_running(id)) && start.elapsed() < GONE {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Whether the process `id` is there and has not ended (one that ended is listed until its parent collects it).
fn is_running(id: &str) -> bool {
    std::fs::read_to_string(format!("/proc/{id}/stat"))
        .is_ok_and(|stat| !stat.rsplit(") ").next().is_some_and(|rest| rest.starts_with('Z')))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn a_program_runs_at_once_while_other_threads_start_programs() {
        const PROGRAMS: usize = 300;
        const STARTERS: usize = 4;
        let folder = tempfile::tempdir().unwrap();
        let done = AtomicBool::new(false);
        let refused = std::thread::scope(|threads| {
            for _ in 0..STARTERS {
                threads.spawn(|| {
                    while !done.load(Ordering::Relaxed) {
                        assert!(Command::new("/bin/true").status().unwrap().success());
                    }
                });
            }
            let refused: Vec<String> = (0..PROGRAMS)
                .filter_map(|i| {
                    let path = folder.path().join(format!("program-{i}"));
                    write_program(&path, "#!/bin/sh\nexit 0\n").unwrap();
                    Command::new(&path).status().err().map(|err| err.to_string())
                })
                .collect();
            done.store(true, Ordering::Relaxed);
            refused
        });
        assert_eq!(refused, Vec::<String>::new());
    }

    #[test]
    fn it_holds_the_text_and_replaces_what_was_there() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("it's a \"program\"");
        write_program(&path, "#!/bin/sh\nexit 1\n# longer than what comes next\n").unwrap();
        write_program(&path, "#!/bin/sh\nexit 3\n").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "#!/bin/sh\nexit 3\n");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o755);
        assert_eq!(Command::new(&path).status().unwrap().code(), Some(3));
    }

    #[test]
    fn a_folder_that_is_not_there_is_reported() {
        let refused = write_program(Path::new("/nonexistent-neodesk/program"), "#!/bin/sh\n").unwrap_err();
        assert!(refused.to_string().starts_with("/nonexistent-neodesk/program was not written: "), "{refused}");
    }

    #[test]
    fn what_a_script_leaves_running_ends_with_the_test() {
        let folder = tempfile::tempdir().unwrap();
        let background = Background::new(folder.path());
        for command in ["sleep 20", "timeout 20 yes > /dev/null"] {
            assert!(Command::new("/bin/sh").args(["-c", &background.leave(command)]).status().unwrap().success());
        }
        let ids = std::fs::read_to_string(folder.path().join("background-processes")).unwrap();
        let ids: Vec<&str> = ids.lines().collect();
        assert!(ids.len() == 2 && ids.iter().all(|id| is_running(id)), "{ids:?}");
        drop(background);
        assert!(!ids.iter().any(|id| is_running(id)), "{ids:?}");
        drop(Background::new(&folder.path().join("nothing was started")));
    }
}
