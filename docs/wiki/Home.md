<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/banner.png" alt="NeoDesk OS — Native Rust & GTK 4 Frosted-Glass Wayland Desktop" width="100%">
</p>

# Welcome to the NeoDesk Wiki

**NeoDesk** is a **Rust + GTK 4** frosted-glass desktop environment and standalone Arch-based OS distro (**NeoDesk OS**). It runs natively on its own pure-Rust Wayland compositor (**`neodesk-comp`**), delivering a cohesive system — Arc Burst Dock, Spotlight Launcher, multi-monitor `Super+1–9` workspace swapping & parking, per-monitor empty-screen OLED screensaver, Top Bar with all-monitor workspaces, crisp HiDPI previews, inline horizontal sliding chevron tray drawer (`‹`/`›`) left of Bluetooth, 6 Control Center flyouts (with Calendar & native Reminders), and always-available Slide-Out App Menu Bar & Smart Widget Strip, Dual-Pane File Explorer with ROM MIME icons & XDG `FileChooser` portal, 24-page Settings app (including Storage & Diagnostics, Gaming & Consoles, and Online Accounts), 7-tab Task Manager, silent zero-VT-flash boot + Wayland Lock Screen & `greetd` Login Greeter with optional 4/6/alphanumeric PIN, dedicated Windows 11 Fluent **Microsoft Store**, Android app integration (transitioning from Waydroid to direct-on-Linux ATL in `#182`), 1-click Native-Feel Windows Apps & 43-System Console ROM Runner (`neodesk-compat`), silent UEFI+BIOS live ISO & Sand OS Installer (`neodesk-installer`), 7-step First-Run Onboarding with **Windows / macOS / Time Machine & Encrypted Drive Restore (`neodesk-setup`)**, Responsive On-Screen & Emoji Keyboard, and native daily-driver apps — with the core desktop compiled from a single **29-crate Rust workspace (20 packaged binaries)** (packaged OS dependencies currently include Python for `waydroid` — scheduled for removal in `#182` — and `python-pyclip`).

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/demo-desktop-tour.webp" alt="NeoDesk Live Desktop Tour" width="90%">
</p>

---

## Explore the Wiki

| Guide | What You Will Find |
|---|---|
| **[Installation & Setup](Installation-and-Setup)** | Turnkey `install.sh`, silent zero-VT-flash UEFI+BIOS NeoDesk OS ISO & Sand GUI installer (with Pentest, Reverse Engineering & Console bundles), onboarding Windows/Mac/Time Machine restore |
| **[Architecture](Architecture)** | Full 29-crate Rust workspace map (20 binaries), `neodesk-comp` native compositor IPC & live reload, D-Bus services, Wayland protocols, zero-Python packaging |
| **[Desktop Shell & Shortcuts](Desktop-Shell-and-Shortcuts)** | Arc Burst Dock, All Apps, Spotlight Launcher, live `Super+H` Shortcuts Overlay, multi-monitor `Super+1–9` workspace swapping/parking, per-monitor OLED screensaver, Send Clipboard as Typed Text (`Super+Ctrl+V`), Snap Zones, Screenshots & Recording |
| **[Top Bar & Control Center](Top-Bar-and-Control-Center)** | Native Top Bar with all-monitor workspaces, crisp HiDPI hover previews, inline horizontal sliding chevron tray drawer (`‹`/`›`), always-available Slide-Out Menu Bar & Smart Widget Strip (`Super+Alt+M`), hardware mic/camera privacy dots, and all 6 uniform 420 px Control Center flyouts (with Calendar & Reminders) |
| **[File Explorer](File-Explorer)** | Dual-pane tabs, Home widgets & live drive bars, built-in OneDrive & iCloud Drive, 21 scalable Console ROM MIME SVG icons, Windows `.exe`/Android `.apk` icon thumbnails, Spacebar Quick Look, zip-slip-safe archives, sandboxed thumbnailer, XDG `FileChooser` portal |
| **[On-Screen Keyboard & Emoji](On-Screen-Keyboard-and-Emoji)** | Frame-1 tiled workspace placement, persistent positions, 5 native keyboard layouts (`QWERTY`, `AZERTY`, `QWERTZ`, `Dvorak`, `Colemak`), Landscape/Portrait responsive layouts, live physical key highlights, 3D FlipCard full-color Emoji keyboard |
| **[Native Apps](Native-Apps)** | Unified **App Store**, standalone Windows 11 Fluent **Microsoft Store** (`--msstore-app`), Android runtime (`522` Android apps opened on Waydroid, retiring in `#182`), **NeoDesk Games** Hub (`neodesk games`) + 43 Native Console Systems, **Device Manager**, **Target Drive Share**, **Thunderbolt Cluster**, **NeoDesk Terminal** (+ PowerShell 7), First-Run Onboarding & Cross-OS Data Restore (`neodesk-setup`), 7-Tab Task Manager, Notes, Calculator, Image Viewer, Media Player, Camera, Text Editor |
| **[Certified Apps Showcase](Certified-Apps-Showcase)** | Bare-metal, zero-VM production proof gallery: **22/22 Adobe Creative Cloud apps**, **Microsoft 365 & Office**, **Intuit QuickBooks Desktop**, **Magic: The Gathering Online (MTGO)**, **Apple iTunes (live USB iPhone)** & **iCloud Drive**, **OneDrive & Cloud Drives in File Explorer**, **RGB & Peripheral Apps**, **Open Source Teams**, and **Elevate UC** |
| **[Compatibility Index & Reporting](Compatibility-Index)** | Searchable, filterable **4-GPU Hardware Fleet Compatibility Index** ([randynorthrup.github.io/neodesk](https://randynorthrup.github.io/neodesk/)) with **15,618** total fleet catalog entries (`9,245` GUI window-open + `6,373` clean exit-0 CLI; `522` Android apps on Waydroid) + **62** deep-certified flagship entries (`90` total curated entries) across Intel UHD 617, Intel Iris Xe, NVIDIA GTX 1650 & NVIDIA L40S 48 GB, plus `neodesk diag` & Community Submissions Hub |
| **[Certified 500 Apps (`winget` & `choco`)](Certified-500-Apps)** | Native zero-stub **`winget`** (`/usr/bin/winget`, 17,400+ Microsoft CDN catalog) & **`choco`** (`/usr/bin/choco`, OData v2 + native PowerShell 7 `chocolateyInstall.ps1`), Win32 `winget.exe`/`choco.exe` shims, and full end-to-end certification proof across **500 real Windows apps (`250 winget` + `250 choco`, `164 GUI` + `336 CLI`, 16 categories)** |
| **[Theming & Glass Design](Theming-and-Glass-Design)** | All 5 dark-glass themes (`slate` default, `sand`, `forest-green`, `powder-blue`, `rose-gold`), 5 auto-switching 4K **Arc Burst Eclipse** wallpapers, 5 theme-matched Plymouth boot/shutdown animations, 20 bespoke Windows 11 Fluent app icons, Live Wallpapers with Game Mode pause |
| **[Settings & Hardware](Settings-and-Hardware)** | All **24** Settings pages (including **Storage & Diagnostics**, **Gaming & Consoles**, **Online Accounts & Calendar/Reminders**, and **Connected Input Devices**), Primary display, Login/Lock PIN, NetworkManager + 802.1X, BlueZ, PipeWire/WirePlumber, UPower, CUPS, Touch ID |
| **[Security & Enterprise Hardening](Security-and-Enterprise-Hardening)** | NSA CNSA 2.0 / NIST FIPS 203–205 Post-Quantum TLS & SSH, LUKS2 AES-256-XTS + 256-bit Recovery Keys, `pam_neodesk_pin.so` PBKDF2-SHA256 PINs, read-only BitLocker/FileVault/LUKS restore, `unsafe_code = "deny"`, `0600` sockets, bubblewrap+seccomp, Polkit `neodesk-helper` |
| **[Performance & Benchmarks](Performance-and-Benchmarks)** | Proven provenance-stamped OS & gaming stack benchmark suite (`just bench-os`), `0.00%` idle CPU, `neodesk-comp` latency & RSS, `/dev/ntsync` + `scx_lavd` + timer jitter, live dev hot-reload (`scripts/dev-live-reload.sh`) |
| **[CLI Reference](CLI-Reference)** | Complete verified command reference for `neodesk`, `neodesk comp`, `neodesk compat`, `neodesk setup --restore`, `neodesk bar menubar`, and `scripts/dev-live-reload.sh` |
| **[Troubleshooting & FAQ](Troubleshooting-and-FAQ)** | Service diagnostics, compositor checks, portal troubleshooting, common questions |

---

## Support NeoDesk

NeoDesk is 100% free and MIT-licensed open-source software. If NeoDesk improves your Linux desktop workflow, consider supporting development:

- **[Sponsor on GitHub](https://github.com/sponsors/RandyNorthrup)**
- **[Donate via PayPal](https://www.paypal.com/donate/?hosted_button_id=Q9VC7B42R7K82)**
