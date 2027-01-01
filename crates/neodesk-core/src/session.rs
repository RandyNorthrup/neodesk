// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Ending the session: logging out, restarting, and shutting down.
//!
//! The desktop process does it, because every app has to close first and may have a question for the user. Whoever
//! offers it (the power menu, the top bar, a shortcut, `neodesk session`) asks the desktop process.

use std::time::Duration;

use crate::{ipc, paths};

/// The request the desktop process answers, and the argument that says how the session ends.
pub const REQUEST: &str = "session";
/// See [`REQUEST`].
pub const ARGUMENT: &str = "action";
/// The desktop process answers at once, before anything closes. Without an answer by then it hangs.
const ANSWERS_WITHIN: Duration = Duration::from_secs(5);

/// How the session ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// Back to the sign-in screen.
    LogOut,
    /// The PC starts again.
    Restart,
    /// The PC turns off.
    ShutDown,
}

impl Ending {
    /// All of them.
    pub const ALL: [Self; 3] = [Self::LogOut, Self::Restart, Self::ShutDown];

    /// Its name in `neodesk session <name>`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::LogOut => "log-out",
            Self::Restart => "restart",
            Self::ShutDown => "shut-down",
        }
    }

    /// The one called `name`.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|ending| ending.name() == name)
    }
}

/// Ask the desktop process to end the session, once every app has closed. `false`: it does not run, or it hangs.
/// The caller then ends the session itself. This waits for the answer.
#[must_use]
pub fn ask_desktop(ending: Ending) -> bool {
    let request = ipc::Request::new(REQUEST).with(ARGUMENT, ending.name());
    paths::resolve().is_ok_and(|dirs| {
        dirs.socket(ipc::WARM_SOCKET).is_ok_and(|socket| ipc::call(&socket, &request, ANSWERS_WITHIN).is_ok())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_ending_has_a_name_of_its_own() {
        for ending in Ending::ALL {
            assert_eq!(Ending::named(ending.name()), Some(ending));
        }
        assert_eq!(Ending::named("sleep"), None);
    }
}
