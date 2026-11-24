// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! A driver for File Explorer's operations engine, for the tests that run it from outside
//! (`tests/integration/test_explorer_operations.py`): each command runs one operation and writes JSON lines on
//! stdout: `plan`, `progress` (as reported), then `outcome` (and `undo` with `--undo`).
//!
//! ```text
//! ops copy|move SOURCE... --to FOLDER [OPTIONS]
//! ops trash|delete SOURCE... [OPTIONS]
//! ops restore TRASH-URI... [OPTIONS]
//! ops list-trash | count-trash | empty-trash
//! OPTIONS: --answer replace|skip|keep-both   (every clash; default skip)
//!          --cancel-after-bytes N            (cancel from the first report with N bytes done)
//!          --pause-after-bytes N             (stop in the first report with N bytes done until a line on stdin)
//! With either, reports before any byte are held for one report interval, so the next comes mid-copy.
//!          --undo                            (then undo it through the history, answering clashes alike)
//! ```

use std::io::{self, BufRead, Write};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use neodesk_explorer_core::history::{self, History, Record, StepResult};
use neodesk_explorer_core::location::Location;
use neodesk_explorer_core::operations::{
    self, Cancel, Operation, Outcome, Plan, Progress, Request, Resolution, Status,
};
use neodesk_explorer_core::trash;
use serde_json::{Value, json};

fn say(value: &Value) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{value}");
    let _ = out.flush();
}

fn fail(message: &str) -> ExitCode {
    say(&json!({"event": "error", "message": message}));
    ExitCode::FAILURE
}

#[derive(Default)]
struct Options {
    sources: Vec<Location>,
    to: Option<Location>,
    answer: Option<Resolution>,
    cancel_after: Option<u64>,
    pause_after: Option<u64>,
    undo: bool,
}

fn options(words: &[String]) -> Result<Options, String> {
    let mut found = Options::default();
    let mut rest = words.iter();
    while let Some(word) = rest.next() {
        let mut value = || rest.next().cloned().ok_or_else(|| format!("{word} needs a value"));
        match word.as_str() {
            "--to" => found.to = Some(Location::from_uri(&value()?)),
            "--answer" => {
                found.answer = Some(match value()?.as_str() {
                    "replace" => Resolution::Replace,
                    "skip" => Resolution::Skip,
                    "keep-both" => Resolution::KeepBoth,
                    other => return Err(format!("unknown answer {other}")),
                });
            }
            "--cancel-after-bytes" => found.cancel_after = Some(value()?.parse().map_err(|_| "not a number")?),
            "--pause-after-bytes" => found.pause_after = Some(value()?.parse().map_err(|_| "not a number")?),
            "--undo" => found.undo = true,
            source => found.sources.push(Location::from_uri(source)),
        }
    }
    Ok(found)
}

fn pairs(pairs: &[(Location, Location)]) -> Value {
    Value::Array(pairs.iter().map(|(a, b)| json!([a.uri(), b.uri()])).collect())
}

fn record_kind(record: &Record) -> &'static str {
    match record {
        Record::Create(_) => "create",
        Record::Rename { .. } => "rename",
        Record::Copy(_) => "copy",
        Record::Move(_) => "move",
        Record::Trash(_) => "trash",
        Record::Restore(_) => "restore",
        Record::Delete(_) => "delete",
    }
}

fn outcome_json(outcome: &Outcome) -> Value {
    let (status, message, kind) = match &outcome.status {
        Status::Finished => ("finished", String::new(), Value::Null),
        Status::Cancelled => ("cancelled", String::new(), Value::Null),
        Status::Failed(err) => ("failed", err.message.clone(), json!(format!("{:?}", err.kind))),
    };
    json!({
        "event": "outcome",
        "status": status,
        "message": message,
        "kind": kind,
        "done": pairs(&outcome.done),
        "failures": outcome.failures.iter().map(|(l, why)| json!([l.uri(), why])).collect::<Vec<_>>(),
        "not_trashable": outcome.not_trashable.iter().map(Location::uri).collect::<Vec<_>>(),
        "undo": outcome.undo.as_ref().map(record_kind),
    })
}

fn plan_json(plan: &Plan) -> Value {
    json!({
        "event": "plan",
        "total_bytes": plan.total_bytes,
        "total_items": plan.total_items,
        "loses_attributes": plan.loses_attributes,
        "conflicts": plan.conflicts.iter().map(|c| json!({
            "source": c.source.uri(), "target": c.target.uri(),
            "source_size": c.source_info.size, "target_size": c.target_info.size,
        })).collect::<Vec<_>>(),
    })
}

fn progress_reporter(
    cancel: &Cancel,
    cancel_after: Option<u64>,
    pause_after: Option<u64>,
) -> impl Fn(&Progress) + Send + Sync {
    let cancel = cancel.clone();
    let paused = AtomicBool::new(false);
    move |p: &Progress| {
        // Reports before any byte are held for one report interval each, so the next report is the one after the
        // first chunk (mid-copy, however fast the disk), which is where a pause or cancel acts.
        if (pause_after.is_some() || cancel_after.is_some()) && p.done_bytes == 0 {
            std::thread::sleep(operations::PROGRESS_INTERVAL);
        }
        say(&json!({
            "event": "progress", "done_bytes": p.done_bytes, "total_bytes": p.total_bytes,
            "done_items": p.done_items, "total_items": p.total_items, "current": p.current,
        }));
        if cancel_after.is_some_and(|n| p.done_bytes >= n) {
            cancel.cancel();
        }
        if pause_after.is_some_and(|n| p.done_bytes >= n) && !paused.swap(true, Ordering::SeqCst) {
            say(&json!({"event": "paused"}));
            let _ = io::stdin().lock().read_line(&mut String::new()); // EOF goes on too
        }
    }
}

fn operate(operation: Operation, words: &[String]) -> ExitCode {
    let opts = match options(words) {
        Ok(opts) => opts,
        Err(err) => return fail(&err),
    };
    let cancel = Cancel::new();
    let answer = opts.answer.unwrap_or(Resolution::Skip);
    let request = Request::new(operation, opts.sources, opts.to);
    let plan = match operations::plan(request, &cancel) {
        Ok(plan) => plan,
        Err(err) => return fail(&err.message),
    };
    say(&plan_json(&plan));
    let report = progress_reporter(&cancel, opts.cancel_after, opts.pause_after);
    let outcome = operations::execute(&plan, &vec![answer; plan.conflicts.len()], &cancel, &report);
    say(&outcome_json(&outcome));
    if opts.undo {
        let mut history = History::new();
        let Some(record) = outcome.undo else { return fail("nothing to undo") };
        history.push(record);
        let Some(step) = history.undo() else { return fail("no undo step") };
        let result =
            history::run(&step, &Cancel::new(), &|plan| Some(vec![answer; plan.conflicts.len()]), &|_| true, &|_| {});
        let shown = match &result {
            StepResult::Done(_) => "done",
            StepResult::Cancelled => "cancelled",
            StepResult::Gone => "gone",
        };
        history.finish_undo(result);
        say(&json!({"event": "undo", "result": shown, "can_redo": history.can_redo()}));
    }
    ExitCode::SUCCESS
}

fn trash_command(command: &str) -> ExitCode {
    let cancel = Cancel::new();
    match command {
        "list-trash" => match trash::list(&cancel) {
            Ok(items) => {
                for item in items {
                    say(&json!({
                        "event": "item", "location": item.location.uri(), "name": item.name,
                        "original": item.original.uri(), "deleted": item.deleted, "deleted_unix": item.deleted_unix,
                        "size": item.size, "is_dir": item.is_dir, "target": item.target.as_ref().map(Location::uri),
                    }));
                }
                say(&json!({"event": "listed"}));
                ExitCode::SUCCESS
            }
            Err(err) => fail(&err.message),
        },
        "count-trash" => match trash::count(&cancel) {
            Ok(n) => {
                say(&json!({"event": "count", "count": n}));
                ExitCode::SUCCESS
            }
            Err(err) => fail(&err.message),
        },
        _ => match trash::empty(&cancel) {
            Ok(n) => {
                say(&json!({"event": "emptied", "count": n}));
                ExitCode::SUCCESS
            }
            Err(err) => fail(&err.message),
        },
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((command, rest)) = args.split_first() else { return fail("usage: ops COMMAND ...") };
    match command.as_str() {
        "copy" => operate(Operation::Copy, rest),
        "move" => operate(Operation::Move, rest),
        "trash" => operate(Operation::Trash, rest),
        "delete" => operate(Operation::DeletePermanently, rest),
        "restore" => operate(Operation::Restore, rest),
        "list-trash" | "count-trash" | "empty-trash" => trash_command(command),
        other => fail(&format!("unknown command {other}")),
    }
}
