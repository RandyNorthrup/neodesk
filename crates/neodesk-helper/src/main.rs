// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! `neodesk-helper`: the only NeoDesk code that runs as root, started through Polkit (`pkexec`).
//!
//! Accepts a fixed set of actions and validates every argument before acting; no shell is ever used.
//! Exit codes: `0` = success, `1` = action failed, `2` = invalid request refused (nothing done).

mod adblock_ops;
mod android_ops;
mod cluster_ops;
mod device_ops;
mod disk_ops;
mod drive_share_ops;
mod gpu_ops;
mod keyring_ops;
mod maint_ops;
mod migrate_ops;
mod own_builds;
mod restrictions_ops;
mod security_ops;
mod snapshot_ops;

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use neodesk_core::helper::{MANDATORY_SYSTEM_PACKAGES, is_protected_package};
use neodesk_core::theme::{literals, model};

const EXIT_OK: u8 = 0;
const EXIT_FAILED: u8 = 1;
const EXIT_REFUSED: u8 = 2;

const QML: &str = "Main.qml";
const TEMPLATE_SUFFIX: &str = ".neodesk-template";
const BACKUP_SUFFIX: &str = ".before-neodesk";
const USER_CONF: &str = "theme.conf.user";
const BACKGROUND_NAME: &str = "neodesk-background";
const DROP_IN: &str = "80-neodesk.conf";
const CHARGE_FILE: &str = "charge_control_end_threshold";
const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
const JPEG_MAGIC: &[u8] = b"\xff\xd8\xff";
const MAX_TIME_SERVERS: usize = 8;
const MAX_PACKAGE_LEN: usize = 128;
const MAX_THEME_DIR_LEN: usize = 64;
const MAX_IFACE_LEN: usize = 15;
const MAX_SERVICE_UNIT_LEN: usize = 129;

const PACMAN: &str = "/usr/bin/pacman";
const FWUPDMGR: &str = "/usr/bin/fwupdmgr";
const SYSTEMCTL: &str = "/usr/bin/systemctl";
const NEODESK_UPDATE_ORIGIN: &str = "https://neodesk-updates.objectipy.workers.dev";
const UPDATE_CHANNELS: &[&str] = &["stable", "testing"];
const NMCLI: &str = "/usr/bin/nmcli";
const IP: &str = "/usr/bin/ip";
const IW: &str = "/usr/bin/iw";
const TC: &str = "/usr/bin/tc";
const PLYMOUTH_SET_THEME: &str = "/usr/bin/plymouth-set-default-theme";

const PROTECTED_PACKAGES: &[&str] = &[
    "base",
    "linux",
    "linux-lts",
    "linux-zen",
    "linux-t2",
    "linux-firmware",
    "glibc",
    "systemd",
    "pacman",
    "sudo",
    "polkit",
    "bash",
    "coreutils",
    "filesystem",
    "hyprland",
    "neodesk",
    "python",
    "gtk4",
    "networkmanager",
    "greetd",
    "sddm",
];

const LOGIND_KEYS: &[&str] = &["HandleLidSwitch", "HandleLidSwitchExternalPower", "HandlePowerKey", "HandleSuspendKey"];
const LOGIND_ACTIONS: &[&str] =
    &["ignore", "poweroff", "reboot", "suspend", "hibernate", "hybrid-sleep", "suspend-then-hibernate", "lock"];
const CRITICAL_ACTIONS: &[&str] = &["PowerOff", "Hibernate", "HybridSleep"];
const MONITOR_MODES: &[&str] = &["on", "off"];
const SCHED_MODES: &[&str] = &["lavd", "default"];
const SCX_LAVD_UNIT: &str = "scx_lavd.service";
const SERVICE_ACTIONS: &[&str] = &["start", "stop", "restart", "reload"];
const PROTECTED_STOP_SERVICES: &[&str] = &[
    "dbus.service",
    "dbus-broker.service",
    "polkit.service",
    "greetd.service",
    "sddm.service",
    "systemd-journald.service",
    "systemd-logind.service",
    "systemd-udevd.service",
];

/// Outcome error separating refused invalid requests (exit 2) from operational failures (exit 1).
#[derive(Debug, PartialEq, Eq)]
enum HelperError {
    Refused(String),
    Failed(String),
}

impl From<std::io::Error> for HelperError {
    fn from(err: std::io::Error) -> Self {
        Self::Failed(err.to_string())
    }
}

impl From<model::ThemeError> for HelperError {
    fn from(err: model::ThemeError) -> Self {
        Self::Failed(err.to_string())
    }
}

type Runner<'a> = dyn FnMut(&[&str]) -> i32 + 'a;

/// Filesystem paths and command runner used by the helper (overridable in unit tests).
struct Environment<'a> {
    sddm_themes: PathBuf,
    sddm_configs: Vec<PathBuf>,
    logind_dir: PathBuf,
    upower_dir: PathBuf,
    power_supply: PathBuf,
    tmpfiles_dir: PathBuf,
    faillock_conf: PathBuf,
    timesyncd_dir: PathBuf,
    greeter_conf: PathBuf,
    greeter_wallpaper_dir: PathBuf,
    plymouth_conf: PathBuf,
    plymouth_themes: PathBuf,
    pins_dir: PathBuf,
    keyring_seal_dir: PathBuf,
    systemd_creds_bin: PathBuf,
    runtime_root: PathBuf,
    caller_uid_override: Option<u32>,
    #[cfg(test)]
    mock_verify_password: Option<String>,
    pin_iterations: u32,
    pin_stdin: Option<String>,
    sys_net: PathBuf,
    sched_ext_sysfs: PathBuf,
    migrate_root: PathBuf,
    migrate_stage_root: PathBuf,
    passwd_file: PathBuf,
    group_file: PathBuf,
    restrictions_dir: PathBuf,
    usage_dir: PathBuf,
    polkit_rules_dir: PathBuf,
    udev_rules_dir: PathBuf,
    wireplumber_conf_dir: PathBuf,
    wireplumber_state_dir: PathBuf,
    systemd_system_dir: PathBuf,
    guest_home_dir: PathBuf,
    skel_dir: PathBuf,
    profile_d_dir: PathBuf,
    dev_dir: PathBuf,
    apfs_fuse_bin: PathBuf,
    fvdemount_bin: PathBuf,
    pacman_conf: PathBuf,
    neodesk_mirrorlist: PathBuf,
    snapshots_dir: PathBuf,
    limine_conf: PathBuf,
    proc_mounts: PathBuf,
    btrfs_bin: PathBuf,
    resolved_dropin_dir: PathBuf,
    nm_conf_dir: PathBuf,
    adblock_files: neodesk_core::adblock::Files,
    drive_share_root: PathBuf,
    ask: own_builds::Ask,
    #[cfg(test)]
    use_mock_stdin_exec: bool,
    run: &'a mut Runner<'a>,
}

impl<'a> Environment<'a> {
    #[cfg(test)]
    pub(crate) const fn is_test_mock(&self) -> bool {
        self.use_mock_stdin_exec
    }

    #[cfg(not(test))]
    #[allow(clippy::unused_self)]
    pub(crate) const fn is_test_mock(&self) -> bool {
        false
    }

    fn system(run: &'a mut Runner<'a>) -> Self {
        Self {
            sddm_themes: PathBuf::from("/usr/share/sddm/themes"),
            sddm_configs: vec![
                PathBuf::from("/usr/lib/sddm/sddm.conf.d"),
                PathBuf::from("/etc/sddm.conf.d"),
                PathBuf::from("/etc/sddm.conf"),
            ],
            logind_dir: PathBuf::from("/etc/systemd/logind.conf.d"),
            upower_dir: PathBuf::from("/etc/UPower/UPower.conf.d"),
            power_supply: PathBuf::from("/sys/class/power_supply"),
            tmpfiles_dir: PathBuf::from("/etc/tmpfiles.d"),
            faillock_conf: PathBuf::from("/etc/security/faillock.conf"),
            timesyncd_dir: PathBuf::from("/etc/systemd/timesyncd.conf.d"),
            greeter_conf: PathBuf::from("/etc/neodesk/greeter.toml"),
            greeter_wallpaper_dir: PathBuf::from("/usr/share/neodesk"),
            plymouth_conf: PathBuf::from("/etc/plymouth/plymouthd.conf"),
            plymouth_themes: PathBuf::from("/usr/share/plymouth/themes"),
            pins_dir: PathBuf::from(neodesk_pam::pin::SYSTEM_PINS_DIR),
            keyring_seal_dir: PathBuf::from(neodesk_pam::keyring_seal::SYSTEM_SEAL_DIR),
            systemd_creds_bin: PathBuf::from("/usr/bin/systemd-creds"),
            runtime_root: PathBuf::from("/run/user"),
            caller_uid_override: None,
            #[cfg(test)]
            mock_verify_password: None,
            pin_iterations: neodesk_pam::pin::DEFAULT_ITERATIONS,
            pin_stdin: None,
            sys_net: PathBuf::from("/sys/class/net"),
            sched_ext_sysfs: PathBuf::from("/sys/kernel/sched_ext"),
            migrate_root: PathBuf::from("/run/neodesk-migrate"),
            migrate_stage_root: PathBuf::from("/tmp"),
            passwd_file: PathBuf::from("/etc/passwd"),
            group_file: PathBuf::from("/etc/group"),
            restrictions_dir: PathBuf::from(neodesk_core::restrictions::SYSTEM_RESTRICTIONS_DIR),
            usage_dir: PathBuf::from(neodesk_core::restrictions::SYSTEM_USAGE_DIR),
            polkit_rules_dir: PathBuf::from("/etc/polkit-1/rules.d"),
            udev_rules_dir: PathBuf::from("/etc/udev/rules.d"),
            wireplumber_conf_dir: PathBuf::from("/etc/wireplumber/wireplumber.conf.d"),
            wireplumber_state_dir: PathBuf::from("/var/lib/neodesk/wireplumber"),
            systemd_system_dir: PathBuf::from("/etc/systemd/system"),
            guest_home_dir: Path::new("/home").join("guest"),
            skel_dir: PathBuf::from("/etc/skel"),
            profile_d_dir: PathBuf::from("/etc/profile.d"),
            dev_dir: PathBuf::from("/dev"),
            apfs_fuse_bin: PathBuf::from(migrate_ops::DEFAULT_APFS_FUSE),
            fvdemount_bin: PathBuf::from(migrate_ops::DEFAULT_FVDEMOUNT),
            pacman_conf: PathBuf::from("/etc/pacman.conf"),
            neodesk_mirrorlist: PathBuf::from("/etc/pacman.d/neodesk-mirrorlist"),
            snapshots_dir: PathBuf::from("/.snapshots"),
            limine_conf: PathBuf::from("/boot/limine/limine.conf"),
            proc_mounts: PathBuf::from("/proc/self/mountinfo"),
            btrfs_bin: PathBuf::from("/usr/bin/btrfs"),
            resolved_dropin_dir: PathBuf::from("/etc/systemd/resolved.conf.d"),
            nm_conf_dir: PathBuf::from("/etc/NetworkManager/conf.d"),
            adblock_files: neodesk_core::adblock::Files::default(),
            drive_share_root: PathBuf::from(neodesk_core::drive_share::RUNTIME_DIR),
            ask: system_ask,
            #[cfg(test)]
            use_mock_stdin_exec: false,
            run,
        }
    }
}

/// What a program prints, in the C locale; nothing when it fails.
fn system_ask(argv: &[&str]) -> Option<String> {
    let (program, rest) = argv.split_first()?;
    let done = Command::new(program).args(rest).env("LC_ALL", "C").output().ok()?;
    done.status.success().then(|| String::from_utf8_lossy(&done.stdout).into_owned())
}

fn system_run(argv: &[&str]) -> i32 {
    let Some((program, rest)) = argv.split_first() else {
        return 1;
    };
    Command::new(program).args(rest).status().map_or(1, |status| status.code().unwrap_or(1))
}

fn valid_package_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if name.len() > MAX_PACKAGE_LEN {
        return false;
    }
    let first_ok = first.is_ascii_lowercase() || first.is_ascii_digit() || matches!(first, '@' | '_' | '+');
    first_ok && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '@' | '.' | '_' | '+' | '-'))
}

fn valid_theme_dir_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_THEME_DIR_LEN
        && name != "."
        && name != ".."
        && !name.contains("..")
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn valid_iface_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_IFACE_LEN
        && name != "."
        && name != ".."
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

fn valid_service_unit(unit: &str) -> bool {
    let Some(stem) = unit.strip_suffix(".service") else {
        return false;
    };
    if stem.is_empty() || unit.len() > MAX_SERVICE_UNIT_LEN || unit.contains("..") {
        return false;
    }
    let mut chars = stem.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    first.is_ascii_alphanumeric() && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '-'))
}

fn valid_hostname(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    host.split('.').all(|label| {
        if label.is_empty() || label.len() > 63 {
            return false;
        }
        let bytes = label.as_bytes();
        bytes[0].is_ascii_alphanumeric()
            && bytes[bytes.len() - 1].is_ascii_alphanumeric()
            && bytes.iter().all(|b| b.is_ascii_alphanumeric() || *b == b'-')
    })
}

fn sddm_config_files(env: &Environment<'_>) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in &env.sddm_configs {
        if entry.is_dir() {
            if let Ok(read) = fs::read_dir(entry) {
                let mut children: Vec<PathBuf> = read
                    .filter_map(Result::ok)
                    .map(|e| e.path())
                    .filter(|p| p.extension().is_some_and(|e| e == "conf"))
                    .collect();
                children.sort();
                files.extend(children);
            }
        } else if entry.is_file() {
            files.push(entry.clone());
        }
    }
    files
}

fn active_sddm_theme(env: &Environment<'_>) -> Result<PathBuf, HelperError> {
    let mut current: Option<String> = None;
    for path in sddm_config_files(env) {
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let mut section: Option<String> = None;
        for raw in text.lines() {
            let line = raw.trim();
            if let Some(inner) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                section = Some(inner.trim().to_owned());
            } else if section.as_deref() == Some("Theme")
                && let Some((key, value)) = line.split_once('=')
                && key.trim() == "Current"
            {
                current = Some(value.trim().to_owned());
            }
        }
    }
    let Some(name) = current.filter(|n| valid_theme_dir_name(n)) else {
        return Err(HelperError::Refused("no valid [Theme] Current= in the SDDM configuration".to_owned()));
    };
    let folder = env.sddm_themes.join(&name);
    if !folder.join(QML).is_file() {
        return Err(HelperError::Refused(format!("SDDM theme '{name}' has no {QML}")));
    }
    Ok(folder)
}

fn builtin_theme(key: &str) -> Result<model::Theme, HelperError> {
    model::builtin(key).map_err(|err| HelperError::Refused(err.to_string()))
}

fn sddm_theme(from_key: &str, to_key: &str, env: &Environment<'_>) -> Result<(), HelperError> {
    let source = builtin_theme(from_key)?;
    let target = builtin_theme(to_key)?;
    let folder = active_sddm_theme(env)?;
    let qml = folder.join(QML);
    let template = folder.join(format!("{QML}{TEMPLATE_SUFFIX}"));
    let backup = folder.join(format!("{QML}{BACKUP_SUFFIX}"));
    if !template.exists() {
        let original = fs::read_to_string(&qml)?;
        if !backup.exists() {
            fs::write(&backup, &original)?;
        }
        let adopted = literals::adopt_template(&original, &source)?;
        fs::write(&template, adopted)?;
    }
    let rendered = literals::render_template(&fs::read_to_string(&template)?, &target)?;
    let temp = folder.join(format!("{QML}.neodesk-new"));
    fs::write(&temp, rendered)?;
    fs::set_permissions(&temp, fs::Permissions::from_mode(0o644))?;
    fs::rename(&temp, &qml)?;
    Ok(())
}

fn sddm_restore(env: &Environment<'_>) -> Result<(), HelperError> {
    let folder = active_sddm_theme(env)?;
    let backup = folder.join(format!("{QML}{BACKUP_SUFFIX}"));
    if !backup.exists() {
        return Err(HelperError::Refused("the SDDM theme was never themed by NeoDesk (no backup)".to_owned()));
    }
    fs::rename(&backup, folder.join(QML))?;
    let _ = fs::remove_file(folder.join(format!("{QML}{TEMPLATE_SUFFIX}")));
    Ok(())
}

fn sddm_background(path_text: &str, env: &Environment<'_>) -> Result<(), HelperError> {
    let path = Path::new(path_text);
    if !path.is_absolute() {
        return Err(HelperError::Refused("the image path must be absolute".to_owned()));
    }
    let meta =
        fs::metadata(path).map_err(|err| HelperError::Refused(format!("cannot read {}: {err}", path.display())))?;
    if !meta.is_file() || meta.len() > MAX_IMAGE_BYTES {
        return Err(HelperError::Refused(format!(
            "{} is not a readable image of at most {} MiB",
            path.display(),
            MAX_IMAGE_BYTES / (1024 * 1024)
        )));
    }
    let data = fs::read(path).map_err(|err| HelperError::Refused(format!("cannot read {}: {err}", path.display())))?;
    let suffix = if data.starts_with(PNG_MAGIC) {
        ".png"
    } else if data.starts_with(JPEG_MAGIC) {
        ".jpg"
    } else {
        return Err(HelperError::Refused(format!("{} is not a PNG or JPEG image", path.display())));
    };

    // Always install for NeoDesk OS's native `neodesk-greeter` first so login backgrounds work with
    // zero dependency on legacy SDDM.
    fs::create_dir_all(&env.greeter_wallpaper_dir)?;
    for ext in [".png", ".jpg"] {
        let old = env.greeter_wallpaper_dir.join(format!("greeter-wallpaper{ext}"));
        if old.exists() {
            let _ = fs::remove_file(old);
        }
    }
    let greeter_target = env.greeter_wallpaper_dir.join(format!("greeter-wallpaper{suffix}"));
    fs::write(&greeter_target, &data)?;
    fs::set_permissions(&greeter_target, fs::Permissions::from_mode(0o644))?;
    sync_greeter_wallpaper(&greeter_target.to_string_lossy(), &env.greeter_conf)?;

    // Legacy compatibility: if SDDM is also configured on this host, mirror the background there too.
    let Ok(folder) = active_sddm_theme(env) else {
        return Ok(());
    };
    if let Ok(entries) = fs::read_dir(&folder) {
        for entry in entries.filter_map(Result::ok) {
            if entry.file_name().to_string_lossy().starts_with(&format!("{BACKGROUND_NAME}.")) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    let target = folder.join(format!("{BACKGROUND_NAME}{suffix}"));
    fs::write(&target, &data)?;
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644))?;

    let conf = folder.join(USER_CONF);
    let mut lines: Vec<String> =
        if conf.exists() { fs::read_to_string(&conf)?.lines().map(str::to_owned).collect() } else { Vec::new() };
    let backup = folder.join(format!("{USER_CONF}{BACKUP_SUFFIX}"));
    if conf.exists() && !backup.exists() {
        fs::write(&backup, format!("{}\n", lines.join("\n")))?;
    }
    lines.retain(|line| line.split_once('=').is_none_or(|(k, _)| k.trim() != "background"));
    let pos = if let Some(idx) = lines.iter().position(|line| line.trim() == "[General]") {
        idx + 1
    } else {
        lines.insert(0, "[General]".to_owned());
        1
    };
    let name = target.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    lines.insert(pos, format!("background={name}"));
    fs::write(&conf, format!("{}\n", lines.join("\n")))?;
    fs::set_permissions(&conf, fs::Permissions::from_mode(0o644))?;
    Ok(())
}

fn install_package(name: &str, env: &mut Environment<'_>) -> Result<i32, HelperError> {
    if !valid_package_name(name) {
        return Err(HelperError::Refused(format!("'{name}' is not a valid package name")));
    }
    if (env.run)(&[PACMAN, "-Si", "--", name]) != 0 {
        return Err(HelperError::Refused(format!("{name} was not found in the configured repositories")));
    }
    Ok((env.run)(&[PACMAN, "-S", "--noconfirm", "--needed", "--", name]))
}

fn remove_package(name: &str, env: &mut Environment<'_>) -> Result<i32, HelperError> {
    if !valid_package_name(name) {
        return Err(HelperError::Refused(format!("'{name}' is not a valid package name")));
    }
    if PROTECTED_PACKAGES.contains(&name) || is_protected_package(name) {
        return Err(HelperError::Refused(format!(
            "{name} is protected: removing it would break the system or NeoDesk"
        )));
    }
    if (env.run)(&[PACMAN, "-Qq", "--", name]) != 0 {
        return Err(HelperError::Refused(format!("{name} is not installed")));
    }
    Ok((env.run)(&[PACMAN, "-Rns", "--noconfirm", "--", name]))
}

fn set_ini_keys(path: &Path, section: &str, values: &[(&str, &str)]) -> Result<(), HelperError> {
    let mut current: BTreeMap<String, String> = BTreeMap::new();
    if path.exists() {
        for line in fs::read_to_string(path)?.lines() {
            if !line.starts_with('#')
                && !line.starts_with('[')
                && let Some((k, v)) = line.split_once('=')
            {
                current.insert(k.trim().to_owned(), v.trim().to_owned());
            }
        }
    }
    for (k, v) in values {
        current.insert((*k).to_owned(), (*v).to_owned());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut body = format!("# Written by NeoDesk Settings; change it there.\n[{section}]\n");
    for (k, v) in current {
        let _ = writeln!(body, "{k}={v}");
    }
    fs::write(path, body)?;
    Ok(())
}

fn logind(key: &str, value: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    if !LOGIND_KEYS.contains(&key) || !LOGIND_ACTIONS.contains(&value) {
        return Err(HelperError::Refused(format!("{key}={value} is not an allowed logind setting")));
    }
    set_ini_keys(&env.logind_dir.join(DROP_IN), "Login", &[(key, value)])?;
    let _ = (env.run)(&[SYSTEMCTL, "kill", "--signal=SIGHUP", "systemd-logind.service"]);
    Ok(())
}

fn critical_action(action: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    if !CRITICAL_ACTIONS.contains(&action) {
        return Err(HelperError::Refused(format!("'{action}' is not a valid critical power action")));
    }
    set_ini_keys(&env.upower_dir.join(DROP_IN), "UPower", &[("CriticalPowerAction", action)])?;
    let _ = (env.run)(&[SYSTEMCTL, "restart", "upower.service"]);
    Ok(())
}

fn charge_limit(percent_text: &str, env: &Environment<'_>) -> Result<(), HelperError> {
    let Ok(percent) = percent_text.parse::<u32>() else {
        return Err(HelperError::Refused("the charge limit is 50 to 100 %".to_owned()));
    };
    if !(50..=100).contains(&percent) || !percent_text.chars().all(|c| c.is_ascii_digit()) {
        return Err(HelperError::Refused("the charge limit is 50 to 100 %".to_owned()));
    }
    let mut batteries: Vec<PathBuf> = fs::read_dir(&env.power_supply)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("BAT"))
        .map(|entry| entry.path().join(CHARGE_FILE))
        .filter(|path| path.is_file())
        .collect();
    batteries.sort();
    let Some(battery) = batteries.first() else {
        return Err(HelperError::Refused("this battery has no charge limit".to_owned()));
    };
    fs::write(battery, percent_text)?;
    fs::create_dir_all(&env.tmpfiles_dir)?;
    fs::write(
        env.tmpfiles_dir.join("neodesk-charge-limit.conf"),
        format!(
            "# Written by NeoDesk Settings (Power > Battery charge limit).\nw {} - - - - {percent_text}\n",
            battery.display()
        ),
    )?;
    Ok(())
}

fn faillock(deny_text: &str, unlock_text: &str, env: &Environment<'_>) -> Result<(), HelperError> {
    let deny_ok = deny_text.chars().all(|c| c.is_ascii_digit()) && deny_text.parse::<u32>().is_ok_and(|n| n <= 10);
    if !deny_ok {
        return Err(HelperError::Refused("failed attempts are 0 (off) to 10".to_owned()));
    }
    let unlock_ok =
        unlock_text.chars().all(|c| c.is_ascii_digit()) && unlock_text.parse::<u32>().is_ok_and(|n| n <= 3600);
    if !unlock_ok {
        return Err(HelperError::Refused("the lockout lasts 0 to 3600 seconds".to_owned()));
    }
    let text = if env.faillock_conf.exists() { fs::read_to_string(&env.faillock_conf)? } else { String::new() };
    let backup = env.faillock_conf.with_file_name(format!(
        "{}{BACKUP_SUFFIX}",
        env.faillock_conf.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())
    ));
    if env.faillock_conf.exists() && !backup.exists() {
        fs::write(&backup, &text)?;
    }
    let mut kept: Vec<String> = text
        .lines()
        .filter(|line| {
            let key = line.split('=').next().unwrap_or("").trim().trim_start_matches(['#', ' ']);
            !matches!(key, "deny" | "unlock_time")
        })
        .map(str::to_owned)
        .collect();
    kept.push(format!("deny = {deny_text}"));
    kept.push(format!("unlock_time = {unlock_text}"));
    fs::write(&env.faillock_conf, format!("{}\n", kept.join("\n")))?;
    Ok(())
}

fn time_servers(servers_text: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    let servers: Vec<&str> = servers_text.split_whitespace().collect();
    if servers.len() > MAX_TIME_SERVERS || !servers.iter().all(|s| valid_hostname(s)) {
        return Err(HelperError::Refused(format!(
            "time servers are up to {MAX_TIME_SERVERS} host names separated by spaces"
        )));
    }
    let joined = servers.join(" ");
    set_ini_keys(&env.timesyncd_dir.join(DROP_IN), "Time", &[("NTP", &joined)])?;
    let _ = (env.run)(&[SYSTEMCTL, "try-restart", "systemd-timesyncd.service"]);
    Ok(())
}

fn wifi_monitor(interface: &str, mode: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    if !valid_iface_name(interface) || !MONITOR_MODES.contains(&mode) {
        return Err(HelperError::Refused(format!("invalid wifi-monitor request: '{interface}' '{mode}'")));
    }
    let iface_dir = env.sys_net.join(interface);
    if !(iface_dir.is_dir() && (iface_dir.join("wireless").exists() || iface_dir.join("phy80211").exists())) {
        return Err(HelperError::Refused(format!("'{interface}' is not a wireless network interface")));
    }
    let steps: Vec<Vec<&str>> = if mode == "on" {
        vec![
            vec![NMCLI, "device", "set", interface, "managed", "no"],
            vec![IP, "link", "set", interface, "down"],
            vec![IW, "dev", interface, "set", "type", "monitor"],
            vec![IP, "link", "set", interface, "up"],
        ]
    } else {
        vec![
            vec![IP, "link", "set", interface, "down"],
            vec![IW, "dev", interface, "set", "type", "managed"],
            vec![IP, "link", "set", interface, "up"],
            vec![NMCLI, "device", "set", interface, "managed", "yes"],
        ]
    };
    for argv in steps {
        let code = (env.run)(&argv);
        if code != 0 {
            return Err(HelperError::Failed(format!("{} exited with status {code}", argv[0])));
        }
    }
    Ok(())
}

/// Apply or clear kernel `tc` bandwidth limits (`down_mbps` egress toward clients, `up_mbps` ingress
/// from clients; `0` = unlimited) on an active hotspot or shared network interface.
fn hotspot_limits(
    interface: &str,
    down_mbps_str: &str,
    up_mbps_str: &str,
    env: &mut Environment<'_>,
) -> Result<(), HelperError> {
    if !valid_iface_name(interface) {
        return Err(HelperError::Refused(format!("invalid interface name: '{interface}'")));
    }
    let iface_dir = env.sys_net.join(interface);
    if !iface_dir.is_dir() {
        return Err(HelperError::Refused(format!("network interface '{interface}' does not exist")));
    }
    let down_mbps: u32 = down_mbps_str
        .parse()
        .ok()
        .filter(|&v| v <= neodesk_core::hotspot::MAX_BANDWIDTH_MBPS)
        .ok_or_else(|| HelperError::Refused(format!("invalid download limit: '{down_mbps_str}'")))?;
    let up_mbps: u32 = up_mbps_str
        .parse()
        .ok()
        .filter(|&v| v <= neodesk_core::hotspot::MAX_BANDWIDTH_MBPS)
        .ok_or_else(|| HelperError::Refused(format!("invalid upload limit: '{up_mbps_str}'")))?;

    // Clear any existing root/ingress qdiscs cleanly (non-zero is normal if none were attached).
    let _ = (env.run)(&[TC, "qdisc", "del", "dev", interface, "root"]);
    let _ = (env.run)(&[TC, "qdisc", "del", "dev", interface, "ingress"]);

    if down_mbps > 0 {
        let rate = format!("{down_mbps}mbit");
        let code = (env.run)(&[
            TC, "qdisc", "replace", "dev", interface, "root", "tbf", "rate", &rate, "burst", "256kbit", "latency",
            "50ms",
        ]);
        if code != 0 {
            return Err(HelperError::Failed(format!("tc egress rate limit failed with status {code}")));
        }
    }
    if up_mbps > 0 {
        let code = (env.run)(&[TC, "qdisc", "add", "dev", interface, "handle", "ffff:", "ingress"]);
        if code != 0 {
            return Err(HelperError::Failed(format!("tc ingress qdisc failed with status {code}")));
        }
        let rate = format!("{up_mbps}mbit");
        let code = (env.run)(&[
            TC, "filter", "add", "dev", interface, "parent", "ffff:", "protocol", "all", "u32", "match", "u32", "0",
            "0", "police", "rate", &rate, "burst", "256kbit", "drop", "flowid", ":1",
        ]);
        if code != 0 {
            return Err(HelperError::Failed(format!("tc ingress police filter failed with status {code}")));
        }
    }
    Ok(())
}

fn service(action: &str, unit: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    if !SERVICE_ACTIONS.contains(&action) || !valid_service_unit(unit) {
        return Err(HelperError::Refused(format!("invalid service request: '{action}' '{unit}'")));
    }
    if action == "stop" && PROTECTED_STOP_SERVICES.contains(&unit) {
        return Err(HelperError::Refused(format!("{unit} is a protected system service and cannot be stopped")));
    }
    let code = (env.run)(&[SYSTEMCTL, action, "--", unit]);
    if code != 0 {
        return Err(HelperError::Failed(format!("systemctl {action} {unit} exited with status {code}")));
    }
    Ok(())
}

fn greeter_config(
    theme: &str,
    wallpaper: &str,
    session: &str,
    hide_users: &str,
    clock_24h: &str,
    env: &Environment<'_>,
) -> Result<(), HelperError> {
    let _ = model::builtin(theme).map_err(|_| HelperError::Refused(format!("unknown greeter theme '{theme}'")))?;
    let clean_session = session.trim();
    if clean_session.is_empty()
        || clean_session.len() > MAX_THEME_DIR_LEN
        || clean_session.chars().any(|c| c.is_control() || matches!(c, '"' | '\\'))
    {
        return Err(HelperError::Refused(format!("invalid default session '{session}'")));
    }
    let hide = match hide_users {
        "true" => true,
        "false" => false,
        _ => return Err(HelperError::Refused(format!("invalid hide_users '{hide_users}'"))),
    };
    let clock24 = match clock_24h {
        "true" => true,
        "false" => false,
        _ => return Err(HelperError::Refused(format!("invalid clock_24h '{clock_24h}'"))),
    };
    let validated_wp = if wallpaper.is_empty() {
        String::new()
    } else {
        if wallpaper.chars().any(|c| c.is_control() || matches!(c, '"' | '\\')) {
            return Err(HelperError::Refused("invalid characters in wallpaper path".to_owned()));
        }
        let wp_path = Path::new(wallpaper);
        if !wp_path.is_absolute() || !wp_path.is_file() {
            return Err(HelperError::Refused(format!("wallpaper '{wallpaper}' must be an existing absolute file")));
        }
        let meta = fs::metadata(wp_path)?;
        if meta.len() > MAX_IMAGE_BYTES {
            return Err(HelperError::Refused("wallpaper exceeds maximum allowed size".to_owned()));
        }
        let bytes = fs::read(wp_path)?;
        if !(bytes.starts_with(PNG_MAGIC) || bytes.starts_with(JPEG_MAGIC)) {
            return Err(HelperError::Refused("wallpaper must be a PNG or JPEG image".to_owned()));
        }
        wallpaper.to_owned()
    };
    let content = format!(
        "# NeoDesk native login screen configuration (/etc/neodesk/greeter.toml).\n\
         theme = \"{theme}\"\n\
         wallpaper = \"{validated_wp}\"\n\
         default_session = \"{clean_session}\"\n\
         hide_users = {hide}\n\
         clock_24h = {clock24}\n"
    );
    if let Some(parent) = env.greeter_conf.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = env.greeter_conf.with_extension("toml.tmp");
    fs::write(&tmp, content.as_bytes())?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644))?;
    fs::rename(&tmp, &env.greeter_conf)?;
    Ok(())
}

/// Update a single string key (`theme` or `wallpaper`) in `/etc/neodesk/greeter.toml` atomically,
/// creating a clean default configuration file if absent.
fn sync_greeter_key(key: &str, value: &str, greeter_conf: &Path) -> Result<(), HelperError> {
    if let Some(parent) = greeter_conf.parent() {
        fs::create_dir_all(parent)?;
    }
    let updated = if let Ok(existing) = fs::read_to_string(greeter_conf) {
        let mut saw_key = false;
        let mut lines: Vec<String> = existing
            .lines()
            .map(|line| {
                if let Some((lhs, _)) = line.split_once('=')
                    && lhs.trim() == key
                {
                    saw_key = true;
                    format!("{key} = \"{value}\"")
                } else {
                    line.to_owned()
                }
            })
            .collect();
        if !saw_key {
            lines.push(format!("{key} = \"{value}\""));
        }
        lines.join("\n") + "\n"
    } else {
        let theme_val = if key == "theme" { value } else { "rose-gold" };
        let wp_val = if key == "wallpaper" { value } else { "" };
        format!(
            "# NeoDesk native login screen configuration (/etc/neodesk/greeter.toml).\n\
             theme = \"{theme_val}\"\n\
             wallpaper = \"{wp_val}\"\n\
             default_session = \"NeoDesk\"\n\
             hide_users = false\n\
             clock_24h = false\n"
        )
    };
    let tmp = greeter_conf.with_extension("toml.tmp");
    fs::write(&tmp, updated.as_bytes())?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644))?;
    fs::rename(&tmp, greeter_conf)?;
    Ok(())
}

/// Update only `theme = "..."` in `/etc/neodesk/greeter.toml` so the native login screen matches.
fn sync_greeter_theme(theme_key: &str, greeter_conf: &Path) -> Result<(), HelperError> {
    sync_greeter_key("theme", theme_key, greeter_conf)
}

/// Update only `wallpaper = "..."` in `/etc/neodesk/greeter.toml`.
fn sync_greeter_wallpaper(wallpaper_path: &str, greeter_conf: &Path) -> Result<(), HelperError> {
    if wallpaper_path.chars().any(|c| c.is_control() || matches!(c, '"' | '\\')) {
        return Err(HelperError::Refused("invalid characters in wallpaper path".to_owned()));
    }
    sync_greeter_key("wallpaper", wallpaper_path, greeter_conf)
}

/// Set ONLY the native login screen theme (`/etc/neodesk/greeter.toml`) without altering Plymouth.
fn greeter_theme(theme_key: &str, env: &Environment<'_>) -> Result<(), HelperError> {
    let theme = builtin_theme(theme_key)?;
    sync_greeter_theme(&theme.key, &env.greeter_conf)
}

/// Synchronize `/etc/plymouth/plymouthd.conf` (instant shutdown/reboot theme), optionally
/// `/etc/neodesk/greeter.toml` (when `sync_greeter` is true), and rebuild initramfs
/// (`plymouth-set-default-theme -R neodesk-<theme>`) so boot and shutdown animations match.
fn plymouth_theme(theme_key: &str, sync_greeter: bool, env: &mut Environment<'_>) -> Result<(), HelperError> {
    let theme = builtin_theme(theme_key)?;
    let ply_name = format!("neodesk-{}", theme.key);
    let ply_file = env.plymouth_themes.join(&ply_name).join(format!("{ply_name}.plymouth"));
    if !ply_file.is_file() {
        return Err(HelperError::Refused(format!("Plymouth theme '{ply_name}' is not installed")));
    }
    if let Some(parent) = env.plymouth_conf.parent() {
        fs::create_dir_all(parent)?;
    }
    let body = format!(
        "[Daemon]\n\
         Theme={ply_name}\n\
         ShowDelay=0\n\
         DeviceTimeout=5\n\
         UseSimpledrm=1\n\
         UseSimpledrmNoLuks=1\n"
    );
    let tmp = env.plymouth_conf.with_extension("conf.tmp");
    fs::write(&tmp, body.as_bytes())?;
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o644))?;
    fs::rename(&tmp, &env.plymouth_conf)?;
    if sync_greeter {
        sync_greeter_theme(&theme.key, &env.greeter_conf)?;
    }
    // Rebuild initramfs so the next boot animation matches too (shutdown already reads plymouthd.conf directly).
    if Path::new(PLYMOUTH_SET_THEME).is_file() || env.is_test_mock() {
        let code = (env.run)(&[PLYMOUTH_SET_THEME, "-R", &ply_name]);
        if code != 0 {
            return Err(HelperError::Failed(format!("plymouth-set-default-theme -R {ply_name} exited with {code}")));
        }
    }
    Ok(())
}

/// Switch kernel BPF scheduler for `NeoDesk Game Mode` (`"lavd"` starts `scx_lavd.service`,
/// `"default"` stops it to restore standard EEVDF for laptop battery efficiency).
fn sched_mode(mode: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    if !SCHED_MODES.contains(&mode) {
        return Err(HelperError::Refused(format!("scheduler mode must be one of {SCHED_MODES:?}, got {mode:?}")));
    }
    if mode == "lavd" {
        if !env.sched_ext_sysfs.exists() {
            return Err(HelperError::Failed("host kernel does not expose /sys/kernel/sched_ext".to_owned()));
        }
        let code = (env.run)(&[SYSTEMCTL, "start", SCX_LAVD_UNIT]);
        if code != 0 {
            return Err(HelperError::Failed(format!("systemctl start {SCX_LAVD_UNIT} failed ({code})")));
        }
    } else {
        let code = (env.run)(&[SYSTEMCTL, "stop", SCX_LAVD_UNIT]);
        if code != 0 {
            return Err(HelperError::Failed(format!("systemctl stop {SCX_LAVD_UNIT} failed ({code})")));
        }
    }
    Ok(())
}

/// Maximum size accepted for a verified local NeoDesk update package (`256 MiB`).
const MAX_LOCAL_PKG_BYTES: u64 = 256 * 1024 * 1024;
const SHA256SUM: &str = "/usr/bin/sha256sum";

fn valid_sha256_hex(hex: &str) -> bool {
    hex.len() == 64 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn verify_file_sha256(path: &Path, expected_hex: &str) -> Result<(), HelperError> {
    let out = Command::new(SHA256SUM)
        .arg("--")
        .arg(path)
        .output()
        .map_err(|err| HelperError::Failed(format!("could not run sha256sum: {err}")))?;
    if !out.status.success() {
        return Err(HelperError::Failed("sha256sum failed while verifying update package".to_owned()));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let actual = stdout.split_whitespace().next().unwrap_or_default().trim().to_ascii_lowercase();
    if actual != expected_hex {
        return Err(HelperError::Refused(format!(
            "SHA-256 digest mismatch for {} (expected {expected_hex}, got {actual})",
            path.display()
        )));
    }
    Ok(())
}

/// Upgrade all installed Arch Linux, NeoDesk OS (`[neodesk]`), and device firmware updates in a
/// single Polkit-authenticated transaction.
fn system_upgrade(env: &mut Environment<'_>) -> i32 {
    let code = (env.run)(&[PACMAN, "-Syu", "--noconfirm"]);
    if code == 0 {
        // The upgrade is complete without them: a failure here must not look like a failed upgrade.
        let _ = own_builds::take(env);
    }
    if code == 0 && !env.is_test_mock() && Path::new(FWUPDMGR).is_file() {
        // Best-effort LVFS firmware update; fwupdmgr returns 2 when nothing is pending, so never
        // fail the OS update transaction over firmware availability.
        let _ = (env.run)(&[FWUPDMGR, "update", "-y", "--no-reboot-check"]);
    }
    code
}

/// Configure the official NeoDesk OS Cloudflare Workers + R2 binary repository (`[neodesk]`)
/// on the requested channel (`"stable"` or `"testing"`), atomically updating
/// `/etc/pacman.d/neodesk-mirrorlist` and ensuring `[neodesk]` is active in `/etc/pacman.conf`.
fn configure_neodesk_repo(channel: &str, env: &Environment<'_>) -> Result<(), HelperError> {
    if !UPDATE_CHANNELS.contains(&channel) {
        return Err(HelperError::Refused(format!(
            "update channel must be one of {UPDATE_CHANNELS:?}, got {channel:?}"
        )));
    }
    if let Some(parent) = env.neodesk_mirrorlist.parent() {
        fs::create_dir_all(parent)?;
    }
    let mirror_body = format!(
        "# NeoDesk OS Signed Binary Repository Mirrorlist (Cloudflare Workers + R2, $0 egress).\n\
         # Managed automatically by NeoDesk OS Settings -> System updates.\n\
         Server = {NEODESK_UPDATE_ORIGIN}/{channel}/$arch\n"
    );
    let tmp_mirror = env.neodesk_mirrorlist.with_extension("neodesk-tmp");
    fs::write(&tmp_mirror, mirror_body.as_bytes())?;
    fs::set_permissions(&tmp_mirror, fs::Permissions::from_mode(0o644))?;
    fs::rename(&tmp_mirror, &env.neodesk_mirrorlist)?;

    let existing = if env.pacman_conf.exists() { fs::read_to_string(&env.pacman_conf)? } else { String::new() };
    let has_neodesk = existing.lines().any(|line| line.trim() == "[neodesk]");
    let updated = if has_neodesk {
        // Upgrade any legacy unsigned `SigLevel = Optional TrustAll` inside `[neodesk]` to strict signing.
        let mut in_neodesk = false;
        let mut changed = false;
        let mut lines = Vec::new();
        for line in existing.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') && trimmed.ends_with(']') {
                in_neodesk = trimmed == "[neodesk]";
            } else if in_neodesk && trimmed == "SigLevel = Optional TrustAll" {
                lines.push("SigLevel = Required DatabaseRequired");
                changed = true;
                continue;
            }
            lines.push(line);
        }
        changed.then(|| {
            let mut buf = lines.join("\n");
            if existing.ends_with('\n') {
                buf.push('\n');
            }
            buf
        })
    } else {
        let mut buf = existing.clone();
        if !buf.is_empty() && !buf.ends_with('\n') {
            buf.push('\n');
        }
        buf.push_str(
            "\n# NeoDesk OS official package & runtime updates\n\
             [neodesk]\n\
             SigLevel = Required DatabaseRequired\n\
             Include = /etc/pacman.d/neodesk-mirrorlist\n",
        );
        Some(buf)
    };
    if let Some(updated) = updated {
        let backup = env.pacman_conf.with_file_name(format!(
            "{}{BACKUP_SUFFIX}",
            env.pacman_conf.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())
        ));
        if env.pacman_conf.exists() && !backup.exists() {
            fs::write(&backup, &existing)?;
        }
        if let Some(parent) = env.pacman_conf.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp_conf = env.pacman_conf.with_extension("conf.neodesk-tmp");
        fs::write(&tmp_conf, updated.as_bytes())?;
        fs::set_permissions(&tmp_conf, fs::Permissions::from_mode(0o644))?;
        fs::rename(&tmp_conf, &env.pacman_conf)?;
    }
    Ok(())
}

/// Install a locally downloaded `neodesk-*.pkg.tar.zst` package ONLY after verifying its exact SHA-256 digest.
fn install_verified_package(
    path_text: &str,
    expected_sha256: &str,
    env: &mut Environment<'_>,
) -> Result<i32, HelperError> {
    if !valid_sha256_hex(expected_sha256) {
        return Err(HelperError::Refused("expected SHA-256 must be 64 lowercase hex characters".to_owned()));
    }
    let path = Path::new(path_text);
    if !path.is_absolute() || path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err(HelperError::Refused("update package path must be an absolute normalized path".to_owned()));
    }
    let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    if !fname.starts_with("neodesk-") || !fname.ends_with(".pkg.tar.zst") {
        return Err(HelperError::Refused(format!(
            "'{fname}' is not a NeoDesk Arch package (expected neodesk-*.pkg.tar.zst)"
        )));
    }
    let meta = fs::symlink_metadata(path)
        .map_err(|err| HelperError::Refused(format!("update package '{}' is not readable: {err}", path.display())))?;
    if !meta.file_type().is_file() || meta.len() == 0 || meta.len() > MAX_LOCAL_PKG_BYTES {
        return Err(HelperError::Refused("update package must be a non-empty regular file (no symlinks)".to_owned()));
    }
    if env.is_test_mock() {
        verify_file_sha256(path, expected_sha256)?;
        return Ok((env.run)(&[PACMAN, "-U", "--noconfirm", "--", path_text]));
    }
    // Copy into a root-owned 0700 staging file via `O_NOFOLLOW`, verify SHA-256 on that immutable root
    // copy, and hand ONLY the root-owned copy to `pacman -U` so an unprivileged user cannot swap the
    // file between hashing and installation (`M3`).
    let stage_dir = Path::new("/var/lib/neodesk/verified-pkg");
    fs::create_dir_all(stage_dir)?;
    let _ = fs::set_permissions(stage_dir, fs::Permissions::from_mode(0o700));
    let staged = stage_dir.join(format!("{}-{fname}", std::process::id()));
    let _ = fs::remove_file(&staged);
    let src_fd =
        rustix::fs::open(path, rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NOFOLLOW, rustix::fs::Mode::empty())
            .map_err(|err| HelperError::Refused(format!("cannot open package '{}': {err}", path.display())))?;
    let mut src = fs::File::from(src_fd);
    let dst_fd = rustix::fs::open(
        &staged,
        rustix::fs::OFlags::WRONLY | rustix::fs::OFlags::CREATE | rustix::fs::OFlags::EXCL,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
    )
    .map_err(std::io::Error::from)?;
    let mut dst = fs::File::from(dst_fd);
    let copied = match std::io::copy(&mut std::io::Read::take(&mut src, MAX_LOCAL_PKG_BYTES + 1), &mut dst) {
        Ok(n) => n,
        Err(err) => {
            drop(dst);
            let _ = fs::remove_file(&staged);
            return Err(HelperError::from(err));
        }
    };
    if copied == 0 || copied > MAX_LOCAL_PKG_BYTES {
        let _ = fs::remove_file(&staged);
        return Err(HelperError::Refused("update package size out of allowed bounds".to_owned()));
    }
    drop(dst);
    let verify_res = verify_file_sha256(&staged, expected_sha256);
    if let Err(err) = verify_res {
        let _ = fs::remove_file(&staged);
        return Err(err);
    }
    let staged_str = staged.to_string_lossy().into_owned();
    let code = (env.run)(&[PACMAN, "-U", "--noconfirm", "--", &staged_str]);
    let _ = fs::remove_file(&staged);
    Ok(code)
}

/// Install every mandatory official Arch package required for a complete NeoDesk desktop environment in a
/// single atomic `pacman -S --noconfirm --needed` transaction (hardcoded allow-list; zero user arguments).
fn install_system_components(env: &mut Environment<'_>) -> i32 {
    let mut argv = vec![PACMAN, "-S", "--noconfirm", "--needed", "--"];
    argv.extend_from_slice(&MANDATORY_SYSTEM_PACKAGES);
    (env.run)(&argv)
}

#[allow(clippy::too_many_lines)] // flat allow-listed subcommand match table
fn dispatch(args: &[String], env: &mut Environment<'_>) -> Result<u8, HelperError> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["install-package", name] => Ok(if install_package(name, env)? == 0 { EXIT_OK } else { EXIT_FAILED }),
        ["install-system-components"] => Ok(if install_system_components(env) == 0 { EXIT_OK } else { EXIT_FAILED }),
        ["own-builds"] => Ok(if own_builds::take(env) == 0 { EXIT_OK } else { EXIT_FAILED }),
        ["system-upgrade"] => Ok(if system_upgrade(env) == 0 { EXIT_OK } else { EXIT_FAILED }),
        ["configure-neodesk-repo", channel] => {
            configure_neodesk_repo(channel, env)?;
            Ok(EXIT_OK)
        }
        ["install-verified-package", path, sha256] => {
            Ok(if install_verified_package(path, sha256, env)? == 0 { EXIT_OK } else { EXIT_FAILED })
        }
        ["remove-package", name] => Ok(if remove_package(name, env)? == 0 { EXIT_OK } else { EXIT_FAILED }),
        ["sddm-theme", from_key, to_key] => {
            sddm_theme(from_key, to_key, env)?;
            Ok(EXIT_OK)
        }
        ["sddm-restore"] => {
            sddm_restore(env)?;
            Ok(EXIT_OK)
        }
        ["sddm-background", path] => {
            sddm_background(path, env)?;
            Ok(EXIT_OK)
        }
        ["logind", key, value] => {
            logind(key, value, env)?;
            Ok(EXIT_OK)
        }
        ["critical-action", action] => {
            critical_action(action, env)?;
            Ok(EXIT_OK)
        }
        ["charge-limit", percent] => {
            charge_limit(percent, env)?;
            Ok(EXIT_OK)
        }
        ["faillock", deny, unlock] => {
            faillock(deny, unlock, env)?;
            Ok(EXIT_OK)
        }
        ["time-servers", servers] => {
            time_servers(servers, env)?;
            Ok(EXIT_OK)
        }
        ["wifi-monitor", iface, mode] => {
            wifi_monitor(iface, mode, env)?;
            Ok(EXIT_OK)
        }
        ["hotspot-limits", iface, down, up] => {
            hotspot_limits(iface, down, up, env)?;
            Ok(EXIT_OK)
        }
        ["service", action, unit] => {
            service(action, unit, env)?;
            Ok(EXIT_OK)
        }
        ["greeter-config", theme, wallpaper, session, hide_users, clock_24h] => {
            greeter_config(theme, wallpaper, session, hide_users, clock_24h, env)?;
            Ok(EXIT_OK)
        }
        ["greeter-theme", theme] => {
            greeter_theme(theme, env)?;
            Ok(EXIT_OK)
        }
        ["plymouth-theme", theme] => {
            plymouth_theme(theme, true, env)?;
            Ok(EXIT_OK)
        }
        ["plymouth-theme", theme, "--no-greeter"] => {
            plymouth_theme(theme, false, env)?;
            Ok(EXIT_OK)
        }
        ["sched-mode", mode] => {
            sched_mode(mode, env)?;
            Ok(EXIT_OK)
        }
        ["pin-set", username, kind] => {
            pin_set(username, kind, env)?;
            Ok(EXIT_OK)
        }
        ["pin-clear", username] => {
            pin_clear(username, env)?;
            Ok(EXIT_OK)
        }
        ["keyring-seal"] => {
            keyring_ops::keyring_seal(env)?;
            Ok(EXIT_OK)
        }
        ["keyring-unlock"] => {
            keyring_ops::keyring_unlock(env)?;
            Ok(EXIT_OK)
        }
        ["keyring-unlock-client", runtime_dir] => {
            keyring_ops::keyring_unlock_client(runtime_dir, env)?;
            Ok(EXIT_OK)
        }
        ["migrate-mount", device, fstype] => {
            let _ = migrate_ops::migrate_mount(device, fstype, env)?;
            Ok(EXIT_OK)
        }
        ["migrate-unlock", device, kind] => {
            let _ = migrate_ops::migrate_unlock(device, kind, env)?;
            Ok(EXIT_OK)
        }
        ["migrate-cleanup", mount_id] => {
            migrate_ops::migrate_cleanup(mount_id, env)?;
            Ok(EXIT_OK)
        }
        ["migrate-create-user", username, full_name, is_admin] => {
            migrate_ops::migrate_create_user(username, full_name, is_admin, env)?;
            Ok(EXIT_OK)
        }
        ["migrate-finalize-home", username, staging_dir] => {
            migrate_ops::migrate_finalize_home(username, staging_dir, env)?;
            Ok(EXIT_OK)
        }
        ["image-write", source_image, target_dev] => {
            disk_ops::image_write(source_image, target_dev, env)?;
            Ok(EXIT_OK)
        }
        ["image-create", source_dev, output_image] => {
            disk_ops::image_create(source_dev, output_image, env)?;
            Ok(EXIT_OK)
        }
        ["disk-clone", source_dev, target_dev] => {
            disk_ops::disk_clone(source_dev, target_dev, env)?;
            Ok(EXIT_OK)
        }
        ["disk-cleanup-system"] => {
            maint_ops::disk_cleanup_system(env);
            Ok(EXIT_OK)
        }
        ["disk-optimize", device] => {
            maint_ops::disk_optimize(device, env)?;
            Ok(EXIT_OK)
        }
        ["disk-check", device] => {
            maint_ops::disk_check(device, env)?;
            Ok(EXIT_OK)
        }
        ["disk-repair", device] => {
            maint_ops::disk_repair(device, env)?;
            Ok(EXIT_OK)
        }
        ["os-autofix", check_id] => {
            maint_ops::os_autofix(check_id, env)?;
            Ok(EXIT_OK)
        }
        ["android-init"] => {
            android_ops::android_init(env)?;
            Ok(EXIT_OK)
        }
        ["android-start"] => {
            android_ops::android_start(env)?;
            Ok(EXIT_OK)
        }
        ["android-boot-status"] => {
            android_ops::android_boot_status(env);
            Ok(EXIT_OK)
        }
        ["android-system-packages"] => {
            android_ops::android_system_packages(env)?;
            Ok(EXIT_OK)
        }
        ["android-refresh-mounts"] => {
            android_ops::android_refresh_mounts(env)?;
            Ok(EXIT_OK)
        }
        ["android-install-arm", translator] => {
            android_ops::android_install_arm(translator, env)?;
            Ok(EXIT_OK)
        }
        ["android-enable-bluetooth"] => {
            android_ops::android_enable_bluetooth(env)?;
            Ok(EXIT_OK)
        }
        ["android-configure-io", username] => {
            android_ops::android_configure_io(username, env)?;
            Ok(EXIT_OK)
        }
        ["android-install-splits", staging_dir] => {
            android_ops::android_install_splits(staging_dir, env)?;
            Ok(EXIT_OK)
        }
        ["android-uninstall", package_name] => {
            android_ops::android_uninstall(package_name, env)?;
            Ok(EXIT_OK)
        }
        ["android-gsf-id"] => {
            android_ops::android_gsf_id(env)?;
            Ok(EXIT_OK)
        }
        ["android-export-icon", package_name] => {
            android_ops::android_export_icon(package_name, env)?;
            Ok(EXIT_OK)
        }
        ["android-fit-window", package_name, width, height] => {
            android_ops::android_fit_window(package_name, width, height, env)?;
            Ok(EXIT_OK)
        }
        ["android-sync-desktop", rest @ ..] => {
            android_ops::android_sync_desktop(rest, env)?;
            Ok(EXIT_OK)
        }
        ["snapshot-create", reason] => {
            snapshot_ops::snapshot_create(reason, env)?;
            Ok(EXIT_OK)
        }
        ["snapshot-delete", name] => {
            snapshot_ops::snapshot_delete(name, env)?;
            Ok(EXIT_OK)
        }
        ["snapshot-sync-limine"] => {
            snapshot_ops::snapshot_sync_limine(env)?;
            Ok(EXIT_OK)
        }
        ["firewall-enable"] => {
            security_ops::firewall_enable(env)?;
            Ok(EXIT_OK)
        }
        ["firewall-toggle", mode] => {
            security_ops::firewall_toggle(mode, env)?;
            Ok(EXIT_OK)
        }
        ["firewall-default-zone", zone] => {
            security_ops::firewall_default_zone(zone, env)?;
            Ok(EXIT_OK)
        }
        ["dns-mode", mode] => {
            security_ops::dns_mode(mode, env)?;
            Ok(EXIT_OK)
        }
        ["adblock", mode] => {
            adblock_ops::adblock(mode, env)?;
            Ok(EXIT_OK)
        }
        ["adblock-allow", name] => {
            adblock_ops::set_allowed(name, true, env)?;
            Ok(EXIT_OK)
        }
        ["adblock-disallow", name] => {
            adblock_ops::set_allowed(name, false, env)?;
            Ok(EXIT_OK)
        }
        ["sshd-toggle", mode] => {
            security_ops::sshd_toggle(mode, env)?;
            Ok(EXIT_OK)
        }
        ["drive-share-start"] => {
            let status = drive_share_ops::drive_share_start(env)?;
            if let Ok(json) = status.to_json() {
                let _ = writeln!(std::io::stdout(), "{json}");
            }
            Ok(EXIT_OK)
        }
        ["drive-share-stop"] => {
            drive_share_ops::drive_share_stop(env)?;
            Ok(EXIT_OK)
        }
        ["device-rescan"] => device_ops::device_rescan(env),
        ["device-set-enabled", bus, sysfs_id, state] => {
            device_ops::device_set_enabled(bus, sysfs_id, state, Path::new("/sys"))
        }
        ["device-reload-driver", module] => device_ops::device_reload_driver(module, env),
        ["hid-classify", syspath] => Ok(device_ops::hid_classify(syspath, Path::new("/sys"))),
        ["gpu-sync", "--check"] => {
            let json = gpu_ops::gpu_sync_check();
            let _ = writeln!(std::io::stdout(), "{json}");
            Ok(EXIT_OK)
        }
        ["gpu-sync", "--apply"] => {
            gpu_ops::gpu_sync_apply(env)?;
            Ok(EXIT_OK)
        }
        ["drive-share-status"] => {
            let status = drive_share_ops::drive_share_status(env);
            if let Ok(json) = status.to_json() {
                let _ = writeln!(std::io::stdout(), "{json}");
            }
            Ok(EXIT_OK)
        }
        ["cluster-fabric-up", cidr] => {
            cluster_ops::cluster_fabric_up(cidr, env)?;
            Ok(EXIT_OK)
        }
        ["cluster-fabric-down"] => {
            cluster_ops::cluster_fabric_down(env)?;
            Ok(EXIT_OK)
        }
        ["cluster-fabric-auto"] => {
            cluster_ops::cluster_fabric_auto(env)?;
            Ok(EXIT_OK)
        }
        ["cluster-lan-port-open"] => {
            cluster_ops::cluster_lan_port_open(env)?;
            Ok(EXIT_OK)
        }
        ["cluster-lan-port-close"] => {
            cluster_ops::cluster_lan_port_close(env)?;
            Ok(EXIT_OK)
        }
        ["cluster-ram-export", gib, allowed_hostnqn] => {
            cluster_ops::cluster_ram_export(gib, allowed_hostnqn, env)?;
            Ok(EXIT_OK)
        }
        ["cluster-ram-allow-host", hostnqn] => {
            cluster_ops::cluster_ram_allow_host(hostnqn, env)?;
            Ok(EXIT_OK)
        }
        ["cluster-ram-unexport"] => {
            cluster_ops::cluster_ram_unexport(env)?;
            Ok(EXIT_OK)
        }
        ["cluster-ram-attach", ip] => {
            cluster_ops::cluster_ram_attach(ip, env)?;
            Ok(EXIT_OK)
        }
        ["cluster-ram-detach", ip] => {
            cluster_ops::cluster_ram_detach(ip, env)?;
            Ok(EXIT_OK)
        }
        ["cluster-build-up", role, scheduler_ip, local_ip] => {
            if let Some(client_token) = cluster_ops::cluster_build_up(role, scheduler_ip, local_ip, env)? {
                let _ = writeln!(std::io::stdout(), "client_token={client_token}");
            }
            Ok(EXIT_OK)
        }
        ["cluster-build-down"] => {
            cluster_ops::cluster_build_down(env);
            Ok(EXIT_OK)
        }
        ["cluster-build-token", worker_ip] => {
            let token = cluster_ops::cluster_build_token(worker_ip, env)?;
            let _ = writeln!(std::io::stdout(), "{token}");
            Ok(EXIT_OK)
        }
        ["cluster-build-worker-creds", worker_ip] => {
            let (server_jwt, client_token) = cluster_ops::cluster_build_worker_creds(worker_ip, env)?;
            let _ = writeln!(std::io::stdout(), "server_jwt_token={server_jwt}\nclient_token={client_token}");
            Ok(EXIT_OK)
        }
        ["set-restrictions", username] => {
            restrictions_ops::set_restrictions(username, env)?;
            Ok(EXIT_OK)
        }
        ["clear-restrictions", username] => {
            restrictions_ops::clear_restrictions(username, env)?;
            Ok(EXIT_OK)
        }
        ["enable-guest"] => {
            restrictions_ops::enable_guest(env)?;
            Ok(EXIT_OK)
        }
        ["disable-guest"] => {
            restrictions_ops::disable_guest(env)?;
            Ok(EXIT_OK)
        }
        ["reset-guest-home"] => {
            restrictions_ops::reset_guest_home(env)?;
            Ok(EXIT_OK)
        }
        ["add-bonus-time", username, minutes] => {
            restrictions_ops::add_bonus_time(username, minutes, env)?;
            Ok(EXIT_OK)
        }
        ["reset-usage", username] => {
            restrictions_ops::reset_usage(username, env)?;
            Ok(EXIT_OK)
        }
        ["enforce-restrictions"] => {
            restrictions_ops::apply_all_restrictions(env);
            Ok(EXIT_OK)
        }
        ["enforce-time"] => {
            restrictions_ops::enforce_time(env)?;
            Ok(EXIT_OK)
        }
        ["check-time"] => {
            restrictions_ops::check_time(None, env)?;
            Ok(EXIT_OK)
        }
        ["check-time", username] => {
            restrictions_ops::check_time(Some(username), env)?;
            Ok(EXIT_OK)
        }
        ["restrictions-proxy"] => {
            restrictions_ops::restrictions_proxy(env)?;
            Ok(EXIT_OK)
        }
        _ => Err(HelperError::Refused(format!("unknown request {words:?}"))),
    }
}

fn pin_set(username: &str, kind_raw: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    use std::io::Read as _;
    use std::os::unix::fs::PermissionsExt as _;

    use neodesk_pam::pin::{self, PinKind, PinMeta};

    if !pin::is_valid_username(username) {
        return Err(HelperError::Refused(format!("invalid username {username:?}")));
    }
    let Some(kind) = PinKind::parse(kind_raw) else {
        return Err(HelperError::Refused(format!("invalid PIN kind {kind_raw:?} (expected pin4, pin6, alphanumeric)")));
    };
    let raw_pin = if let Some(preset) = env.pin_stdin.take() {
        preset
    } else {
        let mut buf = String::new();
        std::io::stdin().take(256).read_to_string(&mut buf)?;
        buf
    };
    let secret = raw_pin.trim_end_matches(['\r', '\n']);
    let record = pin::create_record(kind, secret, env.pin_iterations).map_err(HelperError::Refused)?;

    // When protecting the Guest account with a PIN, lock its blank Linux password FIRST and fail
    // closed if locking fails so `pam_unix nullok` can never allow passwordless Guest entry (`H282`, `M6`).
    if username == "guest" && env.pins_dir == Path::new(pin::SYSTEM_PINS_DIR) {
        let code = (env.run)(&["/usr/bin/passwd", "-l", "--", "guest"]);
        if code != 0 {
            return Err(HelperError::Failed(format!(
                "failed to lock guest password before enabling Guest PIN (passwd -l exited {code})"
            )));
        }
    }

    fs::create_dir_all(&env.pins_dir)?;
    fs::set_permissions(&env.pins_dir, fs::Permissions::from_mode(0o755))?;

    let Some(rec_path) = pin::record_path(&env.pins_dir, username) else {
        return Err(HelperError::Refused("invalid PIN path".to_owned()));
    };
    let Some(m_path) = pin::meta_path(&env.pins_dir, username) else {
        return Err(HelperError::Refused("invalid PIN metadata path".to_owned()));
    };

    // Create the PIN hash file atomically with mode 0600 before writing a single byte so it is never
    // briefly world-readable (`L2`), then grant read-only access to the owning user group (`0640`).
    let rec_fd = rustix::fs::open(
        &rec_path,
        rustix::fs::OFlags::WRONLY
            | rustix::fs::OFlags::CREATE
            | rustix::fs::OFlags::TRUNC
            | rustix::fs::OFlags::NOFOLLOW,
        rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
    )
    .map_err(std::io::Error::from)?;
    let mut rec_file = fs::File::from(rec_fd);
    Write::write_all(&mut rec_file, pin::render_record(&record).as_bytes())?;
    rec_file.sync_all()?;
    drop(rec_file);
    // Allow the owning user's unprivileged lock screen (`neodesk-lock`) to verify its own hash while
    // blocking all other users and the unprivileged `greeter` account from reading the hash.
    if env.pins_dir == Path::new(pin::SYSTEM_PINS_DIR) {
        let rec_str = rec_path.to_string_lossy();
        let owner_group = format!("root:{username}");
        let _ = (env.run)(&["/usr/bin/chown", &owner_group, "--", &rec_str]);
    }
    fs::set_permissions(&rec_path, fs::Permissions::from_mode(0o640))?;
    fs::write(&m_path, pin::render_meta(PinMeta { enabled: true, kind }))?;
    fs::set_permissions(&m_path, fs::Permissions::from_mode(0o644))?;
    Ok(())
}

fn pin_clear(username: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    use neodesk_pam::pin;

    if !pin::is_valid_username(username) {
        return Err(HelperError::Refused(format!("invalid username {username:?}")));
    }
    if let Some(rec_path) = pin::record_path(&env.pins_dir, username)
        && rec_path.exists()
    {
        fs::remove_file(rec_path)?;
    }
    if let Some(m_path) = pin::meta_path(&env.pins_dir, username)
        && m_path.exists()
    {
        fs::remove_file(m_path)?;
    }
    // Restoring passwordless Guest sign-in when its PIN is removed (only if Guest is active).
    if username == "guest" && env.pins_dir == Path::new(pin::SYSTEM_PINS_DIR) {
        let active_guest = fs::read_to_string(&env.passwd_file)
            .is_ok_and(|raw| raw.lines().any(|l| l.starts_with("guest:") && !l.trim_end().ends_with("nologin")));
        if active_guest {
            let _ = (env.run)(&["/usr/bin/passwd", "-d", "--", "guest"]);
        }
    }
    Ok(())
}

fn run_with(args: &[String], env: &mut Environment<'_>) -> u8 {
    match dispatch(args, env) {
        Ok(code) => code,
        Err(HelperError::Refused(msg)) => {
            let _ = writeln!(std::io::stderr(), "neodesk-helper: refused: {msg}");
            EXIT_REFUSED
        }
        Err(HelperError::Failed(msg)) => {
            let _ = writeln!(std::io::stderr(), "neodesk-helper: failed: {msg}");
            EXIT_FAILED
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut runner = system_run;
    let mut env = Environment::system(&mut runner);
    ExitCode::from(run_with(&args, &mut env))
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn test_env<'a>(root: &Path, run: &'a mut Runner<'a>) -> Environment<'a> {
        let themes = root.join("themes");
        fs::create_dir_all(themes.join("arch-black")).expect("themes");
        let conf = root.join("sddm.conf.d");
        fs::create_dir_all(&conf).expect("conf");
        fs::write(conf.join("10-theme.conf"), "[Theme]\nCurrent=arch-black\n").expect("conf file");
        Environment {
            sddm_themes: themes,
            sddm_configs: vec![conf],
            logind_dir: root.join("logind.conf.d"),
            upower_dir: root.join("UPower.conf.d"),
            power_supply: root.join("power_supply"),
            tmpfiles_dir: root.join("tmpfiles.d"),
            faillock_conf: root.join("faillock.conf"),
            timesyncd_dir: root.join("timesyncd.conf.d"),
            greeter_conf: root.join("neodesk/greeter.toml"),
            greeter_wallpaper_dir: root.join("share/neodesk"),
            plymouth_conf: root.join("plymouth/plymouthd.conf"),
            plymouth_themes: root.join("plymouth-themes"),
            pins_dir: root.join("neodesk/pins"),
            keyring_seal_dir: root.join("neodesk/keyring-seal"),
            systemd_creds_bin: root.join("bin/mock-systemd-creds"),
            runtime_root: root.join("run-user"),
            caller_uid_override: Some(1000),
            mock_verify_password: None,
            pin_iterations: 1000,
            pin_stdin: None,
            sys_net: root.join("net"),
            sched_ext_sysfs: root.join("sched_ext"),
            migrate_root: root.join("run-migrate"),
            migrate_stage_root: root.join("stage"),
            passwd_file: root.join("passwd"),
            group_file: root.join("group"),
            restrictions_dir: root.join("etc/neodesk/restrictions"),
            usage_dir: root.join("var/lib/neodesk/usage"),
            polkit_rules_dir: root.join("etc/polkit-1/rules.d"),
            udev_rules_dir: root.join("etc/udev/rules.d"),
            wireplumber_conf_dir: root.join("etc/wireplumber/wireplumber.conf.d"),
            wireplumber_state_dir: root.join("var/lib/neodesk/wireplumber"),
            systemd_system_dir: root.join("etc/systemd/system"),
            guest_home_dir: root.join("home/guest"),
            skel_dir: root.join("etc/skel"),
            profile_d_dir: root.join("etc/profile.d"),
            dev_dir: root.join("dev"),
            apfs_fuse_bin: root.join("bin/apfs-fuse"),
            fvdemount_bin: root.join("bin/fvdemount"),
            pacman_conf: root.join("etc/pacman.conf"),
            neodesk_mirrorlist: root.join("etc/pacman.d/neodesk-mirrorlist"),
            snapshots_dir: root.join("snapshots"),
            limine_conf: root.join("boot/limine/limine.conf"),
            proc_mounts: root.join("proc/mountinfo"),
            btrfs_bin: PathBuf::from("/usr/bin/btrfs"),
            resolved_dropin_dir: root.join("etc/systemd/resolved.conf.d"),
            nm_conf_dir: root.join("etc/NetworkManager/conf.d"),
            adblock_files: neodesk_core::adblock::Files::below(root),
            drive_share_root: root.join("run-drive-share"),
            ask: |_| None,
            use_mock_stdin_exec: true,
            run,
        }
    }

    pub(crate) fn test_env_with_snapshots<'a>(
        root: &Path,
        mounts: &Path,
        snaps: &Path,
        limine: &Path,
        run: &'a mut Runner<'a>,
    ) -> Environment<'a> {
        let mut env = test_env(root, run);
        env.proc_mounts = mounts.to_path_buf();
        env.snapshots_dir = snaps.to_path_buf();
        env.limine_conf = limine.to_path_buf();
        env
    }

    pub(crate) fn test_env_with_security<'a>(root: &Path, run: &'a mut Runner<'a>) -> Environment<'a> {
        test_env(root, run)
    }

    #[test]
    fn configure_neodesk_repo_writes_mirrorlist_updates_pacman_conf_and_refuses_bad_channels() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join("etc")).expect("etc");
        fs::write(dir.path().join("etc/pacman.conf"), "[options]\n[core]\nInclude = /etc/pacman.d/mirrorlist\n")
            .expect("pacman.conf");
        let mut run = |_: &[&str]| 0;
        let mut env = test_env(dir.path(), &mut run);

        for bad in ["", "evil", "../stable", "stable;rm -rf /", "BETA"] {
            assert_eq!(run_with(&words(&["configure-neodesk-repo", bad]), &mut env), EXIT_REFUSED, "{bad}");
        }
        assert_eq!(run_with(&words(&["configure-neodesk-repo", "stable"]), &mut env), EXIT_OK);
        let mirror = fs::read_to_string(dir.path().join("etc/pacman.d/neodesk-mirrorlist")).expect("mirrorlist");
        assert!(mirror.contains("https://neodesk-updates.objectipy.workers.dev/stable/$arch"));
        let conf = fs::read_to_string(dir.path().join("etc/pacman.conf")).expect("pacman.conf");
        assert_eq!(conf.matches("[neodesk]").count(), 1);
        assert!(conf.contains("SigLevel = Required DatabaseRequired"));
        assert!(!conf.contains("Optional TrustAll"));
        assert!(dir.path().join("etc/pacman.conf.before-neodesk").exists());

        // Switching to testing updates mirrorlist without duplicating [neodesk].
        assert_eq!(run_with(&words(&["configure-neodesk-repo", "testing"]), &mut env), EXIT_OK);
        let mirror2 = fs::read_to_string(dir.path().join("etc/pacman.d/neodesk-mirrorlist")).expect("mirrorlist2");
        assert!(mirror2.contains("https://neodesk-updates.objectipy.workers.dev/testing/$arch"));
        let conf2 = fs::read_to_string(dir.path().join("etc/pacman.conf")).expect("pacman.conf2");
        assert_eq!(conf2.matches("[neodesk]").count(), 1);

        // Legacy unsigned `[neodesk]` block is automatically upgraded to `SigLevel = Required DatabaseRequired`.
        fs::write(
            dir.path().join("etc/pacman.conf"),
            "[options]\n[neodesk]\nSigLevel = Optional TrustAll\nInclude = /etc/pacman.d/neodesk-mirrorlist\n",
        )
        .expect("write legacy");
        assert_eq!(run_with(&words(&["configure-neodesk-repo", "stable"]), &mut env), EXIT_OK);
        let conf3 = fs::read_to_string(dir.path().join("etc/pacman.conf")).expect("pacman.conf3");
        assert!(conf3.contains("SigLevel = Required DatabaseRequired"));
        assert!(!conf3.contains("Optional TrustAll"));
    }

    #[test]
    fn sched_mode_toggles_scx_lavd_and_refuses_hostile_modes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = test_env(dir.path(), &mut run);

        // Without /sys/kernel/sched_ext, lavd fails cleanly without calling systemctl.
        assert_eq!(run_with(&words(&["sched-mode", "lavd"]), &mut env), EXIT_FAILED);
        assert_eq!(*calls.borrow(), Vec::<Vec<String>>::new());

        // Hostile modes are refused with EXIT_REFUSED and never invoke systemctl.
        for hostile in ["", "lavd; rm -rf /", "rusty", "../default", "LAVD"] {
            assert_eq!(run_with(&words(&["sched-mode", hostile]), &mut env), EXIT_REFUSED, "{hostile}");
        }
        assert_eq!(*calls.borrow(), Vec::<Vec<String>>::new());

        // With sched_ext present, lavd starts scx_lavd.service and default stops it.
        fs::create_dir_all(dir.path().join("sched_ext")).expect("sched_ext");
        assert_eq!(run_with(&words(&["sched-mode", "lavd"]), &mut env), EXIT_OK);
        assert_eq!(run_with(&words(&["sched-mode", "default"]), &mut env), EXIT_OK);
        assert_eq!(
            *calls.borrow(),
            vec![
                vec![SYSTEMCTL.to_owned(), "start".to_owned(), SCX_LAVD_UNIT.to_owned()],
                vec![SYSTEMCTL.to_owned(), "stop".to_owned(), SCX_LAVD_UNIT.to_owned()],
            ]
        );
    }

    #[test]
    fn install_system_components_installs_all_mandatory_packages_and_refuses_extra_args() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = test_env(dir.path(), &mut run);

        // Extra user arguments must be refused without invoking pacman.
        assert_eq!(run_with(&words(&["install-system-components", "evil-pkg"]), &mut env), EXIT_REFUSED);
        assert_eq!(*calls.borrow(), Vec::<Vec<String>>::new());

        // Exact allow-listed action invokes pacman with every mandatory system package.
        assert_eq!(run_with(&words(&["install-system-components"]), &mut env), EXIT_OK);
        let invoked = calls.borrow();
        assert_eq!(invoked.len(), 1);
        let argv = &invoked[0];
        assert_eq!(&argv[..5], &[PACMAN, "-S", "--noconfirm", "--needed", "--"]);
        for pkg in MANDATORY_SYSTEM_PACKAGES {
            assert!(argv.iter().any(|a| a == pkg), "missing mandatory package {pkg}");
        }
    }

    fn words(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn remove_package_refuses_hostile_and_protected_names() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = test_env(dir.path(), &mut run);

        assert_eq!(run_with(&words(&["remove-package", "gimp"]), &mut env), EXIT_OK);
        for hostile in ["systemd", "gimp; rm -rf /", "-Rdd", "../x", "Gimp", "a b", ""] {
            let before = calls.borrow().len();
            assert_eq!(run_with(&words(&["remove-package", hostile]), &mut env), EXIT_REFUSED, "{hostile}");
            assert_eq!(calls.borrow().len(), before, "hostile name {hostile} must not invoke pacman");
        }
    }

    #[test]
    fn install_package_validates_names_and_checks_repo_before_installing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            i32::from(argv.get(1) == Some(&"-Si") && argv.get(3) == Some(&"nonexistent-pkg"))
        };
        let mut env = test_env(dir.path(), &mut run);

        assert_eq!(run_with(&words(&["install-package", "firefox"]), &mut env), EXIT_OK);
        assert_eq!(
            calls.borrow().last().map(Vec::as_slice),
            Some([PACMAN, "-S", "--noconfirm", "--needed", "--", "firefox"].map(str::to_owned).as_slice())
        );
        assert_eq!(run_with(&words(&["install-package", "nonexistent-pkg"]), &mut env), EXIT_REFUSED);
        for hostile in ["firefox; rm -rf /", "-Syu", "../x", "Firefox", "a b", ""] {
            let before = calls.borrow().len();
            assert_eq!(run_with(&words(&["install-package", hostile]), &mut env), EXIT_REFUSED, "{hostile}");
            assert_eq!(calls.borrow().len(), before, "hostile name {hostile} must not invoke pacman");
        }
    }

    #[test]
    fn service_refuses_protected_stops_and_invalid_units() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = test_env(dir.path(), &mut run);

        assert_eq!(run_with(&words(&["service", "restart", "bluetooth.service"]), &mut env), EXIT_OK);
        assert_eq!(run_with(&words(&["service", "stop", "dbus.service"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["service", "stop", "polkit.service"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["service", "start", "../evil.service"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["service", "mask", "bluetooth.service"]), &mut env), EXIT_REFUSED);
    }

    #[test]
    fn wifi_monitor_validates_wireless_interface_and_mode() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join("net/wlan0/wireless")).expect("wlan0");
        fs::create_dir_all(dir.path().join("net/eth0")).expect("eth0");
        let mut run = |_: &[&str]| 0;
        let mut env = test_env(dir.path(), &mut run);

        assert_eq!(run_with(&words(&["wifi-monitor", "wlan0", "on"]), &mut env), EXIT_OK);
        assert_eq!(run_with(&words(&["wifi-monitor", "wlan0", "off"]), &mut env), EXIT_OK);
        assert_eq!(run_with(&words(&["wifi-monitor", "eth0", "on"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["wifi-monitor", "../wlan0", "on"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["wifi-monitor", "wlan0", "promisc"]), &mut env), EXIT_REFUSED);
    }

    #[test]
    fn hotspot_limits_validates_interface_and_applies_tc_caps() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join("net/wlan0/wireless")).expect("wlan0");
        let ran = std::cell::RefCell::new(Vec::<Vec<String>>::new());
        let mut run = |argv: &[&str]| {
            ran.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = test_env(dir.path(), &mut run);

        assert_eq!(run_with(&words(&["hotspot-limits", "wlan0", "25", "10"]), &mut env), EXIT_OK);
        assert!(ran.borrow().iter().any(|c| c.contains(&"25mbit".to_owned())));
        assert!(ran.borrow().iter().any(|c| c.contains(&"10mbit".to_owned())));
        assert_eq!(run_with(&words(&["hotspot-limits", "wlan0", "0", "0"]), &mut env), EXIT_OK);
        assert_eq!(run_with(&words(&["hotspot-limits", "wlan0", "99999", "0"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["hotspot-limits", "../bad", "10", "10"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["hotspot-limits", "missing0", "10", "10"]), &mut env), EXIT_REFUSED);
    }

    #[test]
    fn logind_faillock_time_servers_and_charge_limit_validate_and_write() {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(dir.path().join("power_supply/BAT0")).expect("bat");
        fs::write(dir.path().join("power_supply/BAT0/charge_control_end_threshold"), "100").expect("charge");
        let mut run = |_: &[&str]| 0;
        let mut env = test_env(dir.path(), &mut run);

        assert_eq!(run_with(&words(&["logind", "HandleLidSwitch", "lock"]), &mut env), EXIT_OK);
        assert_eq!(run_with(&words(&["logind", "BadKey", "lock"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["charge-limit", "80"]), &mut env), EXIT_OK);
        assert_eq!(run_with(&words(&["charge-limit", "10"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["faillock", "5", "600"]), &mut env), EXIT_OK);
        assert_eq!(run_with(&words(&["faillock", "99", "600"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["time-servers", "0.arch.pool.ntp.org 1.arch.pool.ntp.org"]), &mut env), EXIT_OK);
        assert_eq!(run_with(&words(&["time-servers", "bad host;rm"]), &mut env), EXIT_REFUSED);
    }

    #[test]
    fn greeter_config_validates_inputs_and_writes_toml() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wp = dir.path().join("bg.png");
        fs::write(&wp, [PNG_MAGIC, b"payload"].concat()).expect("png");
        let bad = dir.path().join("bad.txt");
        fs::write(&bad, b"not an image").expect("bad");
        let mut run = |_: &[&str]| 0;
        let mut env = test_env(dir.path(), &mut run);

        assert_eq!(
            run_with(
                &words(&["greeter-config", "rose-gold", &wp.to_string_lossy(), "Hyprland", "false", "true"]),
                &mut env
            ),
            EXIT_OK
        );
        let written = fs::read_to_string(&env.greeter_conf).expect("greeter.toml");
        assert!(written.contains("theme = \"rose-gold\""));
        assert!(written.contains("clock_24h = true"));

        assert_eq!(
            run_with(&words(&["greeter-config", "unknown-theme", "", "Hyprland", "false", "false"]), &mut env),
            EXIT_REFUSED
        );
        assert_eq!(
            run_with(
                &words(&["greeter-config", "slate", &bad.to_string_lossy(), "Hyprland", "false", "false"]),
                &mut env
            ),
            EXIT_REFUSED
        );
        assert_eq!(
            run_with(&words(&["greeter-config", "slate", "", "Hyprland\nInject", "false", "false"]), &mut env),
            EXIT_REFUSED
        );
        assert_eq!(run_with(&words(&["service", "stop", "greetd.service"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["remove-package", "greetd"]), &mut env), EXIT_REFUSED);
    }

    #[test]
    fn system_upgrade_and_verified_package_enforce_sha256_and_filename_guards() {
        let dir = tempfile::tempdir().expect("tempdir");
        let pkg = dir.path().join("neodesk-0.2.0-1-x86_64.pkg.tar.zst");
        fs::write(&pkg, b"synthetic-neodesk-package-payload").expect("write pkg");
        let real_sum =
            String::from_utf8(Command::new(SHA256SUM).arg("--").arg(&pkg).output().expect("sha256sum").stdout)
                .expect("utf8")
                .split_whitespace()
                .next()
                .expect("hex")
                .to_owned();

        let seen = std::cell::RefCell::new(Vec::<Vec<String>>::new());
        let mut run = |argv: &[&str]| {
            seen.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = test_env(dir.path(), &mut run);

        // system-upgrade runs pacman -Syu --noconfirm.
        assert_eq!(run_with(&words(&["system-upgrade"]), &mut env), EXIT_OK);
        assert_eq!(seen.borrow().last().expect("ran"), &vec![PACMAN, "-Syu", "--noconfirm"]);

        // Refuses wrong filename, bad hex length, and mismatched digest.
        let other = dir.path().join("evil-1.0.0.pkg.tar.zst");
        fs::write(&other, b"x").expect("write other");
        assert_eq!(
            run_with(&words(&["install-verified-package", &other.to_string_lossy(), &real_sum]), &mut env),
            EXIT_REFUSED
        );
        assert_eq!(
            run_with(&words(&["install-verified-package", &pkg.to_string_lossy(), "not-hex"]), &mut env),
            EXIT_REFUSED
        );
        let wrong_sum = "0".repeat(64);
        assert_eq!(
            run_with(&words(&["install-verified-package", &pkg.to_string_lossy(), &wrong_sum]), &mut env),
            EXIT_REFUSED
        );

        // Accepts matching SHA-256 and runs pacman -U --noconfirm.
        assert_eq!(
            run_with(&words(&["install-verified-package", &pkg.to_string_lossy(), &real_sum]), &mut env),
            EXIT_OK
        );
        assert_eq!(
            seen.borrow().last().expect("ran"),
            &vec![PACMAN, "-U", "--noconfirm", "--", &pkg.to_string_lossy()]
        );
    }

    #[test]
    fn pin_set_and_clear_validate_formats_hash_secret_and_reject_traversal() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut run = |_argv: &[&str]| 0;
        let mut env = test_env(dir.path(), &mut run);

        // Reject path traversal usernames and malformed PINs using runtime OS entropy for test values.
        let rand_digits = |n: usize| -> String {
            let mut buf = vec![0_u8; n];
            let mut f = fs::File::open("/dev/urandom").expect("open /dev/urandom");
            std::io::Read::read_exact(&mut f, &mut buf).expect("read /dev/urandom");
            buf.into_iter().map(|b| char::from(b'0' + (b % 10))).collect()
        };
        let rand_alpha = |n: usize| -> String {
            let mut buf = vec![0_u8; n];
            let mut f = fs::File::open("/dev/urandom").expect("open /dev/urandom");
            std::io::Read::read_exact(&mut f, &mut buf).expect("read /dev/urandom");
            buf.into_iter().map(|b| char::from(b'a' + (b % 26))).collect()
        };
        let sample_pin4 = rand_digits(4);
        let bad_pin4 = format!("{}{}", rand_digits(2), rand_alpha(2));
        let digits_only = rand_digits(6);
        let valid_pin6 = rand_digits(6);
        let valid_alpha = format!("{}{}", rand_alpha(3), rand_digits(4));

        env.pin_stdin = Some(format!("{sample_pin4}\n"));
        assert_eq!(run_with(&words(&["pin-set", "../root", "pin4"]), &mut env), EXIT_REFUSED);
        env.pin_stdin = Some(format!("{bad_pin4}\n"));
        assert_eq!(run_with(&words(&["pin-set", "alice", "pin4"]), &mut env), EXIT_REFUSED);
        env.pin_stdin = Some(format!("{digits_only}\n"));
        assert_eq!(run_with(&words(&["pin-set", "alice", "alphanumeric"]), &mut env), EXIT_REFUSED);

        // Valid 6-digit PIN writes 0640 hash record + 0644 public meta and verifies cleanly.
        env.pin_stdin = Some(format!("{valid_pin6}\n"));
        assert_eq!(run_with(&words(&["pin-set", "alice", "pin6"]), &mut env), EXIT_OK);
        assert_eq!(
            neodesk_pam::pin::read_pin_meta(&env.pins_dir, "alice"),
            Some(neodesk_pam::pin::PinMeta { enabled: true, kind: neodesk_pam::pin::PinKind::Pin6 })
        );
        let meta_raw = fs::read_to_string(env.pins_dir.join("alice.meta")).expect("meta");
        assert!(!meta_raw.contains("hash_hex"), "public meta must never leak hash");
        assert_eq!(
            neodesk_pam::pin::verify_user_pin(&env.pins_dir, "alice", &valid_pin6, 100),
            neodesk_pam::pin::PinVerifyOutcome::Matched
        );

        // Valid alphanumeric PIN overwrites cleanly; pin-clear removes both files.
        env.pin_stdin = Some(format!("{valid_alpha}\n"));
        assert_eq!(run_with(&words(&["pin-set", "alice", "alphanumeric"]), &mut env), EXIT_OK);
        assert_eq!(
            neodesk_pam::pin::verify_user_pin(&env.pins_dir, "alice", &valid_alpha, 100),
            neodesk_pam::pin::PinVerifyOutcome::Matched
        );
        assert_eq!(run_with(&words(&["pin-clear", "alice"]), &mut env), EXIT_OK);
        assert!(neodesk_pam::pin::read_pin_meta(&env.pins_dir, "alice").is_none());
        assert!(!env.pins_dir.join("alice.toml").exists());
    }

    #[test]
    fn migrate_actions_validate_devices_keys_users_and_staging_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = test_env(dir.path(), &mut run);

        // Reject hostile device paths, empty secrets, bad encryption kinds, bad mount IDs.
        assert_eq!(run_with(&words(&["migrate-mount", "/etc/passwd", "ntfs"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["migrate-mount", "/dev/../sda1", "ntfs"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["migrate-unlock", "/dev/sda2", "zip"]), &mut env), EXIT_REFUSED);
        env.pin_stdin = Some(String::new());
        assert_eq!(run_with(&words(&["migrate-unlock", "/dev/sda2", "bitlocker"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["migrate-cleanup", "../root"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["migrate-create-user", "root", "Admin", "true"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["migrate-create-user", "alex", "Alex:Evil", "false"]), &mut env), EXIT_REFUSED);
        assert!(calls.borrow().is_empty(), "refused inputs must never invoke external commands");

        // BitLocker unlock passes --type bitlk --readonly --key-file=- and mounts read-only.
        env.pin_stdin = Some("123456-234567-345678-456789-567890-678901-789012-890123\n".to_owned());
        assert_eq!(run_with(&words(&["migrate-unlock", "/dev/nvme0n1p3", "bitlocker"]), &mut env), EXIT_OK);
        let invoked = calls.borrow();
        assert!(invoked[0].iter().any(|a| a == "bitlk"), "expected bitlk: {:?}", invoked[0]);
        assert!(invoked[0].iter().any(|a| a == "--readonly"), "expected --readonly: {:?}", invoked[0]);
        assert!(invoked[0].iter().any(|a| a == "--key-file=-"), "secret must use stdin: {:?}", invoked[0]);
        drop(invoked);

        // Create user runs useradd + chpasswd via stdin and finalize-home copies + chowns human home only.
        env.pin_stdin = Some("WelcomePass123\n".to_owned());
        assert_eq!(run_with(&words(&["migrate-create-user", "sarah", "Sarah Smith", "false"]), &mut env), EXIT_OK);
        let new_home = dir.path().join("home/sarah");
        fs::create_dir_all(&new_home).expect("home");
        fs::write(
            &env.passwd_file,
            format!("root:x:0:0:root:/root:/bin/bash\nsarah:x:1002:1002:Sarah:{}:/bin/bash\n", new_home.display()),
        )
        .expect("passwd");
        let stage = env.migrate_stage_root.join("neodesk-migrate-stage-sarah");
        fs::create_dir_all(stage.join("Documents")).expect("stage");
        fs::write(stage.join("Documents/hello.txt"), "restored").expect("file");
        assert_eq!(run_with(&words(&["migrate-finalize-home", "sarah", &stage.to_string_lossy()]), &mut env), EXIT_OK);
        assert_eq!(fs::read_to_string(new_home.join("Documents/hello.txt")).expect("restored"), "restored");
        assert_eq!(
            run_with(&words(&["migrate-finalize-home", "sarah", "/etc/neodesk-migrate-stage-evil"]), &mut env),
            EXIT_REFUSED
        );

        // Cleanup unmounts and closes mapper cleanly.
        assert_eq!(run_with(&words(&["migrate-cleanup", "neodesk-mig-nvme0n1p3"]), &mut env), EXIT_OK);
    }

    #[test]
    fn plymouth_theme_validates_writes_simpledrm_config_and_rebuilds_initramfs() {
        let dir = tempfile::tempdir().expect("tempdir");
        let calls: std::cell::RefCell<Vec<Vec<String>>> = std::cell::RefCell::default();
        let mut run = |argv: &[&str]| {
            calls.borrow_mut().push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = test_env(dir.path(), &mut run);

        assert_eq!(run_with(&words(&["plymouth-theme", "../evil"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["plymouth-theme", "rose-gold"]), &mut env), EXIT_REFUSED);
        assert!(calls.borrow().is_empty());

        let tdir = env.plymouth_themes.join("neodesk-rose-gold");
        fs::create_dir_all(&tdir).expect("ply dir");
        fs::write(tdir.join("neodesk-rose-gold.plymouth"), "[Plymouth Theme]\n").expect("ply file");

        assert_eq!(run_with(&words(&["plymouth-theme", "rose-gold"]), &mut env), EXIT_OK);
        let conf = fs::read_to_string(&env.plymouth_conf).expect("plymouthd.conf");
        assert!(conf.contains("Theme=neodesk-rose-gold\n"));
        assert!(conf.contains("UseSimpledrm=1\n"));
        assert!(conf.contains("UseSimpledrmNoLuks=1\n"));
        let greeter = fs::read_to_string(&env.greeter_conf).expect("greeter.toml");
        assert!(greeter.contains("theme = \"rose-gold\"\n"));
        assert_eq!(*calls.borrow(), vec![vec![PLYMOUTH_SET_THEME, "-R", "neodesk-rose-gold"]]);

        // `greeter-theme` updates ONLY greeter.toml without touching plymouthd.conf.
        assert_eq!(run_with(&words(&["greeter-theme", "slate"]), &mut env), EXIT_OK);
        assert!(fs::read_to_string(&env.greeter_conf).expect("greeter").contains("theme = \"slate\"\n"));
        assert!(fs::read_to_string(&env.plymouth_conf).expect("plymouth").contains("Theme=neodesk-rose-gold\n"));

        // `plymouth-theme <key> --no-greeter` preserves independent greeter theme.
        let tdir2 = env.plymouth_themes.join("neodesk-powder-blue");
        fs::create_dir_all(&tdir2).expect("ply dir2");
        fs::write(tdir2.join("neodesk-powder-blue.plymouth"), "[Plymouth Theme]\n").expect("ply file2");
        assert_eq!(run_with(&words(&["plymouth-theme", "powder-blue", "--no-greeter"]), &mut env), EXIT_OK);
        assert!(fs::read_to_string(&env.plymouth_conf).expect("plymouth").contains("Theme=neodesk-powder-blue\n"));
        assert!(fs::read_to_string(&env.greeter_conf).expect("greeter").contains("theme = \"slate\"\n"));

        // `sddm-background` succeeds on native neodesk-greeter systems even when SDDM is absent.
        env.sddm_configs.clear();
        let src_png = dir.path().join("lock.png");
        fs::write(&src_png, [0x89_u8, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00]).expect("png");
        assert_eq!(run_with(&words(&["sddm-background", &src_png.to_string_lossy()]), &mut env), EXIT_OK);
        let wp_dst = env.greeter_wallpaper_dir.join("greeter-wallpaper.png");
        assert!(wp_dst.is_file());
        let greeter_after = fs::read_to_string(&env.greeter_conf).expect("greeter after bg");
        assert!(greeter_after.contains(&format!("wallpaper = \"{}\"", wp_dst.display())));
    }

    #[test]
    fn keyring_seal_and_unlock_verify_password_seal_cred_and_speak_gkd_control() {
        use std::io::Read as _;
        use std::os::unix::net::UnixListener;

        let dir = tempfile::tempdir().expect("tempdir");
        let mock_creds = dir.path().join("bin/mock-systemd-creds");
        fs::create_dir_all(mock_creds.parent().expect("parent")).expect("mkdir bin");
        neodesk_test_program::write_program(
            &mock_creds,
            "#!/bin/sh\n\
             mode=\"$1\"\n\
             if [ \"$mode\" = \"encrypt\" ]; then\n\
               name=\"$3\"\n\
               out=\"$5\"\n\
               printf '%s\\n' \"$name\" > \"$out\"\n\
               cat >> \"$out\"\n\
               exit 0\n\
             elif [ \"$mode\" = \"decrypt\" ]; then\n\
               name=\"$2\"\n\
               inp=\"$3\"\n\
               hdr=$(head -n1 \"$inp\")\n\
               if [ \"$hdr\" != \"$name\" ]; then exit 1; fi\n\
               tail -n +2 \"$inp\"\n\
               exit 0\n\
             fi\n\
             exit 2\n",
        )
        .expect("write mock creds");

        let mut run = |_argv: &[&str]| 0;
        let mut env = test_env(dir.path(), &mut run);
        fs::write(&env.passwd_file, "root:x:0:0:root:/root:/bin/bash\nalex:x:1000:1000:Alex:/home/alex:/bin/bash\n")
            .expect("passwd");
        env.mock_verify_password = Some("CorrectHorse!".to_owned());

        // Refuses non-human caller UIDs (root / greeter / nobody).
        env.caller_uid_override = Some(0);
        env.pin_stdin = Some("CorrectHorse!".to_owned());
        assert_eq!(run_with(&words(&["keyring-seal"]), &mut env), EXIT_REFUSED);
        assert_eq!(run_with(&words(&["keyring-unlock"]), &mut env), EXIT_REFUSED);

        // Wrong password (e.g. a PIN) is refused and does not create a sealed credential.
        env.caller_uid_override = Some(1000);
        env.pin_stdin = Some("1234".to_owned());
        assert_eq!(run_with(&words(&["keyring-seal"]), &mut env), EXIT_REFUSED);
        assert!(!env.keyring_seal_dir.join("alex.cred").exists());

        // Unlock with no sealed credential yet is a clean non-fatal no-op.
        assert_eq!(run_with(&words(&["keyring-unlock"]), &mut env), EXIT_OK);

        // Start a mock gnome-keyring control socket to verify BOTH seal and unlock deliver the exact password.
        let sock_dir = env.runtime_root.join("1000/keyring");
        fs::create_dir_all(&sock_dir).expect("mkdir keyring");
        let sock = sock_dir.join("control");
        let listener = UnixListener::bind(&sock).expect("bind control");
        let server = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..2 {
                let (mut conn, _) = listener.accept().expect("accept");
                let mut cred = [0u8; 1];
                conn.read_exact(&mut cred).expect("cred");
                let mut len_buf = [0u8; 4];
                conn.read_exact(&mut len_buf).expect("len");
                let total = usize::try_from(u32::from_be_bytes(len_buf)).expect("usize");
                let mut body = vec![0u8; total - 4];
                conn.read_exact(&mut body).expect("body");
                seen.push(String::from_utf8(body[8..].to_vec()).expect("utf8"));
                let mut reply = Vec::with_capacity(8);
                reply.extend_from_slice(&8u32.to_be_bytes());
                reply.extend_from_slice(&0u32.to_be_bytes());
                conn.write_all(&reply).expect("reply");
            }
            seen
        });

        env.pin_stdin = Some("CorrectHorse!\n".to_owned());
        assert_eq!(run_with(&words(&["keyring-seal"]), &mut env), EXIT_OK);
        assert!(env.keyring_seal_dir.join("alex.cred").is_file());

        // Subsequent Touch ID / PIN unlock unseals alex.cred and unlocks the control socket.
        assert_eq!(run_with(&words(&["keyring-unlock"]), &mut env), EXIT_OK);
        let received = server.join().expect("server");
        assert_eq!(received, vec!["CorrectHorse!".to_owned(), "CorrectHorse!".to_owned()]);
    }
}
