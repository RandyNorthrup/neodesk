// SPDX-License-Identifier: MIT
// Copyright (c) 2027 Randy Northrup

#![allow(clippy::unwrap_used)] // a failed step fails the test
//! What a program serves on the bus answers from the moment the program has its name (issue #477).

use std::thread::{self, JoinHandle};
use std::time::Duration;

use neodesk_services::dbus;

#[path = "../../neodesk-core/tests/private_bus/mod.rs"]
mod private_bus;

use private_bus::{PrivateBus, connect, private_bus};

const PATH: &str = "/org/neodesk/Test";
const INTERFACE: &str = "org.neodesk.Test.Serving";
/// How many signals the program begins to follow as it starts, as the bar does.
const FOLLOWED: usize = 40;
/// Without an object server that listens from the start, about one round in five loses the call.
const ROUNDS: usize = 20;
/// How long the program is busy between two turns of its main loop, as the bar is while it builds its windows.
const BUSY: Duration = Duration::from_millis(20);
/// How long a call may take before it counts as never answered, in milliseconds.
const ANSWER_LIMIT: i32 = 3000;

mod served {
    #![allow(missing_docs)] // code the zbus interface macro generates

    pub struct Served;

    #[zbus::interface(name = "org.neodesk.Test.Serving")]
    impl Served {
        #[allow(clippy::unused_self)] // the shape zbus's interface macro requires
        fn hello(&self) -> bool {
            true
        }
    }
}

fn call(caller: &gio::DBusConnection, name: &str, interface: &str, method: &str) -> Result<(), glib::Error> {
    let flags = gio::DBusCallFlags::NO_AUTO_START;
    let none = gio::Cancellable::NONE;
    caller.call_sync(Some(name), PATH, interface, method, None, None, flags, ANSWER_LIMIT, none).map(|_| ())
}

/// Call the program again and again until it has `name`, and return how the first call that reached it ended.
fn first_call(caller: &gio::DBusConnection, name: &str) -> Result<(), glib::Error> {
    loop {
        match call(caller, name, INTERFACE, "Hello") {
            Err(error) if error.matches(gio::DBusError::NameHasNoOwner) => {}
            ended => return ended,
        }
    }
}

/// Run `program` with its connection to `bus` on a main loop of its own until `calling` has ended.
fn run_until<T, P>(bus: &PrivateBus, calling: JoinHandle<T>, program: impl FnOnce(&zbus::Connection) -> P) -> T {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let address = zbus::Address::try_from(bus.address.as_str());
            let connection = context.block_on(dbus::connect(address)).unwrap();
            let _running = program(&connection);
            while !calling.is_finished() {
                context.iteration(false);
                thread::sleep(BUSY);
            }
            calling.join().unwrap()
        })
        .unwrap()
}

#[test]
fn a_call_in_the_moment_the_program_gets_its_name_is_answered() {
    let bus = private_bus();
    for round in 0..ROUNDS {
        // A name of its own: the bus may still give the last round's to that round's program, which is about to end.
        let name = format!("org.neodesk.Test.Serving{round}");
        let caller = connect(&bus);
        let awaited = name.clone();
        let calling = thread::spawn(move || first_call(&caller, &awaited));
        let answered = run_until(&bus, calling, |connection| {
            let follow = |number: usize| {
                let rule = dbus::rule(None, Some(INTERFACE), Some(&format!("Signal{number}")), None);
                dbus::subscribe(connection, rule, |_| {}, || {})
            };
            let mut following = vec![follow(0)];
            let serving = connection.clone();
            dbus::spawn(async move {
                serving.object_server().at(PATH, served::Served).await.unwrap();
                serving.request_name(name).await.unwrap();
            });
            following.extend((1..FOLLOWED).map(follow));
            following
        });
        assert!(answered.is_ok(), "round {round}: {answered:?}");
    }
}

#[test]
fn a_program_that_serves_nothing_yet_answers_too() {
    let bus = private_bus();
    let caller = connect(&bus);
    let (tell, told) = std::sync::mpsc::channel::<String>();
    let calling = thread::spawn(move || {
        let name = told.recv().unwrap();
        call(&caller, &name, "org.freedesktop.DBus.Peer", "Ping")
    });
    let answered = run_until(&bus, calling, |connection| {
        tell.send(connection.unique_name().unwrap().to_string()).unwrap();
    });
    assert!(answered.is_ok(), "{answered:?}");
}
