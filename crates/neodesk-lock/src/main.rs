// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-lock` binary entry point.

use std::process::ExitCode;
use std::sync::Arc;

use neodesk_core::paths;
use neodesk_lock::{config, ui};
use neodesk_pam::pin;
use neodesk_pam::refusal::Proof;
use neodesk_services::polkit;

fn current_username() -> String {
    let uid = polkit::current_uid();
    if let Some((username, _)) = polkit::resolve_uid(uid) {
        return username;
    }
    std::env::var("USER").unwrap_or_default()
}

fn main() -> ExitCode {
    // Lock screen must appear immediately with zero D-Bus portal queries.
    gtk::disable_portals();
    if gtk::init().is_err() {
        glib::g_critical!("neodesk-lock", "GTK initialization failed");
        return ExitCode::FAILURE;
    }
    let Ok(dirs) = paths::resolve() else {
        glib::g_critical!("neodesk-lock", "could not resolve XDG directories");
        return ExitCode::FAILURE;
    };
    let resolved = config::load(&dirs);
    let username = current_username();
    let service = neodesk_pam::resolve_service();
    let auth: ui::Authenticator = Arc::new(move |user, password| {
        let proof = Proof::typed(pin::read_system_pin_meta(user).is_some_and(|meta| meta.enabled));
        neodesk_pam::authenticate(service, user, password, proof).map_err(|err| err.message)?;
        neodesk_lock::keyring::sync_after_token_unlock(password);
        Ok(())
    });
    let code = ui::run(&username, &resolved, auth);
    if code == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}
