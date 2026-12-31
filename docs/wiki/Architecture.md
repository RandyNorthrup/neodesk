# Architecture

NeoDesk is engineered as a **pure native Rust + GTK 4.24 + Wayland** desktop environment. Instead of wrapping webviews, Electron, or scripting runtimes, every panel, daemon, app, and privileged helper compiles to a stripped, fat-LTO native binary (`[profile.release] lto = "fat"`, `panic = "abort"`).

---

## System Topology

```mermaid
flowchart LR
    CLI["neodesk CLI"] -->|"0600 Unix Socket"| SHELL["neodesk-shell (neodesk-warm.service)"]
    CLI -->|"0600 Unix Socket"| IDX["neodesk-indexer (SQLite FTS5 + inotify)"]
    CLI -->|"0600 Unix Socket"| EXP["neodesk-explorer (File Explorer + XDG Portal)"]
    SHELL <-->|"neodesk-comp IPC (or Hyprland fallback)"| COMP["neodesk-comp / Hyprland Compositor"]
    BAR["neodesk-bar (Top Bar + 6 Flyouts + Slide-Out Menu Bar)"] <-->|"neodesk-comp IPC + D-Bus"| COMP
    SHELL <-->|"Polkit D-Bus"| HELPER["neodesk-helper (Privileged System Writes & scx_lavd)"]
    LOCK["neodesk-lock (ext-session-lock-v1)"] -->|"PAM + fprintd"| OS["Linux / systemd-logind"]
    GREET["neodesk-greeter (greetd)"] -->|"greetd IPC"| OS
    SHELL -->|"libwireplumber / zbus"| DBUS["PipeWire · NetworkManager · BlueZ · UPower · UDisks2 · CUPS"]
```

---

## Workspace Crates (31 Crates · 21 Packaged Binaries)

| Crate | Kind | Responsibility |
|---|---|---|
| `neodesk` | Binary | Thin CLI dispatcher (`neodesk <command>`), privacy-sanitized diagnostics dumper (`neodesk diag`), socket client & latency stats |
| `neodesk-comp` | Binary | Standalone pure-Rust Smithay Wayland compositor (`DRM/KMS`, nested, headless, `--greeter --quiet`, `XWayland`, multi-monitor `Super+1–9` workspace swapping/parking, live `ReloadConfig`, atomic `ext-session-lock-v1`, floating modal dialogs, `NeoDesk Game Mode`) |
| `neodesk-shell` | Binary | Resident desktop host (`neodesk-warm.service`): Dock, All Apps, Launcher, Switcher, Overview, Snap Zones, Settings (**24 pages** incl. Storage & Diagnostics, Gaming & Consoles, Online Accounts), Device Manager, Target Drive Share, Thunderbolt Cluster, Task Manager (7 tabs), OSK (5 layouts) & Emoji, Clipboard + Send-as-Typed-Text (`Super+Ctrl+V`), Colour Picker, Screenshots (with inline Annotate & Crop), Power Menu, Key OSD, Static & Live Wallpaper engine (with Game Mode pause), Per-Monitor Empty-Screen OLED Screensaver, Polkit Agent, Notification Daemon + resident **Reminders Due-Alert Scheduler**, Idle & Night Light |
| `neodesk-bar` | Binary | Resident Top Bar (`neodesk-bar.service`): all-monitor workspaces with `.active` / `.other-monitor` highlights, crisp HiDPI `Hyper`-filtered hover thumbnails, macOS-style vector icons, event-driven `inotify` mic/camera privacy dots, `StatusNotifierItem` tray with **inline horizontal sliding chevron drawer (`‹`/`›`) left of Bluetooth**, always-available **Slide-Out App/Game/ROM Menu Bar & customizable Smart Widget Strip** (`com.canonical.AppMenu.Registrar` + `org.neodesk.Bar.MenuBar` `SetPidMenu`), and 6 uniform 420 px Control Center flyouts (with interactive Calendar & Reminders) |
| `neodesk-explorer` | Binary | Resident File Explorer (`neodesk-explorer.service`): Dual-pane tabs, Home widgets, built-in OneDrive & iCloud Drive, 21 scalable Console ROM MIME SVG icons, Quick Look, bubblewrap+seccomp thumbnailer (incl. Windows `.exe` & Android `.apk` icon extractors), `FileManager1`, and XDG `FileChooser` portal |
| `neodesk-explorer-core` | Library | Platform-neutral File Explorer core: ICU4X collation, sorting, filtering, zip-slip-safe archives, trash & copy semantics |
| `neodesk-compat` / `neodesk-compat-core` | Binary + Library | 1-Click Native-Feel Windows App Engine (static PE32/PE32+/MSI/CLR/`VS_VERSION_INFO`/import/installer/anti-cheat inspection, **63 automatic app recipes**, in-place portable run, auto `.lnk` + PE icon discovery, automatic orphan launcher pruning), native `winget` & `choco` package managers, **Microsoft Store Win32 SHA-256 + CA-pinned MSIX FE3 engine**, invisible **Android + Google Play Store runtime** (`neodesk-android-sync.service`, GSF certification, native HIDL Bluetooth HAL), **43-System Native Console ROM Engine** (22 ready with zero extra firmware) + unified firmware vault, built-in **NeoDesk Games Hub**, and Top Bar Slide-Out menu bridge (`barmenu.rs`) |
| `neodesk-installer` | Binary | Centered Settings-style Sand frosted-glass bare-metal NeoDesk OS installer (Storage → **10** Optional Software categories / 157 official Arch packages incl. Pentest, Reverse Engineering & Console/Retro → Multi-User & Guest → Showcase Slideshow, silent zero-VT-flash boot with 5 themed Plymouth splashes, CNSA 2.0 LUKS2 + 256-bit Recovery Keys) |
| `neodesk-core` | Library | Strict `config.toml` parser/writer (incl. `[compositor]` & `[screensaver]`), 5 glass themes + 4K Arc Burst Eclipse wallpapers, `neodesk-comp` & Hyprland IPC, global shortcuts, responsive layout breakpoints, XDG paths, desktop entry scanner, launcher/switcher ranking |
| `neodesk-services` | Library | Shared compositor (`NeoDeskClient` + `Hyprland` + `Outputs` + `Sight` empty-monitor & fullscreen tracking) and D-Bus system service clients: NetworkManager, BlueZ, PipeWire/WirePlumber, UPower, logind, timedated, CUPS, UDisks2, Disks/lsblk/SMART, Polkit, Notifications, Idle, Night Light, Calendar/CalDAV/OAuth2 |
| `neodesk-indexer` | Binary | Live `inotify` watcher + SQLite FTS5 search daemon over `0600` Unix socket |
| `neodesk-lock` | Binary | Isolated `ext-session-lock-v1` Wayland lock screen (primary-display auth UI + secondary wallpaper backdrops) with PAM, optional PIN, & Touch ID (`fprintd`) |
| `neodesk-greeter` | Binary | Silent native Wayland `greetd` login screen (`neodesk-comp --greeter --quiet`) with primary-display auth UI and password / Touch ID / optional PIN support |
| `neodesk-helper` | Binary | Polkit-gated privileged helper (`/usr/lib/neodesk/neodesk-helper`): package installs/upgrades, `sched-mode` (`scx_lavd`), `plymouth-theme` boot/shutdown theme sync, stdin-only PIN hashing (`pin-set`/`pin-clear`), and read-only encrypted drive unlock/mount/user-creation for migration (`migrate-*`) |
| `neodesk-adblock` | Binary | Ad blocker (`/usr/lib/neodesk/neodesk-adblock`): a sandboxed system service without rights or network that answers the `systemd-resolved` hook before every lookup, and the weekly update of its block list |
| `neodesk-view` | Binary | Off-main-thread native Image & PDF Viewer (`neodesk view`) |
| `neodesk-player` | Binary | Native Video & Audio Media Player (`neodesk play`) |
| `neodesk-camera` | Binary | Native Camera (`neodesk camera`) |
| `neodesk-edit` | Binary | Tabbed Text & Code Editor (`neodesk edit`) publishing native `com.canonical.dbusmenu` (`File`, `Edit`, `View`) |
| `neodesk-terminal` | Binary | Frosted-glass native Wayland Terminal (`neodesk terminal`, 26 px slim strip, full VT/TUI emulation, live theme-synced Arc Burst Eclipse watermark) |
| `neodesk-notes` | Binary | Native Notes app (`neodesk notes`, `0600` SQLite) |
| `neodesk-calculator` | Binary | Native Fluent glass Calculator (`neodesk calculator`) |
| `neodesk-store` | Binary | Native App Store (`neodesk store [--category gaming]`) + standalone Windows 11 Fluent/Mica **Microsoft Store** app (`--msstore-app`, live Microsoft Account OAuth, SHA-256 Win32 + CA-pinned MSIX FE3) + built-in **Google Play Store** integration alongside Arch Repos, Flathub, Official Vendor Direct, and 11 1-Click PC Storefronts |
| `neodesk-setup` | Binary | 7-step First-Run Onboarding & Cross-OS Data Restore Wizard (`neodesk setup` / `--restore`): Windows, macOS, Time Machine & BitLocker/FileVault/LUKS encrypted drive unlock, multi-user restore/creation, browser/settings/app mapping |
| `wp` / `wp-sys` | Libraries | Safe Rust bindings to system `libwireplumber` |
| `neodesk-pam` | Library + `cdylib` | Minimal audited FFI wrapper for Linux PAM + `pam_neodesk_pin.so` (pure-Rust PBKDF2-HMAC-SHA256 optional Login & Lock PIN module + `systemd-creds` seamless login keyring auto-unlock on Touch ID & PIN logins) |
| `gtk4-session-lock` | Library | Minimal audited FFI wrapper for `ext-session-lock-v1` |
| `neodesk-test-glass` | Library | High-speed pixel-level frosted-glass verification library |
| `neodesk-test-program` | Library | Programs that the tests write and then run |

---

## Core Architectural Principles

1. **Zero Blanket `unsafe`:** Workspace lint sets `unsafe_code = "deny"`, `clippy::pedantic`, and bans `unwrap`/`expect`/`panic`/`todo`/`dbg!` in production code. Only minimal audited FFI crates (`wp-sys`, `neodesk-pam`, `gtk4-session-lock`) wrap C ABI boundaries.
2. **Strict Boundary Separation:** UI pages talk only to backend services; only compositor modules know Hyprland; theme renderers are pure functions; only `theme::apply` writes external config files.
3. **Warm-Hosted Instant UX:** Heavy GTK + theme + icon caches stay resident in `neodesk-shell`, `neodesk-bar`, `neodesk-explorer`, and `neodesk-indexer` so pressing a hotkey maps the overlay within tens of milliseconds.
4. **Private Local IPC:** Resident daemons listen exclusively on `0600` Unix domain sockets inside `$XDG_RUNTIME_DIR/` (`neodesk-warm.sock`, `neodesk-indexer.sock`, `neodesk-explorer.sock`).
