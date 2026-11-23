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

thread_local! {
    static QUEUE: RefCell<VecDeque<Step>> = RefCell::default();
    static RUNNING: Cell<bool> = const { Cell::new(false) };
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
            if crate::trace::enabled() {
                crate::trace::startup(&format!("warm-up step: {:.1} ms", begun.elapsed().as_secs_f64() * 1000.0));
            }
        }
        if pending() {
            glib::ControlFlow::Continue
        } else {
            RUNNING.with(|running| running.set(false));
            glib::ControlFlow::Break
        }
    });
    source.attach(Some(&glib::MainContext::ref_thread_default()));
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::{Step, add, next, pending, then};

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
