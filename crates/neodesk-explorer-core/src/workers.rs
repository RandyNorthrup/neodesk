// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Copying many small files at once. A small file's copy is almost all waiting for the filesystem to make, time and
//! rename it, so a few workers each copying whole files finish a tree in a fraction of the time one takes. The job's
//! own thread still walks the tree, makes the folders, and does all the counting, reporting and deciding: workers
//! only copy what they are handed and say how it went. Files go out and come back in batches, so the threads do not
//! wake each other for every file. Large files are copied one at a time, whichever worker has one (two at once would
//! make a spinning disk or a stick seek between them).

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, channel, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use crate::copy::{self, CHUNK_BYTES, CopyError};
use crate::operations::Cancel;

/// Files handed over (and reported back) together.
const BATCH: usize = 16;
/// Batches waiting or being copied, for each worker: enough that none waits for the walk, few enough that a failure
/// or a cancel has little behind it.
const AHEAD: usize = 2;
/// How many workers: past two the filesystem's own locks are what is waited for (three and four were no faster, and
/// only used more of the processor the window needs).
const WORKERS: usize = 2;

/// One file to copy.
#[derive(Debug)]
pub struct Work {
    /// The file.
    pub source: PathBuf,
    /// Where its copy goes.
    pub target: PathBuf,
    /// Whether a file already there is replaced.
    pub replace: bool,
    /// The planned entry it is the whole of (None: a file inside a folder being copied).
    pub entry: Option<usize>,
}

/// How a file's copy went.
#[derive(Debug)]
pub struct Copied {
    /// What was asked.
    pub work: Work,
    /// Its bytes not yet reported by [`Report::Bytes`].
    pub bytes: u64,
    /// Whether it was copied.
    pub result: Result<(), CopyError>,
}

/// What a worker says.
#[derive(Debug)]
pub enum Report {
    /// Bytes of a large file still being copied.
    Bytes(u64),
    /// A batch is done.
    Batch(Vec<Copied>),
}

/// The workers and what they still have to do.
pub struct Pool {
    work: Option<SyncSender<Vec<Work>>>,
    reports: Receiver<Report>,
    threads: Vec<JoinHandle<()>>,
    stop: Arc<AtomicBool>,
    batch: Vec<Work>,
    outstanding: usize,
    most: usize,
}

impl Pool {
    /// Workers for a job that `cancel` stops.
    #[must_use]
    pub fn new(cancel: &Cancel) -> Self {
        let most = WORKERS * AHEAD;
        let (work, queue) = sync_channel::<Vec<Work>>(most);
        let (sender, reports) = channel();
        let queue = Arc::new(Mutex::new(queue));
        let large = Arc::new(Mutex::new(()));
        let stop = Arc::new(AtomicBool::new(false));
        let threads = (0..WORKERS)
            .map(|_| {
                let (queue, large, stop) = (Arc::clone(&queue), Arc::clone(&large), Arc::clone(&stop));
                let (sender, cancel) = (sender.clone(), cancel.clone());
                std::thread::spawn(move || {
                    let stopped = || cancel.is_cancelled() || stop.load(Ordering::SeqCst);
                    loop {
                        let next = lock(&queue).recv();
                        let Ok(batch) = next else { return }; // the job is done
                        let copied = batch.into_iter().map(|work| copy_one(work, &large, &stopped, &sender)).collect();
                        if sender.send(Report::Batch(copied)).is_err() {
                            return; // nobody is listening any more
                        }
                    }
                })
            })
            .collect();
        Self { work: Some(work), reports, threads, stop, batch: Vec::with_capacity(BATCH), outstanding: 0, most }
    }

    /// Hand over a file (with the others of its batch, once there are enough); what has been said meanwhile.
    pub fn submit(&mut self, work: Work) -> Vec<Report> {
        self.batch.push(work);
        if self.batch.len() < BATCH {
            return Vec::new();
        }
        self.send()
    }

    fn send(&mut self) -> Vec<Report> {
        let mut said = Vec::new();
        while self.outstanding >= self.most {
            said.extend(self.wait());
        }
        let batch = std::mem::replace(&mut self.batch, Vec::with_capacity(BATCH));
        if let Some(work) = &self.work
            && work.send(batch).is_ok()
        {
            self.outstanding += 1;
        }
        while let Ok(report) = self.reports.try_recv() {
            said.push(self.counted(report));
        }
        said
    }

    /// The next thing said, waiting for it; None once everything handed over is done.
    pub fn wait(&mut self) -> Option<Report> {
        if self.outstanding == 0 {
            return None;
        }
        let report = self.reports.recv().ok()?;
        Some(self.counted(report))
    }

    /// Hand over what is left of the last batch; what has been said meanwhile.
    pub fn flush(&mut self) -> Vec<Report> {
        if self.batch.is_empty() { Vec::new() } else { self.send() }
    }

    fn counted(&mut self, report: Report) -> Report {
        if matches!(report, Report::Batch(_)) {
            self.outstanding -= 1;
        }
        report
    }

    /// Copy no more: files not started come back [`CopyError::Cancelled`].
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.stop();
        drop(self.work.take());
        for thread in self.threads.drain(..) {
            let _ = thread.join(); // a worker that panicked has nothing more to say
        }
    }
}

/// The lock, whatever happened to a thread that held it: what is locked has no state to be left broken.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn copy_one(work: Work, large: &Mutex<()>, stopped: &dyn Fn() -> bool, sender: &Sender<Report>) -> Copied {
    let mut bytes = 0;
    let mut alone = None;
    let result = copy::copy_file(&work.source, &work.target, work.replace, stopped, &mut |n| {
        if n < CHUNK_BYTES {
            bytes += n;
            return;
        }
        let _ = sender.send(Report::Bytes(n)); // nobody listening: the copy is being stopped
        if alone.is_none() {
            alone = Some(lock(large)); // more than one chunk: from here on no other large file is copied with it
        }
    });
    drop(alone);
    Copied { work, bytes, result }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn drain(pool: &mut Pool) -> Vec<Copied> {
        let mut said = pool.flush();
        while let Some(report) = pool.wait() {
            said.push(report);
        }
        let batches = said.into_iter().filter_map(|r| if let Report::Batch(b) = r { Some(b) } else { None });
        batches.flatten().collect()
    }

    fn work(from: &std::path::Path, to: &std::path::Path, name: &str) -> Work {
        Work { source: from.join(name), target: to.join(name), replace: false, entry: None }
    }

    #[test]
    fn every_file_handed_over_is_copied_and_reported_once() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
        fs::create_dir(&from).unwrap();
        fs::create_dir(&to).unwrap();
        let mut pool = Pool::new(&Cancel::new());
        let mut copied = Vec::new();
        for i in 0..1000 {
            let name = format!("f{i}");
            fs::write(from.join(&name), name.as_bytes()).unwrap();
            for report in pool.submit(work(&from, &to, &name)) {
                if let Report::Batch(batch) = report {
                    copied.extend(batch);
                }
            }
        }
        copied.extend(drain(&mut pool));
        assert_eq!(copied.len(), 1000);
        assert!(copied.iter().all(|c| c.result.is_ok()));
        let mut names: Vec<_> = copied.iter().map(|c| c.work.source.file_name().unwrap().to_owned()).collect();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), 1000);
        assert_eq!(fs::read(to.join("f999")).unwrap(), b"f999");
    }

    #[test]
    fn a_stopped_pool_copies_no_more_and_leaves_no_part() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("a"), b"x").unwrap();
        let to = dir.path().join("to");
        fs::create_dir(&to).unwrap();
        let mut pool = Pool::new(&Cancel::new());
        pool.stop();
        let said = pool.submit(work(dir.path(), &to, "a"));
        assert!(said.is_empty());
        let copied = drain(&mut pool);
        assert!(matches!(copied[0].result, Err(CopyError::Cancelled)));
        assert_eq!(fs::read_dir(&to).unwrap().count(), 0);
    }

    #[test]
    fn large_files_are_reported_as_they_go() {
        let dir = tempfile::tempdir().unwrap();
        let length = 2 * CHUNK_BYTES + 5;
        fs::File::create(dir.path().join("big")).unwrap().set_len(length).unwrap();
        let to = dir.path().join("to");
        fs::create_dir(&to).unwrap();
        let mut pool = Pool::new(&Cancel::new());
        let mut said = pool.submit(work(dir.path(), &to, "big"));
        said.extend(pool.flush());
        while let Some(report) = pool.wait() {
            said.push(report);
        }
        let (mut going, mut rest) = (0, 0);
        for report in said {
            match report {
                Report::Bytes(n) => going += n,
                Report::Batch(batch) => rest += batch.iter().map(|c| c.bytes).sum::<u64>(),
            }
        }
        assert_eq!((going, going + rest), (2 * CHUNK_BYTES, length));
    }
}
