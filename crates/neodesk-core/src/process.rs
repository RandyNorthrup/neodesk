// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Running an external program with a fixed argument list (never through a shell), its output captured, within a
//! time limit, as Python's `subprocess.run(argv, capture_output=True, text=True, timeout=…)` did.

use std::fmt;
use std::io::{self, Read};
use std::os::unix::process::ExitStatusExt;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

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

fn read_all(source: Option<impl Read + Send + 'static>) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut source) = source {
            let _ = source.read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    })
}

/// Run `argv` with standard input closed; its output is collected while it runs (a full pipe never stalls it).
///
/// # Errors
/// [`RunError::Spawn`] when it cannot start, [`RunError::TimedOut`] (after killing it) when it runs longer than
/// `timeout`, [`RunError::Wait`] when waiting fails.
pub fn run(argv: &[String], timeout: Duration) -> Result<Output, RunError> {
    let Some((program, arguments)) = argv.split_first() else {
        return Err(RunError::Spawn(io::Error::new(io::ErrorKind::InvalidInput, "empty command")));
    };
    let mut child = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(RunError::Spawn)?;
    let (stdout, stderr) = (read_all(child.stdout.take()), read_all(child.stderr.take()));
    match child.wait_timeout(timeout) {
        Ok(Some(status)) => Ok(Output {
            code: status.code().or_else(|| status.signal().map(|s| -s)).unwrap_or(-1),
            stdout: stdout.join().unwrap_or_default(),
            stderr: stderr.join().unwrap_or_default(),
        }),
        Ok(None) => {
            let _ = child.kill();
            let _ = child.wait(); // collected: never a zombie; the readers end when the pipes close
            Err(RunError::TimedOut)
        }
        Err(err) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(RunError::Wait(err))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
