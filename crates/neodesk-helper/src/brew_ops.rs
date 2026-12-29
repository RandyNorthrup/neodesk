// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Privileged administrator-only Homebrew prefix initialization (`neodesk-helper brew-init`, `#186`).
//!
//! Creates `/home/linuxbrew/.linuxbrew` (`2775 root:linuxbrew` with default POSIX ACL
//! `d:g:linuxbrew:rwx,g:linuxbrew:rwx,d:o::r-x,o::r-x`), ensures the `linuxbrew` group exists,
//! grants write access **strictly to local administrators (`wheel`)** while stripping any non-wheel
//! user from `linuxbrew` and from prefix ACLs (preventing standard-user -> administrator local
//! privilege escalation via shared `PATH` or shell completion directories), and marks
//! `/home/linuxbrew/.linuxbrew/Homebrew` (plus taps) as `safe.directory` in `/etc/gitconfig`.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::{Environment, HelperError};

const LINUXBREW_GROUP: &str = "linuxbrew";
const ADMIN_GROUP: &str = "wheel";
const LINUXBREW_PARENT: &str = "/home/linuxbrew";
const LINUXBREW_PREFIX: &str = "/home/linuxbrew/.linuxbrew";
const LINUXBREW_REPO: &str = "/home/linuxbrew/.linuxbrew/Homebrew";
const LINUXBREW_TAPS_GLOB: &str = "/home/linuxbrew/.linuxbrew/Homebrew/Library/Taps/*";

const GROUPADD: &str = "/usr/bin/groupadd";
const USERMOD: &str = "/usr/bin/usermod";
const GPASSWD: &str = "/usr/bin/gpasswd";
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

fn group_exists(group_file: &Path, name: &str) -> bool {
    fs::read_to_string(group_file).is_ok_and(|raw| raw.lines().any(|l| l.split(':').next() == Some(name)))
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
        // Idempotent: add only if not already present in /etc/gitconfig.
        let exists = fs::read_to_string("/etc/gitconfig").is_ok_and(|raw| raw.contains(dir));
        if !exists {
            let _ = (env.run)(&[GIT, "config", "--system", "--add", "safe.directory", dir]);
        }
    }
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

    if !group_exists(&env.group_file, LINUXBREW_GROUP) {
        let code = (env.run)(&[GROUPADD, "--system", LINUXBREW_GROUP]);
        if code != 0 && code != 9 {
            return Err(HelperError::Failed(format!("groupadd {LINUXBREW_GROUP} failed (exit {code})")));
        }
    }

    // Remove any accounts from `linuxbrew` that are no longer administrators (`wheel`) or are restricted,
    // and collect them so any lingering per-user ACL entries are stripped below.
    let existing_brew_members = group_members(&env.group_file, LINUXBREW_GROUP);
    let mut revoked_users = Vec::new();
    for member in existing_brew_members {
        let is_admin = user_in_group(&env.group_file, ADMIN_GROUP, &member);
        let is_restricted = env.restrictions_dir.join(format!("{member}.toml")).is_file();
        if !is_admin || is_restricted || member == "guest" || member == "nobody" {
            let _ = (env.run)(&[GPASSWD, "-d", &member, LINUXBREW_GROUP]);
            revoked_users.push(member);
        }
    }

    if !user_in_group(&env.group_file, LINUXBREW_GROUP, &username) {
        let code = (env.run)(&[USERMOD, "-aG", LINUXBREW_GROUP, "--", &username]);
        if code != 0 {
            return Err(HelperError::Failed(format!("usermod -aG {LINUXBREW_GROUP} {username} failed (exit {code})")));
        }
    }

    // Create /home/linuxbrew (0755) and /home/linuxbrew/.linuxbrew (2775 root:linuxbrew) only when
    // running against real /etc/passwd (unit tests use temp passwd_file and assert runner calls).
    let real_system = env.passwd_file == Path::new("/etc/passwd");
    if real_system {
        fs::create_dir_all(LINUXBREW_PARENT)?;
        fs::set_permissions(LINUXBREW_PARENT, fs::Permissions::from_mode(0o755))?;
        fs::create_dir_all(LINUXBREW_PREFIX)?;
    }

    let owner_group = format!("root:{LINUXBREW_GROUP}");
    let code = (env.run)(&[CHOWN, "-R", &owner_group, "--", LINUXBREW_PREFIX]);
    if code != 0 {
        return Err(HelperError::Failed(format!("chown {owner_group} {LINUXBREW_PREFIX} failed (exit {code})")));
    }

    if real_system {
        fs::set_permissions(LINUXBREW_PREFIX, fs::Permissions::from_mode(0o2775))?;
    }

    // Strip any lingering per-user ACLs for accounts that are no longer administrators.
    for revoked in &revoked_users {
        let drop_spec = format!("u:{revoked},d:u:{revoked}");
        let _ = (env.run)(&[SETFACL, "-R", "-x", &drop_spec, LINUXBREW_PREFIX]);
    }

    // Apply recursive + default POSIX ACL so new files/dirs inherit group rwx strictly for `linuxbrew`
    // (administrators only) and read/execute for others, plus immediate per-user ACL for the calling
    // administrator so `brew` works in their current session without logging out.
    let acl_spec = format!("g:{LINUXBREW_GROUP}:rwX,u:{username}:rwX,o::r-X");
    let _ = (env.run)(&[SETFACL, "-R", "-m", &acl_spec, LINUXBREW_PREFIX]);
    let _ = (env.run)(&[SETFACL, "-R", "-d", "-m", &acl_spec, LINUXBREW_PREFIX]);

    ensure_safe_directories(env);
    Ok(())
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
    fn brew_init_allows_only_wheel_admins_and_revokes_non_admin_members() {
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
        // Only `boss` and `kid` (restricted) are in wheel; `sam` is a standard user; `exadmin` was demoted
        // out of wheel but still lingers in `linuxbrew`.
        fs::write(&env.group_file, "wheel:x:998:boss,kid\nlinuxbrew:x:999:exadmin,sam\n").expect("group");
        fs::create_dir_all(&env.restrictions_dir).expect("restrictions");
        fs::write(env.restrictions_dir.join("kid.toml"), "enabled = true\n").expect("kid policy");

        // Root refused
        env.caller_uid_override = Some(0);
        assert_eq!(run_with(&words(&["brew-init"]), &mut env), EXIT_REFUSED);

        // Guest refused
        env.caller_uid_override = Some(1001);
        assert_eq!(run_with(&words(&["brew-init"]), &mut env), EXIT_REFUSED);

        // Standard (non-wheel) user `sam` refused — prevents LPE into admin shells
        env.caller_uid_override = Some(1002);
        assert_eq!(run_with(&words(&["brew-init"]), &mut env), EXIT_REFUSED);

        // Demoted non-wheel user `exadmin` refused
        env.caller_uid_override = Some(1003);
        assert_eq!(run_with(&words(&["brew-init"]), &mut env), EXIT_REFUSED);

        // Restricted user refused even if in wheel
        env.caller_uid_override = Some(1004);
        assert_eq!(run_with(&words(&["brew-init"]), &mut env), EXIT_REFUSED);
        assert!(calls.borrow().is_empty(), "refused callers must execute zero commands");

        // Valid administrator `boss` succeeds, enrolls `boss`, and strips `exadmin` + `sam` from group & ACLs
        env.caller_uid_override = Some(1000);
        assert_eq!(run_with(&words(&["brew-init"]), &mut env), EXIT_OK);
        let invoked = calls.borrow();
        assert!(invoked.iter().any(|c| c == &["/usr/bin/usermod", "-aG", "linuxbrew", "--", "boss"]));
        assert!(invoked.iter().any(|c| c == &["/usr/bin/gpasswd", "-d", "exadmin", "linuxbrew"]));
        assert!(invoked.iter().any(|c| c == &["/usr/bin/gpasswd", "-d", "sam", "linuxbrew"]));
        assert!(
            invoked
                .iter()
                .any(|c| c == &["/usr/bin/setfacl", "-R", "-x", "u:exadmin,d:u:exadmin", "/home/linuxbrew/.linuxbrew"])
        );
        assert!(
            invoked
                .iter()
                .any(|c| c == &["/usr/bin/setfacl", "-R", "-x", "u:sam,d:u:sam", "/home/linuxbrew/.linuxbrew"])
        );
        assert!(
            invoked
                .iter()
                .any(|c| c == &["/usr/bin/chown", "-R", "root:linuxbrew", "--", "/home/linuxbrew/.linuxbrew"])
        );
    }
}
