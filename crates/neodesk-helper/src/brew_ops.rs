// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Privileged administrator-only Homebrew prefix initialization & reconciliation
//! (`neodesk-helper brew-init` / `neodesk-helper brew-reconcile`, `#186`).
//!
//! Creates and maintains `/home/linuxbrew/.linuxbrew` (`2775 root:wheel` with default POSIX ACL
//! `d:g:wheel:rwX,g:wheel:rwX,d:o::r-X,o::r-X`), granting write access **strictly to local
//! administrators (`wheel`)** directly without a secondary group that could drift out of sync.
//! Reconciling ownership (`chown -R root:wheel` + `setfacl -R -b` + group-only ACL) ensures
//! an administrator who is later removed from `wheel` immediately loses write control over
//! files they previously installed, preventing standard-user -> administrator local privilege
//! escalation via shared `PATH` or shell completion directories.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::{Environment, HelperError};

const ADMIN_GROUP: &str = "wheel";
const LINUXBREW_PARENT: &str = "/home/linuxbrew";
const LINUXBREW_PREFIX: &str = "/home/linuxbrew/.linuxbrew";
const LINUXBREW_REPO: &str = "/home/linuxbrew/.linuxbrew/Homebrew";
const LINUXBREW_TAPS_GLOB: &str = "/home/linuxbrew/.linuxbrew/Homebrew/Library/Taps/*";

const CHOWN: &str = "/usr/bin/chown";
const SETFACL: &str = "/usr/bin/setfacl";
const GIT: &str = "/usr/bin/git";

fn resolve_calling_human_user(env: &Environment<'_>) -> Result<String, HelperError> {
    let uid = env
        .caller_uid_override
        .or_else(|| std::env::var("PKEXEC_UID").ok().and_then(|v| v.trim().parse::<u32>().ok()))
        .ok_or_else(|| HelperError::Refused("brew-init requires an authenticated local administrator".to_owned()))?;

    if uid < 1000 {
        return Err(HelperError::Refused(format!("brew-init refused for system uid {uid}")));
    }

    let passwd = fs::read_to_string(&env.passwd_file)?;
    for line in passwd.lines() {
        let mut fields = line.split(':');
        let Some(name) = fields.next() else { continue };
        let _pw = fields.next();
        let Some(uid_str) = fields.next() else { continue };
        if uid_str.parse::<u32>().ok() == Some(uid) {
            if name == "guest" || name == "nobody" || name.is_empty() {
                return Err(HelperError::Refused(format!("brew-init refused for account {name:?}")));
            }
            if !name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')) {
                return Err(HelperError::Refused(format!("invalid username {name:?}")));
            }
            return Ok(name.to_owned());
        }
    }
    Err(HelperError::Refused(format!("no local account found for uid {uid}")))
}

fn group_members(group_file: &Path, group: &str) -> Vec<String> {
    let Ok(raw) = fs::read_to_string(group_file) else {
        return Vec::new();
    };
    for line in raw.lines() {
        let mut fields = line.split(':');
        if fields.next() != Some(group) {
            continue;
        }
        let _pw = fields.next();
        let _gid = fields.next();
        return fields
            .next()
            .unwrap_or("")
            .split(',')
            .map(str::trim)
            .filter(|m| !m.is_empty())
            .map(str::to_owned)
            .collect();
    }
    Vec::new()
}

fn user_in_group(group_file: &Path, group: &str, username: &str) -> bool {
    group_members(group_file, group).iter().any(|m| m == username)
}

fn ensure_safe_directories(env: &mut Environment<'_>) {
    for dir in [LINUXBREW_REPO, LINUXBREW_TAPS_GLOB] {
        let exists = fs::read_to_string("/etc/gitconfig").is_ok_and(|raw| raw.contains(dir));
        if !exists {
            let _ = (env.run)(&[GIT, "config", "--system", "--add", "safe.directory", dir]);
        }
    }
}

fn reconcile_homebrew_prefix(env: &mut Environment<'_>, real_system: bool) -> Result<(), HelperError> {
    let owner_group = format!("root:{ADMIN_GROUP}");
    let code = (env.run)(&[CHOWN, "-R", &owner_group, "--", LINUXBREW_PREFIX]);
    if code != 0 {
        return Err(HelperError::Failed(format!("chown {owner_group} {LINUXBREW_PREFIX} failed (exit {code})")));
    }

    if real_system {
        fs::set_permissions(LINUXBREW_PREFIX, fs::Permissions::from_mode(0o2775))?;
    }

    // Strip all extended per-user ACLs so no demoted or removed account can retain write access,
    // then apply strict group-only (`wheel`) recursive + default ACLs.
    let _ = (env.run)(&[SETFACL, "-R", "-b", "--", LINUXBREW_PREFIX]);
    let acl_spec = format!("g:{ADMIN_GROUP}:rwX,o::r-X");
    let _ = (env.run)(&[SETFACL, "-R", "-m", &acl_spec, "--", LINUXBREW_PREFIX]);
    let _ = (env.run)(&[SETFACL, "-R", "-d", "-m", &acl_spec, "--", LINUXBREW_PREFIX]);

    ensure_safe_directories(env);
    Ok(())
}

/// Initialize or reconcile the shared `/home/linuxbrew/.linuxbrew` prefix strictly for administrators (`wheel`).
///
/// Standard and guest accounts remain able to execute installed Homebrew programs (`0755`/`o::r-X`),
/// but cannot write to the shared prefix or escalate privileges through shared `PATH`/completions.
pub(crate) fn brew_init(env: &mut Environment<'_>) -> Result<(), HelperError> {
    let username = resolve_calling_human_user(env)?;

    // Only administrators (`wheel`) may write to the shared system Homebrew prefix.
    if !user_in_group(&env.group_file, ADMIN_GROUP, &username) {
        return Err(HelperError::Refused(format!(
            "brew-init refused: only administrators ({ADMIN_GROUP}) may modify the shared Homebrew prefix (caller {username:?})"
        )));
    }

    // Refuse accounts that have an active administrator restriction policy.
    let restriction_file = env.restrictions_dir.join(format!("{username}.toml"));
    if restriction_file.is_file() {
        return Err(HelperError::Refused(format!(
            "brew-init refused: account {username:?} is managed by administrator restrictions"
        )));
    }

    // Create /home/linuxbrew (0755) and /home/linuxbrew/.linuxbrew (2775 root:wheel) only when
    // running against real /etc/passwd (unit tests use temp passwd_file and assert runner calls).
    let real_system = env.passwd_file == Path::new("/etc/passwd");
    if real_system {
        fs::create_dir_all(LINUXBREW_PARENT)?;
        fs::set_permissions(LINUXBREW_PARENT, fs::Permissions::from_mode(0o755))?;
        fs::create_dir_all(LINUXBREW_PREFIX)?;
    }

    reconcile_homebrew_prefix(env, real_system)
}

/// Root-only reconciliation triggered automatically when `/etc/group` changes
/// (`neodesk-brew-reconcile.path` / `.service`) or during package upgrades.
///
/// Reclaims all files under `/home/linuxbrew/.linuxbrew` back to `root:wheel` and resets ACLs
/// strictly to `g:wheel:rwX,o::r-X` so a demoted administrator immediately loses write access to
/// files they previously created.
pub(crate) fn brew_reconcile(env: &mut Environment<'_>) -> Result<(), HelperError> {
    let pkexec_caller =
        env.caller_uid_override.or_else(|| std::env::var("PKEXEC_UID").ok().and_then(|v| v.trim().parse::<u32>().ok()));
    if pkexec_caller.is_some_and(|uid| uid != 0) {
        return Err(HelperError::Refused("brew-reconcile is reserved for root system services".to_owned()));
    }

    let real_system = env.passwd_file == Path::new("/etc/passwd");
    if real_system {
        let Ok(meta) = fs::symlink_metadata(LINUXBREW_PREFIX) else {
            return Ok(());
        };
        if !meta.file_type().is_dir() {
            return Err(HelperError::Refused(format!("{LINUXBREW_PREFIX} is not a real directory")));
        }
    }

    reconcile_homebrew_prefix(env, real_system)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::rc::Rc;

    use crate::tests::test_env;
    use crate::{EXIT_OK, EXIT_REFUSED, run_with};

    fn words(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn brew_init_uses_wheel_directly_and_refuses_non_admins_and_restricted_users() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: Rc<RefCell<Vec<Vec<String>>>> = Rc::new(RefCell::new(Vec::new()));
        let calls_ref = Rc::clone(&calls);
        let mut run = move |argv: &[&str]| -> i32 {
            calls_ref.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = test_env(dir.path(), &mut run);
        fs::write(
            &env.passwd_file,
            "root:x:0:0::/root:/bin/bash\n\
             boss:x:1000:1000::/home/boss:/bin/bash\n\
             guest:x:1001:1001::/home/guest:/bin/bash\n\
             sam:x:1002:1002::/home/sam:/bin/bash\n\
             exadmin:x:1003:1003::/home/exadmin:/bin/bash\n\
             kid:x:1004:1004::/home/kid:/bin/bash\n",
        )
        .expect("passwd");
        fs::write(&env.group_file, "wheel:x:998:boss,kid\n").expect("group");
        fs::create_dir_all(&env.restrictions_dir).expect("restrictions");
        fs::write(env.restrictions_dir.join("kid.toml"), "enabled = true\n").expect("kid policy");

        // Root refused on brew-init
        env.caller_uid_override = Some(0);
        assert_eq!(run_with(&words(&["brew-init"]), &mut env), EXIT_REFUSED);

        // Guest refused
        env.caller_uid_override = Some(1001);
        assert_eq!(run_with(&words(&["brew-init"]), &mut env), EXIT_REFUSED);

        // Standard (non-wheel) user `sam` refused
        env.caller_uid_override = Some(1002);
        assert_eq!(run_with(&words(&["brew-init"]), &mut env), EXIT_REFUSED);

        // Demoted non-wheel user `exadmin` refused
        env.caller_uid_override = Some(1003);
        assert_eq!(run_with(&words(&["brew-init"]), &mut env), EXIT_REFUSED);

        // Restricted user refused even if in wheel
        env.caller_uid_override = Some(1004);
        assert_eq!(run_with(&words(&["brew-init"]), &mut env), EXIT_REFUSED);
        assert!(calls.borrow().is_empty(), "refused callers must execute zero commands");

        // Valid administrator `boss` succeeds with root:wheel ownership & group-only ACL (no per-user ACL!)
        env.caller_uid_override = Some(1000);
        assert_eq!(run_with(&words(&["brew-init"]), &mut env), EXIT_OK);
        let invoked = calls.borrow();
        assert!(
            invoked.iter().any(|c| c == &["/usr/bin/chown", "-R", "root:wheel", "--", "/home/linuxbrew/.linuxbrew"])
        );
        assert!(invoked.iter().any(|c| c == &["/usr/bin/setfacl", "-R", "-b", "--", "/home/linuxbrew/.linuxbrew"]));
        assert!(
            invoked
                .iter()
                .any(|c| c
                    == &["/usr/bin/setfacl", "-R", "-m", "g:wheel:rwX,o::r-X", "--", "/home/linuxbrew/.linuxbrew"])
        );
        assert!(invoked.iter().all(|c| {
            !c.iter()
                .any(|arg| arg.contains("u:boss") || arg.contains("linuxbrew") && !arg.starts_with("/home/linuxbrew"))
        }));
    }

    #[test]
    fn brew_reconcile_refuses_non_root_and_reclaims_files_for_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: Rc<RefCell<Vec<Vec<String>>>> = Rc::new(RefCell::new(Vec::new()));
        let calls_ref = Rc::clone(&calls);
        let mut run = move |argv: &[&str]| -> i32 {
            calls_ref.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = test_env(dir.path(), &mut run);

        env.caller_uid_override = Some(1000);
        assert_eq!(run_with(&words(&["brew-reconcile"]), &mut env), EXIT_REFUSED);
        assert!(calls.borrow().is_empty());

        env.caller_uid_override = Some(0);
        assert_eq!(run_with(&words(&["brew-reconcile"]), &mut env), EXIT_OK);
        let invoked = calls.borrow();
        assert!(
            invoked.iter().any(|c| c == &["/usr/bin/chown", "-R", "root:wheel", "--", "/home/linuxbrew/.linuxbrew"])
        );
        assert!(invoked.iter().any(|c| c == &["/usr/bin/setfacl", "-R", "-b", "--", "/home/linuxbrew/.linuxbrew"]));
    }
}
