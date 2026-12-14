# Changelog

All notable changes to NeoDesk are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Fixed
- **Turnkey Automatic Keyring & Wallet Unlock Across Login and Screen Unlock (Password, Touch ID & PIN) (`neodesk-pam`, `neodesk-helper`, `neodesk-lock`, `neodesk-shell`, `neodesk-installer`, `data/pam/`, `data/polkit/`, `PKGBUILD`, `install.sh`):** Added pure-Rust `gkd-control` Unix-socket + `KWallet` unlock (`neodesk-pam::keyring_control`), caller-UID-scoped `neodesk-helper keyring-seal` / `keyring-unlock` / dropped-privilege `keyring-unlock-client` authorized password-free for active local users in `50-neodesk-trusted.rules`, dedicated fast `/etc/pam.d/neodesk-lock` (removing the 5-second `pam_fprintd` fight and unlocking keyrings directly) and `/etc/pam.d/neodesk-passwd-check`, optional `pam_kwallet5.so` in `data/pam/greetd`, automatic `passwd` + `sudo` PAM keyring sealing/syncing, session-startup unlock safety net and Polkit password sealing in `neodesk-shell`, and install-time `systemd-creds` sealing in `neodesk-installer` + `migrate-create-user`.
- **Hidden Prism Launcher Backend & Turnkey OS Packaging Audit (`neodesk-core`, `neodesk-compat`, `neodesk-installer`, `neodesk-helper`, `data/systemd/`, `PKGBUILD`, `neodesk.install`, `install.sh`):** Hid `org.prismlauncher.PrismLauncher.desktop` from All Applications (matching console emulator runtimes) and added a `Manage Instances` button inside **NeoDesk Games → Minecraft**; fixed `[multilib]` ordering before `wine`, `--force` on `greetd.service`, `plymouth` initramfs hook insertion, global PipeWire & GNOME Keyring user sockets, Flathub remote bootstrap, explicit `polkit`/`xdg-desktop-portal`/`xdg-user-dirs`/`ttf-dejavu` dependencies, `~/Desktop` recovery-key ownership, and `seat`/`storage` groups for installed and migrated users.

## [0.2.0] - 2026-12-13

Pure native Rust + GTK 4 **NeoDesk OS v0.2.0** release — introducing the standalone `neodesk-comp` Wayland compositor, unified App Store Gaming + native NeoDesk Games Hub, 43-system Console ROM execution, 5 theme-matched 4K Arc Burst Eclipse wallpapers & Plymouth boot/shutdown animations, native Live Wallpapers, Per-Monitor Empty-Screen OLED Screensaver, Cross-OS Onboarding & Encrypted Drive Restore, Optional Login/Lock PIN + seamless Touch ID keyring unlock, Hybrid Online (`< 2.0 GiB`) + Full Offline bootable OS ISOs, and thermally-equalized compositor/gaming benchmarks.

### Added
- **Prism Launcher Minecraft Integration in NeoDesk Games Hub (`neodesk-compat-core`, `neodesk-compat`):** Automatically discovers native (`~/.local/share/PrismLauncher/instances/*/instance.cfg`) and Flatpak (`~/.var/app/org.prismlauncher.PrismLauncher/data/PrismLauncher/instances/*/instance.cfg`) Prism Launcher Minecraft instances inside **NeoDesk Games** (`GameStore::Minecraft`, dedicated `Minecraft` source filter under `SOURCES`) with 1-click `--launch`, custom raster & SVG instance icon rendering, and recorded `totalTimePlayed` playtime.
- **Unified App Store Gaming Catalog, 11 Verified 1-Click PC Storefronts & Hybrid Online/Offline OS ISO (`neodesk-store`, `neodesk-compat-core`, `neodesk-compat`, `neodesk-installer`, `packaging/iso/`):** Consolidated all game launcher & PC storefront installations into **App Store → Gaming** (`neodesk-store --category gaming` via `PackageSource::CompatStorefront` + Flathub Gaming emulators/launchers), keeping **NeoDesk Games** Hub cleanly focused on Unified Game Library, Per-Game Community/Local Scripts, Runners & Runtimes, and Consoles & Firmware (with a single *"Get Launchers in App Store"* shortcut); expanded verified built-in 1-click PC storefront scripts from 6 → **11** (Battle.net, Epic Games Store, EA App, Ubisoft Connect, GOG Galaxy, Rockstar Games Launcher, Amazon Games, Star Citizen RSI, HoYoPlay, Wargaming Game Center, and native Linux itch.io) and `GAME_LAUNCHERS` to **22**; added `--launchers` and `--install-storefront <slug>` CLI support; added a `< 2.0 GiB` Direct Online Live ISO build profile (`NEODESK_ISO_FLAVOR=online`, `packages.online.x86_64`) alongside the Full Offline ISO so `neodesk-installer` automatically completes the full `[multilib]` gaming & dual-kernel stack online on target installation; and packaged `qt6-wayland` OS-wide so Qt6 gaming launchers (`prismlauncher`, `dolphin-emu`, `mgba-qt`) run natively on Wayland.
- **Built-In Native NeoDesk Games Hub, Scripted Installer Engine & Runner Manager Replacing External Lutris (`neodesk-compat-core`, `neodesk-compat`, `neodesk`, `neodesk-shell`, `neodesk-installer`, `neodesk-store`, `PKGBUILD`, `install.sh`, `packaging/iso/`):** Built full Lutris-equivalent gaming management natively into NeoDesk OS (`org.neodesk.Games.desktop`, Windows 11 Fluent `org.neodesk.Games.svg`, `neodesk games`): two-pane frosted-glass unified library (Steam, Epic Games, GOG, Amazon Games, Native Linux, Windows PC, and 43 Console ROM systems + custom scan folders & favorites), pure-Rust Lutris YAML/JSON installer script engine (`--install-script`) + live community catalog search (`--search-games`) + 11 verified 1-click PC storefront scripts, native GE-Proton/Steam Proton/Wine 11/DXVK/VKD3D-Proton/`umu-run` Runner Manager (`--runners`) with SHA-512 verification, full per-game Configure sheet (runner version, Wayland/X11, DXVK, VKD3D-Proton, NVAPI, NTSync/Fsync/Esync, GameMode, MangoHud, Gamescope resolution/upscaler/FPS/HDR, custom env vars, DLL overrides, 1-click runtime components), and removed external `lutris` across the OS (`umu-launcher` + `innoextract` packaged instead).
- **Theme-Matched Arc Burst Eclipse Plymouth Boot & Shutdown Animations Across All 5 Themes (`data/os/plymouth/`, `neodesk-helper`, `neodesk`, `neodesk-shell`, `neodesk-installer`, `PKGBUILD`, `install.sh`, `packaging/iso/`, `data/polkit/`):** Generated all 5 theme-matched Plymouth themes (`neodesk-{rose-gold,slate,powder-blue,forest-green,sand}`) supporting both boot and instant-visible shutdown/reboot animations with zero per-frame allocations, wired automatic Plymouth theme sync on theme change via `neodesk-helper plymouth-theme <theme>` + `50-neodesk-trusted.rules`, and enabled `UseSimpledrm=1` / `UseSimpledrmNoLuks=1` / `plymouth.use-simpledrm` + early KMS module preloading (`98-neodesk-kms.conf`) eliminating the gray 3-dot `text.so` fallback (verified via real UEFI QEMU boot of the host kernel + initramfs).
- **Cohesive Windows 11 Fluent-Style Scalable SVG Icons for All NeoDesk Apps (`data/icons/hicolor/scalable/apps/`, `data/applications/`, `PKGBUILD`):** Created 12 original MIT-licensed Fluent-style scalable SVGs (`org.neodesk.{AppStore,Calculator,Camera,Compat,DocumentViewer,ImageViewer,MediaPlayer,Settings,Setup,TaskManager,Terminal,TextEditor}.svg`) matching `org.neodesk.FileExplorer.svg` & `org.neodesk.Notes.svg`, wired into all NeoDesk `.desktop` entries and `PKGBUILD`.
- **Daily-Driver `neodesk-terminal` With Live Theme-Synced Wallpaper Watermark (`crates/neodesk-terminal`):** Upgraded NeoDesk's native GTK 4 terminal to full VT100/VT220/xterm-256color/TrueColor emulation (`DECSTBM` scroll regions, `IL`/`DL`/`SU`/`SD`/`IND`/`NEL`/`RI`/`ECH`/`REP`, deferred wrap, wide Unicode/CJK/Emoji cells, `DECTCEM`, `DECSCUSR` Block/Underline/Bar cursors, `DSR`/`DA1`/`DA2`/`OSC 10-11` replies, UTF-8 `OSC 0/2` titles, `DECCKM`, SGR mouse forwarding `?1000`/`?1002`/`?1003`/`?1006`, `?1004` focus reporting, `?2004` bracketed paste, `?2026` synchronized output, 10,000-line scrollback + scrollbar, run-batched subpixel-measured Pango rendering, mouse drag/word/line selection, `Ctrl+Click` URL opening, inline `Ctrl+Shift+F` search, right-click context menu, drag-and-drop shell-quoted file paths, auto-hiding tab bar, CWD-inheriting tabs, `--cwd`/`-e` CLI args, and graceful `SIGHUP` shutdown) plus a centered Arc Burst Eclipse theme wallpaper watermark that automatically switches live via `gio::FileMonitor` whenever the theme or custom wallpaper changes.
- **Native Send Clipboard as Typed Text (`Super+Ctrl+V`, `neodesk-core`, `neodesk-comp`, `neodesk`, `neodesk-shell`):** Types clipboard text directly into any focused Wayland window via `zwp_virtual_keyboard_v1` with US keymap restoration after Unicode, empty/non-text notifications, immediate lock-screen refusal, and mid-stream `Escape` / focus-loss abort — proven end-to-end against real `neodesk-comp`, `neodesk-shell`, GTK 4 `TextView`, and `wl-copy`/`wl-paste`.
- **Live Pointer & Touchpad Preferences, Monitor Mirroring & Touch Gestures + Layer-Shell OSK (`neodesk-comp`, `neodesk-shell`, `neodesk`):** Wired `hyprland-settings.json` pointer/touchpad/XKB prefs live via `Request::ReloadConfig`; added monitor mirroring with cycle/self rejection, unplug promotion, `monitors.json` persistence, and aspect-fit scaling; added `TouchGestureTracker` edge/3-finger/pinch/long-press gestures and `zwp_text_input_v3` auto-OSK; and upgraded `OnScreenKeyboard` to native `gtk4-layer-shell` (`Layer::Top`, `KeyboardMode::None`, dynamic edge anchoring & exclusive zone) so typing never steals focus on `neodesk-comp`.
- **File Explorer Permissions & Hashes Properties + Sandboxed Video Thumbnails (`neodesk-explorer`, `PKGBUILD`, `packaging/iso/`):** Added interactive POSIX **Permissions (`PROP-11`)** (3×3 R/W/X matrix + executable toggle) and worker-thread **Hashes (`PROP-14`)** (SHA-256/SHA-1/MD5/SHA-512 with 1-click Copy & expected-checksum verification) with working Properties `Back` history, and packaged `ffmpegthumbnailer` + `dosfstools` for sandboxed video filmstrip thumbnails.
- **Reliability, Chaos Recovery, Rust Coverage/Mutation Gates & `aarch64` Portability (`tests/`, `justfile`, `PKGBUILD`, `.github/workflows/ci.yml`):** Achieved **361/361 (100%)** green red drills, added automated 4-drill chaos recovery suite (`tests/integration/test_chaos_recovery.py`) and live dual-monitor stability soak, wired `just coverage-rust` (`>=65%` core line coverage floor, measured `65.66%`) and `cargo-mutants` (`100%` kill rate on `sidebar_mode.rs`), ported native Rust systemd/migrate/PipeWire tests, fixed compact Phone (`390×844`) Settings row stacking, and added `arch=('x86_64' 'aarch64')` + CI `arm64-check` cross-compilation.
- **Cross-OS Onboarding Migration & Encrypted Drive Restore (`neodesk-setup`, `neodesk-helper`, `neodesk-services`, `neodesk-shell`, `neodesk-comp`):** Added a 7th onboarding step (**Transfer Your Data**, also launchable anytime via `neodesk setup --restore` or **Settings → Users & accounts**) that discovers Windows OS drives, Windows File History, macOS drives, macOS Time Machine (`Backups.backupdb` & APFS `*.backup`), Linux drives, and encrypted **BitLocker**, **FileVault 2 (APFS / CoreStorage)**, and **LUKS/LUKS2** volumes; unlocks encrypted drives strictly read-only via stdin-piped recovery keys/passphrases in `neodesk-helper`; lets users restore profiles into their account or create new local NeoDesk user accounts; maps personal files, browsers (Chrome/Brave/Edge/Vivaldi/Chromium/Firefox + `profiles.ini` path normalization + Safari HTML bookmark export, skipping caches), app/dev settings (VS Code, Cursor, `.ssh` `0700`/`0600`, Git, GnuPG, Thunderbird, OBS, Blender, GIMP, VLC, Obsidian, RetroArch saves/states/firmware, Game Saves), and matches native/Windows apps via `neodesk-compat-core::recipes`.
- **1-Click Native-Feel Windows Apps, 43-System Native Console ROMs, Top Bar Slide-Out Menus & 21-Launcher Gaming Hub (`neodesk-compat-core`, `neodesk-compat`, `neodesk-bar`, `neodesk-explorer`, `neodesk-installer`):** Added pure-Rust PE32/PE32+/MSI/CLR/`VS_VERSION_INFO`/import/installer/anti-cheat inspection (`8.05 ms` p50), in-place portable execution, automatic Start Menu `.lnk` + PE icon registration (`neodesk-exe.thumbnailer`), **43 native Console ROM systems** (`7.92 ms` header inspection) with **21 scalable ROM MIME SVG icons** in OS & File Explorer, unified optional console firmware vault + legal setup guides, Top Bar Slide-Out Menu Bar Tray integration (`org.neodesk.Bar.MenuBar` `SetPidMenu` — Save/Load State, Fast Forward, Rewind, Pause, Reset, Screenshot, Video/Shaders), 34 automatic app recipes, 21 gaming launchers, and multi-store Steam/Heroic/Lutris/Bottles/ROM discovery.
- **Per-Monitor Empty-Screen OLED Screensaver, Settings Gaming & Consoles Page & Zero-Logout Live Dev Reload (`neodesk-core`, `neodesk-services`, `neodesk-shell`, `neodesk-comp`, `scripts/dev-live-reload.sh`):** Added `[screensaver]` config + independent per-monitor `Layer::Overlay` OLED burn-in screensaver (`arc-drift` / `clock-drift` / `blackout`) that automatically drops idle empty monitors to **0% CPU / 0% GPU pure `#000000` blackout** during Game Mode or fullscreen apps; added the **Gaming & Consoles** Settings page (23rd page); added live `Request::ReloadConfig` IPC (`626.6 µs` p50) to `neodesk-comp`; and added `scripts/dev-live-reload.sh` for zero-logout live prototyping.
- **5 Bespoke 4K `Arc Burst Eclipse` Themed Wallpapers & Native Live Wallpapers (`data/wallpapers/`, `neodesk-core`, `neodesk-shell`):** Added 5 4K theme-matched wallpapers that switch automatically with the active theme unless a custom wallpaper is set, plus native live wallpaper support (`MP4`/`WebM`/`MKV`/`MOV`/`GIF`/`WebP`, Wallpaper Engine `project.json`, Lively `LivelyInfo.json`, Hidamari folders) with automatic Game Mode / fullscreen pause.
- **Silent Zero-VT-Flash Boot, Optional Login & Lock PIN & Pentest/RE/Console Installer Categories (`neodesk-pam`, `neodesk-helper`, `neodesk-greeter`, `neodesk-lock`, `neodesk-installer`, `data/greetd/`, `data/os/`):** Eliminated visible GRUB/VT text from power-on through login into desktop (`plymouth quit --retain-splash`, `neodesk-comp --greeter --quiet`); added `pam_neodesk_pin.so` (pure-Rust PBKDF2-HMAC-SHA256 600,000-round optional 4-digit, 6-digit, or alphanumeric PIN with 5-attempt lockout); and added **Penetration Testing & Security**, **Reverse Engineering**, and **Console & Retro Systems** bundles to `neodesk-installer`.
- **19-Metric Provenance-Stamped OS & Gaming Benchmarks (`benchmarks/bench_os.py`, `reports/benchmarks-os.json`):** Added full provenance metadata, live `reload_config` IPC latency, rich PE + N64 ROM inspection, `--systems`/`--firmware` CLI speed, and live host gaming stack verification (`/dev/ntsync`, `/sys/kernel/sched_ext`, `scx_lavd`, `gamescope`, `mangohud`, `vm.max_map_count`, real timer wake-up jitter).

### Fixed
- **Smooth Native-VSync Compositor Frame Pacing, Atomic Slide-Down Menu Resize Sync & Zero-Tear 60 FPS Rolling Terminal (`neodesk-comp`, `neodesk-terminal`, `neodesk-shell`):** Removed synthetic `16.67 ms` `send_frame` throttling in `neodesk-comp` (`drm.rs`, `backend.rs`) in favor of per-CRTC `pending_redraw` tracking and hardware-VBlank-aligned `Duration::ZERO` frame callbacks; restricted layer-surface `relayout_workspace()` triggers to actual `non_exclusive_zone()` changes; added atomic `configure` → `commit` relocation (`PendingTileLocation`) so slide-down menu exclusive-zone adjustments never jerk or clip windows; added double-buffered `DEC 2026` synchronized-output snapshots (`SyncSnapshot`), cached 2× HiDPI backdrop surfaces (`CachedBackdrop`), dirty-checked titlebars, per-row vertical clipping, bounded PTY chunk draining, and anchored scrollback in `neodesk-terminal`; and fixed `neodesk-shell` empty-monitor screensaver fail-safe checks (never covering interactive shell overlays or running blind without compositor `Sight`) plus `940 px` Settings sheet width uniformity across all 23 pages.
- **Live Theme- & Wallpaper-Synced Empty Workspace Hover Thumbnails & Unified OS App Naming (`neodesk-bar`, `neodesk-edit`, `data/applications/`):** Updated `neodesk-bar` (`thumbnails::options_of_config`, `Bars::new_with_config`, `Bars::apply_config`) so workspace hover thumbnails automatically mirror `[wallpaper]` (including per-monitor wallpapers, solid colour mode, live-wallpaper posters, and British `"centre"` fit) and `[appearance].theme` built-in Arc Burst Eclipse wallpapers when `[bar] preview_wallpaper` is unset or stale, updating live on theme/wallpaper changes and window close without restarting the bar; removed duplicate GNOME `Document Viewer` (`papers`) and unified OS-native `.desktop` and window names to **`Document Viewer`**, **`Text Editor`**, and **`Terminal`**.
- **Event-Driven DRM Compositor Idle Loop, Fast-Path IPC, Thermal-Fair Benchmarks & All-Apps Games Visibility (`neodesk-comp`, `neodesk-core`, `benchmarks/bench_compare.py`, `docs/`, `docs/media/`):** Dispatched & flushed Wayland `Display` directly inside the `calloop` `display_fd` callback, removed spurious `needs_redraw` flips on non-damage Wayland traffic in `drm.rs`, switched bare-metal DRM idle `event_loop.dispatch` from 60 Hz polling to true event-driven sleep (`None` when idle), and added a zero-allocation 4 KiB stack-buffer IPC fast-path + `Request::Ping` short-circuit — cutting `neodesk-comp` cold start to **`5.82 ms`**, idle PSS to **`7.18 MiB`**, native IPC p50 to **`50.8 µs`**, and `wl_display_roundtrip` p50 by **2.36× (`94.3 µs` → `39.9 µs` cool)**; fixed thermal & flag fairness in `benchmarks/bench_compare.py` (62°C cooldown, Sway/Labwc/Weston run first with identical `use_gamemoderun=False` flags before NeoDesk, separate labeled `neodesk_gamestack_gpu` run); fixed `desktop_entries::is_system_utility` accidentally hiding `org.neodesk.Games.desktop` and user-installed Windows apps (`neodesk-win-*.desktop`) from All Applications; recaptured all stale `docs/media/` screenshots & tour WebP with zero PII; and audited `README.md`, `docs/`, and `docs/wiki/` to 100% verified counts and benchmark data.
- **Reliable Window Close, Wayland Null-Buffer Unmap/Remap & Unresponsive-App Escalation (`neodesk-comp`):** Added `SurfaceMappingState` (`sync_wayland_surface_mapping`) so Wayland `xdg_toplevel` windows committing a `null` buffer (GTK/Qt/Electron hide-on-close/tray apps) immediately unmap from tiling, focus, workspace counts, and the top bar (and cleanly remap if a buffer is re-attached); wired explicit `remove_window_by_toplevel` / `remove_window_by_x11` cleanup with `Event::WorkspaceChanged` broadcast on close/unmap/prune; ignored XWayland `minimize_request` to match Wayland workspace parking; and added safe 2-step force-close escalation in `close_window_by_address` (`xdg_toplevel.close`/`WM_DELETE_WINDOW` → `SIGTERM` on 2nd close within 6 s → `SIGKILL` on 3rd+, guarded against multi-window shared PIDs and `wlr-layer-shell` daemons).
- **Touch ID / PIN Seamless Login Keyring Auto-Unlock (`neodesk-pam`, `data/pam/greetd`):** Added `systemd-creds`-sealed per-user keyring unlock (`keyring_save` / `keyring_load` modes + `pam_sm_chauthtok` in `pam_neodesk_pin.so`), cleared empty `PAM_AUTHTOK` to `NULL` when no sealed credential exists yet, ignored empty tokens in PIN verification so Touch ID never consumes a PIN attempt, and guarded `pam_gnome_keyring.so` in `data/pam/greetd` for `uid >= 1000` — eliminating the bogus *"password no longer matches login keyring"* dialog on Touch ID / PIN logins and removing `greeter` keyring log noise.
- **`neodesk-terminal` `charmbracelet/ultraviolet` TUI Alignment & Accidental URL-Click on Paste (`crates/neodesk-terminal`):** Implemented `tab_stops` (`ESC H`, `CSI g`, `CSI ? 5 W` DECST8C, `\t`, `CSI n I` CHT, `CSI n Z` CBT), `insert_mode` (`CSI 4 h/l` IRM), `origin_mode` (`CSI ? 6 h/l` DECOM), `DECRQM` (`CSI ? Ps $ p`), `HPB`/`VPB`, VT500 C0-inside-CSI execution, `OscEsc` re-dispatch, orphaned wide-char boundary cleanup, and batched PTY chunk draining (`rx.try_recv()`) — fixing garbled/misaligned TUI text and cursor jumps; restricted URL opening to clean already-focused `Ctrl+Click` release (`ctrl && !shift && !alt`, `!drag_moved`), made bracketed paste atomic + sanitized (`format_paste_payload()`), and added `Super+V` paste + dragged URL/text `DropTarget`.
- **Immediate Top-Bar Workspace Indicator Update on Window Move (`neodesk-comp`, `neodesk-bar`):** Broadcast `Event::WorkspaceChanged` from `NeoDeskComp::move_window_to_workspace` AND refreshed `neodesk-bar` workspaces on `CompEvent::ActiveWindowChanged`, ensuring moving a window to a brand-new workspace immediately populates its workspace pill on the top bar without switching workspaces (verified live on `eDP-1` without requiring a reboot).
- **Eliminated 75.4 s Login Portal Deadlock, Reboot File Explorer False Crash-Recovery & Full NVMe Fast-Boot Optimization (`neodesk-explorer`, `neodesk-shell`, `neodesk-bar`, `neodesk-greeter`, `neodesk-lock`, `neodesk-terminal`, `neodesk-comp`, `neodesk-installer`, `data/os/`, `data/greetd/`, `PKGBUILD`, `install.sh`, `packaging/iso/`):** Called `gtk::disable_portals()` before `gtk::init()` across NeoDesk's own native desktop daemons (including `neodesk-explorer`, which implements `org.freedesktop.impl.portal.desktop.neodesk`), cutting post-login desktop + `xdg-desktop-portal` startup **187× (`75,423 ms` → `427 ms`)** with zero timeouts; started session services before XWayland in `neodesk-comp/src/drm.rs` and combined env export into one `dbus-update-activation-environment --systemd` call; keyed `neodesk-explorer`'s crash-recovery `session::instance()` on `/proc/sys/kernel/random/boot_id` + `XDG_SESSION_ID` and pruned vanished local folders on recovery/startup so reboots never auto-open broken `/tmp` tabs; eliminated `plymouthd`'s 2.63 s software bitmap rotation & `ply_pixel_display_unpause_updates` SEGV (`neodesk-sand.script` + `plymouth deactivate` before `quit --retain-splash`); added `8250.nr_uarts=0`, fast `lz4` initramfs compression, and bounded fast `journald`/`coredump` drop-ins (`SystemMaxUse=64M`, `MaxUse=256M`).
- **Compositor IPC Socket Isolation, Workspace Bar Event Fallback & Ultra-Slim 26 px `neodesk-terminal` Top Bar (`neodesk-comp`, `neodesk-bar`, `neodesk-terminal`):** Prevented `neodesk-comp` (`ipc::bind_private_socket` and `backend::socket_paths`) from ever unlinking or overwriting an actively listening compositor socket (isolating `--headless` per PID and falling back to PID-scoped `--nested` sockets whenever the live desktop socket is active) and added an event-hint fallback in `neodesk-bar` (`refresh_workspaces_hint`) so workspace pills stay responsive even across transient control-socket hiccups; replaced `neodesk-terminal`'s 48 px GTK `HeaderBar` with a discreet 26 logical px Kitty-style `WindowHandle` strip with inline multi-tab pills and compact `+ / □ / ×` controls verified identically at `1×` and `2×` Retina scales.
- **Silent Post-Login Handoff, Single-Run Setup, OS-Native Camera Naming & Clean Applications List (`neodesk-comp`, `neodesk-greeter`, `neodesk-setup`, `neodesk-core`, `neodesk-camera`, `neodesk-shell`, `data/pam/greetd`, `data/os/wireplumber/`, `PKGBUILD`):** Replaced `data/pam/greetd`'s `system-local-login` include with a quiet session stack (removing `pam_motd`/`pam_mail`/`pam_lastlog2`), added VT1 clear + quiet greeter stdio + early dark DRM backdrop paint before user-service bootstrap, and added `--quiet` to greeter fallback sessions; added `setup-complete` persistence on close / `"Skip for now"` and existing `config.toml` recognition so `neodesk-setup --if-needed` never relaunches on subsequent logins; renamed trademarked webcam strings (`FaceTime HD Camera` → `Built-in HD Camera`, `FaceTime`/`iSight` → `Built-in Camera`) both in `neodesk_core::text::format_device_name()` and system-wide via WirePlumber rule `51-neodesk-camera-names.conf` and removed `"Photo Booth"` references; and added `NoDisplay=true` to `org.neodesk.{Compat,Setup}.desktop` plus `desktop_entries::is_system_utility()` / `Catalogue::user_applications()` so Wine/Windows plumbing, OS-managed emulator backends, and low-level system/hardware/JDK utilities stay out of the Applications launcher while preserving MIME associations and running-window icon lookup.
- **Pixel-Exact CSD Window, Context Menu & Nested Submenu Pointer Accuracy (`neodesk-comp`):** Fixed `window_under_on_output` omitting `- window.geometry().loc` (which shifted hovers/clicks on GTK 4 CSD windows like `neodesk-explorer` by `(-20, -20)` logical / `(-40, -40)` physical px on 2× Retina), fixed double-subtracted `window.geometry().loc` in window popup rendering (`drm.rs`, `capture_render.rs`) and hit-testing (`backend.rs::window_popup_under_on_output`), fixed reversed nested-submenu hit-test order in `popup_surface_under`, clipped tiled windows' invisible CSD resize-shadow margins to their tile bounds, added `xdg_positioner` output-bound popup unconstraining + HiDPI fractional-scale propagation (`constrain_popup`), refreshed pointer focus before `PointerButton::Pressed`, and added 2× HiDPI automated regression coverage (`csd_pointer_and_popup_coordinates_are_pixel_exact_at_hidpi`).
- **Zero-Popup Native Windows App Execution, `.NET 6–10` / Wine Mono Auto-Runtime, Compositor Dialog/Popup Handling & Post-Install `.lnk` Registration (`neodesk-compat`, `neodesk-compat-core`, `neodesk-comp`):** Eliminated all visible `"Updating Wine configuration..."` popups and `DISPLAY` leaks via `.env_clear().envs(...)` and strictly headless `wineboot`/`regedit` initialization; added Wayland `xdg_popup` hit-testing, parent focus preservation, X11 focus/close, `xdg_toplevel` `min_size`/`max_size` clamping with centered fixed-size dialogs, `<= 4×4` invisible auxiliary helper exclusion, and ignored client `set_minimized` (preventing splash-started Win32/.NET apps from vanishing into `special:minimized`); added automatic `.NET 6–10` single-file/apphost detection with shared portable Microsoft `.NET Desktop Runtime` ZIP provisioning and local `wine-mono` `.NET Framework 1.1–4.8` enablement; restored legible Windows-light Win32 client interiors paired with NeoDesk active-theme titlebars/accents; styled `neodesk-compat`'s dark GTK `headerbar` and auto-hid its companion window while Windows setup wizards run; fixed short recipe token false positives (`itch`/`iview`/`office`), `pfx/drive_c` staging paths, NSIS NUL-padded `.lnk` arguments (`args = ["\0"]`), and immediate post-install `.desktop` registration when an installer auto-launches the installed app.
- **Silent Boot `greetd`/`plymouth-quit-wait` Deadlock & ISO/Installer Package Audit (`data/greetd/`, `PKGBUILD`, `neodesk-installer`, `packaging/iso/`, `install.sh`):** Eliminated a boot-hanging systemd deadlock caught during live QEMU ISO verification by adding `data/greetd/plymouth-quit-wait-neodesk.conf` (`ConditionPathExists=!/etc/greetd/config.toml`) and switching `greetd-silent.conf` to `Type=simple` (verified visually in QEMU under both UEFI OVMF and Legacy SeaBIOS from power-on → animated Arc Burst Eclipse Plymouth splash → zero-text handoff → live Sand GUI installer); removed dropped Arch `[multilib]` `lib32-gst-plugins-*` targets; and replaced 3 AUR-only Pentest/RE installer packages with official Arch `[extra]` tools (`ettercap`, `rz-cutter`, `bpftrace`) so all **155/155** curated installer packages resolve cleanly.
- **Cross-Monitor Window Bleed & File Explorer Asset Fallback (`neodesk-comp`, `neodesk-explorer`):** Enforced per-output workspace membership (`window_belongs_to_output`, `window_under_on_output`, `xdg_toplevel::configure_bounds`) across DRM, headless, and screencopy so oversized windows can never bleed across adjacent monitors, and added `/usr/share` fallback in `neodesk-explorer/src/icons.rs::asset_folders` so Fluent icons and Selawik fonts load even from dev override paths.
- **Headless Compositor Startup & RSS Regression (`neodesk-comp`):** Switched `run_headless`'s software GLES capture renderer to lazy on-demand initialization (`HeadlessCaptureRenderer`), cutting headless startup **21.2×** (`231.36 ms` → `10.91 ms`) and peak RSS **4.8×** (`55.09 MiB` → `11.52 MiB`) while preserving full offscreen capture and screencopy support.
- **Crisp HiDPI Workspace Hover Thumbnails (`neodesk-bar`, `neodesk-comp`):** Upgraded thumbnail scaling to `InterpType::Hyper`, enforced 2× minimum supersampling and 1:1 `Linear` filtering on Retina, and captured parked background workspace windows at the sharpest active output scale.
- **Removed `Super + M` Window Minimize Shortcut (`neodesk-core`, `neodesk-shell`):** Replaced legacy minimizing with multi-monitor `Super + 1–9` workspace swapping and background workspace parking.
- **HiDPI Cursor Scaling on Scale-2 Primary Displays (`neodesk-comp`):** Fixed `CursorThemeCache` / `MemoryRenderBufferRenderElement` double-scaling 48×48 physical Xcursor buffers as 48×48 logical (96×96 physical) on 2× Retina panels by deriving explicit logical size and hotspot from each Xcursor chunk's nominal size in `CachedCursor::render_element` across DRM and screencopy, and added `sync_cursor_surface_output` so client cursor surfaces receive per-output `wl_output.enter` and `wp-fractional-scale-v1` updates when crossing monitors.
- **Multi-Monitor `Super + N` Workspace Swapping & All-Workspaces Bar (`neodesk-core`, `neodesk-comp`, `neodesk-bar`, `neodesk-shell`):** Pressing `Super + N` (or clicking a workspace pill on any monitor's bar) while active on monitor A now swaps A's workspace with monitor B's when `N` is displayed on B (keeping focus on A and re-tiling each workspace onto its new monitor), or creates/restores `N` on A and parks A's previous occupied workspace in the background; every monitor's bar now displays all workspaces with the active highlight for its own workspace, a subtle `.other-monitor` highlight for workspaces shown on other displays, and hover previews resolving parked background workspaces accurately.
- **Primary Display & Multi-Monitor Lock/Login Screens (`neodesk-core`, `neodesk-comp`, `neodesk-lock`, `neodesk-greeter`, `neodesk-shell`, `data/greetd/`):** Added configurable primary display selection (`Primary display` toggle in Settings > Display, persisted in `monitors.json`, defaulting to built-in `eDP-*`/`LVDS-*`/`DSI-*` or largest external display); fixed `neodesk-comp` lock surfaces to deliver `wl_output.enter`, per-output `wp-fractional-scale-v1`, `wl_surface.frame` callbacks, pointer cursor rendering while locked, primary keyboard focus retention, and click-to-focus; updated `neodesk-lock` and `neodesk-greeter` to render the full clock/auth UI on the primary display with clean wallpaper backdrops on secondary monitors (promoting a remaining monitor if the primary disconnects while locked); and added `neodesk-comp --greeter` mode replacing `cage` and hardcoded `GDK_SCALE=2` in `data/greetd/config.toml`.
- **Screencopy Across All Backends & Locked-Session Capture Refusal (`neodesk-comp`):** Unified `zwlr-screencopy-v1` and `ext-image-copy-capture-v1` offscreen rendering in `capture_render.rs` across DRM, nested, and headless backends, flushed idle client responses, preserved `overlay_cursor` filtering and `copy_with_damage` damage events, rejected empty/powered-off/inactive screencopies without hanging or spinning, and enforced immediate refusal with zero pixel writes while the session is locked.
- **Hotplug Monitor Workspace Sync & Live DRM Mode Switching (`neodesk-comp`, `neodesk-bar`):** Broadcast `Event::WorkspaceChanged` when outputs join or leave `output_workspaces`, refresh bar workspace state inside `Bars::sync()` when monitors are added or removed so hotplugged monitors immediately display their workspace pill, and pass live output elements with clean CRTC relight fallback in DRM `SetMode` (`apply_set_mode`) to avoid stale `Y_TILED_CCS` swapchain `EINVAL` failures.
- **Dock, Launcher & Resident Memory Performance (`neodesk-shell`, `neodesk-core`, `data/systemd/` — #79):** Raised resident cgroup budgets (`MemoryLow` + `MemoryHigh`/`MemoryMax`), shortened `GSK_CACHE_TIMEOUT` to `120 s` (cutting `neodesk-warm` cgroup throttles from `17,206` to `0` and swap from `132.5 MiB` to `0`), switched `Hyprland` IPC from synchronous subprocess forks to direct Unix socket I/O, coalesced dock layout/regrow updates on the frame clock, disabled per-tile `backdrop-filter` blur during burst/gather transitions, and deferred browser-profile stats until after Launcher paint (dropping Launcher median open latency from `163.3 ms` to `13.6 ms`).
- **Bare-Metal `neodesk-comp` Readiness (`neodesk-comp`, `neodesk-core` — #79):** Fixed front-to-back DRM layer rendering order, layer-shell pointer hit-testing and keyboard focus restoration, `wl_surface::frame` callbacks for layer surfaces, built-in DRM pointer cursor + client cursor surfaces, automatic HiDPI (`2×`) scaling for Retina panels, touchpad tap-to-click + natural scroll, MacBook hardware top-row shortcuts, and `XDG_CURRENT_DESKTOP=neodesk:GNOME` for seamless OS keyring integration.
- **OS Keyring & Password-Free Trusted Updates (`neodesk-installer`, `neodesk-store`, `data/polkit/` — #79):** Enabled PAM `pam_gnome_keyring.so` auto-unlock on `greetd` login, configured VS Code/Cursor desktop entries & `~/.vscode/argv.json` with `gnome-libsecret` + URI scheme handlers, and added Polkit rule `50-neodesk-trusted.rules` so PGP-signed `[neodesk]` / Arch package installs and system upgrades work password-free for active `wheel` users while keeping admin auth for untrusted/local installs and system configuration.
- **Workspace Preview Thumbnails & Native `neodesk-comp` Previews (`neodesk-bar` — #79):** Left-aligned workspace hover previews directly beneath each workspace button (`placement_under`), enforced full logical thumbnail sizing across text↔thumbnail transitions (`set_size_request`) and dynamic HiDPI scale updates (`Store::set_scale`), and wired `thumbnails::Store` natively to `neodesk-comp` IPC.
- **UI Polish & Fresh Zero-PII / Zero-Hyprland Repo Media (`neodesk-shell`, `neodesk-compat`, `docs/media/`, `docs/wiki/` — #79):** Fixed Window Snap preview & mini-zone accents to follow the active theme (fixing Forest Green), rounded Emoji Picker frosted-glass corners and replaced default GTK blue selection with active theme tokens, styled `neodesk-compat` `StackSwitcher` pills cleanly for dark themes, regenerated `banner.png` and `social-preview.png` for NeoDesk OS (`neodesk-comp`), and recaptured all stale screenshots cleanly with zero PII.

### Changed
- **Code Quality Retrofit (repository-wide):** Verified the whole tree against the strict quality gates and closed the remaining gaps: the `capture_probe` example is now `rustfmt`- and clippy-pedantic-clean and reports failures as error messages instead of panics, and 28 bare duration literals across 13 crates are named constants (`FRAME_INTERVAL`, `ARCHIVE_POLL`, `COMMAND_WAIT`, and peers). Formatter, lint, strict types, dead code and security scans re-verified; details and the host-only checks still owed are recorded in `reports/retrofit-report.md`. No user-visible behaviour changed.

### Added
- **Native Monitor Configuration, Runtime On/Off & Per-Output Fractional Scale (`neodesk-core`, `neodesk-comp`, `neodesk-shell`, `neodesk-services`):** Added `ConfigureMonitor` IPC and `Backend::configure_monitor`, per-monitor persistence in `$XDG_STATE_HOME/neodesk/monitors.json` keyed by connector plus VESA EDID identity (`neodesk_core::compositor::monitors`), real DRM `available_modes` / `vrr` / `enabled` reporting and hardware mode switching (`DrmOutput::use_mode`) / CRTC tear-down on disable, runtime monitor off/on with `disable_global` grace period and gamma-control cleanup, per-output `wp-fractional-scale-v1` tracking, Settings > Display wired through `active_backend()` (keeping Hyprland's settings store on Hyprland sessions), and a Wayland wire-protocol regression test proving Night Light survives runtime output removal.
- **Standalone Pure-Rust Wayland Compositor (`neodesk-comp`, `crates/neodesk-comp` — #58, #69):** Smithay-based Wayland compositor (`DRM/KMS`, nested, headless, `XWayland`) with 11.07 ms startup, `46 µs` p50 IPC (`Workspaces`, `ActiveWindow` with client PID, native `SnapWindow`), `0.0%` idle CPU (headless), `11.03 MiB` RSS, workspace management, atomic `ext-session-lock-v1`, `NeoDesk Game Mode`, and native compositor-first IPC wiring across `neodesk-services` (`Outputs` + `Sight`), `neodesk-bar`, and `neodesk-shell` (Dock, Switcher, Overview, Window Snap, Screenshot window picker).
- **Seamless Zero-VM App Installer, Automatic Optimization Profiles & Game Library (`neodesk-compat`, `neodesk-compat-core` — #59, #60, #65, #66):**
  - Pure-Rust PE/ICO/LNK parser, isolated per-app runtime lifecycle, unified Steam/Heroic game discovery, `/dev/ntsync` + `scx_lavd` (`neodesk-helper sched-mode`) + `binfmt_misc` integration, and atomic 1-click uninstall.
  - Built-in Automatic App Recipe Engine (Ableton Live, FL Studio, DaVinci Resolve, Affinity Suite, Microsoft Office, QuickBooks Desktop, Adobe Creative, PC Game Launchers, desktop utilities) with sub-5 ms pro-audio PAM limits (`/etc/security/limits.d/98-neodesk-audio.conf`).
  - Completely invisible abstraction layer (zero Wine/Proton/prefix terminology in user-facing UI, silent logs `WINEDEBUG=-all`, suppressed crash popups `ShowCrashDialog=0`, collapsed **Advanced Options** expander) with dynamic active-theme matching (`neodesk_core::theme::recolour`, `Win32Palette::from_theme`, automatic live theme re-sync on `neodesk theme apply`, and silent registry sync on launch).
- **Turnkey Single-Command Install (`install.sh`, `packaging/arch/PKGBUILD`, `neodesk-setup` — #61):** One-command installation of all 20 binaries, all 19 mandatory Arch packages, Win11 icons, `greetd` + `cage`, systemd user presets, kernel `ntsync` + `binfmt_misc`, and First-Run Setup verification (`--check-components` / `--install-components`).
- **Standalone Bootable NeoDesk OS Distro & Sand GUI Installer (`neodesk-installer`, `data/os/`, `packaging/iso/`, `packaging/repo/` — #62, #63, #66, #68):**
  - Silent, zero-GRUB UEFI (`systemd-boot` `timeout 0`) + Legacy BIOS (`syslinux` `TIMEOUT 0`) live ISO booting directly into Sand Plymouth (`#110e0a` / `#cdab7e`) and the Settings-style centered Sand frosted-glass overlay installer (`neodesk-installer`, `gtk4-layer-shell` `Layer::Overlay` + scrim on layer-shell compositors and matching centered floating sheet over a Sand backdrop in live ISO kiosk mode), plus unified silent Limine UEFI+Legacy BIOS installation on target disks.
  - Separated 3-step install flow (**Storage → Optional Software → Accounts**) with pinned live background install progress, an auto-advancing interactive **NeoDesk OS Showcase Slideshow** while installation completes, automatic background GPT/Btrfs partitioning (`@`, `@home`, `@var-log`, `@snapshots`), destructive confirmation gates, collapsible per-category Optional Software dropdowns with individual app checkboxes and per-category **Select All / Deselect All**, multi-user setup (`+ Add User` with standard/administrator roles) + optional sandboxed passwordless **Guest Account** (`/etc/tmpfiles.d/neodesk-guest.conf`), optional **NSA CNSA 2.0 LUKS2 AES-256-XTS + SHA-512 + Argon2id** disk encryption with non-lockout **256-bit Recovery Keys** saved `0600` to `~/Desktop/NeoDesk-Recovery-Key.txt`, `linux-zen` + `zram` + gaming sysctl tuning, and **NSA CNSA 2.0 / NIST FIPS 203–205 Post-Quantum Cryptography** defaults for OpenSSL, OpenSSH, and signed `[neodesk]` repositories (`just repo`, `just iso`, dual UEFI+BIOS `test-iso-qemu.sh`).
- **OS-Wide Performance Benchmark Suite & Native Fast Paths (`benchmarks/bench_os.py`, `just bench-os` — #62, #64, #66):**
  - Automated benchmark suite enforcing production latency, idle CPU, and RSS budgets across CLI, compositor, app inspection, installer, File Explorer sort, and file indexer.
  - **8.1× faster** zero-GTK headless `neodesk compat` queries (`64.4 ms` → `7.98 ms` p50), **35% faster** File Explorer selection copy (`1.78×` → `1.15×` vs `cp -r`), and zero-alloc `Location::name` fast path.
- **Manual Slide-Out App Menu Bar Tray (`neodesk-bar`, `neodesk-edit`, `neodesk bar menubar` — #57, #67):** Left-aligned hairline indicator with subtle glow and keybinding toggle (`toggle`/`show`/`hide`/`state`) staying open until manually dismissed; matches `com.canonical.AppMenu.Registrar` windows by Unix PID on Hyprland (async on `zbus`'s executor) and publishes a native `com.canonical.dbusmenu` (`File`, `Edit`, `View`) from `neodesk-edit` with automatic re-registration on bar restart.

## [0.1.0] - 2026-12-07

First complete pure-native Rust + GTK 4 release of **NeoDesk** (25 workspace crates, 17 compiled binaries, zero Python runtime dependencies).

### Performance & Enterprise Hardening
- **Enterprise Reliability, Lock Resilience & Health/Security UI (`neodesk-lock`, `neodesk-shell`, `neodesk-explorer`, `neodesk-store`, `neodesk-services` — #53):**
  - Eliminated the lid-close/resume Hyprland lock crash by decoupling `neodesk-lock` exit from `gtk4_session_lock` unlock teardown, hardening `IdleManager` sleep-lock coordination & 2 s spawn debounce, and eliminating `neodesk-explorer` clean-exit aborts.
  - Added the live **Health & Security** tab to Task Manager (SMART disk health, Snapper/Btrfs snapshots, firewall/security audit) and wired `neodesk-store` + Launcher quick actions cleanly with zero fallbacks.
- **Dynamic Responsive Sizing, Portrait/Landscape Orientation & 2× HiDPI Polish (`neodesk-core`, `neodesk-shell`, `neodesk-camera`, `neodesk-notes`, `neodesk-store`, `neodesk-view`, `neodesk-edit`, `neodesk-calculator`, `neodesk-setup` — #54):**
  - Added `Orientation` (`Landscape` / `Portrait`) and `Overlay::connect_viewport_resize` backed by an invisible `0×0` viewport sizer so Settings, Task Manager, and All Applications reflow smoothly into compact top-nav / vertical sheets on portrait (`480×900`) and 2× HiDPI (`640×400`) displays while remaining 100% pixel-identical on desktop (`1280×800`) goldens.
  - Fixed `90°`/`270°` rotated monitor logical geometry (`Monitor::logical_size()`) in On-Screen Keyboard and Image Viewer, capped landscape OSK keycap height, stepped up portrait thumb-friendly key heights, added Camera's short-landscape right-side studio shutter rail, Notes 1-pane drilldown, App Store compact search/cards, Image Viewer overflow action popover, and Text Editor icon-only Save + stacked Find/Replace bar.
- **Zero-Idle-CPU Desktop & Memory Reclamation (`neodesk-shell`, `neodesk-bar`, `data/systemd/*.service`, `deny.toml`):**
  - Replaced heap-allocated per-frame uniform vectors in `orb.rs` with fixed stack arrays, reduced resting orb cadence to `12 fps`, and added automatic `30 s` idle deep-sleep (`0.00%` CPU at rest, instant `60 fps` wake).
  - Rewrote top-bar mic/camera privacy monitoring (`crates/neodesk-bar/src/privacy.rs`) to be **100% event-driven via Linux `inotify`** (`OPEN | CLOSE_WRITE | CLOSE_NOWRITE` on `/dev/video*` and `/dev/snd/pcmC*D*c` via `glib_unix::unix_fd_add_local`) plus cached ALSA capture paths (`0.00%` idle CPU, `<1 ms` wakeup).
  - Cached Caps Lock LED sysfs paths in `osd/events.rs`, added idle subtree eviction + `memory::settle()` to Settings and Task Manager windows, and wired `return_large_buffers()` + `settle()` into `neodesk-bar` (−30 MB RSS).
  - Added systemd memory/task ceilings (`MemoryHigh`, `MemoryMax`, `TasksMax`, `OOMScoreAdjust=-200`) across resident units, `NoNewPrivileges=yes` + `PrivateTmp=yes` + `CPUQuota=25%` on `neodesk-indexer.service`, root `deny.toml` supply-chain policy, and upgraded `serde_json` (`1.0.154 → 1.0.157`) resolving `RUSTSEC-2026-0649` and `RUSTSEC-2026-0650`.
  - Verified live on 2-core Intel MacBook Air: entire 4-service resident desktop dropped from `5.00%` CPU / `353.4 MB` RSS to **`0.00–0.20%` CPU / `304.4 MB` RSS**.

### Added (Waves 1–7)
- **Native Media, Productivity & Creative Apps:**
  - **Camera & Photo Booth (`neodesk camera`, `crates/neodesk-camera`):** Selfies, countdown timer, burst, mirror toggle, live video recording, and interactive filmstrip wired into Image Viewer and Media Player.
  - **Image Preview + Inline Markup/Crop/Share & PDF Preview (`neodesk view`, `crates/neodesk-view`):** Centered overlay with inline freehand/arrow/rect/text markup, crop, share/copy, `--markup` screenshot thumbnail handoff, and off-thread PDF preview & navigation (`org.neodesk.DocumentViewer.desktop`).
  - **Frosted-Glass Media Player (`neodesk play`, `crates/neodesk-player`):** Native GTK 4 video & audio player (`gtk::Video`/`gtk::MediaFile`), natural sibling playlists, Now Playing glass card, zero idle polling, responsive portrait/2×-zoom layout.
  - **Text & Codepad Editor (`neodesk edit`, `crates/neodesk-edit`):** Multi-tab GTK 4 editor with single-pass syntax highlighting (Rust, Python, TOML, JSON, Shell, Markdown, Lua), Find & Replace, word wrap, font zoom, and atomic saves.
  - **Frosted-Glass Terminal (`neodesk terminal`, `crates/neodesk-terminal`):** 100% safe-Rust PTY (`nix::pty::openpty` + `rustix` `tcsetwinsize`), event-driven blocking reader thread (0% idle CPU), VT100/ANSI/256-color/truecolor grid, 2,000-line scrollback, multi-tab, clipboard copy/paste, and live NeoDesk theme palette.
  - **Universal Responsive Sizing & Centered Layouts:** All native apps dynamically adapt across desktop, portrait, split-pane, and 2× HiDPI viewports (with Calculator contents cleanly centered).
- **Full XDG Desktop Portal Suite (`crates/neodesk-explorer/src/portal_extras.rs`, `data/portals/neodesk.portal`):** Added `org.freedesktop.impl.portal.Settings` (v2, live `gio::FileMonitor` `SettingChanged` for color-scheme, accent color, contrast, reduced-motion), `Inhibit` (v3), and `Screenshot` (v2) alongside `FileChooser` inside the existing resident `neodesk-explorer` process.
- **Privacy, Lock Screen, Solar Night Light & DDC/CI:** Live orange mic & green camera privacy dots in `neodesk-bar`; lock screen battery/AC pill and slide-up touch keypad in `neodesk-lock`; offline NOAA solar Night Light with 30-min smooth twilight ramp; validated external monitor hardware brightness via `ddcutil` (`neodesk_services::ddc`).
- **Enterprise File Explorer, Disks/SMART, Security & Accessibility:**
  - File Explorer AQS Power Search (`ext:`, `kind:`, `size:> / >= / < / <= / =`) and `.7z` + zip-slip-validated virtual archive inspection (**Inspect Archive Contents**).
  - On-demand Disks, NVMe/SATA SMART health, and Snapper/Btrfs snapshots (`neodesk_services::disks`), plus on-demand Security & Firewall posture auditing (`neodesk_services::security`).
  - `Settings → Accessibility`: Hyprland **Screen magnifier** (`cursor:zoom_factor` 1×–3×) and **Sticky keys**, **Slow keys**, and **Bounce keys** (`org.gnome.desktop.a11y.keyboard`).
- **Pure-Rust Migration & Release Engineering:** Ported `neodesk migrate` (core, `--bar`, `--desktop`, `--explorer`, hunk-level `--rollback`) natively to Rust (`crates/neodesk-core/src/migrate.rs`), added `greeter-config` to `neodesk-helper`, removed legacy Python `data/bin/neodesk-helper`, and updated `.github/workflows/release.yml` for pure-Rust Arch `.pkg.tar.zst`, pinned `PKGBUILD`, CycloneDX 1.6 SBOM, `SHA256SUMS`, and SLSA attestations.

### Fixed
- **Emoji Keyboard & Picker** full-color Unicode emoji overhaul (`crates/neodesk-shell/src/emoji/{catalog,window}.rs`, `crates/neodesk-shell/src/keyboard/window.rs`, `packaging/arch/PKGBUILD`):
  - Added `noto-fonts-emoji` as a required Arch package dependency and explicit `"Noto Color Emoji"` font-family styling on all emoji cells, category icons, and the QWERTY `😀` key so every emoji renders in full color instead of monochrome outlines or missing-glyph boxes.
  - Expanded the built-in catalog to ~480+ Title-Case emojis across all 10 standard categories (`Recent`, `Smileys`, `People`, `Nature`, `Food`, `Travel`, `Activities`, `Objects`, `Symbols`, `Flags`) with color emoji category icons that automatically collapse to icon-only tabs on compact/portrait widths and fill the full width cleanly.
- **On-Screen Keyboard** responsive Landscape & Portrait optimization and unique Hyprland floating window rules (`crates/neodesk-shell/src/keyboard/{layout,window}.rs`, `crates/neodesk-core/src/compositor/hyprland.rs`, `crates/neodesk/src/main.rs`):
  - Automatically adapts key layout (`Landscape` 14-column desktop QWERTY vs `Portrait` 10-column 5-row ergonomic QWERTY vs `PortraitTall` 10-column 6-row QWERTY + desktop modifier/arrow utility row), key/typography density (`Compact` / `Regular` / `Spacious`), 2-row compact header wrapping, vertical ergonomics, and Emoji grid columns both at open (based on monitor orientation & starting position) and live on every Wayland surface resize (`gdk::Surface::connect_layout`).
  - Uses distinct cached Hyprland window rule names per position signature (`neodesk-keyboard-tiled` vs `neodesk-keyboard-float-…`) so `Floating` opens straight at its exact floating rect on frame 1 too, and prints the saved position from `neodesk keyboard position`.
- **On-Screen Keyboard** direct zero-jump opening to the user's configured default starting position (`crates/neodesk-core/src/compositor/hyprland.rs`, `crates/neodesk-shell/src/keyboard/window.rs`, `crates/neodesk/src/main.rs`):
  - Sets `dwindle.preserve_split = true`, exact `dwindle.default_split_ratio`, and `preselect <d|u|l|r>` (or floating `size`/`move` rule) **before** presenting the window so the keyboard opens straight into its configured starting position on the very first frame (eliminating the right-side open-then-move flash), then restores `dwindle.default_split_ratio` immediately upon map and skips any post-open movement when already at the target edge.
  - Adds persistent user-selectable default starting positions (`Bottom`, `Top`, `Left`, `Right`, `Floating`) saved in `$XDG_STATE_HOME/neodesk/keyboard.json`, configurable directly from the keyboard header bar's Starting Position picker or `neodesk keyboard position [bottom|top|left|right|floating]`.
- **On-Screen Keyboard** as a real tiled workspace window on Hyprland 0.57.1 (`crates/neodesk-shell/src/keyboard/window.rs`, `crates/neodesk-core/src/compositor/hyprland.rs`):
  - Opens as a real tiled Hyprland workspace window (`float = false`, `no_initial_focus = true`, `no_blur = false`) snapped full-width across the bottom of the active workspace (`preselect d`, `movetoroot`, `togglesplit`, `swapsplit`, `splitratio`) so all other tiled windows on that workspace automatically resize cleanly above it and expand back when hidden.
  - Supports full normal Hyprland window management (`Super+LMB` drag/swap, `Super+RMB` tiled split resize, `Super+Shift+1..9` workspace move, `Float` toggle button / `Super+V` for floating mode, `Dock` button / grip double-click to re-tile across the bottom), while automatically refocusing the last active non-OSK app on the workspace before emitting keystrokes or emojis.
- **On-Screen Keyboard** on Hyprland 0.57.1 (`crates/neodesk-shell/src/keyboard/{window,virtual_kb}.rs`, `crates/neodesk-core/src/compositor/hyprland.rs`):
  - Fixed reliable bottom-spanned placement on first open and reopen via mapped-window retry + post-animation verification, while preserving user-dragged/resized geometry across hide/reopen (and double-click grip / **Dock** snap-back).
  - Implemented direct Hyprland compositor drag (grip bar) and 8-edge/4-corner resize (`cursorpos` + `move`/`snap_window`, with Wayland `begin_move`/`begin_resize` fallback) so the keyboard adjusts like any normal floating window while keeping `no_focus = true` to avoid stealing focus during typing.
  - Fixed Wayland `zwp_virtual_keyboard_v1` handling to keep a single permanent US-layout virtual keyboard (creating the Unicode emoji virtual keyboard strictly on demand and destroying it immediately after roundtrip), seek memfd keymaps back to byte 0, and avoid rebuilding key buttons on unmodified letter taps.
  - Added live physical keyboard press visual-aide highlights (`hl.on("input.keyboard.key")` → `socket2.sock` via `glib_unix::unix_fd_add_local`, subscribed only while the keyboard is open) glowing the matching on-screen key cap in the active theme accent on press and clearing on release.

### Added
- Modernized documentation, bespoke artwork, live showcase media, sponsorship metadata, and a complete 14-page GitHub Wiki (`README.md`, `.github/FUNDING.yml`, `docs/install.md`, `docs/config.md`, `docs/native/*.md`, `docs/media/*`, `docs/wiki/*`):
  - Added `.github/FUNDING.yml` matching GitHub Sponsors (`RandyNorthrup`) and PayPal donate links, plus shields.io badges for Release, Downloads, Stars, CI, OpenSSF Scorecard, MIT Open Source, Pure Native Rust + GTK 4, Arch/Hyprland, Sponsor, and Donate.
  - Created custom rose-gold frosted-glass hero banner (`docs/media/banner.png`), exact 1280×640 GitHub Social Preview (`docs/media/social-preview.png`), 14 clean sandbox-rendered HiDPI screenshots, and 2 animated WebP feature demos (`demo-desktop-tour.webp`, `demo-osk-flip.webp`).
  - Rewrote `README.md`, `docs/install.md`, and `docs/config.md` to accurately reflect the pure native 21-crate Rust + GTK 4 desktop environment, all 13 packaged binaries, 4 systemd units, 22 Settings pages, 6 Control Center flyouts, `neodesk-lock`, `neodesk-greeter`, XDG `FileChooser` portal, and companion config files.
  - Authored a full multi-page Wiki in `docs/wiki/` covering Installation, Architecture, Desktop Shell & Shortcuts, Top Bar & Control Center, File Explorer, On-Screen Keyboard & Emoji, Native Apps, Theming & Glass Design, Settings & Hardware, Security & Enterprise Hardening, Performance & Benchmarks, CLI Reference, and Troubleshooting & FAQ.
- Enterprise-grade hardening, security remediation & Title Case UI consistency across the workspace:
  - Upgraded `filelock` (`4.2.12 → 4.3.3`) in `uv.lock`, resolving all 30 GitHub Dependabot alerts (`osv-scanner` and `pip-audit` clean).
  - Added canonical device-name Title Case formatter (`neodesk_core::text::format_device_name`) preserving technical acronyms (`USB`, `HDMI`, `Wi-Fi`, `HD`, `NVMe`, `T2`, `MacBook`, `AirPods`) and mixed-case model IDs (`WH-1000XM5`, `Scarlett 2i2`, `MX Master 3`), wired into PipeWire/ALSA audio, Bluetooth, OSD, and UDisks2 removable drives.
  - Standardized titles, placeholders, tooltips, empty states, and section/tab labels to consistent Title Case across Top Bar flyouts (`Sound`, `Bluetooth`, `Wi-Fi & VPN`, `Power`, `Clock & Calendar`, `Notifications`), `App Store`, `Notes`, `Calculator`, `Setup Wizard`, `Greeter`, `Polkit`, `Clipboard History`, `Emoji Picker`, `Workspace Overview`, and `Task Manager`.
  - Eliminated the remaining production `.unwrap()` calls in `Task Manager` performance charts using `std::array::from_fn`.
- Production-grade **On-Screen Keyboard** (`neodesk keyboard [toggle|open|close|flip|emoji|dock]`, `Super+Ctrl+K`, `neodesk_shell::keyboard`): normal floating, resizable, frosted-glass Wayland window spanned full-width across the bottom of the active monitor by default (`float = true`, `no_focus = true`, `no_blur = false`, `pin = true` via Hyprland window rule so typing never steals focus), with native drag-to-move grip bar, interactive 8-edge/corner resize handles, responsive 5-row **ABC / ?123 + Numpad / Fn + Quick Edit** layers, press-and-hold auto-repeat, sticky `Shift`/`Caps`/`Ctrl`/`Super`/`Alt` modifiers, live active theme matching (`--neodesk-*`), **Pin** & **Dock to Bottom** controls, and a 3D **`FlipCard`** turn revealing the categorized **Emoji & Symbols** keyboard with Fitzpatrick skin tones and direct Wayland Unicode typing (`zwp_virtual_keyboard_v1`, zero clipboard overwrite).
- Smart Event OSDs (`neodesk_shell::osd::{cards,events}`, `neodesk osd mic-mute`): automatic frosted-glass OSD pills for AC charger plug/unplug (with battery % bar), Bluetooth headphone/device connect & disconnect (with battery % bar when reported), microphone mute/unmute transitions, and Caps Lock LED state flips.
- Richer Launcher (`neodesk_shell::launcher::{convert,ranking,window}`): instant unit/temperature/length/mass/data/speed/volume conversions (e.g. `72 f to c`, `5 km to mi`, `2.5 gb to mb`, Enter copies), live running-window search & instant focus (excluding hidden scratchpads), and built-in Quick Actions (`emoji`, `colour-picker`, `clipboard`, `overview`, `snap`, `store`, `lock`, `keyboard`).
- Visual frosted-glass Window Snap Zones (`neodesk snap`, `Super+Alt+S`, `neodesk_shell::snap`) with live screen-coordinate destination preview, miniature layout diagrams, keyboard `1`–`8` / arrow selection, and Hyprland floating snap placement, plus 140 ms ease-out micro-animations on overlays and OSD pills when `animations = "full"`.
- File Explorer superpowers (`crates/neodesk-explorer`): Spacebar **Quick Look** frosted-glass preview overlay (images, UTF-8 text/code capped at 128 KiB, directories, and binary metadata; arrow keys step, `Enter` opens, `Space`/`Esc`/scrim click closes), native **Archive Compress & Extract** (`.zip` & `.tar.zst` compression + safe `bsdtar` extraction with pre-flight zip-slip/path-traversal rejection), and **Dual-Pane Split View** (`Ctrl+Shift+E`, `Alt+Shift++`, View menu `"Split pane"`, folder context menu `"Open in split pane"`) with click-to-focus highlight and drag-and-drop.
- Native **App Store** (`neodesk store`, `crates/neodesk-store`, `org.neodesk.AppStore.desktop`): frosted-glass GTK 4 application repository for browsing curated desktop apps by category, searching all official Arch Linux repositories (`pacman -Ss`), inspecting package details (version, download/installed size, license, homepage, dependencies), viewing installed apps & pending updates (`checkupdates`), and safely installing/uninstalling apps through `neodesk-helper` (`install-package` / `remove-package`) + Polkit.
- Uniform 420 px bar flyouts with power-user control-center features (`neodesk-bar`, `neodesk-services`):
  - **Sound flyout:** Live **Now Playing** MPRIS2 media card (track title, artist, player badge, Previous / Play-Pause / Next controls via `neodesk_services::players::Players`) and **Per-App Volume Mixer** (`Stream/Output/Audio` playback streams via WirePlumber with per-app mute icons and live sliders).
  - **Power flyout:** Live **Display Brightness** & **Keyboard Backlight** sliders (via `neodesk_services::backlight::Backlight`) and a one-click **Night Light** quick toggle (`DISPLAY` section syncing `$XDG_CONFIG_HOME/neodesk/night-light.toml`).
  - Standardized all bar flyouts (`Clock & Calendar`, `Sound`, `Wi-Fi & VPN`, `Bluetooth`, `Power`, `Notifications`) to an exact uniform **420 px** width with clean 3-column compact rows, removing noisy spreadsheet column headers and redundant `Type` columns.
- Native First-Run Setup Wizard (`neodesk setup`, `crates/neodesk-setup`, `org.neodesk.Setup.desktop`): 5-step frosted-glass GTK 4 onboarding wizard with live theme preview, wallpaper selection, Night Light & clock format, idle lock & fingerprint defaults, shortcut cheat sheet, atomic native TOML config generation, and `$XDG_STATE_HOME/neodesk/setup-complete` tracking.
- Native Wayland login screen / greeter (`crates/neodesk-greeter`, `/usr/bin/neodesk-greeter`, `/usr/share/neodesk/greetd.toml`, `/etc/neodesk/greeter.toml`) for `greetd` replacing `sddm`: full `greetd-ipc(7)` client over `$GREETD_SOCK`, Wayland session discovery prioritizing Hyprland, local human user discovery with `hide_users` support, fullscreen NeoDesk glass theme & wallpaper backdrop, live clock/date, Caps Lock & PAM status display, and Sleep/Restart/Shut down controls.
- Native Wayland On-Screen Keyboard (`neodesk keyboard [toggle|open|close]`, `neodesk_shell::keyboard`): bottom-anchored frosted-glass layer-shell surface (`KeyboardMode::None`, never steals focus) emitting keystrokes directly via `zwp_virtual_keyboard_v1` with QWERTY, one-shot Shift / double-tap Caps Lock, Symbols/Numbers (`?123`), sticky Ctrl/Alt modifiers, and arrow keys.
- Native Screen Colour Picker (`neodesk colour-picker [hex|rgb|hsl|history]`, `neodesk_shell::colour_picker`): freezes outputs via NeoDesk's native `wlr-screencopy` pipeline, renders an 11×11 magnified circular pixel loupe with live `#RRGGBB` / `rgb()` / `hsl()` switching (`Tab`/`Space`), arrow-key pixel nudging, persistent recent-swatches bar (`$XDG_STATE_HOME/neodesk/colour-history.json`), and instant clipboard copy.
- Native Emoji & Symbol Picker (`neodesk emoji`, `neodesk_shell::emoji`): searchable frosted-glass overlay with categorized emoji & typography/math/arrow/currency symbols, Fitzpatrick skin-tone selector (UTS #51 variation selector handling), persistent MRU recents under `$XDG_STATE_HOME/neodesk/emoji-recent.json`, and instant copy (Shift keeps open).
- Native full-screen Workspace Overview (`neodesk overview`, `neodesk_shell::overview`): multi-workspace frosted-glass expose with natural workspace ordering, async window thumbnails, live type-to-filter, drag-and-drop window moves across workspaces, click-to-switch/focus, per-window close button, and `+ New workspace` creation.
- Native Wayland Clipboard History (`neodesk clipboard`, `Super+Shift+V`, `neodesk_services::clipboard`, `neodesk_shell::clipboard`): observes and persists text & PNG selections via `ext-data-control-v1` (with `zwlr-data-control-unstable-v1` fallback), automatically skips password-manager offers (`x-kde-passwordManagerHint`, KeePass, Bitwarden), stores capped deduplicated history in an owner-only `0600` SQLite database, and renders a searchable frosted-glass overlay with pin/delete/clear actions.
- File Explorer Home drive storage capacity bars now update in real time (on `F5`/Refresh, when returning to Home, after file operations, and on a lightweight 5-second timer while Home is visible) without requiring an app restart.
- Native **NeoDesk Notes** (`neodesk notes`, `crates/neodesk-notes`, `org.neodesk.Notes.desktop`): Apple Notes-style 3-pane frosted-glass GTK 4 app with smart folders (`All Notes`, `Pinned`, `Recently Deleted` with 30-day retention & restore), custom folders, instant search, owner-only `0600` SQLite persistence, debounced auto-save, live heading/checked Pango formatting, checklist toggle (`Ctrl+Shift+L`), and Markdown export.
- Native **NeoDesk Calculator** (`neodesk calculator`, `crates/neodesk-calculator`, `org.neodesk.Calculator.desktop`): Windows 11-style Fluent frosted-glass GTK 4 calculator with Standard, Scientific (`DEG`/`RAD`, trig, logs, powers, factorial), Programmer (`QWORD`/`DWORD`/`WORD`/`BYTE`, live `HEX`/`DEC`/`OCT`/`BIN`, bitwise ops), Date calculator, Unit Converters (Length, Mass, Temperature, Data, Time, Speed, Volume), Memory registers, and clickable History drawer.
- Clock flyout **Timers & Alarms** (`neodesk_services::timers`, `neodesk_bar::flyouts::clock_tools`): Power-flyout-style bottom Fluent UI icon row (`Clock & Calendar`, `Timers`, `Alarms`) switching cleanly between the digital clock/calendar, multiple named countdown timers with quick presets (`1m`, `5m`, `10m`, `15m`, `30m`), and persistent recurring/one-shot alarms with snooze/dismiss and native critical notifications.
- Four new OS Settings pages (`Settings → Printers & scanners` for CUPS printer & print-queue management and driverless IPP setup, `Settings → Users & accounts` for local human user inspection, `Settings → Accessibility` for text scaling / high contrast / cursor size / reduced motion / Orca screen reader / on-screen keyboard toggle, and `Settings → System updates` for non-root Arch `checkupdates` + interactive `pacman -Syu`).
- Native UDisks2 removable media auto-mounter and safe-eject manager (`neodesk_services::udisks`, `neodesk_shell::media`, `neodesk media [list|eject TARGET]`): automatically mounts newly attached USB/SD drives while ignoring internal/system disks, dispatches native NeoDesk notifications with clickable **Open in File Explorer** and **Safely Eject** actions, and cleanly unmounts + powers off drives on eject.
- Native RFC 7636 / RFC 8252 loopback PKCE OAuth 2.0 sign-in (`neodesk_services::calendar::oauth`) wired into `Settings → Date & time` for Google Calendar/Tasks and Microsoft Graph Calendar/To Do: CSPRNG S256 PKCE challenge, constant-time CSRF `state` verification on an ephemeral `127.0.0.1` callback listener, automatic `libsoup3` token exchange, and `libsecret` refresh-bundle persistence.
- Native Rust privileged helper (`crates/neodesk-helper`, installed to `/usr/lib/neodesk/neodesk-helper`, replacing Python `data/bin/neodesk-helper`) and native `neodesk theme <list|status|apply|restore>` subcommands directly in the `neodesk` Rust CLI.
- Native Rust Image Viewer (`crates/neodesk-view`, `/usr/bin/neodesk-view`, dispatched directly by `neodesk view`): single-instance GTK 4 `GApplication`, off-main-thread `gdk-pixbuf` decoding with EXIF orientation & rotation caching, natural folder sorting, anchored zoom (`5%–3200%`), pinch/drag/scroll gestures, theme-recoloured CSS, GIMP launch (`E`), File Explorer reveal (`Ctrl+Enter`), and full screen-reader accessibility labels.
- Native `xdg-desktop-portal` File Chooser backend (`org.freedesktop.impl.portal.desktop.neodesk`, `org.freedesktop.impl.portal.FileChooser` `OpenFile`/`SaveFile`/`SaveFiles`, `org.freedesktop.impl.portal.Request.Close`) hosted directly by the resident `neodesk-explorer` process with live glob/MIME filter switching, portal `choices`, safe `SaveFiles` conflict naming, Mica glass + File Explorer `Sidebar`/`Tab` UI, and `/usr/share/xdg-desktop-portal/portals/neodesk.portal` + D-Bus activation service packaging.
- Native Wayland session lock screen (`neodesk-lock`, `gtk4-session-lock`, `neodesk-pam`, `/etc/pam.d/neodesk-lock`) replacing `hyprlock`: isolated `ext-session-lock-v1` fullscreen multi-monitor surface styled with NeoDesk's active glass theme, PAM password authentication (preserving `pam_faillock` messages and zeroing password buffers), concurrent `fprintd` / Touch ID verification with clean release on unlock, Caps Lock ring/indicator, and Apple T2 SEP lockout detection.
- Native Wayland Night Light (`neodesk_services::night_light`, `neodesk_shell::night_light::NightLightManager`) replacing `hyprsunset`: computes smooth 16-bit RGB gamma LUT ramps (`1500..=6500` K), applies them via `wlr-gamma-control-unstable-v1` over anonymous `memfd` across all connected and hot-plugged outputs, schedules exact start/end boundary timers with zero periodic polling, and live-reloads `$XDG_CONFIG_HOME/neodesk/night-light.toml`.
- Native session idle manager (`neodesk_services::idle`, `neodesk_shell::idle::IdleManager`) replacing `hypridle`: tracks idle timeouts via Wayland `ext-idle-notify-v1`, respects `systemd-logind` `BlockInhibited` inhibitors (including `keep-awake.service`), holds a `"sleep"` `"delay"` inhibitor to lock before suspend via `PrepareForSleep` + `hyprland-lock-notify-v1`, spawns `neodesk-lock` on `Session.Lock`, drives Hyprland DPMS via Lua table dispatchers, and live-reloads `$XDG_CONFIG_HOME/neodesk/idle.toml`.

### Changed
- **Phase 6B — 100% Pure Native Rust Arch Package & Native CLI `--help`**: ported `neodesk --help` and all `<subcommand> --help` pages natively into Rust (`crates/neodesk/src/help.rs`), removed all Python runtime and wheel build dependencies (`python`, `python-gobject`, `python-cairo`, `python-tomli-w`, `python-build`, `python-installer`, `python-hatchling`) from `packaging/arch/PKGBUILD`, and added fast-path optimizations in `neodesk-explorer-core` (`copy.rs` skips `statfs()` for files ≤ 4 GiB; `Location::from_uri` fast-paths plain absolute paths).
- Styled File Explorer Home drive capacity bars to match Windows 11 `explorer.exe` (14 px height, 1 px border, recessed dark/light track, `#26A0DA` blue fill turning `#DA2626` critical red at ≥90%).
- Bar Wi-Fi flyout now includes **Connect to hidden network…** (also triggered when clicking a `(hidden network)` AP), fixes WPA2/WPA3 transition compatibility with `iwd`, reports activation failures immediately instead of waiting 30 seconds, and filters machine-internal links (e.g. Apple T2 Bridge) out of the bar's displayed network state.
- Removed redundant bottom `Mute output` / `Mute microphone` action rows from the Sound flyout now that the speaker and microphone slider icons toggle mute directly.
- Renamed desktop entries and window titles to clean names (`Settings`, `Task Manager`, `Notes`, `Calculator`) and shipped an original Windows 11 `explorer.exe`-style icon (`org.neodesk.FileExplorer.svg`) for File Explorer.
- Settings sidebar now uses compact row padding inside a `ScrolledWindow` so all 22 pages fit cleanly within the fixed 940×640 sheet.
- Window capture for the Switcher and Bar workspace thumbnails (`neodesk_services::capture`, `neodesk_bar::thumbnails`) now uses native Wayland `ext-image-copy-capture-v1` + `ext-foreign-toplevel-image-capture-source-v1` directly over `memfd`, dropping the external `grim` runtime dependency from `PKGBUILD`.
- `Settings → Lock & login` now stores the lock screen wallpaper in `$XDG_CONFIG_HOME/neodesk/lock.toml` instead of editing `~/.config/hypr/hyprlock.conf`.
- `Settings → Display` Night Light now writes `$XDG_CONFIG_HOME/neodesk/night-light.toml` directly instead of `~/.config/hypr/hyprsunset.conf` and `systemctl --user enable/restart hyprsunset.service`; `hyprsunset` dropped from Arch `PKGBUILD` `optdepends`.
- `Settings → Power` and `Settings → Lock & login` now read and write `$XDG_CONFIG_HOME/neodesk/idle.toml` directly instead of `~/.config/hypr/hypridle.conf` and `pkill hypridle`; `hypridle` dropped from Arch `PKGBUILD` `optdepends`.

- Native Polkit Authentication Agent (replaces `hyprpolkitagent`):
  - Implemented `org.freedesktop.PolicyKit1.AuthenticationAgent` (`BeginAuthentication`, `CancelAuthentication`, automatic `RegisterAuthenticationAgent` + `polkitd` restart re-registration) and `/usr/lib/polkit-1/polkit-agent-helper-1` PAM driver (`crates/neodesk-services/src/polkit.rs` + `crates/neodesk-shell/src/polkit/`).
  - Centered frosted-glass modal (`neodesk-polkit`) matching NeoDesk's glass overlays with password & visible PAM prompts, live `fprintd` / Touch ID status messages (`PAM_TEXT_INFO`), multi-admin identity picker, action detail display, inline wrong-password retry, and Escape/Cancel dismissal.
- Native Notification Daemon & Notification Centre (replaces `mako`):
  - Implemented Desktop Notifications Specification v1.2 (`org.freedesktop.Notifications`) and `org.neodesk.Notifications` control service natively in Rust (`crates/neodesk-services/src/notifications.rs` + `crates/neodesk-shell/src/notifications/`) with zero `mako` / `makoctl` dependency.
  - Frosted-glass toast stack anchored per `[notifications] position`, supporting urgency styling (critical never auto-expires by default), plain-text markup stripping, `replaces_id` and synchronous tags, progress bars (`value` hint), validated `image-data` / icon lookup, action buttons (`ActionInvoked`), hover-to-pause expiry, Do Not Disturb, per-app muting, history ring, and restore-last (`neodesk notifications`).
  - Added Notification Centre bell icon (with unread dot and DND slash) and frosted-glass flyout to `neodesk-bar` (live unread state, Do Not Disturb toggle, Dismiss popups, Clear all, active + recent history).
  - Switched **Settings > Notifications** directly onto NeoDesk's native notification service and dropped `mako` from `PKGBUILD` `optdepends`.
- Arc Burst dock & bar polish:
  - Added right-click (and `Menu`/`Shift+F10`) context menus on dock app tiles (**Open**, **New window**, **Pin to dock** / **Remove from dock**, and **Close** via compositor `close_window`), opening cleanly above the tile without covering the orb.
  - Eliminated the sharp rectangular blur halo around zoomed dock cards on Hyprland by allocating magnified tiles directly (`Place::Rect`) and scaling only the inner icon/badge (`ScaledFace`), and fixed resting-orb buffer stretching after mapped layer-surface resizes.
  - Optimized All Applications opening and morph transition (zero-allocation tile comparison, lazy Favorites face sync, cached flying icon targets & paintable reuse, single-class ghost corner radius updates, frozen sheet measurement during morph, and skipping unrelated dock rebuilds on config edits).
  - Made the bar volume item icon-only (no percentage text on the bar; tooltip and screen-reader state kept) and sized the Power flyout's bottom Fluent UI icon buttons to fit their icons instead of stretching across the flyout.
- Built-in Task Manager overlay (`neodesk task-manager`, `data/applications/neodesk-task-manager.desktop`):
  - Centered frosted-glass overlay matching Settings (`neodesk-task-manager`) with six views: **Processes** (running apps & background processes, live summary strip, search, sort by CPU/Memory/Name/PID, End task & Force kill), **Performance** (live Cairo area charts, mini-sparkline resource tiles, and per-core CPU bars for CPU, Memory/Swap, Disk I/O, Network, and GPU), **Startup apps** (XDG autostart enable/disable via per-user overrides), **Users** (per-user process, CPU, and memory totals), **Details** (PID, threads, nice priority adjustments, full command line), and **Services** (systemd user and system `.service` units).
  - Added validated `neodesk-helper service <start|stop|restart|reload> <unit>` for privileged system service control (with protected-unit stop guards and no shell execution).
- Calendar and reminders cloud sync:
  - Shared `neodesk-services::calendar` sync engine supporting **Apple iCloud** (CalDAV `VEVENT` + `VTODO`), **Google** (Calendar v3 + Tasks v1), and **Microsoft** (Graph Calendar + To Do) over HTTPS via `libsoup3`.
  - Credentials and OAuth tokens are stored exclusively in the system login keyring (`libsecret`, schema `org.neodesk.CalendarAccount`); non-secret account metadata and synced items are cached in `$XDG_CACHE_HOME/neodesk/calendar.db` (mode `0600`).
  - Added **Calendar & reminders** account linking, per-account sync/remove controls, and **Sync calendars now** in **Settings > Date & time**.
  - Updated the Clock & Calendar bar flyout to mark days that have synced events or due reminders and show an **AGENDA** list for the selected day whenever accounts are linked.
- Bar flyouts and Wi-Fi upgrades:
  - Settings gear icon on every bar flyout header opening the matching NeoDesk Settings page (`network`, `bluetooth`, `sound`, `power`, `datetime`), replacing external `nm-connection-editor` and `kitty -e bluetui` links.
  - On/off slider toggle (`GtkSwitch`) in the Wi-Fi and Bluetooth flyout headers synced live with NetworkManager and BlueZ.
  - Clickable speaker and microphone mute icons beside icon-only Volume flyout sliders (with tooltips and fixed-width layout + right-edge anchoring so muting never shifts or pushes sliders off-screen): muting snaps the slider visually to `0%` while remembering the prior level, unmuting snaps it back, and dragging above `0%` unmutes.
  - Session power actions (`Lock`, `Log out`, `Restart`, `Shut down`) rendered as a bottom row of Fluent UI vector icons in the Power flyout, sharing `neodesk-services::power_actions` with the power menu.
  - Centered frosted-glass Wi-Fi **Connect** overlay (password entry, **Connect automatically** checked by default, and interface picker when multiple Wi-Fi adapters exist) that prompts before disconnecting the current network, plus a centered frosted-glass **Wi-Fi Password** overlay with a scannable pure-Rust ISO/IEC 18004 QR code (`WIFI:` payload), `GetSecrets`, Copy, and Close replacing `kitty --hold nmcli`.
  - Fixed bar flyouts closing unexpectedly on tooltip hover or pointer motion under Hyprland (`follow_mouse = 1`).
  - Multi-interface Wi-Fi switcher persisted in `[network] default_wifi_interface`, recent-connection priority sorting (`connection.timestamp`), and wireless monitor-mode capability detection (`iw` + sysfs) with privileged toggling via `neodesk-helper wifi-monitor <iface> on|off`.
- Settings GUI expansion and flyout decluttering:
  - Added **Bar** (`neodesk settings bar`) and **Screenshots** (`neodesk settings screenshots`) Settings pages covering `[bar]` and `[screenshots]` configuration keys in the GUI.
  - Expanded **Network** Settings with Default Wi-Fi interface selection (`[network] default_wifi_interface`), monitor-mode toggles for capable wireless adapters (via `neodesk-helper`), and **Copy saved Wi-Fi password** (`GetSecrets`).
  - Moved redundant management menus (inline Clock time/zone settings, Bluetooth/Wi-Fi on/off rows and forget menus) out of the bar flyouts into NeoDesk Settings, leaving flyouts focused on quick controls with a one-click Settings gear.
- Project foundation: validated TOML config with documented defaults (`neodesk config check|show|path`), XDG paths,
  a private Unix-socket request protocol, the resident `neodesk warm` host (`neodesk ping`), quality gates, CI and an
  Arch package skeleton.
- Theme engine with five dark-glass themes (Rose Gold, Slate, Powder Blue, Forest Green, Sand) applied to Waybar,
  GTK 3 apps, folder icons, Hyprland borders, mako, kitty, hyprlock, hyprtoolkit apps and SDDM (`neodesk theme`),
  with one-time backups and byte-identical `neodesk theme restore`.
- Live file index (`neodesk indexer`, `neodesk-indexer.service`): names of files and folders in the indexed
  folders, kept current within a second through inotify, rebuilt automatically if missing or corrupt; configurable
  indexed and excluded folders.
- Launcher (`neodesk launcher`): apps, folders, files, websites from Chromium-family browsers, typed web
  addresses, a calculator, web search and live suggestions (only sent when enabled).
- Arc Burst dock (`neodesk dock`): a Siri-style orb that wakes as the pointer approaches and bursts the pinned
  apps onto an arc; All applications (`neodesk apps`) with search, sort, category filters, favourites, pinning
  and uninstalling.
- Settings (`neodesk settings`): Appearance, Dock, Wallpaper, Search & privacy and About, each with Basic and
  Advanced settings; NeoDesk now draws the wallpaper itself (per monitor, slideshow, lock and login images).
- Settings: Network (Wi-Fi with in-place passwords, wired, VPN connect and import, hidden networks, fixed
  addresses, DNS, metered, hardware-address privacy, proxy, sign-in pages) and Bluetooth (pairing with code
  confirmation, connect, forget, battery, trust, visibility, name). The warm host answers NetworkManager's password
  requests and BlueZ pairing requests in a NeoDesk prompt; saved passwords go to the login keyring.
- Settings: Sound (devices, volume, mute, input meter, per-app volume, balance, profiles, device priority, alert
  sounds), Display (resolution, scale, refresh, drag-to-place arrangement, rotation, mirroring, VRR, brightness,
  night light; monitor changes are undone after 15 s unless kept), Power (battery and health, power mode, keep
  awake, idle timers, lid and power-button actions, low-battery action, charge limit where supported), Lock &
  login (lock after idle, lock on sleep, fingerprints, login screen theme and images, wrong-password lockout) and
  Notifications (do not disturb, position, per-app mute, timeout, history).
- Settings: Keyboard & touchpad (layouts and the switch key, key repeat, Caps Lock and Compose, keyboard
  backlight, natural scrolling, tap to click, pointer speed and acceleration, disable while typing, the three-finger
  workspace swipe, and a shortcut editor that overrides shortcuts in `hyprland.lua` without editing it, with Reset)
  and Date & time (time zone, automatic or manual time, time servers, 12/24-hour clock, date format and first day
  of the week).
- Settings: Installed apps (search, sort, filter; Uninstall with a second press and the administrator prompt;
  Modify name, icon, command, working folder, environment, terminal, categories, keywords, hide from menus and
  launch at login through a per-user override that never edits the app's own entry, with Reset to original) and
  Default apps (one row per role with Reset, every file type searchable, Reset all), written to `mimeapps.list` the
  standard way; the terminal role uses `xdg-terminals.list`, which the dock's terminal pin now follows.
- `neodesk migrate [--rollback]`: replaces the prototypes' password agent, captive-portal helper, file index and
  launcher with NeoDesk's and carries the swaybg wallpaper over, keeping every changed file as `.before-neodesk`;
  Waybar and its flyouts are left untouched; rollback undoes exactly the lines it changed (later changes stay).
- A release workflow (a tag, pyproject and CHANGELOG heading check, gates, sdist and wheel, a CycloneDX SBOM of the
  locked runtime dependencies, checksums, an AUR-ready PKGBUILD, build-provenance and SBOM attestations, a draft
  release) and `docs/install.md`.
- `neodesk-helper`, a polkit-authorised root helper limited to theming the login screen, removing packages, the
  lid and power-key actions, the low-battery action, the battery charge limit, the wrong-password lockout and the time servers.
- A desktop entry for Settings, so it can be found in app launchers.
- The dock follows apps being installed and removed (a removed app's tile goes once the dock closes).
- The bar (`neodesk bar`, `neodesk-bar.service`, `[bar]` in the config; off until enabled): Waybar recreated, with
  the same items, text and look (text drawn as GTK 3 drew it), a StatusNotifierItem tray with DBusMenu menus that
  takes over as tray host when Waybar quits, and workspace hover thumbnails (captured off the main loop).
- The bar's tray menus look and behave as Waybar's GTK 3 menus did in the RoseGold theme (pixel-compared with
  Waybar's): they open at the pointer, show item icons, check and radio marks, shortcuts and submenus beside their
  item, and work from the keyboard.
- Flyouts built into the bar, recreated from the desktop-menus originals: the clock (calendar and time & date
  settings through systemd-timedated), sound (WirePlumber), battery and power
  (UPower, power profiles, keep awake), Bluetooth (a BlueZ cache kept current by its signals, pairing agent) and
  Wi-Fi & VPN (NetworkManager). A second click on an item closes its flyout; a click on another item swaps them.
- The bar follows its settings: changes to `[bar]` apply at once, and `enabled = false` ends it.
- The bar, its flyouts, tray menus and tooltips follow the desktop theme, at once when it changes.
- Dock magnification as on the macOS dock: Settings > Dock > Magnification has a "Magnify on hover" switch (on by
  default) and its size (`[dock] magnify`, `magnification`, now 1.5 by default).
- The bar's five flyouts are pixel-compared against desktop-menus' own pictures of the same data (14 states, the
  whole output).
- The bar's item tooltips, as Waybar showed them (pixel-compared with Waybar's): the network item's text, the
  default output's name on the volume item, and the battery's "Empty in 2 h 25 min" / "Full in 1 h 7 min" estimate
  or its state; none on the clock or Bluetooth. They have GTK 3's look, wrapping, hover and browse timing and
  placement, shared with the workspace thumbnails.
- `neodesk migrate --bar [--rollback]`: NeoDesk's bar takes over from Waybar with Waybar's settings (desktop-menus'
  flyout scripts give way to the built-in flyouts), and Waybar comes back on rollback.
- Dock arc spacing and magnification (`[dock] arc_spacing`, `magnification`; Settings > Dock > Advanced): spacing
  widens or tightens the gaps between the tiles (the arc never grows past its full width; tiles shrink instead),
  and magnification grows the tile under the pointer, and its neighbours less, while the dock is open, as on the
  macOS dock (not with reduced animations). Both default to 1, the dock's look until now. Grown tiles keep their
  centres, are drawn over their neighbours and take clicks on all of their area, and icons are rendered for the
  grown size so they stay sharp.
- The power menu (`neodesk power-menu`), recreated from the fuzzel menu and drawn pixel for pixel as fuzzel drew it
  (Lock, Sleep, Restart, Shut down, Log out, Cancel; type to filter); choices go to logind with interactive
  authorisation, Log out ends the Hyprland session, a second press closes it.
- The window switcher (`neodesk switcher`, `--view grid|list|gallery`, `--preview SECONDS`, `--print`), recreated
  from desktop-menus' (pixel-identical in every view): every open window most recent first with thumbnails captured
  off the main loop, type to filter, keys, pointer and Ctrl+1/2/3; the chosen window is focused through Hyprland.
- The key OSD (`neodesk osd ACTION`), recreated from desktop-osd (pixel-identical cards): screen and keyboard
  brightness through logind, volume and mute through WirePlumber, media keys through MPRIS; the keys still work,
  without a card, when the warm host is not running.
- The image viewer (`neodesk view`, `org.neodesk.ImageViewer.desktop`), recreated from the prototype
  (pixel-identical): the folder's pictures in natural order, zoom, fit, rotation, full screen, Edit in GIMP and Show
  in Files, decoded off the main loop; a second `neodesk view` opens its files in the running viewer.
- `neodesk migrate --desktop [--rollback]`: the power, top-row and Mission Control keys move to NeoDesk's commands,
  NeoDesk's viewer becomes the image default, desktop-osd and desktop-menus stop and are archived with the
  prototypes' scripts and the old viewer entry (the switcher keeps its last view); it waits for the bar switch, and
  the bar's rollback waits for it.

- Screenshots and screen recording, macOS-style (`neodesk screenshot screen|selection|toolbar|window|stop`; NeoDesk
  binds Alt+Shift+Super+3, 4, 5 and Print Screen itself): the screen freezes at the key; capture the whole screen,
  the focused window, a window picked with Space, a rectangle adjusted before it is taken or a freehand outline
  (transparent outside), pixel-exact at every scale and across monitors; a window is captured alone even where
  something overlaps it (Hyprland), and "All screens" saves one picture per screen; saved to `~/Pictures/Screenshots`
  and copied to the clipboard; a floating thumbnail opens the picture on click, drops the file into an app on drag and
  deletes it on a swipe; record the screen, a window or a portion with no sound, the system's, the microphone or both
  (`[screenshots] sound`), stopped from the bar's indicator or the toolbar key.

- File Explorer (`neodesk explorer`, `neodesk-explorer.service`; not the default yet): tabs, address bar with drive
  letters, sidebar, Home, Details and Grid, search through the file index and a live walk, copy, move, rename and delete
  with progress, cancel, conflicts and undo, the shared Recycle Bin, Properties, "Show in folder", dark and light. A
  missing location is told. `neodesk migrate --explorer` puts it in Thunar's place and `--rollback` puts everything
  back; Thunar stays installed.
- File Explorer's Settings (Ctrl+, or the sidebar's Settings): General, Appearance, Layout, Files & folders and
  Advanced, as Files has them, with a search; each setting is kept in `[explorer]` (docs/config.md) and taken at once,
  also when the file is changed elsewhere. Its text is Selawik (shipped, OFL); the backdrop can be None, Acrylic, Thin
  Acrylic, Mica or Mica Alt; "Use system setting" follows the desktop's colour scheme; the accent follows NeoDesk's
  theme at once. A window opened with nothing given continues where the last one was left (or opens Home, or chosen
  pages); a folder opened from elsewhere becomes a tab of the open window.
- File Explorer's Properties as Files has them: a window with its page list, Save and Cancel; the name changed by
  Save; Read-only and Hidden shown indeterminate for a mixed selection and written only when changed; Hidden is the
  real attribute on FAT, exFAT and NTFS drives (elsewhere the folder's `.hidden`). A drive's page has its ring of the
  space used, its label (set through udisks2), "Cleanup your drive contents" (Windows' Disk Cleanup for that drive:
  its Recycle Bin, thumbnails, week-old temporary files, the cache) and "Format drive" (Windows' Format dialog through
  udisks2, asking first and never for the drive the system runs from). A drive on the system's own physical disk (a
  Mac's macOS partition) is shown and never formatted nor relabelled.
- File Explorer's Details columns as Files has them: the header's right-click menu shows or hides each column, "Size
  all columns to fit" and "Set as default"; a divider is dragged within 50 to 800 px (Name to 1000, paths to 500) and a
  double click on it fits the column by Files' rule; a header is dragged to another place; each folder keeps its own
  columns (or every folder shares the defaults). New `[explorer]` keys keep the defaults (docs/config.md).
- File Explorer's sidebar shows itself as Files does: Ctrl+B, or a double click on its divider, makes it compact (only
  Home's and the sections' icons; a section's icon opens a flyout of its items) and expanded again, and so does its
  divider dragged below or past 200 px; the choice is kept (`[explorer] sidebar_expanded`). In a window narrower than
  641 px the toolbar's button slides it in over the content, 300 px wide, until the button or a press beside it
  closes it (Ctrl+B and Escape no longer hide it).
- File Explorer's Home cards have their widget's own menu, as Files has it: Copy and Properties as icons on top; a
  Quick access card opens in a new tab or window, unpins and opens in Terminal; a drive also pins or unpins, ejects
  when removable, and offers Cleanup and Format (never for the system drive or a drive on the system's disk); a
  Favorite has the same icons over Open file location and Remove from Favorites. Copy puts the card's folder or file
  on the clipboard to paste.
- File Explorer's status center as Files has it: each card has its state icon (the operation's, a tick, a cross), a
  header with its percent, a progress bar or (with the card's chevron) the speed graph with the speed and the item's
  name, and "More options..." with Cancel ("Canceling - …"); a finished card has its own Clear, "Clear completed" is
  enabled only with something listed, and an empty status center says "No ongoing file operations". The toolbar's
  ring has its track and badge: a count while jobs run, a green tick once all succeeded, a red cross once one failed or
  was cancelled, until the status center is opened. A failure is told in a dialog. New `[explorer]
  status_center_visibility` (Appearance, "Show status center button": Always or During file operations).

- The dock shows the open apps: pinned apps keep their tiles, every other app with a window gets one at the arc's
  ends while it is open, and every open app carries a running badge. A window a taskbar or an X11 app asks to have
  minimised hides into the dock, as File Explorer's own minimise does; clicking its tile brings it back onto the
  workspace shown and focuses it, and clicking an open app's tile focuses its most recently used window.
- Super+M minimises the focused window into the dock, for the apps that cannot ask for it themselves (Hyprland does
  not offer Wayland apps a minimise of their own); it works on a fullscreen window and on a workspace's last window,
  and not while the session is locked.
- The dock's tile size is a setting (`[dock] tile_size`, 40 to 72, default 56; Settings > Dock > Advanced > Tile
  size): the whole tile scales, its glass, corners, rim, icon, running badge and glow together, and the running
  dock follows at once, as it does the magnification.

### Changed
- CI runs on GitHub as parallel jobs within its time limit: the static gates, the native code, the tests in six
  shards of whole files balanced by measured time (`just test-shard K/N`), the coverage floor over every shard's data
  together (`just coverage-report`), the red drills in 24 shards (`just test-red-shard K/N`) and the package check. Its container now has everything the tests
  use (gvfs, Hyprland, wl-clipboard, wf-recorder, ffmpeg, Papirus, FUSE, the Windows 11 icon theme built from
  `packaging/win11-icons`), a skipped test fails the test run (`--forbid-skips`), and `just ci-local` runs every
  container job, or one, locally.
- The window switcher leaves minimised windows out (choosing one used to open the hidden workspace they wait on).
- A minimised File Explorer window comes back onto the workspace shown, not the one it was minimised from.
- File Explorer's thumbnailers run in bubblewrap under gnome-desktop's seccomp filter too: the system calls a
  thumbnailer never needs (new namespaces and mounts, `ptrace`, the kernel's keyring and log, typing into a terminal,
  sockets but local, IP and netlink ones) are refused, and a call through another ABI kills it. The package now
  depends on libseccomp, and suggests bubblewrap (without it no thumbnail is made).
- Screenshots on Intel GPUs (i915): the GPU's clock is raised for the copy, without privilege; on the real screen the
  copy's median fell from 24.1 to 20.6 ms (the time from request to screen changed within the noise).
- Settings runs inside the native desktop process; the Python helper is gone. Opening and switching pages are about
  four times faster.
- The desktop process uses less memory (pictures are kept once, on the GPU; freed memory goes back) and answers keys
  in the first second after start two to three times faster.
- The dock's orb draws nothing while its screen is off, the session is locked or a fullscreen window covers it.
- Over a light wallpaper: the power menu is frosted like the other glass; the agent prompt dims the whole screen; All
  applications shows four whole rows; the launcher keeps clear of the dock's orb. `[appearance] glass_blur` starts at
  10: lower values are read as 10 with a warning, and `neodesk config check` reports them.
- Keep awake is one setting across the bar's power flyout and Settings' Power page, and outlives a restart.
- The bar is native (`neodesk-bar`), identical to the Python bar, with less CPU and memory and no polling. One click on
  another bar item switches to its flyout. Bluetooth, the network, the volume and the battery are macOS-style icons in
  the theme's colours, with the battery and volume percentages beside them.
- `neodesk warm` runs the native desktop process (`neodesk-shell`): All applications grows out of the dock and gathers
  back into it.
- NeoDesk is becoming fully native (Rust). The `neodesk` command every key runs is native: a key reaches NeoDesk in
  about a millisecond (it took 158 ms). The file index is native (`neodesk-indexer`): about 3× faster to build,
  about 5× less memory (8 MB at 200 000 entries), no wake-ups at idle, and the same index file.

- Accent text colours are slightly lighter than the design canvas so text keeps WCAG AA contrast on glass over a
  white wallpaper.
- The orb is drawn on the GPU (adds the `libglvnd` dependency) and does not redraw while idle; the dock closes at
  once when All applications opens, and the card flip keeps the glass.

### Changed
- Retired the duplicate Python implementations of already-ported native Rust components (`bar`, `indexer`, `dock`,
  `all_apps`, `launcher`, `power_menu`, `wallpaper`, `settings`, `warm`, `surfaces`, `osd` cards, `switcher` window,
  and Python-only UI/compositor helpers), along with their Python-only tests, conformance generators, and red drills.
  Python now retains only the components not yet ported (`viewer`, `helper`, `migrate`, `theme`, `cli`, and the
  no-host `osd` fallback), with all bar/shell/indexer integration and UI suites running natively.
- Added Cargo dependency scanning to `.github/dependabot.yml` and `just security-audit` (`osv-scanner` on both
  `uv.lock` and `Cargo.lock` with documented `osv-scanner.toml` ignores for informational unmaintained `zbus` companion
  notices).
- Updated 15 drifted Rust/Explorer red drills in `tests/red/drills.py` to match the current module layout and Round 6
  Files sidebar behaviour.

### Fixed
- Bar Wi-Fi flyout: rescanning networks no longer leaves a stuck, unresponsive menu on screen when another bar item is
  opened during the 5-second scan or when a follow-up menu is opened after a rescan. Dropped flyouts now also destroy
  any remaining popup and click-catcher windows, and superseded rescans cancel their pending reopen.
- The desktop process and the bar no longer leak a connection (five open files) every two seconds while PipeWire is
  missing; with a low open-files limit the desktop process ran out and crashed.
- File Explorer: the system drive is C: even when the root filesystem has no UUID (an overlay, NFS or ZFS root, a
  live system); it was "Local Disk" without a letter, and `C:\` led nowhere.
- File Explorer: an item's Hidden attribute goes with it, as Windows keeps it with the file. A rename (F2 or
  Properties, even with Hidden ticked in the same Save), a move, a copy and a restore from the Recycle Bin keep the
  item hidden; a delete leaves no stale entry in the folder's `.hidden`. Where the destination drive keeps the real
  attribute (FAT, exFAT, NTFS) it is set there.
- File Explorer: no part of the GTK theme shows on its sliders, switches, check boxes, entries, scroll bars, level
  bars, progress bars and drop-downs (the Size slider had the theme's blue border around its filled track).
- File Explorer: the selection rectangle selects while it is drawn, Ctrl turning the earlier selection over and
  Shift adding to it, and scrolls the list at its top and bottom edges, as Files' does (it selected only when the
  button was let go).
- File Explorer: a folder in the list shows its new Date modified once File Explorer has pasted, dropped, moved,
  deleted, renamed or made something inside it (it kept its old date).
- File Explorer: the toolbar's New menu opens left-aligned under its button, as Files places it (it was
  centred).
- File Explorer: the command bar's "See more" comes out from under the bar, its whole height in 250 ms, as WinUI's
  CommandBar moves it; the Layout flyout and the status center come down 50 pixels as they fade in (the timings of
  Windows' pop-up animation as WinJS has them: Windows' own theme data could not be read). They opened at once.
- File Explorer: a submenu opens where WinUI puts it: beside its item and 4 pixels over it, its top level with the
  item's, on the left when there is no room on the right, and with its bottom level with the item's (coming up) when
  there is no room below (GTK centred it on its item).
- File Explorer: a right-click on the sidebar's space opens its menu, a toggle for each section (Pinned, Favorites,
  Drives), as Files' SidebarContextMenu does: the way back from "Hide section" and from an empty sidebar, whose
  message points there (it opened nothing).
- File Explorer: the breadcrumbs' "See more" and the navigation buttons' "See more" come down as menus, as Files'
  MenuFlyouts do (they opened at once); the navigation buttons' opens left-aligned under its button, Forward and Up
  with their icons, and the command bar's "See more" ends at its button's right edge, as WinUI's CommandBar aligns its
  overflow (they were centred).
- File Explorer: Downloads, Pictures and the other folders of a home without `user-dirs.dirs` have their own icons;
  a column's sort caret is at its header's end; a status ring waiting at 0 % draws no dot; Mica on a second monitor
  shows that monitor's part of the wallpaper.
- File Explorer's timings are within their budgets again (AC-FILES-1-1, 1-2, 1-5). The open tabs are kept for a
  crash and the next start on a thread of their own: each keep synced the session file to the disk on the window's
  thread (about 20 ms), three times before Super+E's window was drawn and once before a folder's or a search's first
  items were. A folder's first items are read while the window follows the move, so they are in its first frame; only
  the rows that fit are made for it (Details counted them at the smallest row's height). Files' and folders' large
  drawings are drawn once into pixels at each size shown, as Windows draws its large icons: GTK drew each icon's two
  shadow blurs off screen in every frame (about 10 ms of each frame); a folder's and a file's are drawn ahead once a
  window is up (a labelled workaround: GTK makes the programs for the blurs only when it first draws one), and GTK keeps
  its GL programs for an hour (it dropped them after 15 s, so a window or folder opened later made them again).
  A window opened while the newest tabs are still on their way to the disk opens those, not the file's older ones.
- File Explorer's Grid timing test opened its folder in Details (Ctrl+Shift+4 on Home changes no folder's layout);
  it opens it in Grid now and checks that it is shown in Grid.
- File Explorer: a 10 000-item folder's first screen in Details is drawn in about 40 ms (39 to 62 ms over ten runs;
  it was 72 to 96 ms, budget 100). Details' dimmed columns take their opacity in the text's colour, so GTK no longer
  draws each of their cells offscreen; the items' focus ring is drawn ahead with the folder pictures, so a folder's
  first frame makes no GL program; and the listing's worker waits for the first screen to be drawn before reading
  the rest, instead of taking a core from it. The timing test asks for the accessibility tree only once the listing is
  measured (it polled it inside the timed interval); the program's own figure and the budgets are unchanged.
- The desktop no longer stops when a monitor changes as it starts.
- Settings' idle timer turned a lit screen off on waking (Hyprland reads `dpms("on")` as a toggle).
- A surface opened more than 15 s after the last no longer compiles GTK's programs in its first frame.
- Settings' Keep awake showed "off" while the bar kept the computer awake; Display's Brightness showed under external
  screens; checked checkboxes and radios were GTK's blue instead of the theme's accent.
- Settings: a control that once failed to read ignored later changes; an unknown page opened Settings; an unwritable
  config failed silently; long options widened the window; the microphone meter outlived the desktop; typing could
  change a field on a hidden page; Sound failed when PipeWire was unreadable.
- A click inside a bar flyout no longer closes it; moving off a tray submenu no longer crashes the bar; `neodesk bar`
  reports an invalid config instead of a traceback.
- The calculator no longer hangs on huge powers; the awake orb draws every frame at 60 Hz; Esc closes All
  applications while its search has the keyboard; a monitor without a name no longer gets a stray wallpaper window;
  the launcher no longer closes itself when reopened at once; with reduced motion, turning All applications' card
  gives the keyboard to the side you see.
- Theme apply: a template you edited with a mistake, or a config file that is not UTF-8, now fails only that program
  instead of stopping the whole apply; a failed first adoption is undone so the next apply tries again; the login
  screen waits for the administrator password instead of failing after 10 s; a corrupt theme state file is
  reported instead of crashing. A themed file that is a symlink keeps its link, and every rewritten file keeps its
  mode (they became private, 0600, before).
- Hyprland settings: a state file of the wrong shape starts empty instead of crashing Settings; unexpected monitor
  data from Hyprland is reported instead of crashing.
- A file whose name is not valid UTF-8 no longer stops the file index (it stayed "building").
- Files changed while the index was being built, or just after, are no longer missed until the next rescan.
- A build-output marker created directly in an indexed folder no longer empties the index, and the marker file
  itself is no longer listed.
- `neodesk indexer rebuild` reports a refused rebuild (an invalid config) as a message instead of a traceback.

- A migration rollback restored whole files, which would have undone every change made to them since (Settings'
  own lines, edits by hand) and overwritten files already put back by hand. It now undoes only the migration's own
  lines, accepts files put back unchanged, and refuses, changing nothing, when it cannot tell what to undo.

- Settings left `pactl` watchers running after it closed.
- The dock's monitor setting was saved but never applied; the dock now shows on the chosen output (and follows
  monitors being plugged in).
- The package did not depend on `libwireplumber` and `grim`, which the bar needs.
- The bar's battery item read only the first battery's `capacity` and `status` files; it now reads the batteries
  as Waybar did (charge over full charge, every battery added up, a charging battery at 100 % shown as full, an
  unknown state taken from the charger), so it says what Waybar said in every state.
- The workspace thumbnail sat 1 px further inside its frame than in Waybar's tooltip.
- The bar's volume item showed the default output even while sound went to another one; as Waybar did, it now shows
  the default while it plays and otherwise the output that does. The Bluetooth item named the first connected device
  by name; as Waybar did, it now names the one that connected last.
- The flyouts' volume sliders, search field and rows had no accessible names (a screen reader said only "slider").
- All applications rebuilt every tile and started another package query each time it opened, which held the warm
  host up to seconds under load; it now reuses its tiles, reads the app list again only when apps are installed or
  removed (an app installed while it shows appears at once), and reads the packages once per app list.
- A click outside the open dock or a bar flyout did nothing on Hyprland: their click-catchers were fully
  transparent, and Hyprland does not map such a surface. They close on a click elsewhere now.
- The dock had no browser tile when the default browser is a hidden alias (Chrome's com.google.Chrome.desktop).
- A config file edited by hand reached the bar at once but the resident host (dock, launcher, wallpaper, theme)
  only after a restart; it follows the file now. A theme chosen in Settings recoloured NeoDesk's stylesheet but not
  the orb or the recreated surfaces.
- The image viewer enlarged pictures smaller than the window past their actual size while its zoom said 100 %, and a
  long error message (an unreadable file) widened the window past the screen.
- Default apps: resetting a default removed the type's other associations, setting one added an association, and
  every change dropped `mimeapps.list`'s comments; only the chosen `[Default Applications]` lines change now.
- Rebuild the index (Settings > Search & privacy) ignored folders left out since the indexer started, and a refused
  rebuild crashed the page.
- Appearance and Keyboard & touchpad accepted values their settings do not allow (an unknown theme or cursor, a blank
  font, out-of-range sizes, repeat and pointer values); refusals from system services showed D-Bus's own prefixes.
- After any dock setting changed (or the pins were rebuilt) while the orb was resting with animations on, the orb
  was drawn in the dock surface's corner instead of the bottom centre until the pointer came near.
