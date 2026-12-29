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

use std::io::{self, Write as _};
use std::path::Path;
use std::process::{Command, Stdio};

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
}
