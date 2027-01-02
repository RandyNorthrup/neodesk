<p align="center">
  <img src="docs/media/banner.png" alt="NeoDesk OS — Native Rust & GTK 4 Frosted-Glass Wayland Desktop" width="100%">
</p>

<h1 align="center">NeoDesk</h1>

<p align="center">
  <strong>A pure native Rust &amp; GTK 4 frosted-glass desktop environment and standalone Arch-based OS.</strong><br>
  Pure-Rust Wayland Compositor · Multi-Monitor Workspace Swapping · 1-Click Windows Apps &amp; 43-System Console ROMs · Live Wallpapers &amp; OLED Empty-Monitor Screensaver · Windows/Mac/Time Machine Onboarding Restore · Silent Boot + PIN · CNSA 2.0 Post-Quantum Security
</p>

<p align="center">
  <a href="https://github.com/RandyNorthrup/neodesk/releases"><img src="https://img.shields.io/github/v/release/RandyNorthrup/neodesk?include_prereleases&style=flat-square&color=d48c9c&label=release" alt="Release"></a>
  <a href="https://github.com/RandyNorthrup/neodesk/releases"><img src="https://img.shields.io/github/downloads/RandyNorthrup/neodesk/total?style=flat-square&color=c47b8c&label=downloads" alt="Downloads"></a>
  <a href="https://github.com/RandyNorthrup/neodesk/stargazers"><img src="https://img.shields.io/github/stars/RandyNorthrup/neodesk?style=flat-square&color=e0a4b2&label=stars" alt="Stars"></a>
  <a href="https://github.com/RandyNorthrup/neodesk/actions"><img src="https://img.shields.io/github/actions/workflow/status/RandyNorthrup/neodesk/ci.yml?branch=main&style=flat-square&label=CI" alt="CI Status"></a>
  <a href="https://securityscorecards.dev/viewer/?uri=github.com/RandyNorthrup/neodesk"><img src="https://img.shields.io/ossf-scorecard/github.com/RandyNorthrup/neodesk?style=flat-square&label=OpenSSF%20Scorecard" alt="OpenSSF Scorecard"></a>
  <a href="https://www.bestpractices.dev/en/projects/18433"><img src="https://www.bestpractices.dev/projects/18433/badge" alt="OpenSSF Best Practices"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/OSS-Open%20Source%20MIT-2ea44f?style=flat-square" alt="Open Source MIT"></a>
  <img src="https://img.shields.io/badge/Rust-Pure%20Native%20GTK%204-dea584?style=flat-square&logo=rust&logoColor=white" alt="Pure Native Rust + GTK 4">
  <img src="https://img.shields.io/badge/Wayland-neodesk--comp%20%7C%20Arch%20Linux-1793d1?style=flat-square&logo=archlinux&logoColor=white" alt="NeoDesk Wayland & Arch Linux">
  <a href="https://github.com/sponsors/RandyNorthrup"><img src="https://img.shields.io/badge/Sponsor-GitHub%20Sponsors-ea4aaa?style=flat-square&logo=githubsponsors&logoColor=white" alt="Sponsor on GitHub"></a>
  <a href="https://www.paypal.com/donate/?hosted_button_id=Q9VC7B42R7K82"><img src="https://img.shields.io/badge/Donate-PayPal-00457C?style=flat-square&logo=paypal&logoColor=white" alt="Donate via PayPal"></a>
</p>

<p align="center">
  <a href="#showcase">Showcase</a> ·
  <a href="#highlights">Highlights</a> ·
  <a href="#install">Download ISO &amp; Install</a> ·
  <a href="#shortcuts--commands">Shortcuts &amp; CLI</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="https://randynorthrup.github.io/neodesk/">Compatibility Index</a> ·
  <a href="docs/wiki/Home.md">Wiki</a> ·
  <a href="docs/config.md">Configuration</a> ·
  <a href="#sponsor--donate">Sponsor</a>
</p>

---

<a id="showcase"></a>
## Live Desktop Showcase

<p align="center">
  <img src="docs/media/demo-desktop-tour.webp" alt="NeoDesk Frosted-Glass Desktop Tour" width="90%">
</p>

### Arc Burst Dock &amp; On-Screen / Full-Color Emoji Keyboard

<p align="center">
  <img src="docs/media/dock-arc-burst.png" alt="NeoDesk Arc Burst Dock" width="90%">
</p>

<p align="center">
  <img src="docs/media/demo-osk-flip.webp" alt="NeoDesk On-Screen Keyboard 3D Flip Animation between QWERTY and Full-Color Emoji" width="90%">
</p>

### Five Frosted-Glass Themes &amp; 4K Arc Burst Eclipse Wallpapers

NeoDesk ships with five dark frosted-glass themes (**Sand**, **Slate**, **Forest Green**, **Powder Blue**, and **Rose Gold**) paired with five bespoke 4K **Arc Burst Eclipse** wallpapers that switch automatically with your theme unless you set a custom static or live wallpaper:

<p align="center">
  <img src="docs/media/wallpapers-arc-burst.png" alt="NeoDesk Arc Burst Eclipse 4K Theme-Matched Wallpapers" width="94%">
</p>

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/theme-sand-installer.png" alt="NeoDesk Sand Theme — Centered OS Installer" width="100%"><br>
      <sub><strong>Sand</strong> — Centered frosted-glass NeoDesk OS Installer</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/theme-slate-settings.png" alt="NeoDesk Slate Theme — Settings Appearance" width="100%"><br>
      <sub><strong>Slate</strong> — 24-page Settings: Gaming &amp; Consoles, Empty-Monitor OLED Screensaver, Storage &amp; Diagnostics</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/theme-forest-green-snap.png" alt="NeoDesk Forest Green Theme — Window Snap Zones" width="100%"><br>
      <sub><strong>Forest Green</strong> — Instant 1–8 Window Snap Zones</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/theme-powder-blue-performance.png" alt="NeoDesk Powder Blue Theme — Task Manager Performance" width="100%"><br>
      <sub><strong>Powder Blue</strong> — Live Task Manager Performance graphs</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/theme-sand-compat.png" alt="NeoDesk Sand Theme — NeoDesk Games Hub" width="100%"><br>
      <sub><strong>Sand</strong> — Built-in <strong>NeoDesk Games</strong> Hub &amp; 43 Native Consoles (<code>neodesk games</code>)</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/settings-appearance.png" alt="NeoDesk Rose Gold Theme — Settings Appearance" width="100%"><br>
      <sub><strong>Rose Gold</strong> — Warm rose-gold obsidian frosted glass</sub>
    </td>
  </tr>
</table>

### Desktop Gallery

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/terminal.png" alt="NeoDesk Native PTY Terminal with Arc Burst Eclipse Watermark" width="100%"><br>
      <sub><strong>NeoDesk Terminal</strong> — 26 px top strip, full VT/TUI support &amp; live theme-synced Arc Burst Eclipse watermark</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/app-store-gaming.png" alt="NeoDesk App Store — Unified Gaming & Storefronts" width="100%"><br>
      <sub><strong>App Store → Gaming</strong> — One place for Steam, Heroic, Prism, Console Runtimes &amp; 11 1-Click PC Storefronts</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/settings-updates.png" alt="NeoDesk Settings — One-Click System Updates" width="100%"><br>
      <sub><strong>One-Click System Updates</strong> — SHA-256 verified NeoDesk releases &amp; Polkit upgrades</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/file-explorer.png" alt="NeoDesk Dual-Pane File Explorer" width="100%"><br>
      <sub><strong>Dual-Pane File Explorer</strong> — Quick Look, XDG FileChooser portal, bwrap+seccomp thumbnails</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/control-center-flyouts.png" alt="NeoDesk Top Bar Control Center Flyouts" width="100%"><br>
      <sub><strong>Top Bar &amp; 6 Control Center Flyouts</strong> — Calendar/Timers, Sound &amp; Mixer, Wi-Fi/QR/VPN, Power</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/launcher.png" alt="NeoDesk Spotlight Launcher" width="100%"><br>
      <sub><strong>Spotlight Launcher</strong> — FTS5 live file index, exact BigInt math, unit conversion, window jump</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/snap-zones.png" alt="NeoDesk Window Snap Zones" width="100%"><br>
      <sub><strong>Window Snap Zones</strong> — Instant 1–8 keyboard &amp; hover window placement</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/task-manager.png" alt="NeoDesk Task Manager" width="100%"><br>
      <sub><strong>7-Tab Task Manager</strong> — Processes, per-core Performance graphs, Startup, Users, Details, Services, Health &amp; Security</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/app-store.png" alt="NeoDesk Native App Store" width="100%"><br>
      <sub><strong>Native App Store</strong> — Editorial Today cards, full-color OEM icons, graphic previews &amp; ratings</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/notes.png" alt="NeoDesk Notes" width="100%"><br>
      <sub><strong>NeoDesk Notes (Forest Green)</strong> — 3-pane glass notes &amp; checklists backed by 0600 SQLite</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/media-player.png" alt="NeoDesk Media Player" width="100%"><br>
      <sub><strong>Media Player (Slate)</strong> — Arc-curved floating deck clearing the bottom dock</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/image-viewer.png" alt="NeoDesk Image Viewer" width="100%"><br>
      <sub><strong>Image &amp; PDF Viewer</strong> — Instant file chooser, drag-and-drop, inline Markup &amp; Crop</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/emoji-picker.png" alt="NeoDesk Full-Color Emoji Picker" width="100%"><br>
      <sub><strong>Full-Color Emoji Picker</strong> — 10 categories, search, 6 Fitzpatrick skin tones</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/all-apps.png" alt="NeoDesk All Applications Grid" width="100%"><br>
      <sub><strong>All Applications Overlay</strong> — Instant search, categories, Favorites</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/shortcuts-overlay.png" alt="NeoDesk Keyboard Shortcuts & Help Overlay (Super+H)" width="100%"><br>
      <sub><strong>Keyboard Shortcuts Overlay (<code>Super+H</code>)</strong> — Live searchable keybinding cheat-sheet synced with <code>shortcuts.toml</code></sub>
    </td>
    <td width="50%" align="center"></td>
  </tr>
</table>

### Tested Windows, Linux &amp; Android Apps (Bare-Metal, Zero VMs)

NeoDesk OS runs Windows applications via `wine-neodesk` and Android applications (currently via Waydroid, being replaced by direct-on-Linux Android Translation Layer in [#182](https://github.com/RandyNorthrup/neodesk/issues/182)) alongside Native Linux apps and Apple ecosystem utilities (iTunes via `wine-neodesk` + USB iPhone bridge, iCloud Drive, and read-only APFS/Time Machine restore — native macOS app translation is not yet implemented). Records span **4 GPUs** (`Intel UHD 617`, `Intel Iris Xe`, `NVIDIA GTX 1650`, and `NVIDIA L40S 48 GB` for flagship stress tests; the automated catalog runs on the 3 bare-metal desktop/laptop GPUs): **8,814** total fleet catalog entries checked automatically: `2,441` GUI apps that open their window (`1,919` Linux, `522` Android on Waydroid) and `6,373` CLI commands that answer without an error; Windows apps with a window are being tested again with a stricter window check — plus **62** deep-certified flagship entries (`High Confidence · Working`, out of `90` curated entries: `62` high-confidence, `26` launch/open-checked, `1` playable/partial, `1` known issue) with zero virtual machines and zero RDP — see the **[Interactive Compatibility Index](https://randynorthrup.github.io/neodesk/)** and the **[Certified Showcase Gallery](docs/wiki/Certified-Apps-Showcase.md)**:

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/showcase/adobe-photoshop.png" alt="Adobe Photoshop 2027 Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe Photoshop 2027</strong> — Full Creative Cloud suite (22/22 certified) on DX12 VKD3D-Proton</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/showcase/adobe-premiere-pro.png" alt="Adobe Premiere Pro 2027 Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe Premiere Pro 2027</strong> — Hardware H.264/HEVC decode/encode, OpenCL 3.1 &amp; verified MP4 export</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/showcase/microsoft-365-word.png" alt="Microsoft 365 Word Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Microsoft 365 (Word, Excel &amp; PowerPoint)</strong> — Native pure-Rust Click-to-Run engine &amp; genuine OneAuth</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/showcase/apple-itunes.png" alt="Apple iTunes with Live USB iPhone on NeoDesk OS" width="100%"><br>
      <sub><strong>Apple iTunes &amp; iCloud Drive</strong> — Live physical USB iPhone detection via <code>neodesk-usbmux-bridge</code></sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/showcase/quickbooks-desktop.png" alt="Intuit QuickBooks Desktop Pro Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Intuit QuickBooks Desktop Pro</strong> — Full <code>.NET 4.8</code>, native MSXML6 &amp; live SQL Anywhere 17 company file</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/showcase/mtgo.png" alt="Magic: The Gathering Online (MTGO) Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Magic: The Gathering Online (MTGO)</strong> — Native pure-Rust ClickOnce engine, <code>.NET 4.8</code> WPF &amp; 2× Retina Wayland</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/showcase/ableton-live-12.png" alt="Ableton Live 12 Lite with PipeWire-JACK WineASIO and Akai MPK mini 3 on NeoDesk OS" width="100%"><br>
      <sub><strong>Ableton Live 12 Lite (ASIO + MIDI)</strong> — Live <code>WineASIO 1.3.0</code> (48 kHz / 128 samples / 10 ms) &amp; Akai MPK mini 3</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/showcase/resolume-arena-7.png" alt="Resolume Arena 7 with OpenGL 4.6 DXV 3.0 and Logitech C920 on NeoDesk OS" width="100%"><br>
      <sub><strong>Resolume Arena 7 (Live Visuals)</strong> — OpenGL 4.6 DXV 3.0, Logitech C920 webcam &amp; MIDI hardware</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/showcase/vr-quest2-pcvr.png" alt="NeoDesk Games VR and Spatial Link with Live Meta Quest 2 USB 3.20" width="100%"><br>
      <sub><strong>VR &amp; Spatial Link (Meta Quest 2)</strong> — Live 5 Gbps USB 3.20 Link, WiVRn OpenXR, ALVR SteamVR &amp; RiftLift Oculus library</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/showcase/microsoft-office-2021.png" alt="Microsoft Office ProPlus 2021 Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Microsoft Office ProPlus 2021</strong> — Zero-touch pure-Rust Click-to-Run <code>.img</code> deployment on 2× Retina Wayland</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/showcase/explorer-cloud-drives.png" alt="Native OneDrive and iCloud Drive in NeoDesk File Explorer" width="100%"><br>
      <sub><strong>Native Cloud Drives in File Explorer</strong> — Built-in <code>OneDrive</code> Known Folder backup &amp; <code>iCloud Drive</code></sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/showcase/bar-onedrive-services.png" alt="NeoDesk OneDrive Dropdown and Background Updaters Submenu" width="100%"><br>
      <sub><strong>Inline Sliding Tray Overflow &amp; Updaters</strong> — Horizontal <code>‹</code>/<code>›</code> sliding tray drawer left of Bluetooth, Office/Adobe/OneDrive &amp; OS updaters</sub>
    </td>
  </tr>
</table>

---

<a id="highlights"></a>
## Why NeoDesk

NeoDesk runs natively on its own standalone pure-Rust Wayland compositor (**`neodesk-comp`**), with its core desktop compiled from a **Rust + GTK 4** workspace (31 crates, 21 packaged binaries, zero Electron/WebView overhead; packaged OS dependencies still pull Python for `waydroid` — scheduled for removal in `#182` — and `python-pyclip`):

- **Pure-Rust Wayland Compositor (`neodesk-comp`):** Standalone Smithay-based Wayland compositor (`DRM/KMS` + nested + headless + silent `--greeter --quiet` + `XWayland`) with **`5.82 ms`** p50 cold start, **`50.8 µs`** p50 native IPC (`37.7 µs` workspace switch, `488.4 µs` live zero-logout `reload_config`), **`0.000%`** idle CPU &amp; **`7.18 MiB`** idle PSS (`128.09 MiB` combined live session PSS for compositor + bar + shell), **`169 ms`** user login-to-desktop (`11.37 s` full cold boot), **120 Hz wire-exact Smooth Scrolling** (enabled by default with a slide toggle in Mouse settings and zero idle CPU at rest), hardware-VBlank-aligned frame callbacks + atomic `configure` → `commit` resize relocation when slide-down menus adjust tiles, multi-monitor `Super+1–9` workspace swapping &amp; background parking, reliable null-buffer unmap + safe stuck-app close escalation, crisp 2× HiDPI cursor scaling, and `NeoDesk Game Mode` (`scx_lavd` + `/dev/ntsync` + tearing control).
- **Core Desktop Shell (`neodesk-shell`):** Arc Burst Dock, All Applications (with 20 bespoke Windows 11 Fluent-style scalable SVG icons), Spotlight Launcher, Window Switcher, Workspace Overview, Snap Zones (`1–8`), Clipboard History (`0600` SQLite) + **Send Clipboard as Typed Text (`Super+Ctrl+V`)**, Colour Picker, macOS-style Screenshots &amp; Screen Recording (with inline Annotate &amp; Crop), Power Menu, Key OSD, Static &amp; **Live Wallpapers** (`MP4`/`WebM`/`MKV`/`MOV`/`GIF`/`WebP`, Wallpaper Engine, Lively, Hidamari — pausing automatically in Game Mode/fullscreen), **Per-Monitor Empty-Screen OLED Screensaver** (independent per-monitor idle with 0% CPU `#000000` blackout during gaming), Notification Daemon + resident **Reminders Due-Alert Scheduler** (interactive **Mark Done**, **Snooze 15m**, **Dismiss** actions), Polkit Agent, Wayland Idle, Night Light, and UDisks2 Removable Media.
- **Native Top Bar &amp; Control Center (`neodesk-bar`):** All-monitor workspaces with `.active` / `.other-monitor` highlights and instant indicator updates on window move, crisp `Hyper`-filtered 2× HiDPI hover thumbnails mirroring live theme/wallpaper changes (including empty and parked background workspaces), vector icons, `StatusNotifierItem` tray with an **inline horizontal sliding chevron drawer (`‹`/`›`) to the left of Bluetooth** (hidden icons slide smoothly out and in horizontally with discreet hover/long-press pinning), **always-available Slide-Out App / Game / ROM Menu Bar &amp; customizable Smart Widget Strip (`Super+Alt+M`)** (defaults to the Smart Widget Strip when a window has no menu bar, with `⚙` gear widget reorder &amp; left/center/right alignment), `inotify` mic/camera privacy dots, and **6 uniform 420 px glass flyouts** including Calendar &amp; interactive **Reminders** (Google Calendar/Tasks, Microsoft Outlook/To Do, Apple iCloud CalDAV, and local on-device Reminders).
- **Dual-Pane File Explorer (`neodesk-explorer`):** Multi-tab dual-pane browsing, live Drive Capacity Bars, built-in **OneDrive** &amp; **iCloud Drive** cloud sidebar, ICU4X natural sorting (`16.5 ms` for 10k entries), AQS Power Search, Spacebar Quick Look, POSIX **Permissions** &amp; worker-thread **Hashes** (SHA-256/SHA-1/MD5/SHA-512) Properties pages, zip-slip-safe archives, **`bubblewrap` + `libseccomp`** thumbnail sandbox (video filmstrips via `ffmpegthumbnailer` + embedded Windows `.exe`/Android `.apk` icons), **21 scalable Console ROM MIME SVG icons**, `FileManager1`, and full **XDG Desktop Portals**.
- **Native `winget` &amp; `choco` (`Chocolatey`) Windows Package Managers ([500 packages tried](docs/wiki/Certified-500-Apps.md)):** Zero-stub native `/usr/bin/winget` (Microsoft `source2.msix` SQLite catalog + YAML manifest resolver + SHA-256 verification) and `/usr/bin/choco` (Chocolatey Community Repository OData v2 + native PowerShell 7 `neodesk-choco-helpers.psm1` executing real `chocolateyInstall.ps1` scripts), plus `C:\Windows\System32\{winget,choco}.exe` Win32 PE32+ shims, automatic `.desktop` + PE icon registration for GUI apps, automatic `PATH` shims for CLI tools across Bash/Zsh/Fish/PowerShell. 500 packages were installed, started and removed again: 159 open their window and 296 commands answer without an error, see [`reports/certified-500-apps.json`](reports/certified-500-apps.json).
- **Unified App Store, Authentic Windows 11 Microsoft Store, Built-In Google Play Store, NeoDesk Games &amp; 43-System Console ROMs (`neodesk-store`, `neodesk-compat`):**
  - **NeoDesk App Store (`neodesk store`):** Arch/Flatpak/vendor apps, console runtimes, and **11 built-in 1-click PC Storefronts** in one place.
  - **Microsoft Store (`neodesk store --msstore-app` / `org.neodesk.MicrosoftStore.desktop`):** Dedicated Windows 11 Fluent/Mica dark Store app with slim left icon rail, live `storeedgefd` catalog search, circular Microsoft Account OAuth profile badge, Win32 SHA-256 verification, and CA-pinned (`microsoft-root-2011.pem`) MSIX FE3 installation with automatic Applications menu integration.
  - **Android App Runtime (`org.neodesk.GooglePlayStore.desktop`, transitioning to direct-on-Linux ATL in [#182](https://github.com/RandyNorthrup/neodesk/issues/182)):** Currently ships Waydroid + GApps with `neodesk-android-sync.service` (`522` deduplicated Android apps opened on Waydroid, scheduled to expire when Waydroid is replaced by Android Translation Layer).
  - **NeoDesk Games (`neodesk games`):** Unified Steam/Epic/GOG/Amazon/Minecraft/Linux/Windows/ROM library with pure-Rust PE32/PE32+/MSI inspection (`7.85 ms` p50), **63 automatic app recipes**, **43 native Console ROM systems** (22 firmware-free, `8.18 ms` header inspection), and a GE-Proton/Steam Proton/Wine 11/DXVK/VKD3D-Proton/`umu-run` Runner Manager.
- **Standalone Bootable NeoDesk OS &amp; Cross-OS Onboarding Restore (`neodesk-installer`, `neodesk-setup`):** QEMU-verified (UEFI + Legacy BIOS) silent zero-GRUB, zero-VT-flash boot straight into **5 theme-matched Arc Burst Eclipse Plymouth** boot/shutdown animations and `neodesk-greeter` (password, Touch ID, or optional **4-digit / 6-digit / alphanumeric PIN** via `pam_neodesk_pin.so` with `systemd-creds` seamless login keyring unlock), **10 curated installer software categories** (157 official Arch packages including **Penetration Testing &amp; Security**, **Reverse Engineering**, and **Console &amp; Retro Systems**), optional **CNSA 2.0 LUKS2** encryption with 256-bit Recovery Keys, and a 7-step **First-Run Onboarding &amp; Data Restore Wizard (`neodesk setup` / `--restore`)** that restores users, personal files, browser profiles, app/dev settings, and matched apps from **Windows drives/File History, macOS drives, Time Machine (`Backups.backupdb` &amp; APFS `*.backup`), and BitLocker / FileVault / LUKS encrypted drives** (with inline read-only recovery-key unlock &amp; new user creation).
- **Complete Built-In Native Apps:** **24-page Zero-Clutter Hardware-Adaptive Settings** (dynamically hiding sections/controls for unconnected devices or absent hardware, including **Storage &amp; Diagnostics**, **Connected Input Devices**, **Online Accounts &amp; Calendar/Reminders**, and **Gaming &amp; Consoles**), Windows-style frosted-glass **Device Manager (`neodesk devices`)** with live categorized hardware tree, PCI/USB ID resolution, problem-device alerts, 4-tab Properties inspector &amp; safe `neodesk-helper` rescan/toggle/reload, 1-click privacy-sanitized **Diagnostics Dumper (`neodesk diag` / `support-bundle`)**, 7-tab **Task Manager**, **App Store**, **Microsoft Store**, **Google Play Store**, **NeoDesk Games**, **Camera**, **Document Viewer** &amp; **Image Viewer** (with inline Markup), **Media Player**, **Text Editor**, **Terminal** (with native PowerShell 7 tab `Ctrl+Shift+P`), **Notes**, **Calculator**, **Wayland Lock Screen**, **Login Greeter**, and **First-Run Setup &amp; Transfer Assistant**.
- **Enterprise-Grade Engineering &amp; Provenance-Stamped Benchmarks:** `unsafe_code = "deny"` workspace-wide, `clippy::pedantic` (`-D warnings`), `0600` private IPC sockets and SQLite stores, Polkit-gated `neodesk-helper`, 5 WCAG-checked frosted-glass themes, **19-metric provenance-stamped OS suite (`just bench-os`) + thermally-equalized head-to-head compositor &amp; GPU suite (`benchmarks/bench_compare.py`, `2026-12-13`, commit `e9f30f6`)** where NeoDesk leads Sway, Labwc, and Weston on cold start (`5.82 ms`), idle PSS (`7.18 MiB`), native IPC (`50.8 µs`), Vulkan Avg/1%/0.1% Low FPS (`1510` / `1195` / `1059`), p99 frametime (`0.836 ms`), and Vulkan `vkmark` (`3821`, `+1%` over Weston `3785`), while trailing on Wayland `wl_display_roundtrip` (`108.2 µs` vs Weston `34.2 µs`, Sway `83.1 µs`, Labwc `87.5 µs`) and tying/trailing Weston by `0.1%` on OpenGL `glmark2` (`5176` vs `5181`), plus **physical Thunderbolt 4 direct-link &amp; cluster benchmarks (`reports/thunderbolt-cluster-benchmarks.json`)** proving **`12.35 Gbps`** jumbo-frame networking (`36.6×` Wi-Fi), **`426.7 MiB/s`** SMB3 Target Drive Share writes, **`3.41×`** ETA-work-stealing distributed HEVC `ffmpeg` (`1.05×` faster than the faster laptop alone), and **`17.2 GiB` pooled-VRAM `llama.cpp --rpc`** (`2.94×` prompt / `1.67×` gen on 7B GPU-offloaded) — see [Performance &amp; Benchmarks](docs/wiki/Performance-and-Benchmarks.md) for full methodology and raw numbers.

---

<a id="install"></a>
## Download NeoDesk OS ISOs &amp; One-Command Install

### Option 1: Bootable NeoDesk OS ISO (Silent UEFI + Legacy BIOS)

Both ISOs are QEMU-verified to boot silently (zero GRUB, zero VT text flash) through the animated **Arc Burst Eclipse** Sand Plymouth splash straight into the frosted-glass **Sand `neodesk-installer` GUI**, and install the exact same complete NeoDesk OS:

| Edition | Size | Best For | Direct Download |
|---|---:|---|---|
| **Direct Online Live ISO** | **1.7 GiB** | Fast download directly from GitHub Releases (automatically installs the latest signed NeoDesk packages &amp; full gaming/console stack online from `[neodesk]` during setup) | [**`neodesk-os-online-0.2.11-x86_64.iso`**](https://github.com/RandyNorthrup/neodesk/releases/download/v0.2.11/neodesk-os-online-0.2.11-x86_64.iso) *(GitHub Releases; see also [all releases](https://github.com/RandyNorthrup/neodesk/releases/latest))* |
| **Full Offline Live ISO** | **5.3 GiB** | Air-gapped / 100% offline installs (dual kernels, NVIDIA/AMD/Intel drivers, Steam, Wine &amp; emulators preloaded) | [**`neodesk-os-0.2.11-x86_64.iso`**](https://pub-892d3117c73547cd9810eb3cced6b052.r2.dev/releases/v0.2.11/neodesk-os-0.2.11-x86_64.iso) *(Cloudflare R2)* |

Verify the Online ISO with [`ISO-SHA512SUMS`](https://github.com/RandyNorthrup/neodesk/releases/download/v0.2.11/ISO-SHA512SUMS) (`sha512sum -c --ignore-missing ISO-SHA512SUMS`) or verify either ISO with Cloudflare R2 [`SHA512SUMS`](https://pub-892d3117c73547cd9810eb3cced6b052.r2.dev/releases/v0.2.11/SHA512SUMS) (`sha512sum -c --ignore-missing SHA512SUMS`), then flash to USB with `dd`, Rufus, Ventoy, or balenaEtcher. Existing installations upgrade automatically from the Ed25519 PGP + ML-DSA-87 signed `[neodesk]` repository (`SigLevel = Required DatabaseRequired`).

### Option 2: Turnkey One-Command Install on Existing Arch Linux

NeoDesk also installs as a **complete, turn-key Arch Linux desktop system** in a single command — all 21 native Rust + GTK 4 binaries, Wayland compositor (`neodesk-comp`) + `XWayland`, silent login greeter (`greetd` + `neodesk-comp --greeter --quiet`), 5 theme-matched Plymouth boot/shutdown animations, Windows app &amp; Game Mode subsystem (`wine`, `umu-launcher`, `innoextract`, `scx-scheds`, `gamescope`, `mangohud`, `ntsync`, `qt6-wayland`, `binfmt_misc`), Win11 + NeoDesk Fluent icons, hardware daemons, and resident services are installed and enabled automatically:

```sh
curl -fsSL https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/install.sh | bash
```

Or from a local checkout:

```sh
git clone https://github.com/RandyNorthrup/neodesk.git && cd neodesk && ./install.sh
```

Reboot or log out and choose **NeoDesk** on the login screen — the First-Run Setup Wizard launches automatically on your first login. Full reference and uninstall instructions live in [docs/install.md](docs/install.md) and the [NeoDesk Wiki](docs/wiki/Home.md).

---

<a id="shortcuts--commands"></a>
## Shortcuts &amp; CLI Commands

| Command | Default Key | What It Does |
|---|---|---|
| `neodesk launcher [QUERY]` | `Super+Space` / `Super+S` / `XF86LaunchB` | Spotlight Launcher (apps, FTS5 files, BigInt math, unit conversion, windows) |
| `neodesk shortcuts [toggle\|open\|close]` | `Super+H` / `Super+F1` | Live searchable Keyboard Shortcuts &amp; Help overlay reflecting `shortcuts.toml` |
| `neodesk game-mode [toggle\|on\|off\|status]` | `Super+G` | Toggle NeoDesk Game Mode (VRR, direct scanout, low latency, OLED empty-screen blackout + OSD) |
| `neodesk dock wake` / `toggle` | `Super` (tap) / `Ctrl+Esc` | Wake the orb or open/close the Arc Burst Dock |
| `neodesk switcher [--view grid\|list\|gallery]` | `Super+Tab` / `XF86LaunchA`, or hold `Alt+Tab` | Open Window Switcher with live thumbnails |
| `neodesk snap [open\|left\|right\|...]` | `Super+Alt+S` | Visual Window Snap Zones (`1–8`) or immediate window snap |
| `neodesk explorer [PATH...]` | `Super+E` / `Super+F` | Open Dual-Pane File Explorer |
| `neodesk terminal` | `Super+Return` / `Super+Q` | Open native frosted-glass PTY Terminal (`Ctrl+Shift+P` for PowerShell 7) |
| `neodesk task-manager [TAB]` | `Ctrl+Alt+Delete` / `Ctrl+Shift+Esc` | Open 7-tab Task Manager (`processes`, `performance`, `startup`, `users`, `details`, `services`, `health`) |
| `neodesk keyboard [toggle\|flip\|position ...]` | `Super+Ctrl+K` | Toggle resizable tiled Wayland On-Screen &amp; Full-Color Emoji Keyboard (5 layouts) |
| `neodesk clipboard [toggle\|type\|list\|clear]` | `Super+V` / `Super+Ctrl+V` | Open `0600` SQLite Clipboard History (`Super+V` or `Super+Shift+V`), or type clipboard into any window (`Super+Ctrl+V`) |
| `neodesk bar menubar toggle` | `Super+Alt+M` / Top Bar Click | Toggle the 30 px Top Bar Slide-Out Menu Bar &amp; Smart Widget Strip (`⚙` gear customizes widgets &amp; alignment) |
| `neodesk screenshot {screen\|selection\|toolbar\|window\|stop}` | `Alt+Shift+Super+3/4/5`, `Super+Shift+S`, `Print`, `Super+Print`, `Alt+Print` | Screenshots (region, window, freehand lasso, inline annotate/crop) &amp; screen recording |
| `neodesk osd ACTION` | Media / Brightness / Vol keys | Hardware action + frosted-glass OSD card |
| `neodesk power-menu` | `XF86PowerOff` | Lock, Sleep, Restart, Shut down, Log out (`Super+L` locks immediately) |
| `neodesk session {log-out\|restart\|shut-down}` | `Super+Shift+E` logs out | Every app closes first; one with unsaved work asks what to do with it |
| `neodesk emoji` | `Super+.` / `Super+;` | Emoji &amp; Symbol Picker |
| `neodesk color-picker` | `Super+Shift+C` | Pick a color from the screen (hex, RGB, HSL) |
| `neodesk apps` / `overview` | Dock / Launcher *(customizable in `shortcuts.toml`)* | All Applications or Workspace Overview |
| `neodesk settings [PAGE]` | `Super+I`, `Super+U` (`accessibility`) | Open Settings (24 hardware-adaptive pages including `maintenance`, `keyboard`, `datetime`, `gaming`) |
| `neodesk devices [toggle\|open\|close\|scan\|list]` | Launcher / Settings | Open native Windows-style Device Manager, rescan hardware, or list devices (`--all`, `--json`) |
| `neodesk accounts {list\|sign-in\|sync\|add-event\|reminders\|add-reminder\|...}` | Settings / Clock Flyout | Manage Google, Microsoft &amp; Apple accounts, OAuth sign-in, bidirectional calendar sync &amp; native Reminders |
| `neodesk diag [--markdown\|--copy\|--hardware\|--app NAME\|--bundle]` | Compat Hub / CLI | Dump privacy-sanitized OS, GPU, hardware &amp; app diagnostics for troubleshooting &amp; reports |
| `neodesk drives` / `drive-share` / `cluster` | Launcher / CLI | Manage OS drive letters &amp; AutoPlay, Thunderbolt Target Drive Share, or Thunderbolt Supercomputer Cluster |
| `neodesk view FILE...` | — | Open NeoDesk Image &amp; PDF Preview Viewer (`--markup` for inline editor) |
| `neodesk play` / `camera` / `edit` | — | Launch native Media Player, Camera, or Text/Code Editor |
| `neodesk notes` / `calculator` / `store [--msstore-app\|--play\|--category gaming]` / `setup [--restore]` | — | Launch Notes, Calculator, App Store / standalone Windows 11 Microsoft Store, or First-Run Setup &amp; Transfer Assistant |
| `neodesk games` / `compat [--launchers\|--runners\|--caps\|--recipes\|--systems\|--firmware\|--prune-orphans]` | — | Open NeoDesk Games Hub, manage GE-Proton/DXVK/VKD3D runners, inspect Windows/Android/ROM files &amp; console firmware |
| `neodesk comp` | — | Run standalone pure-Rust Wayland compositor (`--auto\|--drm\|--nested\|--headless\|--greeter\|--quiet`) |
| `neodesk notifications [state\|dnd-toggle\|...]` | — | Inspect or control native desktop notifications &amp; Do Not Disturb |
| `neodesk media [list\|eject TARGET]` | — | List or safely power off UDisks2 removable drives |
| `neodesk theme {list\|apply\|status\|restore}` | — | Manage the 5 glass themes &amp; byte-identical external config backups |
| `neodesk config {check\|show\|path}` | — | Validate or inspect `~/.config/neodesk/config.toml` |
| `neodesk indexer {serve\|search\|status\|rebuild}` | — | Query or manage the live SQLite FTS5 file index |
| `neodesk migrate [--rollback]` / `ping` / `stats` / `--version` | — | Legacy config migration, health check, live key-to-screen latency stats, and version |

Full command reference: [docs/wiki/CLI-Reference.md](docs/wiki/CLI-Reference.md).

---

<a id="architecture"></a>
## Architecture &amp; Configuration

- **31-Crate Rust Workspace (`crates/`):** 21 packaged native binaries (`neodesk`, `neodesk-comp`, `neodesk-shell`, `neodesk-bar`, `neodesk-explorer`, `neodesk-indexer`, `neodesk-lock`, `neodesk-greeter`, `neodesk-helper`, `neodesk-view`, `neodesk-player`, `neodesk-camera`, `neodesk-edit`, `neodesk-terminal`, `neodesk-notes`, `neodesk-calculator`, `neodesk-store`, `neodesk-setup`, `neodesk-compat`, `neodesk-installer`, `neodesk-adblock`) + 10 shared, FFI, and test libraries (`neodesk-core`, `neodesk-services`, `neodesk-explorer-core`, `neodesk-compat-core`, `wp`, `wp-sys`, `neodesk-pam`, `gtk4-session-lock`, `neodesk-test-glass`, `neodesk-test-program`). See [docs/wiki/Architecture.md](docs/wiki/Architecture.md).
- **Configuration:** Hot-reloaded, strictly validated `~/.config/neodesk/config.toml` plus modular companion files (`lock.toml`, `idle.toml`, `night-light.toml`, `oauth.toml`, `/etc/neodesk/greeter.toml`). See [docs/config.md](docs/config.md).
- **Privacy:** Zero telemetry, zero automatic update pings. Optional Spotlight web suggestions (`web_suggestions = false`), local Chromium history lookup (`browser_history = false`), and captive-portal sign-in popups (`open_login_pages = false`) can all be disabled. Wi-Fi/VPN passwords stay in your Secret Service keyring; screenshots and clipboard history remain strictly owner-only on disk.

---

## Development &amp; Quality Gates

```sh
just setup          # Local dev venv + locked test/lint tools + pre-commit hook
just rust           # cargo fmt --check, clippy -D warnings, full workspace cargo test
just coverage-rust  # Rust core line coverage gate (cargo-llvm-cov -> reports/rust-coverage.json)
just deny           # Workspace-wide supply-chain, license & advisory gate via cargo-deny
just sanitizers     # C ASan + UBSan + -D_FORTIFY_SOURCE=2 dynamic analysis & PAM FFI tests
just fuzz-smoke     # Adversarial parser mutation fuzzing with debug assertions (neodesk-compat-core)
just bench-os       # OS-wide performance benchmark suite with strict budget enforcement
just quality        # Format, lint, strict types, unit/integration/UI tests, security & build
just test-red       # Defect-injection red drills across acceptance criteria
just package        # Build & verify the Arch package in a clean container
just repo           # Build the signed [neodesk] Pacman repository (SHA-512 + ML-DSA-87)
just iso-online     # Build the <2.0 GiB Direct Online Live ISO (UEFI + Legacy BIOS)
just iso            # Build the Full Offline NeoDesk OS ISO (UEFI + Legacy BIOS)
```

All tests run inside an isolated PID namespace (`packaging/test-scope.sh`) with a private `HOME`, private headless `neodesk-comp` compositor, and private D-Bus so tests never touch your active desktop session. Contributor &amp; agent rules live in [AGENTS.md](AGENTS.md).

---

<a id="sponsor--donate"></a>
## Sponsor &amp; Donate

NeoDesk is free, open-source software released under the [MIT License](LICENSE). If NeoDesk makes your Linux desktop faster and cleaner, consider sponsoring development:

<p align="center">
  <a href="https://github.com/sponsors/RandyNorthrup">
    <img src="https://img.shields.io/badge/Sponsor_on_GitHub-ea4aaa?style=for-the-badge&logo=githubsponsors&logoColor=white" alt="Sponsor on GitHub" height="36">
  </a>
  &nbsp;&nbsp;
  <a href="https://www.paypal.com/donate/?hosted_button_id=Q9VC7B42R7K82">
    <img src="https://img.shields.io/badge/Donate_via_PayPal-00457C?style=for-the-badge&logo=paypal&logoColor=white" alt="Donate via PayPal" height="36">
  </a>
</p>

---

## License, Governance &amp; Security

- **License:** MIT — see [LICENSE](LICENSE) (File Explorer third-party notices in `crates/neodesk-explorer/NOTICE.md`).
- **Security &amp; Threat Model:** Private vulnerability disclosure in [SECURITY.md](SECURITY.md), formal assurance case in [docs/security/assurance-case.md](docs/security/assurance-case.md), and OpenSSF Best Practices / Scorecard evidence ledger in [docs/openssf-gold-checklist.md](docs/openssf-gold-checklist.md).
- **Contributing &amp; Governance:** [CONTRIBUTING.md](CONTRIBUTING.md) (DCO 1.1, code review &amp; test policy), [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md), [GOVERNANCE.md](GOVERNANCE.md), [MAINTAINERS.md](MAINTAINERS.md), and [ROADMAP.md](ROADMAP.md).
- **Changelog:** Tracked in [CHANGELOG.md](CHANGELOG.md).
