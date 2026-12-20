// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-indexer`: runs, queries or rebuilds the file index, as `neodesk indexer ACTION [WORDS]` does (the
//! `neodesk` command starts this program for it), with the same output, messages and exit codes.

use std::io::{self, Write};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use neodesk_core::ipc::{self, IpcError, Request};
use neodesk_core::paths::{self, XdgDirs};
use neodesk_core::pyrepr;
use neodesk_indexer::{service, store};

const EXIT_OK: u8 = 0;
const EXIT_FAILED: u8 = 1;
const EXIT_USAGE: u8 = 2;
const EXIT_NOT_RUNNING: u8 = 3;
const USAGE: &str = "usage: neodesk-indexer {serve,status,rebuild,search} [words ...]";
const NOT_RUNNING: &str = "the indexer is not running (systemctl --user start neodesk-indexer)";

fn say(text: &str) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{text}");
}

fn complain(prefix: &str, text: &str) {
    let mut err = io::stderr().lock();
    let _ = writeln!(err, "{prefix}: {text}");
}

/// `neodesk indexer search WORDS`: the best matches, read straight from the index.
fn search(dirs: &XdgDirs, words: &[String]) -> u8 {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
    match store::search(&dirs.cache_dir().join(store::DB_NAME), &words.join(" "), store::DEFAULT_LIMIT, now) {
        Err(err) => {
            complain("neodesk", &err.to_string());
            EXIT_NOT_RUNNING
        }
        Ok(hits) => {
            for hit in hits {
                say(&format!("{:6.1}  {}  {}", hit.score, if hit.is_dir { "dir " } else { "file" }, hit.path));
            }
            EXIT_OK
        }
    }
}

/// `neodesk indexer status|rebuild`: ask the running service.
fn ask(dirs: &XdgDirs, action: &str) -> u8 {
    let socket = match dirs.socket(service::SOCKET_NAME) {
        Ok(socket) => socket,
        Err(err) => {
            complain("neodesk", &err.to_string());
            return EXIT_FAILED;
        }
    };
    match ipc::call(&socket, &Request::new(action), ipc::DEFAULT_TIMEOUT) {
        Ok(result) => {
            say(&pyrepr::printed(&result));
            EXIT_OK
        }
        Err(IpcError::Io(_)) => {
            complain("neodesk", NOT_RUNNING);
            EXIT_NOT_RUNNING
        }
        Err(err) => {
            complain("neodesk", &err.to_string());
            EXIT_FAILED
        }
    }
}

fn run(args: &[String]) -> u8 {
    let Some((action, words)) = args.split_first() else {
        complain("neodesk-indexer", USAGE);
        return EXIT_USAGE;
    };
    let dirs = match paths::resolve() {
        Ok(dirs) => dirs,
        Err(err) => {
            complain("neodesk", &err.to_string());
            return EXIT_FAILED;
        }
    };
    match action.as_str() {
        "serve" => match service::serve(&dirs) {
            Ok(()) => EXIT_OK,
            Err(err) => {
                complain(service::LOG_PREFIX, &err);
                EXIT_FAILED
            }
        },
        "search" => search(&dirs, words),
        "status" | "rebuild" => ask(&dirs, action),
        _ => {
            complain("neodesk-indexer", USAGE);
            EXIT_USAGE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    ExitCode::from(run(&args))
}

#[cfg(test)]
mod tests {
    #[test]
    fn scores_print_as_python_formats_them() {
        assert_eq!(format!("{:6.1}", 46.666_666_666_666_664), "  46.7");
        assert_eq!(format!("{:6.1}", -4.0), "  -4.0");
        assert_eq!(format!("{:6.1}", 22.25), "  22.2", "an exact tie goes to the even digit, as in Python");
        assert_eq!(format!("{:6.1}", 108.0), " 108.0");
    }
}
