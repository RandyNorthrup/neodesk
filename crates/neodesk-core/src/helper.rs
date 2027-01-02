// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Asking the privileged helper to do something (one polkit administrator prompt per request).
//!
//! The helper itself (`neodesk-helper`) decides what it accepts; this is the client side every NeoDesk process
//! uses, with the Python implementation's messages.

use std::time::Duration;

use crate::process::{self, RunError};
use crate::pyrepr;

/// The helper, installed by the package.
pub const HELPER: &str = "/usr/lib/neodesk/neodesk-helper";
/// polkit's launcher.
pub const PKEXEC: &str = "/usr/bin/pkexec";
/// The user may take a while at the password prompt; package removal can be slow.
pub const TIMEOUT: Duration = Duration::from_secs(600);
/// The helper's own "refused: nothing was done".
pub const EXIT_REFUSED: i32 = 2;

/// Packages whose removal would break the system or NeoDesk itself.
pub const PROTECTED: [&str; 20] = [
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
    "sddm",
];

/// Official Arch packages required for a complete, turn-key NeoDesk operating system (native Wayland
/// compositor + `XWayland`, 1-click Windows app & Game Mode runtime, live wallpaper hardware video
/// codecs, native Console ROM engine + core library, NTFS/LUKS migration tools, silent Plymouth boot,
/// audio, networking, Bluetooth, keyring, power, fingerprints, clipboard, sandboxing, icons, and recording).
///
/// Installed automatically by `packaging/arch/PKGBUILD` (`depends`) and enforced during first-run setup
/// (`neodesk-setup` -> `neodesk-helper install-system-components`).
pub const MANDATORY_SYSTEM_PACKAGES: [&str; 53] = [
    "xorg-xwayland",
    "wine",
    "wine-mono",
    "wine-gecko",
    "winetricks",
    "cabextract",
    "7zip",
    "unzip",
    "xdg-utils",
    "scx-scheds",
    "gamemode",
    "gamescope",
    "mangohud",
    "greetd",
    "cage",
    "plymouth",
    "wl-clipboard",
    "networkmanager",
    "bluez",
    "bluez-utils",
    "gnome-keyring",
    "pipewire-pulse",
    "power-profiles-daemon",
    "upower",
    "fprintd",
    "bubblewrap",
    "wf-recorder",
    "ffmpeg",
    "gst-plugins-good",
    "gst-plugins-bad",
    "gst-libav",
    "ntfs-3g",
    "cryptsetup",
    "flatpak",
    "papirus-icon-theme",
    "retroarch",
    "libretro-core-info",
    "libretro-shaders-slang",
    "libretro-nestopia",
    "libretro-snes9x",
    "libretro-mgba",
    "libretro-gambatte",
    "libretro-mupen64plus-next",
    "libretro-genesis-plus-gx",
    "libretro-picodrive",
    "libretro-beetle-psx-hw",
    "libretro-beetle-pce-fast",
    "libretro-melonds",
    "libretro-flycast",
    "libretro-ppsspp",
    "libretro-dolphin",
    "libretro-kronos",
    "libretro-scummvm",
];

/// Additional core NeoDesk OS runtime, desktop, and boot packages that must never appear in the
/// app uninstaller or be removed by `neodesk-helper remove-package`.
const CORE_OS_PACKAGES: &[&str] = &[
    "neodesk-live",
    "win11-icon-theme-neodesk",
    "win11-icon-theme",
    "seatd",
    "pipewire",
    "pipewire-alsa",
    "pipewire-audio",
    "wireplumber",
    "xdg-desktop-portal",
    "xdg-desktop-portal-gtk",
    "xdg-user-dirs",
    "qt5-wayland",
    "qt6-wayland",
    "innoextract",
    "ffmpegthumbnailer",
    "dosfstools",
    "exfatprogs",
    "ttf-dejavu",
    "noto-fonts",
    "noto-fonts-cjk",
    "plangothic-fonts-neodesk",
    "app-fonts-neodesk",
    "noto-fonts-emoji",
    "ttf-cascadia-code",
    "mesa",
    "libdrm",
    "libinput",
    "libxkbcommon",
    "gtk4-layer-shell",
    "libwireplumber",
    "libnm",
    "libsecret",
    "pam",
    "sqlite",
    "libsoup3",
    "libseccomp",
    "libretro-mesen",
    "libretro-bsnes",
    "libretro-mame",
    "umu-launcher",
    "grub",
    "limine",
    "efibootmgr",
    "mkinitcpio",
    "btrfs-progs",
    "waydroid",
    "intel-ucode",
    "amd-ucode",
    "intel-media-driver",
    "brightnessctl",
    "gvfs",
    "iwd",
    "iw",
    "bluez-tools",
    "dolphin-emu",
    "dosbox",
    "mgba-qt",
    "ppsspp",
    "mame",
    "scummvm",
    "cups",
    "cups-browsed",
    "avahi",
    "nss-mdns",
    "sane",
    "sane-airscan",
    "gvfs-mtp",
    "gvfs-gphoto2",
    "gvfs-afc",
    "gvfs-smb",
    "gvfs-dnssd",
    "usbmuxd",
    "libimobiledevice",
    "ifuse",
    "android-udev",
    "android-tools",
    "waydroid",
    "python-pyclip",
    "udisks2",
    "bolt",
    "fwupd",
    "usb_modeswitch",
    "modemmanager",
    "libmbim",
    "libqmi",
    "pipewire-jack",
    "libwacom",
    "v4l-utils",
    "libgphoto2",
    "gphoto2",
    "ddcutil",
    "i2c-tools",
    "openrgb",
    "liquidctl",
    "libratbag",
    "dkms",
    "evdi-dkms",
    "displaylink",
    "sof-firmware",
    "alsa-ucm-conf",
    "pcsclite",
    "ccid",
    "libfido2",
    "bluez-obex",
    "libfreeaptx",
    "libldac",
    "ethtool",
    "wireless-regdb",
    "wireguard-tools",
    "networkmanager-openvpn",
    "networkmanager-openconnect",
    "networkmanager-strongswan",
    "networkmanager-l2tp",
    "strongswan",
    "networkmanager-vpnc",
    "networkmanager-pptp",
    "dnsmasq",
    "samba",
    "llama-cpp",
    "ggml-vulkan",
    "distcc",
    "moonlight-qt",
    "dfu-util",
    "rtl-sdr",
    "usbutils",
    "pciutils",
];

/// Whether `package` is a protected OS or mandatory NeoDesk system package that must never be
/// uninstalled or listed inside the app uninstaller.
#[must_use]
pub fn is_protected_package(package: &str) -> bool {
    PROTECTED.contains(&package)
        || MANDATORY_SYSTEM_PACKAGES.contains(&package)
        || CORE_OS_PACKAGES.contains(&package)
        || package == "wine-neodesk"
        || package == "opencl-mesa-neodesk"
        || package.starts_with("linux-")
        || package.starts_with("libretro-")
        || package.starts_with("lib32-")
        || package.starts_with("vulkan-")
}

/// Whether a desktop application ID (e.g. `"org.neodesk.Terminal.desktop"` or
/// `"neodesk-settings.desktop"`) belongs to a mandatory built-in NeoDesk OS app that must never be
/// included in the app uninstaller.
///
/// User-installed Windows (`neodesk-win-*.desktop`) and Android (`neodesk-android-*.desktop`) apps
/// remain removable and return `false`.
#[must_use]
pub fn is_mandatory_app_id(app_id: &str) -> bool {
    let lower = app_id.trim().to_ascii_lowercase();
    let stem = lower.strip_suffix(".desktop").unwrap_or(&lower);
    if stem.starts_with("neodesk-win-") || stem.starts_with("neodesk-android-") {
        return false;
    }
    stem.starts_with("org.neodesk.")
        || stem == "neodesk"
        || stem.starts_with("neodesk-")
        || stem == "waydroid"
        || stem.starts_with("waydroid.")
        || matches!(stem, "cups" | "system-config-printer" | "avahi-discover" | "bssh" | "bvnc")
}

/// pkexec's own failures, by exit status.
#[must_use]
pub fn pkexec_reason(code: i32) -> Option<&'static str> {
    match code {
        126 => Some("the administrator password was not given"),
        127 => Some("authorization failed"),
        _ => None,
    }
}

/// Why the helper, started through pkexec, did not do it: from its exit status (`None`: a signal ended it) and its error
/// output. `None` when it said nothing.
#[must_use]
pub fn reason(code: Option<i32>, output: &[u8]) -> Option<String> {
    if let Some(reason) = code.and_then(pkexec_reason) {
        return Some(reason.to_owned());
    }
    let said = process::said(output);
    let said = said.strip_prefix("failed: ").unwrap_or(&said); // whoever shows it says so
    (!said.is_empty()).then(|| said.to_owned())
}

/// The helper did not do it; the message says why (refused, cancelled, failed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperError(pub String);

impl std::fmt::Display for HelperError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HelperError {}

/// Runs a command and gives its exit status and its error output (or its output when that is empty).
pub type StatusRunner<'a> = &'a dyn Fn(&[String]) -> Result<(i32, String), String>;

/// Run `argv` and return (exit status, error output or output); a command that cannot run is an error message.
///
/// # Errors
/// The command could not start or did not finish in time (Python's wording).
pub fn run_status(argv: &[String]) -> Result<(i32, String), String> {
    match process::run(argv, TIMEOUT) {
        Ok(out) => {
            let output = if out.stderr.is_empty() { out.stdout } else { out.stderr };
            Ok((out.code, if out.code == 0 { output } else { process::said(output.as_bytes()) }))
        }
        Err(err @ (RunError::Spawn(_) | RunError::TimedOut | RunError::Wait(_))) => {
            Err(err.python_message(argv, TIMEOUT))
        }
    }
}

/// Run `argv` passing `stdin_bytes` on stdin and return (exit status, error output or output).
/// Used for secret inputs (such as setting a login PIN) so secrets never appear in process arguments.
///
/// # Errors
/// The command could not start, stdin write failed, or it did not finish in time.
pub fn run_status_with_stdin(argv: &[String], stdin_bytes: &[u8]) -> Result<(i32, String), String> {
    use std::io::{Read as _, Write as _};
    use std::process::{Command, Stdio};

    use wait_timeout::ChildExt as _;

    let Some((program, rest)) = argv.split_first() else {
        return Err("empty helper command".to_owned());
    };
    let mut child = Command::new(program)
        .args(rest)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("{program} failed to start: {err}"))?;
    if let Some(mut pipe) = child.stdin.take() {
        let _ = pipe.write_all(stdin_bytes);
    }
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let read_out = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut p) = stdout {
            let _ = p.read_to_string(&mut s);
        }
        s
    });
    let read_err = std::thread::spawn(move || {
        let mut s = String::new();
        if let Some(mut p) = stderr {
            let _ = p.read_to_string(&mut s);
        }
        s
    });
    let Ok(Some(status)) = child.wait_timeout(TIMEOUT) else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("{program} timed out"));
    };
    let out = read_out.join().unwrap_or_default();
    let err = read_err.join().unwrap_or_default();
    let code = status.code().unwrap_or(1);
    let output = if err.is_empty() { out } else { err };
    Ok((code, if code == 0 { output } else { process::said(output.as_bytes()) }))
}

/// Run one helper action through pkexec passing `stdin_bytes` on stdin (never in argv), returning its trimmed stdout.
///
/// # Errors
/// The helper refused, the password was not given, or it failed.
pub fn ask_output_with_stdin(action: &[&str], stdin_bytes: &[u8], what: &str) -> Result<String, HelperError> {
    ask_output(action, what, &|argv| run_status_with_stdin(argv, stdin_bytes))
}

/// Run one helper action through pkexec passing `stdin_bytes` on stdin (never in argv).
///
/// # Errors
/// The helper refused, the password was not given, or it failed.
pub fn ask_with_stdin(action: &[&str], stdin_bytes: &[u8], what: &str) -> Result<(), HelperError> {
    ask_output_with_stdin(action, stdin_bytes, what).map(|_| ())
}

/// Run one helper action through pkexec and return its trimmed stdout; `what` names it in errors.
///
/// # Errors
/// The helper refused, the password was not given, or it failed (the message says which).
pub fn ask_output(action: &[&str], what: &str, run: StatusRunner<'_>) -> Result<String, HelperError> {
    let mut argv = vec![PKEXEC.to_owned(), HELPER.to_owned()];
    argv.extend(action.iter().map(|a| (*a).to_owned()));
    let (code, output) = run(&argv).map_err(|reason| HelperError(format!("{what}: {reason}")))?;
    if code == 0 {
        return Ok(pyrepr::strip(&output).to_owned());
    }
    let reason = reason(Some(code), output.as_bytes()).unwrap_or_else(|| format!("exit {code}"));
    Err(HelperError(format!("{what}: {reason}")))
}

/// Run one helper action through pkexec; `what` names it in the error ("the lid action was not changed").
///
/// # Errors
/// The helper refused, the password was not given, or it failed (the message says which).
pub fn ask(action: &[&str], what: &str, run: StatusRunner<'_>) -> Result<(), HelperError> {
    ask_output(action, what, run).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_are_explained_as_the_python_client_explains_them() {
        let said = |code: i32, output: &'static str| move |_: &[String]| Ok((code, output.to_owned()));
        assert_eq!(ask(&["x"], "x was not done", &said(0, "")), Ok(()));
        assert_eq!(
            ask(&["x"], "calc was not removed", &said(126, "")).unwrap_err().0,
            "calc was not removed: the administrator password was not given"
        );
        assert_eq!(
            ask(&["x"], "w", &said(2, "neodesk-helper: sddm is protected\n")).unwrap_err().0,
            "w: sddm is protected"
        );
        assert_eq!(ask(&["x"], "w", &said(3, "  ")).unwrap_err().0, "w: exit 3");
        let asked = std::cell::RefCell::new(Vec::new());
        let record = |argv: &[String]| {
            asked.borrow_mut().extend_from_slice(argv);
            Ok((0, String::new()))
        };
        ask(&["remove-package", "calc"], "w", &record).unwrap();
        assert_eq!(*asked.borrow(), [PKEXEC, HELPER, "remove-package", "calc"]);
    }

    #[test]
    fn mandatory_packages_and_builtin_neodesk_apps_are_protected() {
        for pkg in [
            "neodesk",
            "neodesk-live",
            "wine",
            "wine-neodesk",
            "opencl-mesa-neodesk",
            "retroarch",
            "bluez",
            "bluez-utils",
            "plymouth",
            "waydroid",
        ] {
            assert!(is_protected_package(pkg), "expected {pkg} to be protected");
        }
        assert!(!is_protected_package("firefox"));
        assert!(!is_protected_package("gimp"));

        for id in [
            "org.neodesk.Terminal.desktop",
            "org.neodesk.FileExplorer.desktop",
            "org.neodesk.AppStore.desktop",
            "org.neodesk.Games.desktop",
            "neodesk-settings.desktop",
        ] {
            assert!(is_mandatory_app_id(id), "expected {id} to be mandatory");
        }
        assert!(!is_mandatory_app_id("neodesk-win-midiview.desktop"));
        assert!(!is_mandatory_app_id("neodesk-android-calculator.desktop"));
        assert!(!is_mandatory_app_id("firefox.desktop"));
    }

    #[test]
    fn helper_error_pkexec_reasons_and_status_runners() {
        assert_eq!(HelperError("denied".to_owned()).to_string(), "denied");
        assert_eq!(pkexec_reason(126), Some("the administrator password was not given"));
        assert_eq!(pkexec_reason(127), Some("authorization failed"));
        assert_eq!(pkexec_reason(1), None);
        assert_eq!(
            reason(Some(126), b"Error executing command").as_deref(),
            Some("the administrator password was not given")
        );
        assert_eq!(reason(Some(1), b"neodesk-helper: failed: no room\n").as_deref(), Some("no room"));
        assert_eq!(reason(None, b"\n"), None);

        let err = ask_output(&["op"], "failed op", &|_| Err("spawn failed".to_owned())).unwrap_err();
        assert_eq!(err.0, "failed op: spawn failed");
        let ok = ask_output(&["op"], "ok op", &|_| Ok((0, "  hello \n".to_owned()))).unwrap();
        assert_eq!(ok, "hello");

        let (code, out) = run_status(&["/bin/sh".to_owned(), "-c".to_owned(), "printf ok".to_owned()]).unwrap();
        assert_eq!((code, out), (0, "ok".to_owned()));
        let (code, err_out) =
            run_status(&["/bin/sh".to_owned(), "-c".to_owned(), "printf bad >&2; exit 2".to_owned()]).unwrap();
        assert_eq!((code, err_out), (2, "bad".to_owned()));
        assert!(run_status(&["/nonexistent-neodesk-helper-bin".to_owned()]).is_err());

        assert!(run_status_with_stdin(&[], b"abc").is_err());
        assert!(run_status_with_stdin(&["/nonexistent-neodesk-helper-bin".to_owned()], b"abc").is_err());
        let (code, echoed) = run_status_with_stdin(&["/bin/cat".to_owned()], b"secret-pin").unwrap();
        assert_eq!((code, echoed), (0, "secret-pin".to_owned()));
        let (code, err_echo) = run_status_with_stdin(
            &["/bin/sh".to_owned(), "-c".to_owned(), "cat >/dev/null; echo fail >&2; exit 4".to_owned()],
            b"x",
        )
        .unwrap();
        assert_eq!(code, 4);
        assert_eq!(err_echo.trim(), "fail");
    }
}
