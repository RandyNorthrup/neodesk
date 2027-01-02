// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Running an external program with a fixed argument list (never through a shell), its output captured, within a
//! time limit, as Python's `subprocess.run(argv, capture_output=True, text=True, timeout=…)` did. Unlike there, a
//! program that leaves another one in the background, as `wl-copy` does, never holds the caller.

use std::fmt;
use std::io::{self, PipeReader, Read, Write as _};
use std::os::fd::AsFd;
use std::os::unix::process::ExitStatusExt;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::Duration;

use nix::errno::Errno;
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use wait_timeout::ChildExt;

use crate::pyrepr;

/// What a finished program left.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    /// Its exit status (`-signal` when a signal ended it, as Python reports it).
    pub code: i32,
    /// Everything it wrote to standard output.
    pub stdout: String,
    /// Everything it wrote to standard error.
    pub stderr: String,
}

/// The program did not finish.
#[derive(Debug)]
pub enum RunError {
    /// It could not be started (not installed: [`io::ErrorKind::NotFound`]).
    Spawn(io::Error),
    /// It ran past the time limit and was killed.
    TimedOut,
    /// Waiting for it failed.
    Wait(io::Error),
}

impl RunError {
    /// The message Python's exception carried (`[Errno 2] No such file or directory: 'hyprctl'`,
    /// `Command '['hyprctl', 'reload']' timed out after 3 seconds`).
    #[must_use]
    pub fn python_message(&self, argv: &[String], timeout: Duration) -> String {
        match self {
            Self::Spawn(err) | Self::Wait(err) => python_os_error(err, argv.first().map_or("", String::as_str)),
            Self::TimedOut => format!(
                "Command '{}' timed out after {} seconds",
                pyrepr::string_list(argv),
                pyrepr::format_g(timeout.as_secs_f64())
            ),
        }
    }
}

impl fmt::Display for RunError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Spawn(err) => write!(f, "could not start: {err}"),
            Self::TimedOut => f.write_str("timed out"),
            Self::Wait(err) => write!(f, "could not wait: {err}"),
        }
    }
}

impl std::error::Error for RunError {}

/// An `OSError` as Python prints it: `[Errno 2] No such file or directory: 'name'`.
#[must_use]
pub fn python_os_error(err: &io::Error, filename: &str) -> String {
    let text = err.to_string();
    match err.raw_os_error() {
        Some(code) => {
            let reason = text.strip_suffix(&format!(" (os error {code})")).unwrap_or(&text);
            format!("[Errno {code}] {reason}: {}", pyrepr::string(filename))
        }
        None => text,
    }
}

/// The most that a pipe of an ordinary user holds (`/proc/sys/fs/pipe-max-size`).
const PIPE_MAX_SIZE: usize = 1 << 20;

/// Collect everything that comes through `source`; once `ended` is closed, only what is in the pipe at that moment. (A
/// program left in the background keeps the pipe open for as long as it runs.)
fn read_all(source: Option<impl Read + AsFd + Send + 'static>, ended: PipeReader) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut source) = source {
            let mut chunk = [0; 8192];
            let mut over = false;
            let mut left = PIPE_MAX_SIZE;
            while left > 0 {
                let mut pipes = [source.as_fd(), ended.as_fd()].map(|fd| PollFd::new(fd, PollFlags::POLLIN));
                match poll(&mut pipes, PollTimeout::NONE) {
                    Err(Errno::EINTR) => continue,
                    Err(_) => break,
                    Ok(_) => {}
                }
                let [readable, finished] = pipes.map(|pipe| pipe.any().unwrap_or(true));
                if !readable {
                    // Looked at again after the end is known: the program may have written since.
                    if over {
                        break;
                    }
                    over = finished;
                    continue;
                }
                match source.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(count) => {
                        bytes.extend_from_slice(&chunk[..count]);
                        if over || finished {
                            left = left.saturating_sub(count);
                        }
                    }
                    Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// A command for `argv`.
fn command(argv: &[String]) -> Result<Command, RunError> {
    let Some((program, arguments)) = argv.split_first() else {
        return Err(RunError::Spawn(io::Error::new(io::ErrorKind::InvalidInput, "empty command")));
    };
    let mut command = Command::new(program);
    command.args(arguments);
    Ok(command)
}

/// Wait for `child`, killed when it runs longer than `timeout`: its exit status (`-signal` when a signal ended it).
fn wait_for(child: &mut Child, timeout: Duration) -> Result<i32, RunError> {
    let unfinished = match child.wait_timeout(timeout) {
        Ok(Some(status)) => return Ok(status.code().or_else(|| status.signal().map(|s| -s)).unwrap_or(-1)),
        Ok(None) => RunError::TimedOut,
        Err(err) => RunError::Wait(err),
    };
    let _ = child.kill();
    let _ = child.wait(); // collected: never a zombie
    Err(unfinished)
}

/// Run `argv` with standard input closed; its output is collected while it runs (a full pipe never stalls it). What a
/// program it leaves in the background writes later is not waited for.
///
/// # Errors
/// [`RunError::Spawn`] when it cannot start, [`RunError::TimedOut`] (after killing it) when it runs longer than
/// `timeout`, [`RunError::Wait`] when waiting fails.
pub fn run(argv: &[String], timeout: Duration) -> Result<Output, RunError> {
    let mut command = command(argv)?;
    let (ended, running) = io::pipe().map_err(RunError::Spawn)?;
    let ended_too = ended.try_clone().map_err(RunError::Spawn)?;
    let mut child =
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(RunError::Spawn)?;
    let (stdout, stderr) = (read_all(child.stdout.take(), ended), read_all(child.stderr.take(), ended_too));
    let code = wait_for(&mut child, timeout);
    drop(running); // the readers take what is left and end
    Ok(Output { code: code?, stdout: stdout.join().unwrap_or_default(), stderr: stderr.join().unwrap_or_default() })
}

/// Run `argv` with `input` as its standard input and its output thrown away: its exit status (`-signal` when a signal
/// ended it).
///
/// # Errors
/// As [`run`].
pub fn feed(argv: &[String], input: &[u8], timeout: Duration) -> Result<i32, RunError> {
    let mut child = command(argv)?
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(RunError::Spawn)?;
    if let Some(mut stdin) = child.stdin.take() {
        // On its own thread: a program that does not read must not hold the caller longer than `timeout`.
        let input = input.to_vec();
        thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    wait_for(&mut child, timeout)
}

/// What a program said on its error output, for the person who asked for it: NeoDesk's own programs begin each line with
/// their name, and nobody outside needs to know which of them did the work.
#[must_use]
pub fn said(output: &[u8]) -> String {
    let text = String::from_utf8_lossy(output);
    text.trim().lines().map(without_program_name).collect::<Vec<_>>().join("\n")
}

/// `line` without `neodesk: ` or `neodesk-something: ` at its start.
fn without_program_name(line: &str) -> &str {
    line.split_once(": ")
        .filter(|(program, _)| {
            program.strip_prefix("neodesk").is_some_and(|rest| {
                rest.is_empty()
                    || (rest.starts_with('-') && rest.chars().all(|c| c == '-' || c.is_ascii_alphanumeric()))
            })
        })
        .map_or(line, |(_, message)| message)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use neodesk_test_program::Background;

    use super::*;

    #[test]
    fn a_reason_is_told_without_the_name_of_our_program() {
        for (output, told) in [
            ("neodesk-compat: Close IrfanView to update it.\n", "Close IrfanView to update it."),
            ("neodesk: no such account\n", "no such account"),
            ("neodesk-helper: warning: one\nneodesk-helper: failed: two\n", "warning: one\nfailed: two"),
            ("error: failed to commit transaction: conflict\n", "error: failed to commit transaction: conflict"),
            ("neodesktop: another program", "neodesktop: another program"),
            ("neodesk says: nothing", "neodesk says: nothing"),
            (" \n", ""),
        ] {
            assert_eq!(said(output.as_bytes()), told, "{output:?}");
        }
    }

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn output_and_status_are_captured() {
        let out = run(&argv(&["sh", "-c", "echo out; echo err >&2; exit 3"]), Duration::from_secs(10))
            .unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(out, Output { code: 3, stdout: "out\n".to_owned(), stderr: "err\n".to_owned() });
    }

    #[test]
    fn long_output_is_whole() {
        let out =
            run(&argv(&["sh", "-c", "head -c 3000000 /dev/zero | tr '\\0' x; echo end >&2"]), Duration::from_secs(20))
                .unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!((out.stdout.len(), out.stderr.as_str()), (3_000_000, "end\n"));
    }

    #[test]
    fn a_program_left_in_the_background_does_not_hold_the_caller() {
        // Quiet or writing without end, it keeps both pipes for longer than the test waits.
        let folder = tempfile::tempdir().unwrap();
        let background = Background::new(folder.path());
        for left in ["sleep 20", "timeout 20 yes"] {
            let start = Instant::now();
            let script = format!("echo out; echo err >&2; {}", background.leave(left));
            let out =
                run(&argv(&["sh", "-c", &script]), Duration::from_secs(10)).unwrap_or_else(|e| unreachable!("{e}"));
            assert!(start.elapsed() < Duration::from_secs(5), "{left}: {:?}", start.elapsed());
            assert!(out.code == 0 && out.stdout.starts_with("out\n") && out.stderr == "err\n", "{left}");
        }
    }

    #[test]
    fn what_was_written_just_before_the_end_is_never_lost() {
        let folder = tempfile::tempdir().unwrap();
        for i in 0..300 {
            let background = Background::new(&folder.path().join(i.to_string()));
            std::fs::create_dir(folder.path().join(i.to_string())).unwrap();
            let script = format!("{}; printf last", background.leave("sleep 20 >&2"));
            let out =
                run(&argv(&["sh", "-c", &script]), Duration::from_secs(10)).unwrap_or_else(|e| unreachable!("{e}"));
            assert_eq!(out.stdout, "last");
        }
    }

    #[test]
    fn input_is_given_whole_and_the_status_is_returned() {
        let dir = tempfile::tempdir().unwrap();
        let copy = dir.path().join("copy");
        let text = "it's -- \"text\"\n".repeat(20_000); // more than a pipe holds
        let to_file = argv(&["sh", "-c", "cat > \"$1\"; exit 4", "sh", &copy.to_string_lossy()]);
        assert!(matches!(feed(&to_file, text.as_bytes(), Duration::from_secs(10)), Ok(4)));
        assert_eq!(std::fs::read_to_string(&copy).unwrap(), text);
        // A program that reads nothing is still ended in time, one that goes to the background is not waited for.
        let start = Instant::now();
        let deaf = argv(&["sleep", "20"]);
        assert!(matches!(feed(&deaf, text.as_bytes(), Duration::from_millis(100)), Err(RunError::TimedOut)));
        let background = Background::new(dir.path());
        let leaves = argv(&["sh", "-c", &background.leave("sleep 20")]);
        assert!(matches!(feed(&leaves, b"x", Duration::from_secs(10)), Ok(0)));
        assert!(start.elapsed() < Duration::from_secs(5), "{:?}", start.elapsed());
        assert!(matches!(feed(&[], b"", Duration::from_secs(1)), Err(RunError::Spawn(_))));
    }

    #[test]
    fn a_signal_is_a_negative_status() {
        let out =
            run(&argv(&["sh", "-c", "kill -TERM $$"]), Duration::from_secs(10)).unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(out.code, -15);
    }

    #[test]
    fn a_missing_program_and_a_timeout_are_errors_with_pythons_wording() {
        let missing = argv(&["/nonexistent/hyprctl", "version"]);
        let err = run(&missing, Duration::from_secs(3)).err();
        assert!(matches!(&err, Some(RunError::Spawn(e)) if e.kind() == io::ErrorKind::NotFound));
        assert_eq!(
            err.map(|e| e.python_message(&missing, Duration::from_secs(3))),
            Some("[Errno 2] No such file or directory: '/nonexistent/hyprctl'".to_owned())
        );
        let slow = argv(&["sleep", "5"]);
        let err = run(&slow, Duration::from_millis(100)).err();
        assert!(matches!(err, Some(RunError::TimedOut)));
        assert_eq!(
            RunError::TimedOut.python_message(&argv(&["hyprctl", "reload"]), Duration::from_secs(3)),
            "Command '['hyprctl', 'reload']' timed out after 3 seconds"
        );
    }
}
