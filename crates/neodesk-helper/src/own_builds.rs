// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Arch packages that NeoDesk builds itself, under Arch's own name, because it needs a fix that Arch's build lacks.
//!
//! `[neodesk]` is the last repository in `pacman.conf`, so pacman never picks these builds by itself, and never holds
//! one back either: as soon as Arch has a newer version, a normal upgrade takes that one, and the programs that need
//! it work. NeoDesk's build of the new version follows when it is ready. This is the part that takes it: only when it
//! is newer than what is installed (`1:4.24.2-1.1` is newer than `1:4.24.2-1` and older than `1:4.24.2-2`).

use crate::{Environment, PACMAN};

const VERCMP: &str = "/usr/bin/vercmp";

/// The packages: `packaging/<name>/PKGBUILD` builds each of them.
pub(crate) const OWN_BUILDS: [&str; 1] = ["gtk4"];

/// What a program prints, or nothing when it fails.
pub(crate) type Ask = fn(&[&str]) -> Option<String>;

/// NeoDesk's builds that are newer than the installed packages, as pacman takes them (`neodesk/gtk4`).
fn newer(ask: Ask) -> Vec<String> {
    OWN_BUILDS
        .iter()
        .map(|name| (name, format!("neodesk/{name}")))
        .filter(|(name, ours)| {
            let installed = ask(&[PACMAN, "-Q", "--", name]);
            let installed = installed.as_deref().and_then(|line| line.split_whitespace().nth(1));
            let offered = ask(&[PACMAN, "-Sddp", "--print-format", "%v", "--", ours]);
            let (Some(installed), Some(offered)) = (installed, offered.as_deref().map(str::trim)) else {
                return false;
            };
            ask(&[VERCMP, offered, installed]).is_some_and(|order| order.trim() == "1")
        })
        .map(|(_, ours)| ours)
        .collect()
}

/// Install NeoDesk's builds where they are newer; pacman's exit code, 0 when there is nothing to do.
pub(crate) fn take(env: &mut Environment<'_>) -> i32 {
    let ours = newer(env.ask);
    if ours.is_empty() {
        return 0;
    }
    let mut argv = vec![PACMAN, "-S", "--noconfirm", "--"];
    argv.extend(ours.iter().map(String::as_str));
    (env.run)(&argv)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::tests::test_env;
    use crate::{EXIT_FAILED, EXIT_OK, run_with};

    /// pacman and vercmp of a machine with `installed`, while `[neodesk]` offers 1:4.24.2-1.1.
    fn machine(argv: &[&str], installed: &str) -> String {
        match argv {
            [PACMAN, "-Q", "--", "gtk4"] => format!("gtk4 {installed}\n"),
            [PACMAN, "-Sddp", "--print-format", "%v", "--", "neodesk/gtk4"] => "1:4.24.2-1.1\n".to_owned(),
            [VERCMP, "1:4.24.2-1.1", "1:4.24.2-1"] => "1\n".to_owned(),
            [VERCMP, "1:4.24.2-1.1", "1:4.24.2-1.1"] => "0\n".to_owned(),
            [VERCMP, "1:4.24.2-1.1", "1:4.24.2-2"] => "-1\n".to_owned(),
            other => panic!("unexpected question {other:?}"),
        }
    }

    fn ran(command: &str, ask: Ask, code: i32) -> (u8, Vec<Vec<String>>) {
        let dir = tempfile::tempdir().expect("tempdir");
        let seen = RefCell::new(Vec::<Vec<String>>::new());
        let mut run = |argv: &[&str]| {
            seen.borrow_mut().push(argv.iter().map(|word| (*word).to_owned()).collect());
            if argv.contains(&"neodesk/gtk4") { code } else { 0 }
        };
        let mut env = test_env(dir.path(), &mut run);
        env.ask = ask;
        let exit = run_with(&[command.to_owned()], &mut env);
        (exit, seen.into_inner())
    }

    #[test]
    fn a_fixed_build_is_taken_only_when_it_is_newer() {
        let take = [PACMAN, "-S", "--noconfirm", "--", "neodesk/gtk4"].map(str::to_owned).to_vec();
        assert_eq!(
            ran("own-builds", |argv| Some(machine(argv, "1:4.24.2-1")), 0),
            (EXIT_OK, vec![take]),
            "Arch's own build"
        );
        assert_eq!(
            ran("own-builds", |argv| Some(machine(argv, "1:4.24.2-1.1")), 0),
            (EXIT_OK, vec![]),
            "already there"
        );
        assert_eq!(
            ran("own-builds", |argv| Some(machine(argv, "1:4.24.2-2")), 0),
            (EXIT_OK, vec![]),
            "never a downgrade"
        );
        assert_eq!(ran("own-builds", |_| None, 0), (EXIT_OK, vec![]), "no [neodesk], or no GTK");
    }

    #[test]
    fn an_upgrade_takes_the_fixed_builds_after_it() {
        let upgrade = [PACMAN, "-Syu", "--noconfirm"].map(str::to_owned).to_vec();
        let take = [PACMAN, "-S", "--noconfirm", "--", "neodesk/gtk4"].map(str::to_owned).to_vec();
        let both = vec![upgrade, take];
        assert_eq!(ran("system-upgrade", |argv| Some(machine(argv, "1:4.24.2-1")), 0), (EXIT_OK, both.clone()));
        let (exit, seen) = ran("system-upgrade", |argv| Some(machine(argv, "1:4.24.2-1")), 1);
        assert_eq!((exit, seen), (EXIT_OK, both.clone()), "the upgrade itself is done; the next one tries again");
        let (exit, _) = ran("own-builds", |argv| Some(machine(argv, "1:4.24.2-1")), 1);
        assert_eq!(exit, EXIT_FAILED);
    }
}
