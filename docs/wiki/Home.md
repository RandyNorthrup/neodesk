<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/banner.png" alt="NeoDesk OS — Native Rust & GTK 4 Frosted-Glass Wayland Desktop" width="100%">
</p>

# Welcome to the NeoDesk Wiki

**NeoDesk** is a pure native **Rust + GTK 4** frosted-glass desktop environment and standalone Arch-based OS distro (**NeoDesk OS**). It runs either on its own pure-Rust Wayland compositor (**`neodesk-comp`**) or on **Hyprland**, delivering a cohesive, enterprise-grade system — Arc Burst Dock, Spotlight Launcher, Top Bar with 6 Control Center flyouts and Slide-Out App Menu Bar Tray, Dual-Pane File Explorer with XDG `FileChooser` portal, 22-page Settings app, 7-tab Task Manager with Health & Security, native Wayland Lock Screen & `greetd` Login Greeter, Seamless Apps & Game Library (`neodesk-compat`), silent UEFI+BIOS live ISO & centered Sand OS Installer (`neodesk-installer`), Responsive On-Screen & Emoji Keyboard, and native daily-driver apps — compiled from a single **29-crate Rust workspace (20 packaged binaries)** with **zero Python runtime dependencies**.

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/demo-desktop-tour.webp" alt="NeoDesk Live Desktop Tour" width="90%">
</p>

---

## Explore the Wiki

| Guide | What You Will Find |
|---|---|
| **[Installation & Setup](Installation-and-Setup)** | Turnkey single-command `install.sh`, bootable silent UEFI+BIOS NeoDesk OS ISO & Sand GUI installer, multi-user + Guest setup, CNSA 2.0 LUKS2 Recovery Keys |
| **[Architecture](Architecture)** | Full 29-crate Rust workspace map (20 binaries), `neodesk-comp` native compositor IPC, D-Bus services, Wayland protocols, zero-Python packaging |
| **[Desktop Shell & Shortcuts](Desktop-Shell-and-Shortcuts)** | Arc Burst Dock, All Applications, Spotlight Launcher, Window Switcher, Workspace Overview, Snap Zones, Clipboard History, Screenshots & Recording, Colour Picker, OSD |
| **[Top Bar & Control Center](Top-Bar-and-Control-Center)** | Native Top Bar, Slide-Out App Menu Bar Tray (`Super+Alt+M`), workspace thumbnails, hardware mic/camera privacy dots, and all 6 uniform 420 px Control Center flyouts |
| **[File Explorer](File-Explorer)** | Dual-pane tabs, Home widgets & live drive bars, Spacebar Quick Look, zip-slip-safe archives, sandboxed thumbnailer, XDG `FileChooser` portal |
| **[On-Screen Keyboard & Emoji](On-Screen-Keyboard-and-Emoji)** | Frame-1 tiled workspace placement, persistent positions, Landscape/Portrait responsive layouts, live physical key highlights, 3D FlipCard full-color Emoji keyboard |
| **[Native Apps](Native-Apps)** | Seamless Apps & Games (`neodesk-compat`), Notes, Calculator, App Store, Image Viewer, Media Player, Camera, Text Editor, Terminal, Task Manager, Installer & Setup Wizard |
| **[Theming & Glass Design](Theming-and-Glass-Design)** | All 5 dark-glass themes (`sand`, `slate`, `forest-green`, `powder-blue`, `rose-gold`), live screenshot gallery, frosted blur & contrast floor, automatic app palette sync |
| **[Settings & Hardware](Settings-and-Hardware)** | All 22 Settings pages, NetworkManager, BlueZ, PipeWire/WirePlumber, UPower, CUPS, Touch ID, compositor visual/input rules |
| **[Security & Enterprise Hardening](Security-and-Enterprise-Hardening)** | NSA CNSA 2.0 / NIST FIPS 203–205 Post-Quantum TLS & SSH, LUKS2 AES-256-XTS + 256-bit Recovery Keys, `unsafe_code = "deny"`, `0600` sockets, bubblewrap+seccomp, Polkit `neodesk-helper` |
| **[Performance & Benchmarks](Performance-and-Benchmarks)** | Automated 15-metric OS benchmark suite (`just bench-os`), `0.00%` idle CPU, `neodesk-comp` ~11 ms startup / ~11 MiB RSS, sub-8 ms headless compat, `neodesk stats` |
| **[CLI Reference](CLI-Reference)** | Complete verified command reference for `neodesk`, `neodesk comp`, `neodesk compat`, `neodesk bar menubar`, and ISO/repo tooling |
| **[Troubleshooting & FAQ](Troubleshooting-and-FAQ)** | Service diagnostics, compositor checks, portal troubleshooting, common questions |

---

## Support NeoDesk

NeoDesk is 100% free and MIT-licensed open-source software. If NeoDesk improves your Linux desktop workflow, consider supporting development:

- **[Sponsor on GitHub](https://github.com/sponsors/RandyNorthrup)**
- **[Donate via PayPal](https://www.paypal.com/donate/?hosted_button_id=Q9VC7B42R7K82)**
