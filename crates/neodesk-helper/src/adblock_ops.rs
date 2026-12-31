// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The ad blocker's switch and its allowed names (`neodesk_core::adblock`):
//! - `adblock <on|off>` — starts or stops the service that `systemd-resolved` asks before every lookup
//! - `adblock-allow <name>` — never blocks this name and the names below it
//! - `adblock-disallow <name>` — takes a name off that list again

use std::collections::BTreeSet;
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;

use neodesk_core::adblock::{self, SERVICE_UNIT, SOCKET_UNIT, UPDATE_TIMER};

use crate::security_ops::{private_dns_is_on, quiet_systemctl, release_resolved, reload_units_later, use_resolved};
use crate::{Environment, HelperError};

const UPDATE_UNIT: &str = "neodesk-adblock-update.service";
/// Switching on fetches a new list if the last one is older than this.
const LIST_LIFETIME: Duration = Duration::from_hours(7 * 24);
/// More names than anyone allows by hand.
const MOST_ALLOWED: usize = 1000;

fn systemctl(env: &mut Environment<'_>, args: &[&str]) -> Result<(), HelperError> {
    match quiet_systemctl(env, args) {
        0 => Ok(()),
        code => Err(HelperError::Failed(format!("systemctl {} exited with status {code}", args.join(" ")))),
    }
}

fn stop(env: &mut Environment<'_>) -> Result<(), HelperError> {
    let stopped = systemctl(env, &["disable", "--now", "--no-reload", SOCKET_UNIT, UPDATE_TIMER])
        // An update that is still running would start the service again.
        .and_then(|()| systemctl(env, &["stop", UPDATE_UNIT, SERVICE_UNIT]));
    if private_dns_is_on(env) { stopped } else { stopped.and(release_resolved(env)) }
}

/// Switch the ad blocker on or off.
pub(crate) fn adblock(mode: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    let switched = switch(mode, env);
    if !matches!(switched, Err(HelperError::Refused(_))) {
        reload_units_later(env);
    }
    switched
}

fn switch(mode: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    match mode {
        "on" => {
            let started = use_resolved(env)
                .and_then(|()| systemctl(env, &["enable", "--now", "--no-reload", SOCKET_UNIT, UPDATE_TIMER]))
                .and_then(|()| systemctl(env, &["start", SERVICE_UNIT]));
            if let Err(err) = started {
                // Lookups go on as before; the message is about what failed first.
                let _ = stop(env);
                return Err(err);
            }
            let updated = fs::metadata(env.adblock_files.updated()).and_then(|list| list.modified());
            if !updated.is_ok_and(|at| at.elapsed().is_ok_and(|age| age < LIST_LIFETIME)) {
                // Without a network the timer gets it later; the list from the package is in use until then.
                let _ = systemctl(env, &["start", "--no-block", UPDATE_UNIT]);
            }
        }
        "off" => stop(env)?,
        _ => return Err(HelperError::Refused(format!("adblock mode must be 'on' or 'off', got {mode:?}"))),
    }
    let _ = writeln!(std::io::stdout(), "Ad blocker switched {mode}.");
    Ok(())
}

/// Put `name` on the list of names that are never blocked, or take it off (`allow` is false).
pub(crate) fn set_allowed(name: &str, allow: bool, env: &mut Environment<'_>) -> Result<(), HelperError> {
    if adblock::host_name(name).as_deref() != Some(name) {
        return Err(HelperError::Refused(format!("not a host name in lower case: {name:?}")));
    }
    let path = env.adblock_files.allowed();
    let mut names: BTreeSet<String> = match fs::read_to_string(&path) {
        Ok(text) => adblock::names(&text).collect(),
        Err(err) if err.kind() == ErrorKind::NotFound => BTreeSet::new(),
        Err(err) => return Err(err.into()),
    };
    if allow {
        names.insert(name.to_owned());
    } else {
        names.remove(name);
    }
    if names.len() > MOST_ALLOWED {
        return Err(HelperError::Refused(format!("no more than {MOST_ALLOWED} names can be allowed")));
    }
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut text = "# Names the ad blocker never blocks. Managed by NeoDesk Settings -> Network.\n".to_owned();
    for name in names {
        text.push_str(&name);
        text.push('\n');
    }
    let new = path.with_extension("neodesk-tmp");
    fs::write(&new, text)?;
    fs::set_permissions(&new, fs::Permissions::from_mode(0o644))?;
    fs::rename(&new, &path)?;
    if env.adblock_files.status().on {
        systemctl(env, &["try-reload-or-restart", SERVICE_UNIT])?;
    }
    let _ = writeln!(std::io::stdout(), "{name}: {}.", if allow { "never blocked" } else { "blocked if listed" });
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::Path;

    use super::*;
    use crate::{EXIT_OK, EXIT_REFUSED, run_with};

    /// Plays systemd: enabling the socket makes its link, `systemd-resolved` is off until it is enabled.
    struct Systemd {
        root: std::path::PathBuf,
        calls: RefCell<Vec<String>>,
        resolved: RefCell<bool>,
        fails: &'static str,
    }

    impl Systemd {
        fn new(root: &Path, resolved: bool, fails: &'static str) -> Self {
            let calls = RefCell::new(Vec::new());
            Self { root: root.to_path_buf(), calls, resolved: RefCell::new(resolved), fails }
        }

        fn run(&self, argv: &[&str]) -> i32 {
            // What systemctl says would be shown to the user when something fails.
            assert!(!argv[0].ends_with("/systemctl") || argv.contains(&"--quiet"), "{argv:?}");
            let call = argv[1..].join(" ").replace(" --quiet --no-warn", "");
            self.calls.borrow_mut().push(call.clone());
            if !self.fails.is_empty() && call.contains(self.fails) {
                return 1;
            }
            let link = self.root.join("etc/systemd/system/sockets.target.wants/neodesk-adblock.socket");
            match (argv[1], call.contains(SOCKET_UNIT), call.contains("systemd-resolved.service")) {
                ("enable", true, _) => {
                    fs::create_dir_all(link.parent().unwrap()).unwrap();
                    fs::write(link, "").unwrap();
                }
                ("disable", true, _) => drop(fs::remove_file(link)),
                ("enable", _, true) => *self.resolved.borrow_mut() = true,
                ("disable", _, true) => *self.resolved.borrow_mut() = false,
                ("is-enabled", _, true) => return i32::from(!*self.resolved.borrow()),
                _ => {}
            }
            0
        }

        fn act(&self, words: &[&str]) -> u8 {
            let mut run = |argv: &[&str]| self.run(argv);
            let mut env = crate::tests::test_env_with_security(&self.root, &mut run);
            let words: Vec<String> = words.iter().map(|word| (*word).to_owned()).collect();
            run_with(&words, &mut env)
        }

        fn on(&self) -> bool {
            adblock::Files::below(&self.root).status().on
        }

        fn network_manager_uses_resolved(&self) -> bool {
            self.root.join("etc/NetworkManager/conf.d/20-neodesk-dns.conf").exists()
        }
    }

    #[test]
    fn the_switch_turns_lookups_through_resolved_on_and_off() {
        let dir = tempfile::tempdir().unwrap();
        let systemd = Systemd::new(dir.path(), false, "");
        for bad in ["", "On", "restart", "on;id"] {
            assert_eq!(systemd.act(&["adblock", bad]), EXIT_REFUSED, "{bad}");
        }
        assert!(systemd.calls.borrow().is_empty());

        assert_eq!(systemd.act(&["adblock", "on"]), EXIT_OK);
        assert!(systemd.on() && systemd.network_manager_uses_resolved() && *systemd.resolved.borrow());
        assert!(systemd.calls.borrow().iter().any(|call| call.contains(UPDATE_UNIT)), "no list was fetched yet");
        assert_eq!(systemd.act(&["adblock", "off"]), EXIT_OK);
        assert!(!systemd.on() && !systemd.network_manager_uses_resolved() && !*systemd.resolved.borrow());
        let calls = systemd.calls.borrow();
        assert!(calls.iter().any(|call| call.starts_with("stop") && call.contains(UPDATE_UNIT)), "{calls:?}");
        assert!(
            calls.contains(&"stop systemd-resolved*.socket".to_owned()),
            "a lookup would start it again: {calls:?}"
        );
    }

    #[test]
    fn a_resolved_that_ran_before_keeps_running() {
        let dir = tempfile::tempdir().unwrap();
        let systemd = Systemd::new(dir.path(), true, "");
        assert_eq!(systemd.act(&["adblock", "on"]), EXIT_OK);
        assert_eq!(systemd.act(&["adblock", "off"]), EXIT_OK);
        assert!(*systemd.resolved.borrow());
        assert!(!systemd.calls.borrow().iter().any(|call| call.starts_with("stop systemd-resolved")));
    }

    /// systemd needs up to a second to read all units again, and someone waits for the switch.
    #[test]
    fn a_switch_waits_for_no_reload_of_systemd() {
        let dir = tempfile::tempdir().unwrap();
        let systemd = Systemd::new(dir.path(), false, "");
        for words in [["adblock", "on"], ["adblock", "off"], ["dns-mode", "quad9"], ["dns-mode", "auto"]] {
            systemd.calls.borrow_mut().clear();
            assert_eq!(systemd.act(&words), EXIT_OK);
            let calls = systemd.calls.borrow();
            let waits = |call: &&String| {
                call.starts_with("daemon-reload")
                    || (call.starts_with("enable") || call.starts_with("disable")) && !call.contains("--no-reload")
            };
            assert_eq!(calls.iter().find(waits), None, "{words:?}");
            assert_eq!(calls.last().unwrap(), "--quiet --no-block --collect /usr/bin/systemctl daemon-reload");
        }
    }

    #[test]
    fn encrypted_dns_and_the_ad_blocker_leave_each_other_running() {
        let dir = tempfile::tempdir().unwrap();
        let systemd = Systemd::new(dir.path(), false, "");
        assert_eq!(systemd.act(&["adblock", "on"]), EXIT_OK);
        assert_eq!(systemd.act(&["dns-mode", "quad9"]), EXIT_OK);
        assert_eq!(systemd.act(&["dns-mode", "auto"]), EXIT_OK);
        assert!(systemd.on() && systemd.network_manager_uses_resolved() && *systemd.resolved.borrow());

        assert_eq!(systemd.act(&["dns-mode", "quad9"]), EXIT_OK);
        assert_eq!(systemd.act(&["adblock", "off"]), EXIT_OK);
        assert!(!systemd.on() && systemd.network_manager_uses_resolved() && *systemd.resolved.borrow());
        assert_eq!(systemd.act(&["dns-mode", "auto"]), EXIT_OK);
        assert!(!systemd.network_manager_uses_resolved() && !*systemd.resolved.borrow());
    }

    #[test]
    fn a_failed_start_leaves_lookups_as_they_were() {
        let dir = tempfile::tempdir().unwrap();
        let systemd = Systemd::new(dir.path(), false, "enable --now --no-reload neodesk-adblock.socket");
        assert_ne!(systemd.act(&["adblock", "on"]), EXIT_OK);
        assert!(!systemd.on() && !systemd.network_manager_uses_resolved() && !*systemd.resolved.borrow());
    }

    #[test]
    fn allowed_names_are_kept_sorted_and_the_service_reads_them() {
        let dir = tempfile::tempdir().unwrap();
        let systemd = Systemd::new(dir.path(), false, "");
        for bad in ["", "Shop.example", "shop", "shop.example\nads.example", "../passwd", "https://shop.example"] {
            assert_eq!(systemd.act(&["adblock-allow", bad]), EXIT_REFUSED, "{bad:?}");
        }
        let allowed = || adblock::Files::below(dir.path()).status().allowed;
        for name in ["shop.example", "cdn.example", "shop.example"] {
            assert_eq!(systemd.act(&["adblock-allow", name]), EXIT_OK);
        }
        assert_eq!(allowed(), ["cdn.example", "shop.example"]);
        assert!(systemd.calls.borrow().is_empty(), "the blocker is off");
        assert_eq!(systemd.act(&["adblock", "on"]), EXIT_OK);
        assert_eq!(systemd.act(&["adblock-disallow", "shop.example"]), EXIT_OK);
        assert_eq!(allowed(), ["cdn.example"]);
        assert_eq!(systemd.calls.borrow().last().unwrap(), "try-reload-or-restart neodesk-adblock.service");
    }
}
