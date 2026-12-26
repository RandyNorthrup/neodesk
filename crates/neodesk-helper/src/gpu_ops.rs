// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Automatic NVIDIA GPU driver generation sync (`neodesk-helper gpu-sync [--check | --apply]`).
//!
//! Ensures every NVIDIA GPU — Maxwell/Pascal/Volta (e.g. GTX 1080 Ti `10de:1b06` -> `nvidia-580xx-*`),
//! Turing/Ampere/Ada/Blackwell (e.g. GTX 1650 / RTX 20–50 -> `nvidia-open-dkms` + `nvidia-utils`),
//! and legacy pre-Maxwell (Kepler/Fermi -> Mesa Nouveau) — works out of the box both on fresh
//! installs and after physical GPU swaps without black screens or manual tinkering.
//!
//! On normal boots where the installed driver already matches the PCI GPU generation (or on
//! non-NVIDIA machines), `--apply` exits `0` in `< 5 ms` with zero network I/O.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use neodesk_core::nvidia::{
    DetectedNvidiaGpu, NvidiaDriverBranch, conflicting_driver_packages, detect_nvidia_gpus_in, driver_packages,
    installed_branch_from_packages, packages_satisfy_branch, required_driver_branch,
};

use crate::{Environment, HelperError, PACMAN, SYSTEMCTL};

const MKINITCPIO_NVIDIA_CONF: &str = "/etc/mkinitcpio.conf.d/98-neodesk-nvidia.conf";
const MKINITCPIO_BIN: &str = "/usr/bin/mkinitcpio";
const DKMS_BIN: &str = "/usr/bin/dkms";
const DEPMOD_BIN: &str = "/usr/bin/depmod";
const MODPROBE_BIN: &str = "/usr/bin/modprobe";
const NM_ONLINE_BIN: &str = "/usr/bin/nm-online";
const NVIDIA_POWER_SERVICES: [&str; 3] =
    ["nvidia-suspend.service", "nvidia-hibernate.service", "nvidia-resume.service"];

/// Complete read-only diagnosis of the host's NVIDIA GPU & driver state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct GpuSyncPlan {
    pub gpus: Vec<DetectedNvidiaGpu>,
    pub hybrid_igpu: bool,
    pub required_branch: Option<NvidiaDriverBranch>,
    pub installed_branch: Option<NvidiaDriverBranch>,
    pub kernel_module_ready: bool,
    pub action_needed: bool,
    pub install_packages: Vec<&'static str>,
    pub remove_packages: Vec<&'static str>,
}

impl GpuSyncPlan {
    /// Render a deterministic JSON summary (used by `gpu-sync --check`).
    #[must_use]
    pub fn to_json(&self) -> String {
        let mut out = String::with_capacity(256);
        out.push_str("{\"gpus\":[");
        for (i, gpu) in self.gpus.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let drv = gpu.bound_driver.as_deref().unwrap_or("");
            let _ = write!(
                out,
                "{{\"slot\":\"{}\",\"device_id\":\"0x{:04x}\",\"branch\":\"{}\",\"driver\":\"{}\"}}",
                gpu.slot,
                gpu.device_id,
                gpu.branch.as_str(),
                drv
            );
        }
        let req = self.required_branch.map_or("none", NvidiaDriverBranch::as_str);
        let inst = self.installed_branch.map_or("none", NvidiaDriverBranch::as_str);
        let _ = write!(
            out,
            "],\"hybrid_igpu\":{},\"required_branch\":\"{req}\",\"installed_branch\":\"{inst}\",\"kernel_module_ready\":{},\"action_needed\":{},\"install_packages\":[",
            self.hybrid_igpu, self.kernel_module_ready, self.action_needed
        );
        for (i, pkg) in self.install_packages.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(out, "\"{pkg}\"");
        }
        out.push_str("],\"remove_packages\":[");
        for (i, pkg) in self.remove_packages.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            let _ = write!(out, "\"{pkg}\"");
        }
        out.push_str("]}");
        out
    }
}

/// True when an Intel (`0x8086`) or AMD (`0x1002`) PCI display controller is also present.
fn has_non_nvidia_display_gpu(sysfs_pci: &Path) -> bool {
    let Ok(entries) = fs::read_dir(sysfs_pci) else {
        return false;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        let Ok(class) = fs::read_to_string(p.join("class")) else { continue };
        if !class.trim().starts_with("0x03") {
            continue;
        }
        let Ok(vendor) = fs::read_to_string(p.join("vendor")) else { continue };
        if matches!(vendor.trim().to_ascii_lowercase().as_str(), "0x8086" | "0x1002") {
            return true;
        }
    }
    false
}

fn query_installed_packages() -> BTreeSet<String> {
    let Ok(out) = Command::new(PACMAN).arg("-Qq").stdin(Stdio::null()).stderr(Stdio::null()).output() else {
        return BTreeSet::new();
    };
    if !out.status.success() {
        return BTreeSet::new();
    }
    String::from_utf8_lossy(&out.stdout).lines().map(|l| l.trim().to_owned()).filter(|l| !l.is_empty()).collect()
}

fn running_kernel_release() -> Option<String> {
    fs::read_to_string("/proc/sys/kernel/osrelease").ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

fn kernel_has_nvidia_module(modules_root: &Path, kernel_release: &str) -> bool {
    let base = modules_root.join(kernel_release);
    for rel in [
        "updates/dkms/nvidia.ko.zst",
        "updates/dkms/nvidia.ko.xz",
        "updates/dkms/nvidia.ko",
        "extramodules/nvidia.ko.zst",
        "extramodules/nvidia.ko.xz",
        "extramodules/nvidia.ko",
        "kernel/drivers/video/nvidia.ko.zst",
        "kernel/drivers/video/nvidia.ko.xz",
        "kernel/drivers/video/nvidia.ko",
    ] {
        if base.join(rel).is_file() {
            return true;
        }
    }
    false
}

/// Compute the deterministic GPU driver synchronization plan without mutating the system.
#[must_use]
pub(crate) fn compute_plan(
    sysfs_pci: &Path,
    installed: &BTreeSet<String>,
    modules_root: &Path,
    kernel_release: Option<&str>,
) -> GpuSyncPlan {
    let gpus = detect_nvidia_gpus_in(sysfs_pci);
    let hybrid_igpu = has_non_nvidia_display_gpu(sysfs_pci);
    let required_branch = required_driver_branch(&gpus);
    let installed_branch = installed_branch_from_packages(installed);
    let kernel_module_ready = match required_branch {
        Some(NvidiaDriverBranch::OpenModern | NvidiaDriverBranch::Legacy580) => {
            kernel_release.is_some_and(|k| kernel_has_nvidia_module(modules_root, k))
        }
        _ => true,
    };

    let Some(req) = required_branch else {
        return GpuSyncPlan {
            gpus,
            hybrid_igpu,
            required_branch: None,
            installed_branch,
            kernel_module_ready: true,
            action_needed: false,
            install_packages: Vec::new(),
            remove_packages: Vec::new(),
        };
    };

    let pkgs_ok = packages_satisfy_branch(installed, req, hybrid_igpu);
    let action_needed = !pkgs_ok || !kernel_module_ready;
    let install_packages = if pkgs_ok { Vec::new() } else { driver_packages(req, hybrid_igpu) };
    let remove_packages = if req == NvidiaDriverBranch::NouveauFallback && !pkgs_ok {
        conflicting_driver_packages(req).iter().copied().filter(|p| installed.contains(*p)).collect()
    } else {
        Vec::new()
    };

    GpuSyncPlan {
        gpus,
        hybrid_igpu,
        required_branch: Some(req),
        installed_branch,
        kernel_module_ready,
        action_needed,
        install_packages,
        remove_packages,
    }
}

/// Ensure `/etc/mkinitcpio.conf.d/98-neodesk-nvidia.conf` preloads NVIDIA DRM modules for
/// zero-flicker Plymouth splash & atomic Wayland KMS (or removes it on Nouveau fallback).
pub(crate) fn sync_mkinitcpio_nvidia_conf(conf_path: &Path, branch: NvidiaDriverBranch) -> Result<bool, HelperError> {
    if branch == NvidiaDriverBranch::NouveauFallback {
        if conf_path.exists() {
            fs::remove_file(conf_path)?;
            return Ok(true);
        }
        return Ok(false);
    }
    let desired = "# NeoDesk OS early KMS preload for NVIDIA Wayland & silent Plymouth splash\n\
                   MODULES+=(nvidia nvidia_modeset nvidia_uvm nvidia_drm)\n";
    if fs::read_to_string(conf_path).is_ok_and(|cur| cur == desired) {
        return Ok(false);
    }
    if let Some(parent) = conf_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(conf_path, desired)?;
    Ok(true)
}

/// Ensure `nvidia_drm.modeset=1 nvidia_drm.fbdev=1` are present on every kernel `cmdline:` in `limine.conf`.
pub(crate) fn ensure_limine_nvidia_cmdline(limine_path: &Path) -> Result<bool, HelperError> {
    if !limine_path.is_file() {
        return Ok(false);
    }
    let orig = fs::read_to_string(limine_path)?;
    let mut changed = false;
    let mut out = String::with_capacity(orig.len() + 64);
    for line in orig.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("cmdline:") {
            let mut next = line.to_owned();
            if !next.contains("nvidia_drm.modeset=") {
                next.push_str(" nvidia_drm.modeset=1");
                changed = true;
            }
            if !next.contains("nvidia_drm.fbdev=") {
                next.push_str(" nvidia_drm.fbdev=1");
                changed = true;
            }
            out.push_str(&next);
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    if changed {
        // Atomic write via sibling temp file + fsync + rename so power loss never corrupts `limine.conf` (`M9`).
        let tmp_path = limine_path.with_extension("conf.neodesk-tmp");
        let mut f = fs::File::create(&tmp_path)?;
        std::io::Write::write_all(&mut f, out.as_bytes())?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp_path, limine_path)?;
    }
    Ok(changed)
}

fn wait_briefly_for_network(max_wait: Duration) {
    if !Path::new(NM_ONLINE_BIN).is_file() {
        return;
    }
    let secs = max_wait.as_secs().max(1).to_string();
    let _ = Command::new(NM_ONLINE_BIN)
        .args(["-q", "--timeout", &secs])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Execute `neodesk-helper gpu-sync --check`.
pub(crate) fn gpu_sync_check() -> String {
    let installed = query_installed_packages();
    let krel = running_kernel_release();
    let plan =
        compute_plan(Path::new("/sys/bus/pci/devices"), &installed, Path::new("/usr/lib/modules"), krel.as_deref());
    plan.to_json()
}

/// Execute `neodesk-helper gpu-sync --apply` (invoked by `neodesk-gpu-driver.service` before `greetd`).
pub(crate) fn gpu_sync_apply(env: &mut Environment<'_>) -> Result<(), HelperError> {
    let installed = query_installed_packages();
    let krel = running_kernel_release();
    let plan =
        compute_plan(Path::new("/sys/bus/pci/devices"), &installed, Path::new("/usr/lib/modules"), krel.as_deref());
    apply_plan(&plan, Path::new(MKINITCPIO_NVIDIA_CONF), &env.limine_conf.clone(), true, env)
}

/// Apply a precomputed [`GpuSyncPlan`] using `env.run` (testable without real PCI hardware or pacman).
pub(crate) fn apply_plan(
    plan: &GpuSyncPlan,
    mkinitcpio_conf: &Path,
    limine_conf: &Path,
    wait_network: bool,
    env: &mut Environment<'_>,
) -> Result<(), HelperError> {
    let Some(req) = plan.required_branch else {
        // Clean up stale NVIDIA early-KMS preload if an NVIDIA card was physically removed (`L9`).
        if mkinitcpio_conf.is_file() {
            let _ = fs::remove_file(mkinitcpio_conf);
            let _ = (env.run)(&[MKINITCPIO_BIN, "-P"]);
        }
        return Ok(());
    };

    // Fast path (< 5 ms): packages and kernel module already match the physical GPU.
    if !plan.action_needed {
        if req != NvidiaDriverBranch::NouveauFallback {
            let _ = sync_mkinitcpio_nvidia_conf(mkinitcpio_conf, req);
            let _ = ensure_limine_nvidia_cmdline(limine_conf);
        }
        return Ok(());
    }

    let start = Instant::now();
    let mut swapped_packages = false;

    if req == NvidiaDriverBranch::NouveauFallback {
        if !plan.remove_packages.is_empty() {
            let mut argv = vec![PACMAN, "-Rdd", "--noconfirm", "--"];
            argv.extend(plan.remove_packages.iter().copied());
            if (env.run)(&argv) == 0 {
                swapped_packages = true;
            }
        }
        let _ = sync_mkinitcpio_nvidia_conf(mkinitcpio_conf, req);
        if swapped_packages {
            let _ = (env.run)(&[MKINITCPIO_BIN, "-P"]);
        }
        return Ok(());
    }

    if !plan.install_packages.is_empty() {
        if wait_network {
            wait_briefly_for_network(Duration::from_secs(20));
        }
        // Sync pacman DBs (ignore failure so cached packages in /var/cache/pacman/pkg still work offline).
        let _ = (env.run)(&[PACMAN, "-Sy", "--noconfirm"]);

        // `--ask 4` (ALPM_QUESTION_CONFLICT_PKG) automatically confirms replacing conflicting
        // nvidia-open-dkms/nvidia-utils <-> nvidia-580xx-dkms/nvidia-580xx-utils in one atomic transaction.
        let mut argv = vec![PACMAN, "-S", "--noconfirm", "--ask", "4", "--needed", "--"];
        argv.extend(plan.install_packages.iter().copied());
        let rc = (env.run)(&argv);
        if rc != 0 {
            // Do not brick or stall graphical boot if offline on first swap; log and fall through cleanly.
            let _ = std::io::Write::write_all(
                &mut std::io::stderr(),
                format!(
                    "neodesk-gpu-sync: package switch to {} returned exit {rc} after {:.1}s (continuing boot)\n",
                    req.as_str(),
                    start.elapsed().as_secs_f64()
                )
                .as_bytes(),
            );
            return Ok(());
        }
        swapped_packages = true;
    }

    let mkinit_changed = sync_mkinitcpio_nvidia_conf(mkinitcpio_conf, req)?;
    let _ = ensure_limine_nvidia_cmdline(limine_conf);
    // Also check secondary Limine ESP path on live systems when using default /boot/limine.conf.
    if limine_conf == Path::new("/boot/limine.conf") {
        let _ = ensure_limine_nvidia_cmdline(Path::new("/boot/EFI/limine/limine.conf"));
    }

    // Ensure DKMS builds the kernel module for the running kernel if not yet compiled.
    if !plan.kernel_module_ready || swapped_packages {
        let _ = (env.run)(&[DKMS_BIN, "autoinstall"]);
        let _ = (env.run)(&[DEPMOD_BIN, "-a"]);
    }

    // Enable NVIDIA VRAM suspend/hibernate/resume services matching NVreg_PreserveVideoMemoryAllocations=1.
    let mut enable_argv = vec![SYSTEMCTL, "enable"];
    enable_argv.extend_from_slice(&NVIDIA_POWER_SERVICES);
    let _ = (env.run)(&enable_argv);

    if swapped_packages || mkinit_changed || !plan.kernel_module_ready {
        // Unload any previously loaded conflicting NVIDIA/nouveau modules before binding the newly
        // swapped branch (`M8`) so the very first boot after a GPU swap is accelerated.
        for old_mod in ["nvidia_drm", "nvidia_modeset", "nvidia_uvm", "nvidia", "nouveau"] {
            let _ = (env.run)(&[MODPROBE_BIN, "-r", old_mod]);
        }
        let _ = (env.run)(&[MODPROBE_BIN, "nvidia"]);
        let _ = (env.run)(&[MODPROBE_BIN, "nvidia_modeset"]);
        let _ = (env.run)(&[MODPROBE_BIN, "nvidia_uvm"]);
        let _ = (env.run)(&[MODPROBE_BIN, "nvidia_drm"]);
        let _ = (env.run)(&[MKINITCPIO_BIN, "-P"]);
    } else if wait_network {
        thread::yield_now();
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::test_env;

    fn mk_pci_gpu(root: &Path, slot: &str, vendor: &str, device: &str) {
        let d = root.join(slot);
        fs::create_dir_all(&d).expect("mkdir pci slot");
        fs::write(d.join("class"), "0x030000\n").expect("class");
        fs::write(d.join("vendor"), format!("{vendor}\n")).expect("vendor");
        fs::write(d.join("device"), format!("{device}\n")).expect("device");
    }

    #[test]
    fn gtx_1080_ti_swap_from_gtx_1650_triggers_atomic_580xx_switch_and_boot_configs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let pci = tmp.path().join("pci");
        let mods = tmp.path().join("modules");
        fs::create_dir_all(&mods).expect("mods");
        // GTX 1080 Ti (Pascal 10de:1b06) inserted alongside Intel iGPU (Acer TC-865 scenario).
        mk_pci_gpu(&pci, "0000:00:02.0", "0x8086", "0x3e92");
        mk_pci_gpu(&pci, "0000:01:00.0", "0x10de", "0x1b06");

        let installed: BTreeSet<String> = [
            "nvidia-open-dkms",
            "nvidia-utils",
            "lib32-nvidia-utils",
            "opencl-nvidia",
            "lib32-opencl-nvidia",
            "nvidia-settings",
            "libva-nvidia-driver",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();

        let plan = compute_plan(&pci, &installed, &mods, Some("7.3.9-zen1-1-zen"));
        assert_eq!(plan.required_branch, Some(NvidiaDriverBranch::Legacy580));
        assert_eq!(plan.installed_branch, Some(NvidiaDriverBranch::OpenModern));
        assert!(plan.hybrid_igpu);
        assert!(plan.action_needed);
        assert!(plan.install_packages.contains(&"nvidia-580xx-dkms"));
        assert!(plan.install_packages.contains(&"nvidia-580xx-utils"));
        assert!(plan.install_packages.contains(&"lib32-nvidia-580xx-utils"));
        assert!(plan.install_packages.contains(&"nvidia-580xx-settings"));
        assert!(plan.install_packages.contains(&"nvidia-prime"));
        assert!(plan.to_json().contains("\"required_branch\":\"nvidia-580xx\""));

        let mkinit = tmp.path().join("etc/mkinitcpio.conf.d/98-neodesk-nvidia.conf");
        let limine = tmp.path().join("boot/limine.conf");
        fs::create_dir_all(limine.parent().expect("parent")).expect("mkdir boot");
        fs::write(&limine, "/NeoDesk OS\n    cmdline: root=UUID=abc rw quiet splash\n").expect("write limine");

        let mut calls: Vec<Vec<String>> = Vec::new();
        let mut runner = |argv: &[&str]| -> i32 {
            calls.push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = test_env(tmp.path(), &mut runner);
        apply_plan(&plan, &mkinit, &limine, false, &mut env).expect("apply");

        assert!(calls.iter().any(|c| c.contains(&"--ask".to_owned()) && c.contains(&"nvidia-580xx-dkms".to_owned())));
        assert!(calls.iter().any(|c| c == &vec![DKMS_BIN.to_owned(), "autoinstall".to_owned()]));
        assert!(calls.iter().any(|c| c.contains(&"nvidia-suspend.service".to_owned())));
        assert!(calls.iter().any(|c| c == &vec![MODPROBE_BIN.to_owned(), "nvidia_drm".to_owned()]));
        assert!(calls.iter().any(|c| c == &vec![MKINITCPIO_BIN.to_owned(), "-P".to_owned()]));

        let mk_text = fs::read_to_string(&mkinit).expect("read mkinit");
        assert!(mk_text.contains("MODULES+=(nvidia nvidia_modeset nvidia_uvm nvidia_drm)"));
        let lim_text = fs::read_to_string(&limine).expect("read limine");
        assert!(lim_text.contains("nvidia_drm.modeset=1 nvidia_drm.fbdev=1"));
    }

    #[test]
    fn matching_boot_takes_zero_command_fast_path() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let pci = tmp.path().join("pci");
        let mods = tmp.path().join("modules");
        mk_pci_gpu(&pci, "0000:01:00.0", "0x10de", "0x1b06");
        let ko = mods.join("7.3.9-zen1-1-zen/updates/dkms/nvidia.ko.zst");
        fs::create_dir_all(ko.parent().expect("p")).expect("mkdir");
        fs::write(&ko, b"elf").expect("write ko");

        let installed: BTreeSet<String> =
            driver_packages(NvidiaDriverBranch::Legacy580, false).into_iter().map(str::to_owned).collect();

        let plan = compute_plan(&pci, &installed, &mods, Some("7.3.9-zen1-1-zen"));
        assert!(!plan.action_needed);
        assert!(plan.kernel_module_ready);

        let mut calls: Vec<Vec<String>> = Vec::new();
        let mut runner = |argv: &[&str]| -> i32 {
            calls.push(argv.iter().map(|s| (*s).to_owned()).collect());
            0
        };
        let mut env = test_env(tmp.path(), &mut runner);
        apply_plan(&plan, &tmp.path().join("98-nv.conf"), &tmp.path().join("no-limine.conf"), false, &mut env)
            .expect("apply");
        assert!(calls.is_empty(), "matching boot must run zero external commands: {calls:?}");
    }
}
