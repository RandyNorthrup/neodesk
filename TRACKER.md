# NeoDesk Master Completion Tracker

**Single honest source of truth** tracking every owner requirement and every open `PLAN.md` task.

## Strict Status Rules (No Sugar-Coating, No Exceptions)
- **Every user request is added here immediately — no exceptions.**
- **Built into NeoDesk OS completely:** Every item requires not just Rust code, but full OS integration (`packaging/arch/PKGBUILD`, `install.sh`, `packaging/iso/`, `MANDATORY_SYSTEM_PACKAGES`, `neodesk-helper`, PAM/Polkit/MIME/binfmt/systemd, and automatic runtime provisioning so features work out of the box with zero manual tinkering).
- **`[ ] Not Started`** — Not implemented yet.
- **`[~] Partial / Unproven`** — Some code or unit tests exist, **but NOT genuinely complete, packaged into the OS, or proven end-to-end on real workloads/hardware**. Every gap is listed explicitly.
- **`[x] Proven End-to-End`** — Fully integrated into the OS and verified end-to-end on real inputs (real apps, real ROMs, real screenshots/pixels via `grim` + `read_file`, real services), with recorded evidence. **Unit tests alone never qualify a user-facing feature as `[x]`.**

---

## Mandatory Standing Rules Logged From Owner
- [x] **R1. Every user request immediately enters `TRACKER.md` (no exceptions) and `AGENTS.md` Rev 5 enforces full built-into-OS delivery with zero semi-completed shortcuts.** (Committed in `AGENTS.md` + `TRACKER.md`.)

---

## A. Immediate Live-Desktop Fixes & Verification
- [~] **A1. 2× HiDPI Cursor Fix on Primary Display (`eDP-1`)**
  - *Done*: Fixed in `neodesk-comp` (`489bbcb`); pixel-verified on `target/release/neodesk-comp` with `grim -c` (`14×23` logical px at both `1×` and `2×`).
  - *Remaining*: Install `target/release/neodesk-comp` → `/usr/bin/neodesk-comp`, log out/in once, and capture live `eDP-1` `grim -c` screenshot over BOTH desktop and client windows (Kitty/GTK/Chromium) to verify both `Named` and client `Surface` cursors look identical to `1×` monitors.
- [~] **A2. Crisp HiDPI Workspace Hover Thumbnails**
  - *Done*: `InterpType::Hyper`, 2× minimum capture scale, `Linear` filter on Retina (`0fe132d`), live-reloaded in `neodesk-bar`; parked-window HiDPI capture in `target/release/neodesk-comp`.
  - *Remaining*: Install updated `/usr/bin/neodesk-comp` and capture a live screenshot of an actual hovered workspace preview on `eDP-1` to visually prove zero blur on both active and parked workspaces.
- [~] **A3. Per-Monitor Empty-Screen OLED Screensaver**
  - *Done*: Config `[screensaver]`, `Sight::monitor_is_empty`, `screensaver.rs`, Settings → Gaming & Consoles UI (`e4859c8`), live-reloaded in `neodesk-shell`.
  - *Remaining*: Verify live on an actual empty monitor (e.g. attached touchscreen `DP-5`) activating after idle timeout, waking in `<16 ms` on pointer/touch/window open, and dropping to 0% CPU `#000000` blackout when Game Mode or fullscreen is active (with `grim` screenshot + CPU measurement).

---

## B. Native-Feel 1-Click Windows Apps (True Windows-Like UX)
- [~] **B1. Automatic Runtime & Dependency Bootstrapping (Zero User Config)**
  - *Done*: Static PE32/PE32+/MSI/CLR/`VS_VERSION_INFO`/import/installer/anti-cheat inspector, 34 recipes, `RuntimePlan`, HiDPI/ClearType/theme registry generator (`52e17a0`).
  - *Remaining*:
    - Install & wire real runtime stack (`umu-run`, GE-Proton auto-fetcher, `winetricks`, `dxvk`, `vkd3d-proton`, `vulkan-icd-loader`, `lib32-*` multilib Vulkan/graphics libs) into `neodesk-helper` / `MANDATORY_SYSTEM_PACKAGES` / on-demand auto-bootstrapper.
    - Actually execute `RuntimePlan.runtime_verbs` (`vcrun2022`, `dotnet48`, `dxvk`, `vkd3d`, `corefonts`, `d3dcompiler_47`, `gdiplus`, etc.) automatically in the background with a clean frosted-glass progress dialog ("Setting up app…", zero Wine/Proton jargon).
    - Auto-handle `.msi` installers (`msiexec /i`), `.exe` silent/interactive installers, `.lnk` shortcuts, `.bat`/`.cmd` launchers, and portable `.zip`/folder apps.
- [ ] **B2. Real-World Windows App End-to-End Verification Suite**
  - *Remaining*: Download/stage and actually install, launch, screenshot, verify Top Bar Slide-Out options, verify Start Menu shortcut + extracted `.exe` icon in Launcher & File Explorer, and cleanly 1-click uninstall **at least 5 real Windows apps** (e.g., Notepad++ installer, 7-Zip `.msi`, a portable `.exe` with sibling DLLs, a .NET app, and a real DirectX/Vulkan Windows game or benchmark).
- [ ] **B3. Live Windows App Controls via Existing Top Bar Slide-Out Menu**
  - *Done*: `SetPidMenu` D-Bus bridge wired in `neodesk-bar` and `neodesk-compat/src/barmenu.rs`.
  - *Remaining*: Verify live that focusing a running Windows app shows its menu in the Top Bar Slide-Out Tray (`Super+Alt+M`), and that changing DPI scaling, Game Mode, FPS overlay, audio latency, or Display mode actually applies cleanly and restarts/updates the app.
- [ ] **B4. System-Wide `binfmt_misc` & File Explorer Double-Click Integration**
  - *Done*: Config files created (`data/compat/binfmt-neodesk-roms.conf`, `neodesk-exe.thumbnailer`, `org.neodesk.Compat.desktop`).
  - *Remaining*: Install `/usr/lib/binfmt.d/` + MIME handlers on the host and verify double-clicking a real `.exe` and `.msi` in File Explorer displays its real embedded Windows icon and launches natively in 1 click.

---

## C. Native 1-Click Console ROM Execution (Every System Natively)
- [~] **C1. Real Emulator Cores & Standalone Emulators (On-Demand Auto-Install + Packaging)**
  - *Done*: 43-system metadata & cartridge/disc header detector (`rom.rs`), 21 scalable ROM MIME SVG icons, Settings optional firmware guide UI (`52e17a0`, `e4859c8`).
  - *Remaining*:
    - Currently **0 libretro cores** and **no `retroarch` or standalone emulators** (except `mgba-qt`) are installed or auto-installed on demand!
    - Wire automatic 1-click / on-demand installation of `retroarch` + every libretro core AND native standalone emulators (`dolphin-emu`, `pcsx2-qt`, `duckstation`, `ppsspp`, `rpcs3`, `cemu`, `ryujinx`/`eden`, `azahar`/`lime3ds`, `melonds`, `flycast`, `ares`, `mame`, `dosbox-staging`, `scummvm`, `xemu`, `vita3k`) through `neodesk-helper` / Flatpak / core downloader so **every single one of the 43 systems actually runs on double-click**, not just prints "install emulator"!
- [ ] **C2. Top Bar Slide-Out Options Menu Working for ALL Emulators (RetroArch + Standalone)**
  - *Done*: RetroArch UDP command sender (`SAVE_STATE`, `LOAD_STATE`, `FAST_FORWARD`, `REWIND`, `PAUSE_TOGGLE`, `RESET`, `SCREENSHOT`, `FULLSCREEN_TOGGLE`) + `SetPidMenu` registration.
  - *Remaining*:
    - Verify live with a real running RetroArch ROM that every Top Bar Slide-Out menu action works and responds visibly.
    - Add real config/hotkey/IPC bridges for **standalone emulators** (Dolphin, PCSX2, RPCS3, Cemu, Ryujinx, PPSSPP, mGBA, DuckStation, melonDS, DOSBox, ScummVM) so every system — not just RetroArch cores — has working in-app slide-down settings (video resolution/upscaling, aspect ratio, shaders/CRT filters, save/load states, audio, controller remapping, cheats/patches, fullscreen).
- [ ] **C3. Gamepad / Controller Auto-Configuration & Hotplug**
  - *Remaining*: Zero-config controller auto-mapping (Xbox, PlayStation DualSense/DualShock, Nintendo Pro/Joy-Con, 8BitDo, Steam Deck/Switch) across RetroArch AND standalone emulators with live hotplug detection.
- [ ] **C4. Real End-to-End Console ROM Verification**
  - *Remaining*: Verify real free/homebrew ROMs across multiple tiers (8/16-bit NES/SNES/GBA/Genesis, 3D N64/PS1/Dreamcast/PSP, modern GameCube/Wii/PS2/NDS) showing proper console SVG icons in File Explorer, launching natively on double-click, displaying live Top Bar Slide-Out controls, saving/loading state, and prompting cleanly for optional firmware when a BIOS-requiring system (e.g. PS1/PS2/Saturn/Dreamcast) has no firmware imported yet.

---

## D. Maximum Gaming Support & Proven Best-in-Class Distro Performance
- [~] **D1. All Gaming Launchers Real Install & Game Discovery**
  - *Done*: 21-launcher catalog metadata + config file parsers for Steam/Heroic/Lutris/Bottles (`recipes.rs`, `games.rs`).
  - *Remaining*: End-to-end working 1-click install & launch for Steam, Heroic (Epic/GOG/Amazon), Lutris, Bottles, Prism Launcher, Battle.net, EA App, Ubisoft Connect, Rockstar, GOG Galaxy, itch.io, RetroArch — verified installing and launching real games (not just displaying cards).
- [~] **D2. `TASK-GAMEMODE` Hardware Proof**
  - *Done*: `set_game_mode` IPC (`56.7 µs`), `scx_lavd` helper, `/dev/ntsync`, `vm.max_map_count = 2147483642`, live wallpaper pause, OLED screensaver zero-CPU blackout.
  - *Remaining*: Fix swallowed `use_vrr` error in `crates/neodesk-comp/src/drm.rs`, prove real DRM VRR + direct scanout activation on hardware, prove automatic Game Mode engagement on game launch + clean disengage on exit.
- [ ] **D3. `TASK-PERF-COMPARE` — Real Proven Benchmarks Beating Other Distros**
  - *Done*: Internal 19-metric NeoDesk microbenchmark suite (`benchmarks/bench_os.py`, `reports/benchmarks-os.json`).
  - *Remaining*:
    - Build real reproducible **comparator benchmark harness** measuring NeoDesk vs. comparator sessions/distros (Hyprland, Sway, GNOME, KDE Plasma, and reference gaming distros) on the same hardware:
      1. Real 3D/Vulkan/OpenGL/DXVK gaming workloads: **avg FPS, 1% low, 0.1% low, 99th-percentile frame-time pacing**.
      2. **Boot-to-desktop phase timings** (`systemd-analyze` firmware/loader/kernel/userspace/greeter/desktop).
      3. **Real idle desktop footprint** (full running session RSS + idle CPU % + wakeups/sec with all services running, not headless-only).
      4. **Input-to-photon / overlay latency** (real key-to-screen and mouse-to-frame latency).
    - Profile & optimize every single bottleneck until NeoDesk measurably beats every tested comparator, and publish only real provenance-stamped numbers.

---

## E. Live Wallpapers & Theme-Matched 4K Wallpapers
- [x] **E1. 5 Bespoke 4K `Arc Burst Eclipse` Wallpapers + Auto-Theme Switching**
  - *Proven*: Owner-approved design (`1a563b6`), 5 4K PNG+SVG files installed, visually verified live in Settings Appearance (`settings-appearance.png`), Gaming (`theme-slate-settings.png`), Compat (`theme-sand-compat.png`), and showcase composite (`wallpapers-arc-burst.png`).
- [~] **E2. Live Wallpapers (Video, GIF, Animated WebP, Wallpaper Engine, Lively, Hidamari) + Game Mode Pause**
  - *Done*: Format resolver & GTK renderer (`wallpaper_live.rs`, `9ba84eb`).
  - *Remaining*: Verify required GStreamer video codecs (`gst-plugins-good`, `gst-plugins-bad`, `gst-libav`, VA-API hardware decode) are installed & listed in packaging; live-test a real MP4/WebM video, animated GIF, Wallpaper Engine `project.json` folder, and Lively folder on the desktop; screenshot + measure CPU/GPU usage AND prove playback pauses cleanly at 0% CPU the moment Game Mode or a fullscreen window opens.

---

## F. Silent Boot, Optional Login/Lock PIN & Onboarding Migration Restore
- [~] **F1. Silent Zero-GRUB, Animated Splash, Zero-Text Boot-to-Desktop**
  - *Done*: `data/greetd/config.toml` (`neodesk-comp --drm --greeter --quiet`), `data/greetd/greetd-silent.conf` (`plymouth quit --retain-splash`, `StandardOutput/Error=null`, `TTYVTDisallocate=no`), `data/wayland-sessions/neodesk.desktop` (`--auto --quiet`), Limine `timeout: 0` / `quiet: yes` + silent kernel cmdline in `neodesk-installer` (`864437b`).
  - *Real Bugs & Gaps Found*:
    - **Plymouth animation bug**: `data/os/plymouth/neodesk-sand/neodesk-sand.script` currently draws the progress bar with `Image.Text(" ", ...)` (transparent space = invisible bar!) and uses plain `"NeoDesk"` text instead of the approved **Arc Burst Eclipse** animated boot splash with real PNG sprites! Must build a real crisp animated Arc Burst Eclipse Plymouth theme (`logo.png` + smooth pulsing ring/bar PNG sprites + LUKS prompt + multi-monitor centering) and visually preview it (`plymouthd` / QEMU screenshot).
    - **Live host & GRUB-based systems**: This host still has `GRUB_TIMEOUT=5`, `GRUB_TIMEOUT_STYLE=menu`, `quiet loglevel=3` (missing `splash loglevel=0 rd.systemd.show_status=false systemd.show_status=false rd.udev.log_level=0 udev.log_priority=3 vt.global_cursor_default=0 fbcon=nodefer`), Plymouth theme set to `bgrt`, `/etc/greetd/config.toml` still running `cage`, and no `10-neodesk-silent.conf` drop-in!
    - **Post-login handoff**: Ensure zero VT/console/text flash between `neodesk-greeter` accepting password/PIN/touch and `neodesk-comp --auto --quiet` painting the first desktop frame (including TTY1 silent mode + keeping DRM framebuffer clean across greeter→session handoff).
    - **End-to-end proof**: Build & package the updated Plymouth theme + silent GRUB helper/drop-in + `greetd` config into `PKGBUILD`/`neodesk.install`/ISO, apply on host (with owner permission for `/etc/default/grub` + `mkinitcpio` + `/etc/greetd`), AND boot-capture in QEMU to prove zero bootloader menu, real Arc Burst Eclipse boot animation, zero kernel/systemd/terminal text anywhere from power-on → login → desktop.
- [~] **F2. Optional 4-Digit / 6-Digit / Alphanumeric Login & Lock PIN**
  - *Done*: `pam_neodesk_pin.so` pure-Rust PBKDF2-HMAC-SHA256 module, `neodesk-helper pin-set/pin-clear`, Settings UI, greeter & lock UI (`864437b`).
  - *Remaining*: Build & install `/usr/lib/security/pam_neodesk_pin.so`, `/usr/lib/neodesk/neodesk-helper`, `/etc/pam.d/greetd`, and `/etc/pam.d/neodesk-lock`; test setting 4-digit, 6-digit, and alphanumeric PINs live in Settings and unlocking BOTH `neodesk-lock` and `neodesk-greeter` (plus verify 5-attempt lockout!).
- [~] **F3. Onboarding Windows / macOS / Time Machine / Encrypted Drive Restore**
  - *Done*: `migrate.rs`, `restore_ui.rs`, `migrate_ops.rs` (`56f3174`), unit tests on synthetic Windows + Time Machine dirs, live macOS APFS drive detected in `setup-transfer.png`.
  - *Remaining*:
    - Install updated `/usr/lib/neodesk/neodesk-helper` and package/install `apfs-fuse`, `ntfs-3g` (or verify kernel `ntfs3`), `dislocker`, `libfvde` in `PKGBUILD` / `install.sh` / ISO.
    - Test real end-to-end unlock & read-only mount on a real LUKS2 loopback image, a real BitLocker/NTFS test image, and a real macOS/Time Machine directory, including creating a real additional user account and verifying ownership & restored browser/SSH/app configs.
    - Improve Windows app migration so discovered Windows apps from `Program Files` can be 1-click imported/registered directly into `neodesk-compat` instead of only noted in the markdown summary.

---

## G. Open `PLAN.md` Core Desktop, Input, Multi-Monitor, Touch & Engineering Tasks
- [x] **G1. `TASK-CLIPBOARD-TYPE` — Native Send Clipboard as Typed Text (`Super+Ctrl+V`)**
  - *Proven*: Implemented end-to-end across `neodesk-core` (`Super+Ctrl+V` shortcut, `Event::EscapePressed`), `neodesk-comp` (emits `EscapePressed`), `neodesk` CLI (`neodesk clipboard type` / `stop`), and `neodesk-shell` (`typer.rs` + Smithay US keymap restoration after Unicode in `virtual_kb.rs` + non-blocking D-Bus notification).
  - *Evidence*: Passed unit tests (`neodesk-core shortcuts::tests` 6/6, `neodesk` 7/7, `neodesk-shell --lib clipboard` 6/6) AND real headless Wayland end-to-end integration test (`crates/neodesk-shell/tests/clipboard_type_e2e.rs`, 2.67 s) against real `neodesk-comp --headless`, real `neodesk-shell`, real GTK 4 `TextView`, and real `wl-copy`/`wl-paste` proving `AC-CLIPTYPE-1` (`"Hello, Café! €100\nLine 2\tOK"` typed verbatim with clipboard unchanged), `AC-CLIPTYPE-2` (empty + `image/png` emit notifications & zero keystrokes), and `AC-CLIPTYPE-3` (lock refusal via `ext-session-lock-v1`, mid-stream `stop` abort, and `ActiveWindowChanged` focus-loss abort). Live-reloaded into active desktop.
- [ ] **G2. `TASK-MOUSE` — Live Pointer & Touchpad Settings in `neodesk-comp`**
  - *Required*: Apply pointer speed, acceleration profile, tap-to-click, natural scroll, and disable-while-typing from Settings → Keyboard & touchpad live to `libinput` devices in `crates/neodesk-comp/src/drm.rs` (no hardcoded forced-on or discarded errors) + unit/headless tests.
- [ ] **G3. `TASK-MULTIMONITOR` — Monitor Mirroring (`AC-MON-4`)**
  - *Done*: Per-monitor workspaces, `ConfigureMonitor`, primary display, `Super+N` swapping/parking, runtime on/off, per-output fractional scale.
  - *Remaining*: Implement real monitor mirroring (one source → multiple mirrors, mirror-of-mirror resolves to root source, refuse self-mirror / cycles / leaving zero workspace outputs) in `neodesk-comp` + Settings → Display UI + headless tests.
- [ ] **G4. `TASK-TOUCH` — Touch Gestures & Touch OSK Integration**
  - *Done*: Native `wl_touch` + panel-to-monitor matching (`EV-TOUCH-1`).
  - *Remaining*: Long-press right-click, multi-finger pinch zoom, edge swipes (workspace switch / dock / overview), and automatic touch On-Screen Keyboard show/hide + live test on attached touchscreen `DP-5`.
- [ ] **G5. `TASK-FILES` — File Explorer Remaining Phases (2–7)**
  - *Remaining*: Audit `docs/native/files-port-gaps.md` and close remaining missing File Explorer capabilities (drag-and-drop polish, program execution, remaining view/column/archive/cloud/tag features).
- [ ] **G6. `TASK-RELIABILITY` — Red Drills, Chaos Recovery & 24-Hour Host Soak**
  - *Remaining*: Fix the 3 failing red drills in `reports/red-drills.json`, run live service-kill chaos recovery drills (PipeWire, NetworkManager, BlueZ, UPower, D-Bus, hotplug, suspend/resume, corrupt config), and complete the 24-hour host soak with memory/CPU/wakeup logs.
- [ ] **G7. `TASK-GATES-RUST` & `TASK-PY-REMOVAL` — Coverage, Mutation & Deleted Test Ports**
  - *Remaining*: Install & wire `cargo-llvm-cov` (coverage floor) and `cargo-mutants` (≥80% mutation score), and port remaining deleted Python tests (dock UI journeys, systemd unit checks, native PipeWire audio tests).
- [ ] **G8. `TASK-RESPONSIVE` & `TASK-ARM64`**
  - *Remaining*: Verify every surface across phone/Switch/tablet/laptop/widescreen/multi-monitor layouts & scales; add `aarch64` CI build + Switch L4T packaging verification.
- [ ] **G9. `TASK-M11-RELEASE` — Full Certification, Clean Package/ISO Build & `PLAN.md` Reconciliation**
  - *Remaining*: Run full workspace `just quality`, clean container Arch package (`just package`), bootable UEFI+BIOS ISO QEMU verification (`just iso`), verify installer Pentest/RE/Console categories in live ISO test, and update every `PLAN.md` ledger task & evidence receipt accurately.
