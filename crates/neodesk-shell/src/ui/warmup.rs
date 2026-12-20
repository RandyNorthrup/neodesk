// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Start-up work in small steps, below everything else on the main loop.
//!
//! The surfaces get ready at start (their apps, icons, layouts and first drawings: see [`super::rehearse`]) so that a
//! first opening costs what a later one does. Done as one piece per surface it held the main loop for up to 3.2 s
//! (the switcher's three views), and a key in that time waited for it: 253 and 753 ms on the owner's machine for
//! keys one second after a restart, 1.9 s in an untraced run. Here the work is a queue of steps, each a few
//! milliseconds; one step runs per turn of the main loop, at a priority below the socket, input and drawing
//! ([`glib::Priority::LOW`]), so a request waits at most for the step under way.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;

/// One step of start-up work.
pub type Step = Box<dyn FnOnce()>;

/// What a step that does not name itself is called in its trace line.
pub const UNNAMED: &str = "unnamed";

thread_local! {
    static QUEUE: RefCell<VecDeque<Step>> = RefCell::default();
    static RUNNING: Cell<bool> = const { Cell::new(false) };
    static AFTER: RefCell<Vec<Step>> = RefCell::default();
    /// The name of the step under way (its trace line says how long that step took).
    static NAME: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Name the step under way: its trace line (`NEODESK_TRACE`) says what it did.
pub fn name(what: impl Into<String>) {
    NAME.with(|name| *name.borrow_mut() = what.into());
}

/// `step`, named `what` in its trace line.
pub fn named(what: impl Into<String>, step: impl FnOnce() + 'static) -> Step {
    let what = what.into();
    Box::new(move || {
        name(what);
        step();
    })
}

/// The name the step that just ran gave itself ([`UNNAMED`] when it gave none); cleared for the next.
fn take_name() -> String {
    let taken = NAME.with(|name| std::mem::take(&mut *name.borrow_mut()));
    if taken.is_empty() { UNNAMED.to_owned() } else { taken }
}

/// Queue `steps` after the steps already queued.
pub fn add(steps: impl IntoIterator<Item = Step>) {
    QUEUE.with(|queue| queue.borrow_mut().extend(steps));
    schedule();
}

/// Queue one step after the steps already queued.
pub fn then(step: impl FnOnce() + 'static) {
    add([Box::new(step) as Step]);
}

/// Queue `steps` before the steps already queued (a step's own follow-ups, which must come before the rest).
pub fn next(steps: impl IntoIterator<Item = Step>) {
    QUEUE.with(|queue| {
        let mut queue = queue.borrow_mut();
        for (index, step) in steps.into_iter().enumerate() {
            queue.insert(index, step);
        }
    });
    schedule();
}

/// Run `step` once every step queued (and every step those queue) has run.
pub fn after_all(step: impl FnOnce() + 'static) {
    AFTER.with(|after| after.borrow_mut().push(Box::new(step)));
    if !pending() {
        add(AFTER.with(|after| std::mem::take(&mut *after.borrow_mut())));
    }
}

/// Whether steps are waiting.
#[must_use]
pub fn pending() -> bool {
    QUEUE.with(|queue| !queue.borrow().is_empty())
}

fn schedule() {
    if RUNNING.with(Cell::get) || !pending() {
        return;
    }
    RUNNING.with(|running| running.set(true));
    // on the context of the thread that queues (GTK's main loop): the steps and their queue are that thread's
    let source = glib::idle_source_new(Some("neodesk start-up work"), glib::Priority::LOW, || {
        let step = QUEUE.with(|queue| queue.borrow_mut().pop_front()); // released before the step runs
        if let Some(step) = step {
            let begun = std::time::Instant::now();
            step();
            let what = take_name();
            if crate::trace::enabled() {
                let ms = begun.elapsed().as_secs_f64() * 1000.0;
                crate::trace::startup(&format!("warm-up step: {ms:.1} ms: {what}"));
            }
        }
        if pending() {
            glib::ControlFlow::Continue
        } else {
            let after = AFTER.with(|after| std::mem::take(&mut *after.borrow_mut()));
            if after.is_empty() {
                RUNNING.with(|running| running.set(false));
                return glib::ControlFlow::Break;
            }
            QUEUE.with(|queue| queue.borrow_mut().extend(after)); // the work for after the rest, now the rest is done
            glib::ControlFlow::Continue
        }
    });
    source.attach(Some(&glib::MainContext::ref_thread_default()));
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::{Step, UNNAMED, add, after_all, name, named, next, pending, take_name, then};

    type Seen = Rc<RefCell<Vec<&'static str>>>;

    fn record(seen: &Seen, name: &'static str) -> Step {
        let seen = Rc::clone(seen);
        Box::new(move || seen.borrow_mut().push(name))
    }

    /// Queue with `queue` on a context of the test's own, then run the steps one turn at a time: what each turn did.
    fn turns(queue: impl FnOnce(&Seen)) -> Vec<Vec<&'static str>> {
        let context = glib::MainContext::new();
        let seen: Seen = Rc::default();
        let mut turns = Vec::new();
        context
            .with_thread_default(|| {
                queue(&seen);
                while pending() {
                    context.iteration(true);
                    turns.push(seen.take());
                }
            })
            .unwrap_or_else(|err| unreachable!("the test's context is its own: {err}"));
        turns
    }

    #[test]
    fn steps_run_one_per_turn_in_order_and_a_steps_follow_ups_come_before_the_rest() {
        let turns = turns(|seen| {
            add([record(seen, "a"), record(seen, "b")]);
            let (inner, follow) = (Rc::clone(seen), Rc::clone(seen));
            then(move || {
                inner.borrow_mut().push("c");
                next([record(&follow, "c1"), record(&follow, "c2")]);
            });
            add([record(seen, "d")]);
        });
        assert_eq!(turns, [vec!["a"], vec!["b"], vec!["c"], vec!["c1"], vec!["c2"], vec!["d"]]);
    }

    #[test]
    fn work_for_after_all_waits_for_every_step_even_those_queued_later() {
        let turns = turns(|seen| {
            let later = Rc::clone(seen);
            add([
                record(seen, "a"),
                Box::new(move || {
                    later.borrow_mut().push("b");
                    add([record(&later, "c")]); // queued by a step, after the work for after all was
                }),
            ]);
            after_all({
                let seen = Rc::clone(seen);
                move || seen.borrow_mut().push("after")
            });
        });
        assert_eq!(turns, [vec!["a"], vec!["b"], vec!["c"], vec!["after"]]);
        assert_eq!(turns_after_all_alone(), [vec!["alone"]], "with nothing queued it runs at once (next turn)");
    }

    fn turns_after_all_alone() -> Vec<Vec<&'static str>> {
        turns(|seen| {
            let seen = Rc::clone(seen);
            after_all(move || seen.borrow_mut().push("alone"));
        })
    }

    #[test]
    fn a_step_names_itself_and_the_next_starts_unnamed() {
        named("the launcher: prepared", || {})();
        assert_eq!(take_name(), "the launcher: prepared");
        assert_eq!(take_name(), UNNAMED, "a name is the one step's");
        name("a view drawn ahead");
        name("its second part"); // the last name given is the step's
        assert_eq!(take_name(), "its second part");
    }

    #[test]
    fn steps_queued_after_the_queue_ran_dry_run_too() {
        assert_eq!(turns(|seen| add([record(seen, "a")])), [vec!["a"]]);
        assert_eq!(
            turns(|seen| then({
                let seen = Rc::clone(seen);
                move || seen.borrow_mut().push("b")
            })),
            [vec!["b"]]
        );
    }
}
