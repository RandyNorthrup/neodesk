# Architecture

NeoDesk is engineered as a **pure native Rust + GTK 4.24 + Wayland** desktop environment. Instead of wrapping webviews, Electron, or scripting runtimes, every panel, daemon, app, and privileged helper compiles to a stripped, thin-LTO native binary (`[profile.release] lto = "thin"`, `panic = "abort"`).

---

## System Topology

```mermaid
flowchart LR
    CLI["neodesk CLI"] -->|"0600 Unix Socket"| SHELL["neodesk-shell (neodesk-warm.service)"]
    CLI -->|"0600 Unix Socket"| IDX["neodesk-indexer (SQLite FTS5 + inotify)"]
    CLI -->|"0600 Unix Socket"| EXP["neodesk-explorer (File Explorer + XDG Portal)"]
    SHELL <-->|"Hyprland IPC + Generated Lua"| HYPR["Hyprland Compositor"]
    BAR["neodesk-bar (Top Bar + 6 Flyouts)"] <-->|"Hyprland IPC + D-Bus"| HYPR
    SHELL <-->|"Polkit D-Bus"| HELPER["neodesk-helper (Privileged System Writes)"]
    LOCK["neodesk-lock (ext-session-lock-v1)"] -->|"PAM + fprintd"| OS["Linux / systemd-logind"]
    GREET["neodesk-greeter (greetd)"] -->|"greetd IPC"| OS
    SHELL -->|"libwireplumber / zbus"| DBUS["PipeWire · NetworkManager · BlueZ · UPower · UDisks2 · CUPS"]
```

---

## Workspace Crates (21 Crates)

| Crate | Kind | Responsibility |
|---|---|---|
| `neodesk` | Binary | Thin CLI dispatcher (`neodesk <command>`) + socket client + latency stats |
| `neodesk-shell` | Binary | Resident desktop host (`neodesk-warm.service`): Dock, All Apps, Launcher, Switcher, Overview, Snap Zones, Settings (22 pages), Task Manager (6 tabs), OSK & Emoji, Clipboard, Colour Picker, Screenshots, Power Menu, Key OSD, Wallpaper, Polkit Agent, Notification Daemon, Idle & Night Light |
| `neodesk-bar` | Binary | Resident Top Bar (`neodesk-bar.service`): Hyprland workspaces + hover thumbnails, macOS-style vector icons, StatusNotifierItem tray, and 6 uniform 420 px Control Center flyouts |
| `neodesk-explorer` | Binary | Resident File Explorer (`neodesk-explorer.service`): Dual-pane tabs, Home widgets, Quick Look, bubblewrap+seccomp thumbnailer, `FileManager1`, and XDG `FileChooser` portal |
| `neodesk-explorer-core` | Library | Platform-neutral File Explorer core: ICU4X collation, sorting, filtering, zip-slip-safe archives, trash & copy semantics |
| `neodesk-core` | Library | Strict `config.toml` parser/writer, 5 glass themes & surface renderers, Hyprland IPC + Lua generator, XDG paths, desktop entry scanner, launcher/switcher ranking |
| `neodesk-services` | Library | Shared D-Bus & system service clients: NetworkManager, BlueZ, PipeWire/WirePlumber, UPower, logind, timedated, CUPS, UDisks2, Polkit, Notifications, Idle, Night Light, Calendar/CalDAV/OAuth2 |
| `neodesk-indexer` | Binary | Live `inotify` watcher + SQLite FTS5 search daemon over `0600` Unix socket |
| `neodesk-lock` | Binary | Isolated `ext-session-lock-v1` Wayland lock screen with PAM & Touch ID (`fprintd`) |
| `neodesk-greeter` | Binary | Native Wayland `greetd` login screen |
| `neodesk-helper` | Binary | Polkit-gated privileged helper (`/usr/lib/neodesk/neodesk-helper`) |
| `neodesk-view` | Binary | Off-main-thread native Image Viewer (`neodesk view`) |
| `neodesk-notes` | Binary | Native Notes app (`neodesk notes`) |
| `neodesk-calculator` | Binary | Native Fluent glass Calculator (`neodesk calculator`) |
| `neodesk-store` | Binary | Native Arch App Store (`neodesk store`) |
| `neodesk-setup` | Binary | Native First-Run Setup Wizard (`neodesk setup`) |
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
