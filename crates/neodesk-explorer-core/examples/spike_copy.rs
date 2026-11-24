// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Phase 0 spike: copying a tree with GIO's per-file copy driven by our own walk, with progress and cancel
//! (reports/files-spike-copy.md). Run by `tests/spikes/explorer_file_ops.py`, which makes the trees and reads the
//! results; each command writes its measurements as JSON to the file named last.
//!
//! ```text
//! spike_copy tree SRC SMALL_COUNT SMALL_BYTES LARGE_COUNT LARGE_BYTES OUT
//! spike_copy copy SRC DST METADATA(0|1) OUT
//! spike_copy cancel SRC_FILE DST AFTER_MS OUT
//! spike_copy clash DIR OUT
//! spike_copy chunked SRC_FILE DST CHUNK_MIB AFTER_MS(0: no cancel) OUT
//! ```
//!
//! `chunked` is the alternative to GIO's whole-file copy: `std::io::copy` of a `Take<&File>` is
//! `copy_file_range` limited to one chunk, so the kernel still copies (and reflinks where it can), and progress and
//! cancel are checked between chunks; a cancelled copy removes the partial file.

use std::cell::RefCell;
use std::error::Error;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use gio::prelude::*;
use gio::{Cancellable, FileCopyFlags, FileQueryInfoFlags, FileType};
use serde_json::{Value, json};

type Outcome = Result<(), Box<dyn Error>>;

const SMALL_PER_FOLDER: usize = 250; // small files are spread over folders, as real trees are
const CHUNK: usize = 1 << 20;
const MS: f64 = 1000.0;

fn write(out: &Path, value: &Value) -> Outcome {
    std::fs::write(out, serde_json::to_string_pretty(value)? + "\n")?;
    Ok(())
}

fn make_tree(root: &Path, small: usize, small_bytes: usize, large: usize, large_bytes: usize) -> Outcome {
    std::fs::create_dir_all(root)?;
    let filler: Vec<u8> = (0..CHUNK).map(|i| u8::try_from(i % 251).unwrap_or_default()).collect();
    for i in 0..small {
        let folder = root.join(format!("folder-{:03}", i / SMALL_PER_FOLDER));
        std::fs::create_dir_all(&folder)?;
        std::fs::write(folder.join(format!("file-{i:05}.txt")), &filler[..small_bytes.min(CHUNK)])?;
    }
    for i in 0..large {
        let mut data = Vec::with_capacity(large_bytes);
        while data.len() < large_bytes {
            data.extend_from_slice(&filler[..CHUNK.min(large_bytes - data.len())]);
        }
        std::fs::write(root.join(format!("large-{i}.bin")), data)?;
    }
    Ok(())
}

/// One file to copy, found by the walk before copying starts (Explorer's "Calculating…" step).
struct Job {
    source: gio::File,
    target: gio::File,
    size: i64,
}

fn walk(source: &gio::File, target: &gio::File, folders: &mut Vec<gio::File>, jobs: &mut Vec<Job>) -> Outcome {
    folders.push(target.clone());
    let children = source.enumerate_children(
        "standard::name,standard::type,standard::size",
        FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        None::<&Cancellable>,
    )?;
    while let Some(info) = children.next_file(None::<&Cancellable>)? {
        let (from, to) = (source.child(info.name()), target.child(info.name()));
        if info.file_type() == FileType::Directory {
            walk(&from, &to, folders, jobs)?;
        } else {
            jobs.push(Job { source: from, target: to, size: info.size() });
        }
    }
    Ok(())
}

fn copy_tree(src: &Path, dst: &Path, metadata: bool, out: &Path) -> Outcome {
    let started = Instant::now();
    let (mut folders, mut jobs) = (Vec::new(), Vec::new());
    walk(&gio::File::for_path(src), &gio::File::for_path(dst), &mut folders, &mut jobs)?;
    let walked = started.elapsed();
    let total: i64 = jobs.iter().map(|job| job.size).sum();
    for folder in &folders {
        folder.make_directory(None::<&Cancellable>)?;
    }
    let flags =
        FileCopyFlags::NOFOLLOW_SYMLINKS | if metadata { FileCopyFlags::ALL_METADATA } else { FileCopyFlags::NONE };
    // Progress is aggregated over the whole tree: bytes of finished files plus the current file's bytes.
    let state = RefCell::new((0_i64, 0_usize, Instant::now(), Duration::ZERO)); // done, callbacks, last, longest gap
    let mut done_files = 0_i64;
    let mut large_callbacks = Vec::new();
    for job in &jobs {
        let before = state.borrow().1;
        let base = done_files;
        let mut progress = |current: i64, _total: i64| {
            let mut s = state.borrow_mut();
            let now = Instant::now();
            s.3 = s.3.max(now - s.2);
            s.2 = now;
            s.1 += 1;
            s.0 = base + current;
        };
        job.source.copy(&job.target, flags, None::<&Cancellable>, Some(&mut progress))?;
        done_files += job.size;
        if job.size > i64::try_from(CHUNK)? {
            large_callbacks.push(json!({"bytes": job.size, "callbacks": state.borrow().1 - before}));
        }
    }
    let elapsed = started.elapsed();
    let s = state.borrow();
    write(
        out,
        &json!({
            "files": jobs.len(), "folders": folders.len(), "bytes": total, "metadata": metadata,
            "walk_ms": walked.as_secs_f64() * MS, "seconds": elapsed.as_secs_f64(),
            "callbacks": s.1, "longest_gap_ms": s.3.as_secs_f64() * MS, "reported_bytes": s.0,
            "large_files": large_callbacks,
        }),
    )
}

fn cancel(src: &Path, dst: &Path, after_ms: u64, out: &Path) -> Outcome {
    let cancellable = Cancellable::new();
    let (tx, rx) = mpsc::channel();
    let remote = cancellable.clone();
    // The cancel comes from another thread, as the status center's Cancel button would reach a worker.
    let canceller = thread::spawn(move || {
        thread::sleep(Duration::from_millis(after_ms));
        let at = Instant::now();
        remote.cancel();
        tx.send(at).ok();
    });
    let started = Instant::now();
    let mut callbacks = 0_usize;
    let mut last = 0_i64;
    let result = gio::File::for_path(src).copy(
        &gio::File::for_path(dst),
        FileCopyFlags::NOFOLLOW_SYMLINKS,
        Some(&cancellable),
        Some(&mut |current: i64, _total: i64| {
            callbacks += 1;
            last = current;
        }),
    );
    let returned = Instant::now();
    canceller.join().map_err(|_| "the canceller thread failed")?;
    let cancelled_at = rx.recv()?;
    let left = std::fs::metadata(dst).ok().map(|m| m.len());
    write(
        out,
        &json!({
            "after_ms": after_ms, "error": result.err().map(|e| e.to_string()),
            "returned_after_ms": (returned - started).as_secs_f64() * MS,
            "finished_before_cancel": returned < cancelled_at,
            "cancel_latency_ms": returned.saturating_duration_since(cancelled_at).as_secs_f64() * MS,
            "callbacks": callbacks, "last_reported": last, "partial_file_bytes": left,
        }),
    )
}

fn chunked(src: &Path, dst: &Path, chunk_mib: u64, after_ms: u64, out: &Path) -> Outcome {
    let stop = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel();
    let remote = Arc::clone(&stop);
    let timer = (after_ms > 0).then(|| {
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(after_ms));
            let at = Instant::now();
            remote.store(true, Ordering::SeqCst);
            tx.send(at).ok();
        })
    });
    let started = Instant::now();
    let from = std::fs::File::open(src)?;
    let mut to = std::fs::File::create(dst)?;
    let chunk = chunk_mib << 20;
    let (mut copied, mut chunks, mut cancelled) = (0_u64, 0_usize, false);
    let (mut last, mut longest) = (Instant::now(), Duration::ZERO);
    loop {
        if stop.load(Ordering::SeqCst) {
            cancelled = true;
            break;
        }
        let n = std::io::copy(&mut (&from).take(chunk), &mut to)?;
        if n == 0 {
            break;
        }
        copied += n;
        chunks += 1;
        let now = Instant::now();
        longest = longest.max(now - last);
        last = now;
    }
    drop(to);
    if cancelled {
        std::fs::remove_file(dst)?;
    }
    let returned = Instant::now();
    if let Some(thread) = timer {
        thread.join().map_err(|_| "the canceller thread failed")?;
    }
    let cancelled_at = rx.try_recv().ok();
    write(
        out,
        &json!({
            "chunk_mib": chunk_mib, "after_ms": after_ms, "cancelled": cancelled, "copied": copied,
            "chunks": chunks, "longest_gap_ms": longest.as_secs_f64() * MS,
            "seconds": (returned - started).as_secs_f64(),
            "cancel_latency_ms": cancelled_at.map(|at| returned.saturating_duration_since(at).as_secs_f64() * MS),
            "destination_exists": dst.exists(),
        }),
    )
}

fn attempt(source: &gio::File, target: &gio::File, flags: FileCopyFlags) -> Value {
    match source.copy(target, flags, None::<&Cancellable>, None) {
        Ok(()) => json!({"ok": true}),
        Err(e) => json!({"ok": false, "error": e.to_string(), "code": format!("{:?}", e.kind::<gio::IOErrorEnum>())}),
    }
}

fn contents(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

fn clash(dir: &Path, out: &Path) -> Outcome {
    let (a, b, folder) = (dir.join("a.txt"), dir.join("b.txt"), dir.join("folder"));
    std::fs::write(&a, "new")?;
    std::fs::write(&b, "old")?;
    std::fs::create_dir_all(folder.join("inner"))?;
    let (fa, fb) = (gio::File::for_path(&a), gio::File::for_path(&b));
    let plain = attempt(&fa, &fb, FileCopyFlags::NONE);
    let plain_b = contents(&b);
    let overwrite = attempt(&fa, &fb, FileCopyFlags::OVERWRITE);
    let overwrite_b = contents(&b);
    std::fs::write(&b, "old")?;
    let backup = attempt(&fa, &fb, FileCopyFlags::OVERWRITE | FileCopyFlags::BACKUP);
    let backup_file = contents(&PathBuf::from(format!("{}~", b.display())));
    let folder_copy =
        attempt(&gio::File::for_path(&folder), &gio::File::for_path(dir.join("folder2")), FileCopyFlags::NONE);
    let onto_folder = attempt(&fa, &gio::File::for_path(&folder), FileCopyFlags::OVERWRITE);
    write(
        out,
        &json!({
            "existing_target": {"result": plain, "target_after": plain_b},
            "overwrite": {"result": overwrite, "target_after": overwrite_b},
            "overwrite_with_backup": {"result": backup, "backup_contents": backup_file},
            "copy_a_folder": folder_copy,
            "file_over_a_folder_with_overwrite": onto_folder,
        }),
    )
}

fn number<T: std::str::FromStr>(text: Option<&String>) -> Result<T, Box<dyn Error>> {
    text.and_then(|t| t.parse().ok()).ok_or_else(|| "expected a number".into())
}

fn main() -> Outcome {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = |i: usize| args.get(i).map(PathBuf::from).ok_or("missing path");
    match args.first().map(String::as_str) {
        Some("tree") => {
            make_tree(&path(1)?, number(args.get(2))?, number(args.get(3))?, number(args.get(4))?, number(args.get(5))?)
        }
        Some("copy") => copy_tree(&path(1)?, &path(2)?, number::<u8>(args.get(3))? == 1, &path(4)?),
        Some("cancel") => cancel(&path(1)?, &path(2)?, number(args.get(3))?, &path(4)?),
        Some("clash") => clash(&path(1)?, &path(2)?),
        Some("chunked") => chunked(&path(1)?, &path(2)?, number(args.get(3))?, number(args.get(4))?, &path(5)?),
        _ => Err("usage: spike_copy tree|copy|cancel|clash …".into()),
    }
}
