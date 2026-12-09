# Architecture

NeoDesk is engineered as a **pure native Rust + GTK 4.24 + Wayland** desktop environment. Instead of wrapping webviews, Electron, or scripting runtimes, every panel, daemon, app, and privileged helper compiles to a stripped, thin-LTO native binary (`[profile.release] lto = "thin"`, `panic = "abort"`).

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

## Workspace Crates (29 Crates · 20 Packaged Binaries)

| Crate | Kind | Responsibility |
|---|---|---|
| `neodesk` | Binary | Thin CLI dispatcher (`neodesk <command>`) + socket client + latency stats |
| `neodesk-comp` | Binary | Standalone pure-Rust Smithay Wayland compositor (`DRM/KMS`, nested, headless, `XWayland`, atomic `ext-session-lock-v1`, `NeoDesk Game Mode`, `~40 µs` IPC) |
| `neodesk-shell` | Binary | Resident desktop host (`neodesk-warm.service`): Dock, All Apps, Launcher, Switcher, Overview, Snap Zones, Settings (22 pages), Task Manager (7 tabs incl. Health & Security), OSK & Emoji, Clipboard, Colour Picker, Screenshots, Power Menu, Key OSD, Wallpaper, Polkit Agent, Notification Daemon, Idle & Night Light |
| `neodesk-bar` | Binary | Resident Top Bar (`neodesk-bar.service`): compositor workspaces + hover thumbnails, macOS-style vector icons, event-driven `inotify` mic/camera privacy dots, `StatusNotifierItem` tray, strictly manual Slide-Out App Menu Bar Tray (`com.canonical.AppMenu.Registrar` PID matching + `org.neodesk.Bar.MenuBar`), and 6 uniform 420 px Control Center flyouts |
| `neodesk-explorer` | Binary | Resident File Explorer (`neodesk-explorer.service`): Dual-pane tabs, Home widgets, Quick Look, bubblewrap+seccomp thumbnailer, `FileManager1`, and XDG `FileChooser` portal |
| `neodesk-explorer-core` | Library | Platform-neutral File Explorer core: ICU4X collation, sorting, filtering, zip-slip-safe archives, trash & copy semantics |
| `neodesk-compat` / `neodesk-compat-core` | Binary + Library | Seamless zero-VM App Installer, Automatic App Recipe Engine (Ableton, DaVinci, Affinity, Office, QuickBooks, Adobe, PC games), active-theme palette sync, Steam/Heroic unified Game Library |
| `neodesk-installer` | Binary | Centered Settings-style Sand frosted-glass bare-metal NeoDesk OS installer (Storage → Optional Software dropdowns → Multi-User & Guest → Showcase Slideshow, CNSA 2.0 LUKS2 + 256-bit Recovery Keys) |
| `neodesk-core` | Library | Strict `config.toml` parser/writer, 5 glass themes & surface renderers, `neodesk-comp` & Hyprland IPC, global shortcuts, responsive layout breakpoints, XDG paths, desktop entry scanner, launcher/switcher ranking |
| `neodesk-services` | Library | Shared compositor (`NeoDeskClient` + `Hyprland` + `Outputs` + `Sight`) and D-Bus system service clients: NetworkManager, BlueZ, PipeWire/WirePlumber, UPower, logind, timedated, CUPS, UDisks2, Polkit, Notifications, Idle, Night Light, Calendar/CalDAV/OAuth2 |
| `neodesk-indexer` | Binary | Live `inotify` watcher + SQLite FTS5 search daemon over `0600` Unix socket |
| `neodesk-lock` | Binary | Isolated `ext-session-lock-v1` Wayland lock screen with PAM & Touch ID (`fprintd`) |
| `neodesk-greeter` | Binary | Native Wayland `greetd` login screen |
| `neodesk-helper` | Binary | Polkit-gated privileged helper (`/usr/lib/neodesk/neodesk-helper`, including `sched-mode` for `scx_lavd` gaming scheduling) |
| `neodesk-view` | Binary | Off-main-thread native Image & PDF Viewer (`neodesk view`) |
| `neodesk-player` | Binary | Native Video & Audio Media Player (`neodesk play`) |
| `neodesk-camera` | Binary | Native Camera & Photo Booth (`neodesk camera`) |
| `neodesk-edit` | Binary | Tabbed Text & Code Editor (`neodesk edit`) publishing native `com.canonical.dbusmenu` (`File`, `Edit`, `View`) |
| `neodesk-terminal` | Binary | Frosted-glass native Wayland Terminal (`neodesk terminal`) |
| `neodesk-notes` | Binary | Native Notes app (`neodesk notes`, `0600` SQLite) |
| `neodesk-calculator` | Binary | Native Fluent glass Calculator (`neodesk calculator`) |
| `neodesk-store` | Binary | Native Arch App Store (`neodesk store`) |
| `neodesk-setup` | Binary | Native First-Run Setup Wizard (`neodesk setup`) with mandatory component verification |
| `wp` / `wp-sys` | Libraries | Safe Rust bindings to system `libwireplumber` |
| `neodesk-pam` | Library | Minimal audited FFI wrapper for Linux PAM |
| `gtk4-session-lock` | Library | Minimal audited FFI wrapper for `ext-session-lock-v1` |
| `neodesk-test-glass` | Library | High-speed pixel-level frosted-glass verification library |

---

## Core Architectural Principles

1. **Zero Blanket `unsafe`:** Workspace lint sets `unsafe_code = "deny"`, `clippy::pedantic`, and bans `unwrap`/`expect`/`panic`/`todo`/`dbg!` in production code. Only minimal audited FFI crates (`wp-sys`, `neodesk-pam`, `gtk4-session-lock`) wrap C ABI boundaries.
2. **Strict Boundary Separation:** UI pages talk only to backend services; only compositor modules know Hyprland; theme renderers are pure functions; only `theme::apply` writes external config files.
3. **Warm-Hosted Instant UX:** Heavy GTK + theme + icon caches stay resident in `neodesk-shell`, `neodesk-bar`, `neodesk-explorer`, and `neodesk-indexer` so pressing a hotkey maps the overlay within tens of milliseconds.
4. **Private Local IPC:** Resident daemons listen exclusively on `0600` Unix domain sockets inside `$XDG_RUNTIME_DIR/` (`neodesk-warm.sock`, `neodesk-indexer.sock`, `neodesk-explorer.sock`).
