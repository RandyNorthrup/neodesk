// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

#![allow(clippy::unwrap_used)] // a failed step fails the test
//! Names on a bus, and what happens to them when the bus goes away (#455).

mod private_bus;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use neodesk_core::bus_names::{OwnedName, WatchedName};

use private_bus::{connect, private_bus};

const NAME: &str = "org.neodesk.Test";
const PATIENCE: Duration = Duration::from_secs(10);
const SHORTLY: Duration = Duration::from_millis(5);

/// Run `test` with a main context of its own, where its callbacks arrive.
fn on_a_loop(test: impl FnOnce(&glib::MainContext)) {
    let context = glib::MainContext::new();
    context.with_thread_default(|| test(&context)).unwrap();
}

/// What was heard of [`NAME`]: who has it, or `None` when it vanished.
type Heard = Rc<RefCell<Vec<Option<String>>>>;

fn watch(connection: &gio::DBusConnection) -> (Heard, WatchedName) {
    let heard = Heard::default();
    let (here, gone) = (Rc::clone(&heard), Rc::clone(&heard));
    let watched = WatchedName::new(
        connection,
        NAME,
        move |_, owner| here.borrow_mut().push(Some(owner.to_owned())),
        move || gone.borrow_mut().push(None),
    );
    (heard, watched)
}

#[track_caller]
fn wait_until_heard(context: &glib::MainContext, heard: &Heard, expected: &[Option<String>]) {
    let start = Instant::now();
    while *heard.borrow() != expected {
        assert!(start.elapsed() < PATIENCE, "heard {:?}, expected {expected:?}", heard.borrow());
        if !context.iteration(false) {
            std::thread::sleep(SHORTLY);
        }
    }
}

#[test]
fn a_name_is_had_and_followed_until_the_value_is_dropped() {
    on_a_loop(|context| {
        let bus = private_bus();
        let (one, other) = (connect(&bus), connect(&bus));
        let (heard, watched) = watch(&other);
        wait_until_heard(context, &heard, &[None]);
        let unique = Some(one.unique_name().unwrap().to_string());
        let owned = OwnedName::new(&one, NAME, gio::BusNameOwnerFlags::NONE);
        wait_until_heard(context, &heard, &[None, unique.clone()]);
        drop(owned);
        wait_until_heard(context, &heard, &[None, unique.clone(), None]);
        drop(watched);
        let (again, _watched) = watch(&other);
        wait_until_heard(context, &again, &[None]);
        let _owned = OwnedName::new(&one, NAME, gio::BusNameOwnerFlags::NONE);
        wait_until_heard(context, &again, &[None, unique.clone()]);
        assert_eq!(*heard.borrow(), [None, unique, None], "nobody listens there anymore");
    });
}

#[test]
fn a_bus_that_goes_away_takes_its_names_with_it_and_not_the_program() {
    on_a_loop(|context| {
        let mut bus = private_bus();
        let connection = connect(&bus);
        let owned = OwnedName::new(&connection, NAME, gio::BusNameOwnerFlags::NONE);
        let (heard, watched) = watch(&connection);
        let unique = Some(connection.unique_name().unwrap().to_string());
        wait_until_heard(context, &heard, std::slice::from_ref(&unique));
        bus.daemon.kill().unwrap();
        wait_until_heard(context, &heard, &[unique, None]);
        assert!(connection.is_closed());
        drop((owned, watched));
    });
}
