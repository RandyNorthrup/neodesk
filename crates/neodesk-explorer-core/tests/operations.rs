// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! File Explorer's operations on real folders (temporary ones): copy, move, clashes, cancel, rename, new items and
//! undo. The Recycle Bin needs `GVfs` and is tested from outside (`tests/integration/test_explorer_operations.py`).

#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

use std::fs;
use std::path::Path;
use std::sync::Mutex;

use gio::prelude::*;
use neodesk_explorer_core::copy::{self, CHUNK_BYTES};
use neodesk_explorer_core::history::{self, History, Record, Step, StepResult};
use neodesk_explorer_core::location::Location;
use neodesk_explorer_core::operations::{
    self, Cancel, ErrorKind, Operation, Outcome, Progress, Request, Resolution, Status, Touched,
};

fn at(path: &Path) -> Location {
    Location::from_path(path)
}

fn quiet(_: &Progress) {}

fn names(folder: &Path) -> Vec<String> {
    let mut found: Vec<String> =
        fs::read_dir(folder).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    found.sort();
    found
}

fn tree(root: &Path) {
    fs::create_dir_all(root.join("docs/deep")).unwrap();
    fs::write(root.join("docs/a.txt"), b"alpha").unwrap();
    fs::write(root.join("docs/deep/b.txt"), b"beta").unwrap();
    std::os::unix::fs::symlink("a.txt", root.join("docs/link")).unwrap();
    fs::write(root.join("report.txt"), b"report").unwrap();
}

fn copy(sources: &[&Path], into: &Path, answer: Resolution) -> Outcome {
    let request = Request::new(Operation::Copy, sources.iter().map(|p| at(p)).collect(), Some(at(into)));
    operations::run(request, answer, &Cancel::new(), &quiet).unwrap()
}

#[test]
fn a_copy_takes_the_whole_tree_with_progress() {
    let dir = tempfile::tempdir().unwrap();
    let (src, dst) = (dir.path().join("src"), dir.path().join("dst"));
    tree(&src);
    fs::create_dir(&dst).unwrap();
    let plan = operations::plan(
        Request::new(Operation::Copy, vec![at(&src.join("docs")), at(&src.join("report.txt"))], Some(at(&dst))),
        &Cancel::new(),
    )
    .unwrap();
    assert_eq!((plan.total_bytes, plan.total_items), (15, 6), "5 + 4 + 6 bytes; docs, deep, a, b, link, report");
    assert_eq!(plan.conflicts, vec![]);
    let seen = Mutex::new(Vec::new());
    let outcome = operations::execute(&plan, &[], &Cancel::new(), &|p: &Progress| seen.lock().unwrap().push(p.clone()));
    assert_eq!(outcome.status, Status::Finished);
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert_eq!(fs::read(dst.join("docs/deep/b.txt")).unwrap(), b"beta");
    assert_eq!(fs::read_link(dst.join("docs/link")).unwrap(), Path::new("a.txt"));
    let last = seen.lock().unwrap().last().cloned().unwrap();
    assert_eq!((last.done_bytes, last.total_bytes, last.done_items, last.total_items), (15, 15, 6, 6));
    assert_eq!(
        outcome.undo,
        Some(Record::Copy(vec![
            (at(&src.join("docs")), at(&dst.join("docs"))),
            (at(&src.join("report.txt")), at(&dst.join("report.txt")))
        ]))
    );
    assert_eq!(names(&src), ["docs", "report.txt"], "a copy leaves the sources");
}

#[test]
fn a_paste_where_the_item_is_takes_a_new_name_by_itself() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), b"1").unwrap();
    fs::write(dir.path().join("a (1).txt"), b"2").unwrap();
    let plan = operations::plan(
        Request::new(Operation::Copy, vec![at(&dir.path().join("a.txt"))], Some(at(dir.path()))),
        &Cancel::new(),
    )
    .unwrap();
    assert!(plan.conflicts.is_empty(), "the same place is not a clash (Files' GetCollisions)");
    let outcome = operations::execute(&plan, &[], &Cancel::new(), &quiet);
    assert_eq!(names(dir.path()), ["a (1).txt", "a (2).txt", "a.txt"]);
    assert_eq!(fs::read(dir.path().join("a (2).txt")).unwrap(), b"1");
    assert_eq!(outcome.done[0].1, at(&dir.path().join("a (2).txt")));
}

#[test]
fn clashes_are_answered_replace_skip_or_keep_both() {
    let dir = tempfile::tempdir().unwrap();
    let (src, dst) = (dir.path().join("src"), dir.path().join("dst"));
    tree(&src);
    fs::create_dir_all(dst.join("docs")).unwrap();
    fs::write(dst.join("docs/a.txt"), b"old").unwrap();
    fs::write(dst.join("docs/mine.txt"), b"mine").unwrap();
    fs::write(dst.join("report.txt"), b"old report").unwrap();
    let sources = vec![at(&src.join("docs")), at(&src.join("report.txt"))];
    let plan = operations::plan(Request::new(Operation::Copy, sources, Some(at(&dst))), &Cancel::new()).unwrap();
    assert_eq!(plan.conflicts.len(), 2);
    assert_eq!(plan.conflicts[1].target_info.size, 10);
    assert_eq!(plan.conflicts[1].source_info.size, 6);
    assert!(plan.conflicts[0].source_info.is_dir && plan.conflicts[0].target_info.is_dir);

    // Skip both: nothing changes, and the totals leave them out.
    let seen = Mutex::new(None);
    let skipped = operations::execute(&plan, &[Resolution::Skip, Resolution::Skip], &Cancel::new(), &|p: &Progress| {
        *seen.lock().unwrap() = Some(p.clone());
    });
    assert!(skipped.done.is_empty() && skipped.undo.is_none());
    assert_eq!(fs::read(dst.join("report.txt")).unwrap(), b"old report");
    assert_eq!(seen.lock().unwrap().as_ref().map(|p| p.total_items), Some(0));

    // Keep both: Files' free names.
    let kept = operations::execute(&plan, &[Resolution::KeepBoth, Resolution::KeepBoth], &Cancel::new(), &quiet);
    assert_eq!(kept.status, Status::Finished);
    assert_eq!(names(&dst), ["docs", "docs (1)", "report (1).txt", "report.txt"]);
    assert_eq!(fs::read(dst.join("report (1).txt")).unwrap(), b"report");
    assert_eq!(names(&dst.join("docs (1)")), ["a.txt", "deep", "link"]);

    // Replace: the folder is merged (its own files stay), the file replaced.
    let replaced = operations::execute(&plan, &[Resolution::Replace, Resolution::Replace], &Cancel::new(), &quiet);
    assert!(replaced.failures.is_empty(), "{:?}", replaced.failures);
    assert_eq!(fs::read(dst.join("report.txt")).unwrap(), b"report");
    assert_eq!(fs::read(dst.join("docs/a.txt")).unwrap(), b"alpha");
    assert_eq!(names(&dst.join("docs")), ["a.txt", "deep", "link", "mine.txt"]);
}

#[test]
fn a_folder_cannot_go_into_itself() {
    let dir = tempfile::tempdir().unwrap();
    tree(dir.path());
    for operation in [Operation::Copy, Operation::Move] {
        let request =
            Request::new(operation, vec![at(&dir.path().join("docs"))], Some(at(&dir.path().join("docs/deep"))));
        let err = operations::plan(request, &Cancel::new()).unwrap_err();
        assert_eq!(err.kind, ErrorKind::IntoItself);
        assert_eq!(err.message, "The destination folder is a subfolder of the source folder");
    }
}

#[test]
fn a_missing_source_is_reported_by_name() {
    let dir = tempfile::tempdir().unwrap();
    let request = Request::new(Operation::Copy, vec![at(&dir.path().join("gone.txt"))], Some(at(dir.path())));
    let err = operations::plan(request, &Cancel::new()).unwrap_err();
    assert_eq!(err.kind, ErrorKind::NotFound);
    assert!(err.message.starts_with("gone.txt: "), "{}", err.message);
}

#[test]
fn a_cancel_mid_file_leaves_no_partial_file() {
    let dir = tempfile::tempdir().unwrap();
    let (src, dst) = (dir.path().join("big.bin"), dir.path().join("dst"));
    fs::write(&src, vec![1_u8; usize::try_from(8 * CHUNK_BYTES).unwrap()]).unwrap();
    fs::create_dir(&dst).unwrap();
    let cancel = Cancel::new();
    let plan = operations::plan(Request::new(Operation::Copy, vec![at(&src)], Some(at(&dst))), &cancel).unwrap();
    // The first report comes before any byte; holding it past the report interval makes the next report the one
    // after the first chunk, and that one cancels: mid-file, whatever the disk's speed.
    let (stopper, at_cancel) = (cancel.clone(), Mutex::new(None));
    let outcome = operations::execute(&plan, &[], &cancel, &|p: &Progress| {
        if p.done_bytes == 0 {
            std::thread::sleep(operations::PROGRESS_INTERVAL);
        } else if !stopper.is_cancelled() {
            *at_cancel.lock().unwrap() = Some(p.done_bytes);
            stopper.cancel();
        }
    });
    assert_eq!(*at_cancel.lock().unwrap(), Some(CHUNK_BYTES), "cancelled after the first of eight chunks");
    assert_eq!(outcome.status, Status::Cancelled);
    assert_eq!(names(&dst), Vec::<String>::new(), "neither the file nor its temporary part is left");
    assert!(outcome.undo.is_none());
}

#[test]
fn a_cancel_during_the_walk_stops_the_plan() {
    let dir = tempfile::tempdir().unwrap();
    tree(dir.path());
    let cancel = Cancel::new();
    cancel.cancel();
    let request = Request::new(Operation::Copy, vec![at(&dir.path().join("docs"))], Some(at(dir.path())));
    assert_eq!(operations::plan(request, &cancel).unwrap_err().kind, ErrorKind::Cancelled);
}

#[test]
fn a_move_on_one_filesystem_is_a_rename_and_undoes() {
    let dir = tempfile::tempdir().unwrap();
    let (src, dst) = (dir.path().join("src"), dir.path().join("dst"));
    tree(&src);
    fs::create_dir(&dst).unwrap();
    let inode = |p: &Path| std::os::unix::fs::MetadataExt::ino(&fs::metadata(p).unwrap());
    let before = inode(&src.join("docs"));
    let request = Request::new(Operation::Move, vec![at(&src.join("docs"))], Some(at(&dst)));
    let plan = operations::plan(request, &Cancel::new()).unwrap();
    assert_eq!((plan.total_bytes, plan.total_items), (0, 1), "a rename has nothing to copy");
    let outcome = operations::execute(&plan, &[], &Cancel::new(), &quiet);
    assert_eq!(inode(&dst.join("docs")), before, "renamed, not copied");
    assert_eq!(names(&src), ["report.txt"]);
    let mut history = History::new();
    history.push(outcome.undo.unwrap());
    let step = history.undo().unwrap();
    let result =
        history::run(&step, &Cancel::new(), &|p| Some(vec![Resolution::Skip; p.conflicts.len()]), &|_| true, &quiet);
    history.finish_undo(result);
    assert_eq!(names(&src), ["docs", "report.txt"]);
    assert!(!dst.join("docs").exists());
    assert!(history.can_redo());
    let step = history.redo().unwrap();
    let result = history::run(&step, &Cancel::new(), &|_| Some(vec![]), &|_| true, &quiet);
    history.finish_redo(result);
    assert_eq!(names(&dst), ["docs"]);
}

#[test]
fn a_moved_folder_replacing_one_is_merged() {
    let dir = tempfile::tempdir().unwrap();
    let (src, dst) = (dir.path().join("src"), dir.path().join("dst"));
    tree(&src);
    fs::create_dir_all(dst.join("docs")).unwrap();
    fs::write(dst.join("docs/mine.txt"), b"mine").unwrap();
    let request = Request::new(Operation::Move, vec![at(&src.join("docs"))], Some(at(&dst)));
    let outcome = operations::run(request, Resolution::Replace, &Cancel::new(), &quiet).unwrap();
    assert!(outcome.failures.is_empty(), "{:?}", outcome.failures);
    assert_eq!(names(&dst.join("docs")), ["a.txt", "deep", "link", "mine.txt"]);
    assert!(!src.join("docs").exists());
}

#[test]
fn undoing_a_copy_deletes_the_copies_after_asking() {
    let dir = tempfile::tempdir().unwrap();
    let (src, dst) = (dir.path().join("src"), dir.path().join("dst"));
    tree(&src);
    fs::create_dir(&dst).unwrap();
    let outcome = copy(&[&src.join("docs")], &dst, Resolution::Skip);
    let mut history = History::new();
    history.push(outcome.undo.unwrap());
    let step = history.undo().unwrap();
    assert_eq!(step, Step::DeletePermanently(vec![at(&dst.join("docs"))]));
    let refused = history::run(&step, &Cancel::new(), &|_| Some(vec![]), &|_| false, &quiet);
    assert_eq!(refused, StepResult::Cancelled);
    history.finish_undo(refused);
    assert!(dst.join("docs").exists(), "nothing is deleted without the answer");
    let done = history::run(&step, &Cancel::new(), &|_| Some(vec![]), &|_| true, &quiet);
    history.finish_undo(done);
    assert_eq!(names(&dst), Vec::<String>::new());
    assert!(src.join("docs/deep/b.txt").exists());
}

#[test]
fn rename_checks_names_and_undoes() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("a.txt"), b"a").unwrap();
    fs::write(dir.path().join("b.txt"), b"b").unwrap();
    let a = at(&dir.path().join("a.txt"));
    assert_eq!(operations::rename(&a, "b.txt").unwrap_err().kind, ErrorKind::Exists);
    // OPS-12: a Linux folder refuses only "/" (Windows' rules are FAT's, exFAT's and NTFS's: filesystems.rs)
    assert_eq!(operations::rename(&a, "x/y.txt").unwrap_err().kind, ErrorKind::InvalidName);
    let gone = operations::rename(&at(&dir.path().join("none")), "c").unwrap_err();
    assert_eq!(gone.kind, ErrorKind::NotFound);
    assert!(gone.message.starts_with("The item you're attempting to rename no longer exists"));
    let (renamed, record) = operations::rename(&a, "c.txt").unwrap();
    assert_eq!(renamed, at(&dir.path().join("c.txt")));
    let mut history = History::new();
    history.push(record);
    fs::write(dir.path().join("a.txt"), b"new a").unwrap(); // the old name was taken since
    let step = history.undo().unwrap();
    history.finish_undo(history::run(&step, &Cancel::new(), &|_| None, &|_| true, &quiet));
    assert_eq!(names(dir.path()), ["a (2).txt", "a.txt", "b.txt"], "undo takes Windows' free name");
}

#[test]
fn new_folders_and_files_take_windows_names_and_undo() {
    let dir = tempfile::tempdir().unwrap();
    let here = at(dir.path());
    let (first, _) = operations::new_folder(&here).unwrap();
    let (second, record) = operations::new_folder(&here).unwrap();
    assert_eq!((first.name(), second.name()), ("New folder".to_owned(), "New folder (2)".to_owned()));
    let (text, _) = operations::new_file(&here, "New Text Document.txt").unwrap();
    let (again, _) = operations::new_file(&here, "New Text Document.txt").unwrap();
    assert_eq!(again.name(), "New Text Document (2).txt");
    assert!(text.path().unwrap().is_file());
    assert_eq!(operations::new_file(&here, "a/b").unwrap_err().kind, ErrorKind::InvalidName);
    assert!(operations::new_file(&here, "a|b").is_ok(), "Windows' reserved characters are names on Linux (OPS-12)");
    let mut history = History::new();
    history.push(record);
    let step = history.undo().unwrap();
    history.finish_undo(history::run(&step, &Cancel::new(), &|_| Some(vec![]), &|_| true, &quiet));
    assert!(!second.path().unwrap().exists());
    assert_eq!(history.redo(), Some(Step::Nothing), "Files has no redo for a new item");
}

#[test]
fn a_read_only_folder_refuses_new_items_with_files_message() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let locked = dir.path().join("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
    if fs::write(locked.join("probe"), b"").is_ok() {
        return; // running with privileges that ignore modes: nothing to test
    }
    let err = operations::new_folder(&at(&locked)).unwrap_err();
    assert_eq!((err.kind, err.message.as_str()), (ErrorKind::PermissionDenied, "We weren't able to create this item"));
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn tags_go_with_copied_files_and_folders() {
    let dir = tempfile::tempdir().unwrap();
    if !copy::keeps_user_xattrs(dir.path()) {
        return; // this filesystem keeps none (the integration test checks one that does)
    }
    let (src, dst) = (dir.path().join("src"), dir.path().join("dst"));
    tree(&src);
    fs::create_dir(&dst).unwrap();
    let flags = gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS;
    for tagged in [src.join("docs"), src.join("docs/a.txt")] {
        gio::File::for_path(&tagged)
            .set_attribute_string("xattr::neodesk.tags", "1,4", flags, gio::Cancellable::NONE)
            .unwrap();
    }
    let outcome = copy(&[&src.join("docs")], &dst, Resolution::Skip);
    assert_eq!(outcome.status, Status::Finished);
    for tagged in [dst.join("docs"), dst.join("docs/a.txt")] {
        let info = gio::File::for_path(&tagged).query_info(copy::XATTRS, flags, gio::Cancellable::NONE).unwrap();
        assert_eq!(info.attribute_string("xattr::neodesk.tags").as_deref(), Some("1,4"), "{}", tagged.display());
    }
}

#[test]
fn delete_permanently_removes_the_tree_and_cannot_be_undone() {
    let dir = tempfile::tempdir().unwrap();
    tree(dir.path());
    let request = Request::new(Operation::DeletePermanently, vec![at(&dir.path().join("docs"))], None);
    let plan = operations::plan(request, &Cancel::new()).unwrap();
    assert_eq!(plan.total_items, 5);
    let outcome = operations::execute(&plan, &[], &Cancel::new(), &quiet);
    assert_eq!(names(dir.path()), ["report.txt"]);
    let mut history = History::new();
    history.push(outcome.undo.unwrap());
    assert_eq!(history.undo(), Some(Step::Nothing));
}

#[test]
fn a_request_without_a_destination_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    tree(dir.path());
    let request = Request::new(Operation::Copy, vec![at(&dir.path().join("report.txt"))], None);
    assert_eq!(operations::plan(request, &Cancel::new()).unwrap_err().kind, ErrorKind::InvalidRequest);
    let mut uneven = Request::to_targets(Operation::Copy, vec![]);
    uneven.sources.push(at(&dir.path().join("report.txt")));
    uneven.targets.push(at(dir.path()));
    uneven.targets.push(at(dir.path()));
    assert_eq!(operations::plan(uneven, &Cancel::new()).unwrap_err().kind, ErrorKind::InvalidRequest);
}

#[test]
fn a_move_to_another_filesystem_keeps_a_source_it_could_not_copy_whole() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let shm = Path::new("/dev/shm");
    let dir = tempfile::tempdir().unwrap();
    let Ok(other) = tempfile::tempdir_in(shm) else { return }; // no second filesystem to move to
    if fs::metadata(dir.path()).unwrap().dev() == fs::metadata(other.path()).unwrap().dev() {
        return; // one filesystem: a move is a rename (tested above)
    }
    let source = dir.path().join("album");
    fs::create_dir_all(source.join("inner")).unwrap();
    fs::write(source.join("a.jpg"), b"a").unwrap();
    fs::write(source.join("inner/locked.jpg"), b"x").unwrap();
    fs::set_permissions(source.join("inner/locked.jpg"), fs::Permissions::from_mode(0o000)).unwrap();
    if fs::read(source.join("inner/locked.jpg")).is_ok() {
        return; // privileges that ignore modes: nothing is unreadable
    }
    let request = Request::new(Operation::Move, vec![at(&source)], Some(at(other.path())));
    let plan = operations::plan(request, &Cancel::new()).unwrap();
    assert_eq!(plan.total_items, 4, "across filesystems the tree is walked to be copied");
    let outcome = operations::execute(&plan, &[], &Cancel::new(), &quiet);
    assert!(source.join("inner/locked.jpg").exists() && source.join("a.jpg").exists(), "the source is kept whole");
    assert_eq!(outcome.failures.len(), 2, "the unreadable file, and the folder left in place: {:?}", outcome.failures);
    assert!(outcome.failures[1].1.contains("was copied and left where it was"), "{:?}", outcome.failures);
    assert!(outcome.done.is_empty() && outcome.undo.is_none());
    fs::set_permissions(source.join("inner/locked.jpg"), fs::Permissions::from_mode(0o600)).unwrap();
}

/// Each folder whose entries a job changed, and each item it made, are what a listed item's date depends on.
#[test]
fn a_job_tells_which_folders_and_items_it_changed() {
    let dir = tempfile::tempdir().unwrap();
    let (src, inbox, other) = (dir.path().join("src"), dir.path().join("Inbox"), dir.path().join("Other"));
    tree(&src);
    fs::create_dir(&inbox).unwrap();
    fs::create_dir(&other).unwrap();
    let job = |operation: Operation, sources: Vec<Location>, into: Option<&Path>| {
        let plan = operations::plan(Request::new(operation, sources, into.map(at)), &Cancel::new()).unwrap();
        let outcome = operations::execute(&plan, &[], &Cancel::new(), &quiet);
        assert_eq!(outcome.status, Status::Finished);
        Touched::of_job(&plan, &outcome)
    };
    // a paste into Inbox: Inbox's own date changed, and the copy of docs (and every folder in it) was written into
    let pasted = job(Operation::Copy, vec![at(&src.join("docs")), at(&src.join("report.txt"))], Some(&inbox));
    assert_eq!(pasted.folders, vec![at(&inbox)], "a copy leaves its sources' folder as it was");
    assert!(pasted.covers(&at(&inbox)));
    assert!(pasted.covers(&at(&inbox.join("docs"))) && pasted.covers(&at(&inbox.join("docs/deep"))));
    assert!(!pasted.covers(&at(&src)) && !pasted.covers(&at(&other)) && !pasted.covers(&at(dir.path())));
    // a move out of Inbox into Other: both folders changed
    let moved = job(Operation::Move, vec![at(&inbox.join("report.txt"))], Some(&other));
    assert!(moved.covers(&at(&inbox)) && moved.covers(&at(&other)), "{moved:?}");
    assert!(!moved.covers(&at(&src)));
    // a delete from inside Inbox: Inbox changed
    let deleted = job(Operation::DeletePermanently, vec![at(&inbox.join("docs"))], None);
    assert_eq!(deleted.folders, vec![at(&inbox)]);
    assert!(deleted.made.is_empty(), "a delete makes nothing");
}

#[test]
fn an_operation_done_at_once_tells_its_folder() {
    let dir = tempfile::tempdir().unwrap();
    let inbox = dir.path().join("Inbox");
    fs::create_dir(&inbox).unwrap();
    let (made, record) = operations::new_folder(&at(&inbox)).unwrap();
    let touched = Touched::of_record(&record);
    assert!(touched.covers(&at(&inbox)), "a new folder in Inbox changes Inbox");
    assert!(!touched.covers(&made) && !touched.covers(&at(dir.path())), "{touched:?}");
    let (_, renamed) = operations::rename(&made, "Kept").unwrap();
    assert_eq!(Touched::of_record(&renamed).folders, vec![at(&inbox)]);
    assert!(Touched::in_folder(&at(&inbox)).covers(&at(&inbox)));
    assert!(Touched::default().is_empty() && !touched.is_empty());
}
