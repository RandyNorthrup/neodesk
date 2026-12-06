<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/banner.png" alt="NeoDesk — Native Rust & GTK 4 Glass Desktop for Hyprland" width="100%">
</p>

# Welcome to the NeoDesk Wiki

**NeoDesk** is a pure native **Rust + GTK 4** frosted-glass desktop environment built for [Hyprland](https://hyprland.org/) on Arch Linux. It delivers a cohesive, enterprise-grade desktop — Arc Burst Dock, Spotlight Launcher, Top Bar with 6 Control Center flyouts, Dual-Pane File Explorer with XDG `FileChooser` portal, 22-page Settings app, 6-tab Task Manager, native Wayland Lock Screen & `greetd` Login Greeter, Responsive On-Screen & Emoji Keyboard, and native daily-driver apps — all compiled from a single 21-crate Rust workspace with **zero Python runtime dependencies**.

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/demo-desktop-tour.webp" alt="NeoDesk Live Desktop Tour" width="90%">
</p>

---

## Explore the Wiki

| Guide | What You Will Find |
|---|---|
| **[Installation & Setup](Installation-and-Setup)** | Arch `PKGBUILD` build, systemd user units, `greetd` greeter, XDG portal setup, First-Run Setup Wizard |
| **[Architecture](Architecture)** | Full 21-crate Rust workspace map, IPC sockets, D-Bus services, Wayland protocols, zero-Python packaging |
| **[Desktop Shell & Shortcuts](Desktop-Shell-and-Shortcuts)** | Arc Burst Dock, All Applications, Spotlight Launcher, Window Switcher, Workspace Overview, Snap Zones, Clipboard History, Screenshots & Recording, Colour Picker, OSD |
| **[Top Bar & Control Center](Top-Bar-and-Control-Center)** | Native Top Bar, workspace thumbnails, macOS-style vector icons, and all 6 uniform 420 px Control Center flyouts |
| **[File Explorer](File-Explorer)** | Dual-pane tabs, Home widgets & live drive bars, Spacebar Quick Look, zip-slip-safe archives, sandboxed thumbnailer, XDG `FileChooser` portal |
| **[On-Screen Keyboard & Emoji](On-Screen-Keyboard-and-Emoji)** | Frame-1 tiled workspace placement, persistent positions, Landscape/Portrait responsive layouts, live physical key highlights, 3D FlipCard full-color Emoji keyboard |
| **[Native Apps](Native-Apps)** | Notes, Calculator, App Store, Image Viewer, Task Manager, First-Run Setup Wizard |
| **[Theming & Glass Design](Theming-and-Glass-Design)** | 5 dark-glass themes (`rose-gold`, `slate`, `powder-blue`, `forest-green`, `sand`), frosted blur & contrast floor, system surface theming |
| **[Settings & Hardware](Settings-and-Hardware)** | All 22 Settings pages, NetworkManager, BlueZ, PipeWire/WirePlumber, UPower, CUPS, Touch ID, Hyprland visual/input rules |
| **[Security & Enterprise Hardening](Security-and-Enterprise-Hardening)** | `unsafe_code = "deny"`, `0600` sockets & clipboard DB, bubblewrap+seccomp thumbnailer, Polkit `neodesk-helper`, PAM + faillock, Touch ID |
| **[Performance & Benchmarks](Performance-and-Benchmarks)** | Warm-hosted sub-50 ms overlays, SQLite FTS5 live indexer, off-main-thread decoding, `neodesk stats`, release LTO builds |
| **[CLI Reference](CLI-Reference)** | Complete verified command reference for `neodesk` and every subcommand |
| **[Troubleshooting & FAQ](Troubleshooting-and-FAQ)** | Service diagnostics, Hyprland integration checks, portal troubleshooting, common questions |

---

## Support NeoDesk

NeoDesk is 100% free and MIT-licensed open-source software. If NeoDesk improves your Linux desktop workflow, consider supporting development:

- **[Sponsor on GitHub](https://github.com/sponsors/RandyNorthrup)**
- **[Donate via PayPal](https://www.paypal.com/donate/?hosted_button_id=Q9VC7B42R7K82)**
