// SPDX-License-Identifier: MIT
// Copyright (c) Files Community
// Copyright (c) 2026 Randy Northrup
//
// Translated from files-community/Files 802ee68: src/Files.App/Utils/Storage/History/StorageHistory.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Utils/Storage/History/StorageHistoryWrapper.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Utils/Storage/History/StorageHistoryHelpers.cs (MIT)
// Translated from files-community/Files 802ee68: src/Files.App/Utils/Storage/History/StorageHistoryOperations.cs (MIT)

//! Undo and redo of file operations (Ctrl+Z, Ctrl+Y), as Files keeps them: one list of records and a position in
//! it (`StorageHistoryWrapper`), each record undone or redone by the opposite operation (`StorageHistoryOperations`):
//!
//! | Record | Undo | Redo |
//! |---|---|---|
//! | Create | delete the new items for good (always asking) | nothing |
//! | Rename | rename back (a free name if taken) | rename again |
//! | Copy | delete the copies for good (always asking) | copy again, to the same names |
//! | Move | move back | move again |
//! | Recycle | restore from the Recycle Bin | recycle again (the record takes the new bin items) |
//! | Restore | recycle again (the record takes the new bin items) | restore again |
//! | Delete | nothing (permanent) | nothing |
//!
//! Two differences from Files, both defects there: undoing a restore turns Files' record into a *recycle* record, so
//! a redo then tries to recycle items that are already in the bin; here the record stays a restore with the new
//! bin items, so redo restores them again. And a redo that is cancelled leaves Files' position past the record (it
//! counts as done); here it stays where it was.

use crate::location::Location;
use crate::operations::{self, Cancel, ErrorKind, Operation, Outcome, Plan, Progress, Request, Resolution, Status};

/// One operation that was done, as undo and redo need it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record {
    /// New items were made.
    Create(Vec<Location>),
    /// An item was renamed.
    Rename {
        /// Where it was.
        from: Location,
        /// Where it is.
        to: Location,
    },
    /// Items were copied: (source, copy).
    Copy(Vec<(Location, Location)>),
    /// Items were moved: (where it was, where it is).
    Move(Vec<(Location, Location)>),
    /// Items went to the Recycle Bin: (where it was, its `trash:///` item).
    Trash(Vec<(Location, Location)>),
    /// Items came back from the Recycle Bin: (its `trash:///` item, where it is now).
    Restore(Vec<(Location, Location)>),
    /// Items were deleted for good.
    Delete(Vec<Location>),
}

/// What undoing or redoing a record takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Nothing can be done (a permanent delete; redoing a create).
    Nothing,
    /// Delete these for good; the window always asks first (Files: `DeleteConfirmationPolicies.Always`).
    DeletePermanently(Vec<Location>),
    /// Give each item this name ([`operations::rename_unique`]).
    Rename(Vec<(Location, String)>),
    /// Run this request (plan, answer clashes, execute).
    Transfer(Request),
}

/// How a step went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepResult {
    /// It was done; for a recycle, the record of where the items went in the bin.
    Done(Option<Record>),
    /// The user cancelled it: the record stays where it is.
    Cancelled,
    /// The items are gone (Files' `IntegrityCheckFailed`): the record is dropped.
    Gone,
}

impl StepResult {
    /// The result of a step run as a job.
    #[must_use]
    pub fn of(outcome: &Outcome) -> Self {
        match &outcome.status {
            Status::Cancelled => Self::Cancelled,
            Status::Failed(err) if err.kind == ErrorKind::NotFound => Self::Gone,
            _ if outcome.done.is_empty() && !outcome.failures.is_empty() => Self::Gone,
            _ => Self::Done(outcome.undo.clone()),
        }
    }
}

fn targets(pairs: &[(Location, Location)]) -> Vec<Location> {
    pairs.iter().map(|(_, to)| to.clone()).collect()
}

fn flipped(pairs: &[(Location, Location)]) -> Vec<(Location, Location)> {
    pairs.iter().map(|(a, b)| (b.clone(), a.clone())).collect()
}

fn undo_step(record: &Record) -> Step {
    match record {
        Record::Create(items) => Step::DeletePermanently(items.clone()),
        Record::Rename { from, to } => Step::Rename(vec![(to.clone(), from.name())]),
        Record::Copy(pairs) => Step::DeletePermanently(targets(pairs)),
        Record::Move(pairs) => Step::Transfer(Request::to_targets(Operation::Move, flipped(pairs))),
        Record::Trash(pairs) => Step::Transfer(Request::to_targets(Operation::Restore, flipped(pairs))),
        Record::Restore(pairs) => Step::Transfer(Request::new(Operation::Trash, targets(pairs), None)),
        Record::Delete(_) => Step::Nothing,
    }
}

fn redo_step(record: &Record) -> Step {
    match record {
        Record::Create(_) | Record::Delete(_) => Step::Nothing,
        Record::Rename { from, to } => Step::Rename(vec![(from.clone(), to.name())]),
        Record::Copy(pairs) => Step::Transfer(Request::to_targets(Operation::Copy, pairs.clone())),
        Record::Move(pairs) => Step::Transfer(Request::to_targets(Operation::Move, pairs.clone())),
        Record::Trash(pairs) => {
            Step::Transfer(Request::new(Operation::Trash, pairs.iter().map(|(a, _)| a.clone()).collect(), None))
        }
        Record::Restore(pairs) => Step::Transfer(Request::to_targets(Operation::Restore, pairs.clone())),
    }
}

/// The undo list (Files' `StorageHistoryWrapper`): records, and how many of them are currently done.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct History {
    records: Vec<Record>,
    done: usize,
}

impl History {
    /// An empty history.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Keep `record` as the latest operation; whatever had been undone can no longer be redone.
    pub fn push(&mut self, record: Record) {
        self.records.truncate(self.done);
        self.records.push(record);
        self.done = self.records.len();
    }

    /// Whether there is something to undo.
    #[must_use]
    pub fn can_undo(&self) -> bool {
        self.done > 0
    }

    /// Whether there is something to redo.
    #[must_use]
    pub fn can_redo(&self) -> bool {
        self.done < self.records.len()
    }

    /// The record Ctrl+Z would undo.
    #[must_use]
    pub fn current(&self) -> Option<&Record> {
        self.done.checked_sub(1).and_then(|i| self.records.get(i))
    }

    /// What undoing the latest record takes; finish with [`History::finish_undo`].
    #[must_use]
    pub fn undo(&self) -> Option<Step> {
        self.current().map(undo_step)
    }

    /// Record how an undo went (`StorageHistoryHelpers.TryUndo`): done or gone moves back one record (a gone record
    /// is dropped with whatever could be redone); cancelled keeps it.
    pub fn finish_undo(&mut self, result: StepResult) {
        let Some(index) = self.done.checked_sub(1) else { return };
        match result {
            StepResult::Cancelled => return,
            StepResult::Gone => {
                self.records.truncate(self.done);
                self.records.remove(index);
            }
            StepResult::Done(new) => {
                // Undoing a restore recycles the items again: they are now these bin items.
                if matches!(self.records[index], Record::Restore(_))
                    && let Some(Record::Trash(pairs)) = new
                {
                    self.records[index] = Record::Restore(flipped(&pairs));
                }
            }
        }
        self.done = index;
    }

    /// What redoing the next record takes (it counts as done from now); finish with [`History::finish_redo`].
    pub fn redo(&mut self) -> Option<Step> {
        if !self.can_redo() {
            return None;
        }
        self.done += 1;
        self.current().map(redo_step)
    }

    /// Record how a redo went: a recycle's record takes the new bin items; a gone record is dropped; a cancelled one
    /// is not done after all.
    pub fn finish_redo(&mut self, result: StepResult) {
        let Some(index) = self.done.checked_sub(1) else { return };
        match result {
            StepResult::Cancelled => self.done = index,
            StepResult::Gone => {
                self.records.truncate(self.done);
                self.records.remove(index);
                self.done = index;
            }
            StepResult::Done(new) => {
                if matches!(self.records[index], Record::Trash(_))
                    && let Some(Record::Trash(pairs)) = new
                {
                    self.records[index] = Record::Trash(pairs);
                }
            }
        }
    }
}

/// Run a step on this thread (drivers and tests; the window runs steps as jobs with its dialogs). `resolve` answers
/// a transfer's clashes (None cancels); `confirm` is asked before a permanent delete.
#[must_use]
pub fn run(
    step: &Step,
    cancel: &Cancel,
    resolve: &dyn Fn(&Plan) -> Option<Vec<Resolution>>,
    confirm: &dyn Fn(&[Location]) -> bool,
    progress: &(dyn Fn(&Progress) + Send + Sync),
) -> StepResult {
    let request = match step {
        Step::Nothing => return StepResult::Done(None),
        Step::Rename(items) => {
            for (item, name) in items {
                match operations::rename_unique(item, name) {
                    Ok(_) => {}
                    Err(err) if err.kind == ErrorKind::NotFound => return StepResult::Gone,
                    Err(_) => return StepResult::Done(None),
                }
            }
            return StepResult::Done(None);
        }
        Step::DeletePermanently(items) => {
            if !confirm(items) {
                return StepResult::Cancelled;
            }
            Request::new(Operation::DeletePermanently, items.clone(), None)
        }
        Step::Transfer(request) => request.clone(),
    };
    let plan = match operations::plan(request, cancel) {
        Ok(plan) => plan,
        Err(err) if err.kind == ErrorKind::Cancelled => return StepResult::Cancelled,
        Err(_) => return StepResult::Gone,
    };
    let Some(resolutions) = resolve(&plan) else { return StepResult::Cancelled };
    StepResult::of(&operations::execute(&plan, &resolutions, cancel, progress))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn at(path: &str) -> Location {
        Location::from_path(Path::new(path))
    }

    #[test]
    fn undo_and_redo_steps_are_files_opposites() {
        let (a, b) = (at("/x/a"), at("/y/a"));
        let copy = Record::Copy(vec![(a.clone(), b.clone())]);
        assert_eq!(undo_step(&copy), Step::DeletePermanently(vec![b.clone()]));
        assert_eq!(
            redo_step(&copy),
            Step::Transfer(Request::to_targets(Operation::Copy, vec![(a.clone(), b.clone())]))
        );
        let moved = Record::Move(vec![(a.clone(), b.clone())]);
        assert_eq!(
            undo_step(&moved),
            Step::Transfer(Request::to_targets(Operation::Move, vec![(b.clone(), a.clone())]))
        );
        let rename = Record::Rename { from: a.clone(), to: at("/x/c") };
        assert_eq!(undo_step(&rename), Step::Rename(vec![(at("/x/c"), "a".to_owned())]));
        assert_eq!(redo_step(&rename), Step::Rename(vec![(a.clone(), "c".to_owned())]));
        let bin = Location::from_uri("trash:///a");
        let trashed = Record::Trash(vec![(a.clone(), bin.clone())]);
        assert_eq!(
            undo_step(&trashed),
            Step::Transfer(Request::to_targets(Operation::Restore, vec![(bin.clone(), a.clone())]))
        );
        assert_eq!(redo_step(&trashed), Step::Transfer(Request::new(Operation::Trash, vec![a.clone()], None)));
        assert_eq!(undo_step(&Record::Delete(vec![a.clone()])), Step::Nothing);
        assert_eq!(redo_step(&Record::Create(vec![a.clone()])), Step::Nothing);
        assert_eq!(undo_step(&Record::Create(vec![a.clone()])), Step::DeletePermanently(vec![a]));
    }

    #[test]
    fn the_position_moves_as_files_moves_it() {
        let mut history = History::new();
        assert!(!history.can_undo() && !history.can_redo());
        history.push(Record::Create(vec![at("/a")]));
        history.push(Record::Create(vec![at("/b")]));
        assert_eq!(history.undo(), Some(Step::DeletePermanently(vec![at("/b")])));
        history.finish_undo(StepResult::Cancelled);
        assert_eq!(history.current(), Some(&Record::Create(vec![at("/b")])), "a cancelled undo keeps the record");
        history.finish_undo(StepResult::Done(None));
        assert!(history.can_redo());
        assert_eq!(history.redo(), Some(Step::Nothing));
        history.finish_redo(StepResult::Cancelled);
        assert!(history.can_redo(), "a cancelled redo is not done");
        history.finish_undo(StepResult::Done(None));
        assert!(!history.can_undo());
        history.push(Record::Create(vec![at("/c")]));
        assert!(!history.can_redo(), "a new operation drops what was undone");
        history.finish_undo(StepResult::Gone);
        assert!(!history.can_undo() && !history.can_redo(), "a gone record is dropped");
    }

    #[test]
    fn recycle_records_follow_their_items_in_the_bin() {
        let (a, first, second) = (at("/a"), Location::from_uri("trash:///a"), Location::from_uri("trash:///a.2"));
        let mut history = History::new();
        history.push(Record::Restore(vec![(first, a.clone())]));
        history.finish_undo(StepResult::Done(Some(Record::Trash(vec![(a.clone(), second.clone())]))));
        assert_eq!(history.redo(), Some(Step::Transfer(Request::to_targets(Operation::Restore, vec![(second, a)]))));
    }
}
