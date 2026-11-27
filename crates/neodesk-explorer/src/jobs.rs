// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Running file operations and the status center (OPS-02, OPS-04, OPS-05, STAT-04; Files' `StatusCenter.xaml` and
//! `StatusCenterItem`): each operation is planned and carried out on a worker thread by
//! `neodesk_explorer_core::operations`; name clashes are answered in the dialog before anything is copied; the
//! status center shows each job's header ("Copying 5 items to "Documents""), how much is processed, its speed and a
//! Cancel button; the finished job's record goes on the undo list.

use std::rc::Rc;
use std::time::Instant;

use futures_util::StreamExt;
use gtk::glib;
use gtk::prelude::*;
use neodesk_explorer_core::history::{Record, Step, StepResult};
use neodesk_explorer_core::location::Location;
use neodesk_explorer_core::operations::{
    self, Cancel, Operation, Outcome, Plan, Progress, Request, Resolution, Status,
};
use neodesk_explorer_core::size;

use crate::dialogs;
use crate::display;
use crate::ring::{Ring, Share};
use crate::services::{Change, Services};
use crate::strings;

/// What a job is for: a new operation (its record goes on the undo list), or an undo or redo (the history is told).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// The user asked for it.
    New,
    /// Ctrl+Z.
    Undo,
    /// Ctrl+Y.
    Redo,
}

enum Message {
    Planned(Result<Plan, operations::OpError>),
    Progress(Progress),
    Done(Outcome),
}

/// The status center: the button's popover and its jobs.
pub struct StatusCenter {
    /// The popover's list.
    pub list: gtk::Box,
    ring: Rc<Ring>,
}

impl StatusCenter {
    /// The status center shown by `button`, with `ring` as its picture.
    pub fn new(button: &gtk::MenuButton, ring: &Rc<Ring>) -> Rc<Self> {
        let list = gtk::Box::new(gtk::Orientation::Vertical, 0);
        list.add_css_class("explorer-status-center");
        let clear = gtk::Button::with_label(strings::CLEAR_COMPLETED);
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        header.add_css_class("explorer-status-header");
        let title = gtk::Label::new(Some(strings::STATUS_CENTER));
        title.add_css_class("explorer-status-title");
        clear.add_css_class("explorer-status-clear");
        clear.set_valign(gtk::Align::Center);
        title.set_hexpand(true);
        title.set_xalign(0.0);
        header.append(&title);
        header.append(&clear);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
        body.add_css_class("explorer-status-flyout");
        body.append(&header);
        body.append(&gtk::ScrolledWindow::builder().child(&list).propagate_natural_height(true).build());
        let popover = gtk::Popover::builder().child(&body).has_arrow(false).halign(gtk::Align::End).build();
        button.set_popover(Some(&popover));
        let center = Rc::new(Self { list, ring: Rc::clone(ring) });
        let weak = Rc::downgrade(&center);
        clear.connect_clicked(move |_| {
            if let Some(center) = weak.upgrade() {
                let mut child = center.list.first_child();
                while let Some(row) = child {
                    child = row.next_sibling();
                    if row.has_css_class("finished") {
                        center.list.remove(&row);
                    }
                }
            }
        });
        center
    }
}

/// One job's row.
struct Row {
    widget: gtk::Box,
    header: gtk::Label,
    detail: gtk::Label,
    bar: gtk::ProgressBar,
    speed: gtk::Label,
    cancel: gtk::Button,
    ring: Rc<Ring>,
    share: Share,
}

fn sized(bytes: u64) -> String {
    size::size_string(i64::try_from(bytes).unwrap_or(i64::MAX), display::size_unit())
}

impl Row {
    fn new(center: &StatusCenter, job: &Cancel) -> Self {
        let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
        widget.add_css_class("explorer-job");
        let header = gtk::Label::new(Some(strings::PREPARING));
        header.set_xalign(0.0);
        header.set_wrap(true);
        header.add_css_class("explorer-job-header");
        let detail = gtk::Label::new(None);
        detail.set_xalign(0.0);
        detail.add_css_class("explorer-card-detail");
        let bar = gtk::ProgressBar::new();
        let speed = gtk::Label::new(None);
        speed.set_xalign(0.0);
        speed.add_css_class("explorer-job-speed");
        let cancel = gtk::Button::with_label(strings::CANCEL);
        cancel.add_css_class("explorer-status-clear");
        cancel.set_halign(gtk::Align::End);
        let job = job.clone();
        cancel.connect_clicked(move |button| {
            job.cancel();
            button.set_sensitive(false);
        });
        widget.append(&header);
        widget.append(&detail);
        widget.append(&bar);
        widget.append(&speed);
        widget.append(&cancel);
        center.list.prepend(&widget);
        let ring = Rc::clone(&center.ring);
        let share = ring.started();
        Self { widget, header, detail, bar, speed, cancel, ring, share }
    }

    fn show(&self, progress: &Progress, speed: Option<f64>) {
        #[allow(clippy::cast_precision_loss)] // a fraction for a bar
        let fraction = if progress.total_bytes > 0 {
            progress.done_bytes as f64 / progress.total_bytes as f64
        } else if progress.total_items > 0 {
            progress.done_items as f64 / progress.total_items as f64
        } else {
            0.0
        };
        let fraction = fraction.clamp(0.0, 1.0);
        self.bar.set_fraction(fraction);
        self.ring.progressed(&self.share, fraction);
        let processed = if progress.total_bytes > 0 {
            strings::with_texts(strings::PROCESSED_SIZE, &[&sized(progress.done_bytes), &sized(progress.total_bytes)])
        } else {
            format!("{} / {}", progress.done_items, progress.total_items)
        };
        self.detail.set_text(&processed);
        if let Some(per_second) = speed {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // a speed in bytes per second
            let per_second = per_second.max(0.0) as u64;
            self.speed.set_text(&format!("{} {}/s", strings::SPEED, sized(per_second)));
        }
    }

    fn finish(&self, text: &str) {
        self.ring.ended(&self.share);
        neodesk_core::memory::settle(); // what the operation planned is done with
        self.header.set_text(text);
        self.cancel.set_visible(false);
        self.speed.set_text("");
        self.widget.add_css_class("finished");
        self.widget.update_property(&[gtk::accessible::Property::Label(text)]);
    }
}

/// The status center's header for a job (Files' `StatusCenter_*_Header` strings).
#[must_use]
pub fn header(operation: Operation, phase: Phase, count: usize, place: &str) -> String {
    use strings as s;
    let template = match (operation, phase) {
        (Operation::Copy, Phase::Running) => s::COPY_IN_PROGRESS,
        (Operation::Copy, Phase::Done) => s::COPY_COMPLETE,
        (Operation::Copy, Phase::Cancelled) => s::COPY_CANCELED,
        (Operation::Copy, Phase::Failed) => s::COPY_FAILED,
        (Operation::Move | Operation::Restore, Phase::Running) => s::MOVE_IN_PROGRESS,
        (Operation::Move | Operation::Restore, Phase::Done) => s::MOVE_COMPLETE,
        (Operation::Move | Operation::Restore, Phase::Cancelled) => s::MOVE_CANCELED,
        (Operation::Move | Operation::Restore, Phase::Failed) => s::MOVE_FAILED,
        (Operation::Trash | Operation::DeletePermanently, Phase::Running) => s::DELETE_IN_PROGRESS,
        (Operation::Trash | Operation::DeletePermanently, Phase::Done) => s::DELETE_COMPLETE,
        (Operation::Trash | Operation::DeletePermanently, Phase::Cancelled) => s::DELETE_CANCELED,
        (Operation::Trash | Operation::DeletePermanently, Phase::Failed) => s::DELETE_FAILED,
    };
    strings::with_texts(&strings::format(template, &[i64::try_from(count).unwrap_or(i64::MAX)]), &["", place])
}

/// Where a job stands, for its header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Under way.
    Running,
    /// Finished.
    Done,
    /// Cancelled.
    Cancelled,
    /// Ended by a failure.
    Failed,
}

fn place_name(request: &Request) -> String {
    let folder = match request.operation {
        Operation::Copy | Operation::Move => {
            request.destination.clone().or_else(|| request.targets.first().and_then(Location::parent))
        }
        Operation::Restore => request.targets.first().and_then(Location::parent),
        Operation::Trash | Operation::DeletePermanently => request.sources.first().and_then(Location::parent),
    };
    folder.map_or_else(String::new, |f| {
        let name = f.name();
        if name.is_empty() || name == "/" { f.file().parse_name().to_string() } else { name }
    })
}

/// Run `request` from `window`: plan, ask about clashes, carry out, show it in `center`, record it for undo.
pub fn run(
    window: &gtk::Window,
    center: &Rc<StatusCenter>,
    services: &Rc<Services>,
    request: Request,
    purpose: Purpose,
) {
    let job = Cancel::new();
    let row = Rc::new(Row::new(center, &job));
    let operation = request.operation;
    let count = request.sources.len();
    let place = place_name(&request);
    row.header.set_text(&header(operation, Phase::Running, count, &place));
    let (sender, mut receiver) = futures_channel::mpsc::unbounded::<Message>();
    let (resolve_send, resolve_receive) = std::sync::mpsc::channel::<Option<Vec<Resolution>>>();
    let worker_job = job.clone();
    std::thread::spawn(move || {
        let plan = operations::plan(request, &worker_job);
        let Ok(plan) = plan else {
            let _ = sender.unbounded_send(Message::Planned(plan)); // the window went: nobody to tell
            return;
        };
        let _ = sender.unbounded_send(Message::Planned(Ok(plan.clone())));
        let Ok(Some(resolutions)) = resolve_receive.recv() else { return }; // cancelled at the clash dialog
        let progress_sender = sender.clone();
        let report = move |progress: &Progress| {
            let _ = progress_sender.unbounded_send(Message::Progress(progress.clone()));
        };
        let outcome = operations::execute(&plan, &resolutions, &worker_job, &report);
        let _ = sender.unbounded_send(Message::Done(outcome));
    });
    let (window, center, services) = (window.downgrade(), Rc::clone(center), Rc::clone(services));
    glib::spawn_future_local(async move {
        let mut last: Option<(Instant, u64)> = None;
        let mut speed: Option<f64> = None;
        while let Some(message) = receiver.next().await {
            match message {
                Message::Planned(Err(err)) => {
                    row.finish(&format!("{} — {}", header(operation, Phase::Failed, count, &place), err.message));
                    finish_history(&services, purpose, StepResult::Gone);
                    return;
                }
                Message::Planned(Ok(plan)) => {
                    if plan.conflicts.is_empty() {
                        let _ = resolve_send.send(Some(Vec::new()));
                    } else if let Some(parent) = window.upgrade() {
                        let answer = resolve_send.clone();
                        dialogs::conflicts(&parent, &plan.conflicts, move |choice| {
                            let _ = answer.send(choice); // the worker ended: nothing waits
                        });
                    } else {
                        let _ = resolve_send.send(None);
                    }
                    row.show(
                        &Progress {
                            done_bytes: 0,
                            total_bytes: plan.total_bytes,
                            done_items: 0,
                            total_items: plan.total_items,
                            current: None,
                        },
                        None,
                    );
                }
                Message::Progress(progress) => {
                    let now = Instant::now();
                    if let Some((then, bytes)) = last {
                        let seconds = now.duration_since(then).as_secs_f64();
                        if seconds > 0.0 {
                            #[allow(clippy::cast_precision_loss)] // bytes per second
                            let sample = progress.done_bytes.saturating_sub(bytes) as f64 / seconds;
                            speed = Some(speed.map_or(sample, |s| s * SMOOTHING + sample * (1.0 - SMOOTHING)));
                        }
                    }
                    last = Some((now, progress.done_bytes));
                    row.show(&progress, speed);
                }
                Message::Done(outcome) => {
                    finished(&window, &center, &services, &row, &outcome, operation, count, &place, purpose);
                    return;
                }
            }
        }
        // the worker stopped without an outcome: the clash dialog was cancelled
        row.finish(&header(operation, Phase::Cancelled, count, &place));
        finish_history(&services, purpose, StepResult::Cancelled);
    });
}

/// How much of the previous speed each new sample keeps (a steadier figure, as Files' speed graph smooths).
const SMOOTHING: f64 = 0.7;

#[allow(clippy::too_many_arguments)] // one job's parts, handed on once
fn finished(
    window: &glib::WeakRef<gtk::Window>,
    center: &Rc<StatusCenter>,
    services: &Rc<Services>,
    row: &Row,
    outcome: &Outcome,
    operation: Operation,
    count: usize,
    place: &str,
    purpose: Purpose,
) {
    let phase = match &outcome.status {
        Status::Finished if outcome.failures.is_empty() => Phase::Done,
        Status::Finished | Status::Failed(_) => Phase::Failed,
        Status::Cancelled => Phase::Cancelled,
    };
    let mut text = header(operation, phase, count, place);
    if let Status::Failed(err) = &outcome.status {
        text = format!("{text} — {}", err.message);
    }
    if let Some((what, why)) = outcome.failures.first() {
        text = format!("{text} — {}: {why}", what.name());
    }
    row.finish(&text);
    match purpose {
        Purpose::New => {
            if let Some(record) = outcome.undo.clone() {
                services.history.borrow_mut().push(record);
                services.notify(Change::History);
            }
        }
        Purpose::Undo | Purpose::Redo => finish_history(services, purpose, StepResult::of(outcome)),
    }
    // ShellFilesystemOperations.CopyItemsAsync: files too large for the drive are listed (OPS-14)
    if !outcome.too_large.is_empty()
        && let Some(parent) = window.upgrade()
    {
        let paths: Vec<String> = outcome.too_large.iter().map(|l| l.file().parse_name().to_string()).collect();
        dialogs::tell_paths(&parent, strings::FILE_TOO_LARGE, &paths);
    }
    if !outcome.not_trashable.is_empty()
        && let Some(parent) = window.upgrade()
    {
        let items = outcome.not_trashable.clone();
        let (center, services) = (Rc::clone(center), Rc::clone(services));
        let weak = parent.downgrade();
        dialogs::ask(&parent, strings::DELETE_PERMANENTLY, strings::CANNOT_RECYCLE, move |yes| {
            if yes && let Some(parent) = weak.upgrade() {
                run(
                    &parent,
                    &center,
                    &services,
                    Request::new(Operation::DeletePermanently, items.clone(), None),
                    Purpose::New,
                );
            }
        });
    }
}

fn finish_history(services: &Services, purpose: Purpose, result: StepResult) {
    match purpose {
        Purpose::New => {}
        Purpose::Undo => services.history.borrow_mut().finish_undo(result),
        Purpose::Redo => services.history.borrow_mut().finish_redo(result),
    }
    services.notify(Change::History);
}

/// Record a simple operation done on the main thread (rename, new folder).
pub fn record(services: &Services, record: Record) {
    services.history.borrow_mut().push(record);
    services.notify(Change::History);
}

/// Ctrl+Z / Ctrl+Y: carry out the history's step (a permanent delete is always asked first, as Files asks).
pub fn step(window: &gtk::Window, center: &Rc<StatusCenter>, services: &Rc<Services>, purpose: Purpose) {
    let step = match purpose {
        Purpose::Undo => services.history.borrow().undo(),
        Purpose::Redo => services.history.borrow_mut().redo(),
        Purpose::New => None,
    };
    let Some(step) = step else { return };
    match step {
        Step::Nothing => finish_history(services, purpose, StepResult::Done(None)),
        Step::Rename(items) => {
            let mut result = StepResult::Done(None);
            for (item, name) in items {
                if let Err(err) = operations::rename_unique(&item, &name) {
                    result = if err.kind == operations::ErrorKind::NotFound {
                        StepResult::Gone
                    } else {
                        StepResult::Done(None)
                    };
                }
            }
            finish_history(services, purpose, result);
        }
        Step::DeletePermanently(items) => {
            let names: Vec<String> = items.iter().map(Location::name).collect();
            let (window_weak, center, services) = (window.downgrade(), Rc::clone(center), Rc::clone(services));
            let deleted = items.clone();
            dialogs::confirm_delete(window, &names, items.first(), true, move |answer| {
                let Some(parent) = window_weak.upgrade() else { return };
                let Some(permanently) = answer else {
                    finish_history(&services, purpose, StepResult::Cancelled);
                    return;
                };
                let operation = if permanently { Operation::DeletePermanently } else { Operation::Trash };
                run(&parent, &center, &services, Request::new(operation, deleted.clone(), None), purpose);
            });
        }
        Step::Transfer(request) => run(window, center, services, request, purpose),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_are_files_status_center_strings() {
        assert_eq!(header(Operation::Copy, Phase::Running, 5, "Documents"), "Copying 5 items to \"Documents\"");
        assert_eq!(header(Operation::Move, Phase::Done, 1, "Music"), "Moved 1 item to \"Music\"");
        assert_eq!(header(Operation::Trash, Phase::Cancelled, 2, "Home"), "Canceled deleting 2 items from \"Home\"");
        let request = Request::new(
            Operation::Copy,
            vec![Location::from_path(std::path::Path::new("/a/b"))],
            Some(Location::from_path(std::path::Path::new("/srv/Photos"))),
        );
        assert_eq!(place_name(&request), "Photos");
    }
}
