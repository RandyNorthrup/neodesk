# NeoDesk features in detail

The long version of the [README](../README.md): every screenshot, feature, shortcut and design note in one place.
For what has and hasn't been tested yet, read [Where it stands](../README.md#status) first.

- [Showcase](#showcase)
- [Highlights](#highlights)
- [Shortcuts and commands](#shortcuts--commands)
- [Architecture](#architecture)

---

<a id="showcase"></a>
## Live Desktop Showcase

<p align="center">
  <img src="media/demo-desktop-tour.webp" alt="NeoDesk Frosted-Glass Desktop Tour" width="90%">
</p>

### Arc Burst Dock &amp; On-Screen / Full-Color Emoji Keyboard

<p align="center">
  <img src="media/dock-arc-burst.png" alt="NeoDesk Arc Burst Dock" width="90%">
</p>

<p align="center">
  <img src="media/demo-osk-flip.webp" alt="NeoDesk On-Screen Keyboard 3D Flip Animation between QWERTY and Full-Color Emoji" width="90%">
</p>

### Five Frosted-Glass Themes &amp; 4K Arc Burst Eclipse Wallpapers

NeoDesk ships with five dark frosted-glass themes (**Sand**, **Slate**, **Forest Green**, **Powder Blue**, and **Rose Gold**) paired with five bespoke 4K **Arc Burst Eclipse** wallpapers that switch automatically with your theme unless you set a custom static or live wallpaper:

<p align="center">
  <img src="media/wallpapers-arc-burst.png" alt="NeoDesk Arc Burst Eclipse 4K Theme-Matched Wallpapers" width="94%">
</p>

<table>
  <tr>
    <td width="50%" align="center">
      <img src="media/theme-sand-installer.png" alt="NeoDesk Sand Theme — Centered OS Installer" width="100%"><br>
      <sub><strong>Sand</strong> — Centered frosted-glass NeoDesk OS Installer</sub>
    </td>
    <td width="50%" align="center">
      <img src="media/theme-slate-settings.png" alt="NeoDesk Slate Theme — Settings Appearance" width="100%"><br>
      <sub><strong>Slate</strong> — 24-page Settings: Gaming &amp; Consoles, Empty-Monitor OLED Screensaver, Storage &amp; Diagnostics</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="media/theme-forest-green-snap.png" alt="NeoDesk Forest Green Theme — Window Snap Zones" width="100%"><br>
      <sub><strong>Forest Green</strong> — Instant 1–8 Window Snap Zones</sub>
    </td>
    <td width="50%" align="center">
      <img src="media/theme-powder-blue-performance.png" alt="NeoDesk Powder Blue Theme — Task Manager Performance" width="100%"><br>
      <sub><strong>Powder Blue</strong> — Live Task Manager Performance graphs</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="media/theme-sand-compat.png" alt="NeoDesk Sand Theme — NeoDesk Games Hub" width="100%"><br>
      <sub><strong>Sand</strong> — Built-in <strong>NeoDesk Games</strong> Hub &amp; 43 Native Consoles (<code>neodesk games</code>)</sub>
    </td>
    <td width="50%" align="center">
      <img src="media/settings-appearance.png" alt="NeoDesk Rose Gold Theme — Settings Appearance" width="100%"><br>
      <sub><strong>Rose Gold</strong> — Warm rose-gold obsidian frosted glass</sub>
    </td>
  </tr>
</table>

### Desktop Gallery

<table>
  <tr>
    <td width="50%" align="center">
      <img src="media/terminal.png" alt="NeoDesk Native PTY Terminal with Arc Burst Eclipse Watermark" width="100%"><br>
      <sub><strong>NeoDesk Terminal</strong> — 26 px top strip, full VT/TUI support &amp; live theme-synced Arc Burst Eclipse watermark</sub>
    </td>
    <td width="50%" align="center">
      <img src="media/app-store-gaming.png" alt="NeoDesk App Store — Unified Gaming & Storefronts" width="100%"><br>
      <sub><strong>App Store → Gaming</strong> — One place for Steam, Heroic, Prism, Console Runtimes &amp; 11 1-Click PC Storefronts</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="media/settings-updates.png" alt="NeoDesk Settings — One-Click System Updates" width="100%"><br>
      <sub><strong>One-Click System Updates</strong> — SHA-256 verified NeoDesk releases &amp; Polkit upgrades</sub>
    </td>
    <td width="50%" align="center">
      <img src="media/file-explorer.png" alt="NeoDesk Dual-Pane File Explorer" width="100%"><br>
      <sub><strong>Dual-Pane File Explorer</strong> — Quick Look, XDG FileChooser portal, bwrap+seccomp thumbnails</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="media/control-center-flyouts.png" alt="NeoDesk Top Bar Control Center Flyouts" width="100%"><br>
      <sub><strong>Top Bar &amp; 6 Control Center Flyouts</strong> — Calendar/Timers, Sound &amp; Mixer, Wi-Fi/QR/VPN, Power</sub>
    </td>
    <td width="50%" align="center">
      <img src="media/launcher.png" alt="NeoDesk Spotlight Launcher" width="100%"><br>
      <sub><strong>Spotlight Launcher</strong> — FTS5 live file index, exact BigInt math, unit conversion, window jump</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="media/snap-zones.png" alt="NeoDesk Window Snap Zones" width="100%"><br>
      <sub><strong>Window Snap Zones</strong> — Instant 1–8 keyboard &amp; hover window placement</sub>
    </td>
    <td width="50%" align="center">
      <img src="media/task-manager.png" alt="NeoDesk Task Manager" width="100%"><br>
      <sub><strong>7-Tab Task Manager</strong> — Processes, per-core Performance graphs, Startup, Users, Details, Services, Health &amp; Security</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="media/app-store.png" alt="NeoDesk Native App Store" width="100%"><br>
      <sub><strong>Native App Store</strong> — Editorial Today cards, full-color OEM icons, graphic previews &amp; ratings</sub>
    </td>
    <td width="50%" align="center">
      <img src="media/notes.png" alt="NeoDesk Notes" width="100%"><br>
      <sub><strong>NeoDesk Notes (Forest Green)</strong> — 3-pane glass notes &amp; checklists backed by 0600 SQLite</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="media/media-player.png" alt="NeoDesk Media Player" width="100%"><br>
      <sub><strong>Media Player (Slate)</strong> — Arc-curved floating deck clearing the bottom dock</sub>
    </td>
    <td width="50%" align="center">
      <img src="media/image-viewer.png" alt="NeoDesk Image Viewer" width="100%"><br>
      <sub><strong>Image &amp; PDF Viewer</strong> — Instant file chooser, drag-and-drop, inline Markup &amp; Crop</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="media/emoji-picker.png" alt="NeoDesk Full-Color Emoji Picker" width="100%"><br>
      <sub><strong>Full-Color Emoji Picker</strong> — 10 categories, search, 6 Fitzpatrick skin tones</sub>
    </td>
    <td width="50%" align="center">
      <img src="media/all-apps.png" alt="NeoDesk All Applications Grid" width="100%"><br>
      <sub><strong>All Applications Overlay</strong> — Instant search, categories, Favorites</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="media/shortcuts-overlay.png" alt="NeoDesk Keyboard Shortcuts & Help Overlay (Super+H)" width="100%"><br>
      <sub><strong>Keyboard Shortcuts Overlay (<code>Super+H</code>)</strong> — Live searchable keybinding cheat-sheet synced with <code>shortcuts.toml</code></sub>
    </td>
    <td width="50%" align="center"></td>
  </tr>
</table>

### Certified Windows, Cloud &amp; Pro Apps (Bare-Metal Native, Zero VMs)

NeoDesk OS runs mainstream Windows, Apple, Android, Pro Audio/Video, CAD/CAM, AV/LED control, hardware peripheral utilities, PCVR, and cloud applications **natively on Wayland** (verified across 5 GPUs: Intel UHD 617, Intel Iris Xe, NVIDIA GTX 1650, NVIDIA GTX 1080 Ti, and NVIDIA L40S 48 GB — **20,507** verified fleet apps including **529** bare-metal GPU-verified Android apps and **90** deep-certified flagship entries) with zero virtual machines, zero RDP, and real hardware &amp; folder passthrough — see the **[Interactive Compatibility Index](https://randynorthrup.github.io/neodesk/)** and the **[Certified Showcase Gallery](wiki/Certified-Apps-Showcase.md)**:

<table>
  <tr>
    <td width="50%" align="center">
      <img src="media/showcase/adobe-photoshop.png" alt="Adobe Photoshop 2027 Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe Photoshop 2027</strong> — Full Creative Cloud suite (22/22 certified) on DX12 VKD3D-Proton</sub>
    </td>
    <td width="50%" align="center">
      <img src="media/showcase/adobe-premiere-pro.png" alt="Adobe Premiere Pro 2027 Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Adobe Premiere Pro 2027</strong> — Hardware H.264/HEVC decode/encode, OpenCL 3.1 &amp; verified MP4 export</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="media/showcase/microsoft-365-word.png" alt="Microsoft 365 Word Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Microsoft 365 (Word, Excel &amp; PowerPoint)</strong> — Native pure-Rust Click-to-Run engine &amp; genuine OneAuth</sub>
    </td>
    <td width="50%" align="center">
      <img src="media/showcase/apple-itunes.png" alt="Apple iTunes with Live USB iPhone on NeoDesk OS" width="100%"><br>
      <sub><strong>Apple iTunes &amp; iCloud Drive</strong> — Live physical USB iPhone detection via <code>neodesk-usbmux-bridge</code></sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="media/showcase/quickbooks-desktop.png" alt="Intuit QuickBooks Desktop Pro Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Intuit QuickBooks Desktop Pro</strong> — Full <code>.NET 4.8</code>, native MSXML6 &amp; live SQL Anywhere 17 company file</sub>
    </td>
    <td width="50%" align="center">
      <img src="media/showcase/mtgo.png" alt="Magic: The Gathering Online (MTGO) Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Magic: The Gathering Online (MTGO)</strong> — Native pure-Rust ClickOnce engine, <code>.NET 4.8</code> WPF &amp; 2× Retina Wayland</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="media/showcase/ableton-live-12.png" alt="Ableton Live 12 Lite with PipeWire-JACK WineASIO and Akai MPK mini 3 on NeoDesk OS" width="100%"><br>
      <sub><strong>Ableton Live 12 Lite (ASIO + MIDI)</strong> — Live <code>WineASIO 1.3.0</code> (48 kHz / 128 samples / 10 ms) &amp; Akai MPK mini 3</sub>
    </td>
    <td width="50%" align="center">
      <img src="media/showcase/resolume-arena-7.png" alt="Resolume Arena 7 with OpenGL 4.6 DXV 3.0 and Logitech C920 on NeoDesk OS" width="100%"><br>
      <sub><strong>Resolume Arena 7 (Live Visuals)</strong> — OpenGL 4.6 DXV 3.0, Logitech C920 webcam &amp; MIDI hardware</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="media/showcase/vr-quest2-pcvr.png" alt="NeoDesk Games VR and Spatial Link with Live Meta Quest 2 USB 3.20" width="100%"><br>
      <sub><strong>VR &amp; Spatial Link (Meta Quest 2)</strong> — Live 5 Gbps USB 3.20 Link, WiVRn OpenXR, ALVR SteamVR &amp; RiftLift Oculus library</sub>
    </td>
    <td width="50%" align="center">
      <img src="media/showcase/microsoft-office-2021.png" alt="Microsoft Office ProPlus 2021 Native on NeoDesk OS" width="100%"><br>
      <sub><strong>Microsoft Office ProPlus 2021</strong> — Zero-touch pure-Rust Click-to-Run <code>.img</code> deployment on 2× Retina Wayland</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="media/showcase/explorer-cloud-drives.png" alt="Native OneDrive and iCloud Drive in NeoDesk File Explorer" width="100%"><br>
      <sub><strong>Native Cloud Drives in File Explorer</strong> — Built-in <code>OneDrive</code> Known Folder backup &amp; <code>iCloud Drive</code></sub>
    </td>
    <td width="50%" align="center">
      <img src="media/showcase/bar-onedrive-services.png" alt="NeoDesk OneDrive Dropdown and Background Updaters Submenu" width="100%"><br>
      <sub><strong>Inline Sliding Tray Overflow &amp; Updaters</strong> — Horizontal <code>‹</code>/<code>›</code> sliding tray drawer left of Bluetooth, Office/Adobe/OneDrive &amp; OS updaters</sub>
    </td>
  </tr>
</table>

---

<a id="highlights"></a>
## Why NeoDesk

NeoDesk runs natively on its own standalone pure-Rust Wayland compositor (**`neodesk-comp`**), delivering a single cohesive, **100% pure native Rust + GTK 4** workspace (29 crates, 20 packaged binaries, zero Python runtime dependencies, zero Electron/WebView overhead):

- **Pure-Rust Wayland Compositor (`neodesk-comp`):** Standalone Smithay-based Wayland compositor (`DRM/KMS` + nested + headless + silent `--greeter --quiet` + `XWayland`) with **`5.82 ms`** p50 cold start, **`50.8 µs`** p50 native IPC (`37.7 µs` workspace switch, `488.4 µs` live zero-logout `reload_config`), **`0.000%`** idle CPU &amp; **`7.18 MiB`** idle PSS (`128.09 MiB` combined live session PSS for compositor + bar + shell), **`169 ms`** user login-to-desktop (`11.37 s` full cold boot), **120 Hz wire-exact Smooth Scrolling** (enabled by default with a slide toggle in Mouse settings and zero idle CPU at rest), hardware-VBlank-aligned frame callbacks + atomic `configure` → `commit` resize relocation when slide-down menus adjust tiles, multi-monitor `Super+1–9` workspace swapping &amp; background parking, reliable null-buffer unmap + safe stuck-app close escalation, crisp 2× HiDPI cursor scaling, and `NeoDesk Game Mode` (`scx_lavd` + `/dev/ntsync` + tearing control).
- **Core Desktop Shell (`neodesk-shell`):** Arc Burst Dock, All Applications (with 20 bespoke Windows 11 Fluent-style scalable SVG icons), Spotlight Launcher, Window Switcher, Workspace Overview, Snap Zones (`1–8`), Clipboard History (`0600` SQLite) + **Send Clipboard as Typed Text (`Super+Ctrl+V`)**, Colour Picker, macOS-style Screenshots &amp; Screen Recording (with inline Annotate &amp; Crop), Power Menu, Key OSD, Static &amp; **Live Wallpapers** (`MP4`/`WebM`/`MKV`/`MOV`/`GIF`/`WebP`, Wallpaper Engine, Lively, Hidamari — pausing automatically in Game Mode/fullscreen), **Per-Monitor Empty-Screen OLED Screensaver** (independent per-monitor idle with 0% CPU `#000000` blackout during gaming), Notification Daemon + resident **Reminders Due-Alert Scheduler** (interactive **Mark Done**, **Snooze 15m**, **Dismiss** actions), Polkit Agent, Wayland Idle, Night Light, and UDisks2 Removable Media.
- **Native Top Bar &amp; Control Center (`neodesk-bar`):** All-monitor workspaces with `.active` / `.other-monitor` highlights and instant indicator updates on window move, crisp `Hyper`-filtered 2× HiDPI hover thumbnails mirroring live theme/wallpaper changes (including empty and parked background workspaces), vector icons, `StatusNotifierItem` tray with an **inline horizontal sliding chevron drawer (`‹`/`›`) to the left of Bluetooth** (hidden icons slide smoothly out and in horizontally with discreet hover/long-press pinning), **always-available Slide-Out App / Game / ROM Menu Bar &amp; customizable Smart Widget Strip (`Super+Alt+M`)** (defaults to the Smart Widget Strip when a window has no menu bar, with `⚙` gear widget reorder &amp; left/center/right alignment), `inotify` mic/camera privacy dots, and **6 uniform 420 px glass flyouts** including Calendar &amp; interactive **Reminders** (Google Calendar/Tasks, Microsoft Outlook/To Do, Apple iCloud CalDAV, and local on-device Reminders).
- **Dual-Pane File Explorer (`neodesk-explorer`):** Multi-tab dual-pane browsing, live Drive Capacity Bars, built-in **OneDrive** &amp; **iCloud Drive** cloud sidebar, ICU4X natural sorting (`16.5 ms` for 10k entries), AQS Power Search, Spacebar Quick Look, POSIX **Permissions** &amp; worker-thread **Hashes** (SHA-256/SHA-1/MD5/SHA-512) Properties pages, zip-slip-safe archives, **`bubblewrap` + `libseccomp`** thumbnail sandbox (video filmstrips via `ffmpegthumbnailer` + embedded Windows `.exe`/Android `.apk` icons), **21 scalable Console ROM MIME SVG icons**, `FileManager1`, and full **XDG Desktop Portals**.
- **Native `winget` &amp; `choco` (`Chocolatey`) Windows Package Managers — 500 Certified Apps ([`Certified-500-Apps`](wiki/Certified-500-Apps.md)):** Zero-stub native `/usr/bin/winget` (Microsoft `source2.msix` SQLite catalog + YAML manifest resolver + SHA-256 verification) and `/usr/bin/choco` (Chocolatey Community Repository OData v2 + native PowerShell 7 `neodesk-choco-helpers.psm1` executing real `chocolateyInstall.ps1` scripts), plus `C:\Windows\System32\{winget,choco}.exe` Win32 PE32+ shims, automatic `.desktop` + PE icon registration for GUI apps, automatic `PATH` shims for CLI tools across Bash/Zsh/Fish/PowerShell, and **500/500 real Windows applications certified end-to-end (`250 winget` + `250 choco`, `164 GUI` + `336 CLI` across 16 categories)** in [`reports/certified-500-apps.json`](../reports/certified-500-apps.json).
- **Unified App Store, Authentic Windows 11 Microsoft Store, Built-In Google Play Store, NeoDesk Games &amp; 43-System Console ROMs (`neodesk-store`, `neodesk-compat`):**
  - **NeoDesk App Store (`neodesk store`):** Arch/Flatpak/vendor apps, console runtimes, and **11 built-in 1-click PC Storefronts** in one place.
  - **Microsoft Store (`neodesk store --msstore-app` / `org.neodesk.MicrosoftStore.desktop`):** Dedicated Windows 11 Fluent/Mica dark Store app with slim left icon rail, live `storeedgefd` catalog search, circular Microsoft Account OAuth profile badge, Win32 SHA-256 verification, and CA-pinned (`microsoft-root-2011.pem`) MSIX FE3 installation with automatic Applications menu integration.
  - **Google Play Store &amp; Invisible Android Runtime (`org.neodesk.GooglePlayStore.desktop`):** Built-in GApps + Google Play Store with GSF device certification (`neodesk-compat --certify-play-device`), real-time `neodesk-android-sync.service` syncing Play Store &amp; sideloaded `.apk`/`.xapk`/`.apkm`/`.apks` apps seamlessly into Applications (`529` bare-metal GPU-verified Android apps, full 10/10 hardware I/O: FUSE `$HOME`, GPU Vulkan/GLES, audio/mic, Bluetooth/BLE, USB Host, V4L2 camera, clipboard).
  - **NeoDesk Games (`neodesk games`):** Unified Steam/Epic/GOG/Amazon/Minecraft/Linux/Windows/ROM library with pure-Rust PE32/PE32+/MSI inspection (`7.85 ms` p50), **63 automatic app recipes**, **43 native Console ROM systems** (22 firmware-free, `8.18 ms` header inspection), and a GE-Proton/Steam Proton/Wine 11/DXVK/VKD3D-Proton/`umu-run` Runner Manager.
- **Standalone Bootable NeoDesk OS &amp; Cross-OS Onboarding Restore (`neodesk-installer`, `neodesk-setup`):** QEMU-verified (UEFI + Legacy BIOS) silent zero-GRUB, zero-VT-flash boot straight into **5 theme-matched Arc Burst Eclipse Plymouth** boot/shutdown animations and `neodesk-greeter` (password, Touch ID, or optional **4-digit / 6-digit / alphanumeric PIN** via `pam_neodesk_pin.so` with `systemd-creds` seamless login keyring unlock), **10 curated installer software categories** (155 official Arch packages including **Penetration Testing &amp; Security**, **Reverse Engineering**, and **Console &amp; Retro Systems**), optional **CNSA 2.0 LUKS2** encryption with 256-bit Recovery Keys, and a 7-step **First-Run Onboarding &amp; Data Restore Wizard (`neodesk setup` / `--restore`)** that restores users, personal files, browser profiles, app/dev settings, and matched apps from **Windows drives/File History, macOS drives, Time Machine (`Backups.backupdb` &amp; APFS `*.backup`), and BitLocker / FileVault / LUKS encrypted drives** (with inline read-only recovery-key unlock &amp; new user creation).
- **Complete Built-In Native Apps:** **24-page Zero-Clutter Hardware-Adaptive Settings** (dynamically hiding sections/controls for unconnected devices or absent hardware, including **Storage &amp; Diagnostics**, **Connected Input Devices**, **Online Accounts &amp; Calendar/Reminders**, and **Gaming &amp; Consoles**), Windows-style frosted-glass **Device Manager (`neodesk devices`)** with live categorized hardware tree, PCI/USB ID resolution, problem-device alerts, 4-tab Properties inspector &amp; safe `neodesk-helper` rescan/toggle/reload, 1-click privacy-sanitized **Diagnostics Dumper (`neodesk diag` / `support-bundle`)**, 7-tab **Task Manager**, **App Store**, **Microsoft Store**, **Google Play Store**, **NeoDesk Games**, **Camera**, **Document Viewer** &amp; **Image Viewer** (with inline Markup), **Media Player**, **Text Editor**, **Terminal** (with native PowerShell 7 tab `Ctrl+Shift+P`), **Notes**, **Calculator**, **Wayland Lock Screen**, **Login Greeter**, and **First-Run Setup &amp; Transfer Assistant**.
- **Enterprise-Grade Engineering &amp; Honest Proven Benchmarks:** `unsafe_code = "deny"` workspace-wide, `clippy::pedantic` (`-D warnings`), `0600` private IPC sockets and SQLite stores, Polkit-gated `neodesk-helper`, 5 WCAG-checked frosted-glass themes, **19-metric provenance-stamped OS suite (`just bench-os`) + thermally-equalized head-to-head compositor &amp; GPU suite (`benchmarks/bench_compare.py`)** where NeoDesk leads Sway, Labwc, and Weston on Vulkan `vkmark` (`3821`), Vulkan Avg/1%/0.1% Low FPS (`1510` / `1195` / `1059`), p99 frametime (`0.836 ms`), cold start (`5.82 ms`), idle PSS (`7.18 MiB`), and native IPC (`50.8 µs`), plus **physical Thunderbolt 4 direct-link &amp; cluster benchmarks (`reports/thunderbolt-cluster-benchmarks.json`)** proving **`12.35 Gbps`** jumbo-frame networking (`36.6×` Wi-Fi), **`426.7 MiB/s`** SMB3 Target Drive Share writes, **`3.41×`** ETA-work-stealing distributed HEVC `ffmpeg` (`1.05×` faster than the faster laptop alone), and **`17.2 GiB` pooled-VRAM `llama.cpp --rpc`** (`2.94×` prompt / `1.67×` gen on 7B 100% GPU-offloaded) — see [Performance &amp; Benchmarks](wiki/Performance-and-Benchmarks.md) for full methodology and raw numbers.

---

<a id="shortcuts--commands"></a>
## Shortcuts &amp; CLI Commands

| Command | Default Key | What It Does |
|---|---|---|
| `neodesk launcher [QUERY]` | `Super+Space` / `XF86LaunchB` | Spotlight Launcher (apps, FTS5 files, BigInt math, unit conversion, windows) |
| `neodesk shortcuts [toggle\|open\|close]` | `Super+H` / `Super+F1` | Live searchable Keyboard Shortcuts &amp; Help overlay reflecting `shortcuts.toml` |
| `neodesk game-mode [toggle\|on\|off\|status]` | `Super+G` | Toggle NeoDesk Game Mode (VRR, direct scanout, low latency, OLED empty-screen blackout + OSD) |
| `neodesk dock wake` / `toggle` | `Super` (tap) | Wake the orb or open/close the Arc Burst Dock |
| `neodesk switcher [--view grid\|list\|gallery]` | `Alt+Tab` / `Super+Tab` / `XF86LaunchA` | Open Window Switcher with live thumbnails |
| `neodesk snap [open\|left\|right\|...]` | `Super+Alt+S` | Visual Window Snap Zones (`1–8`) or immediate window snap |
| `neodesk explorer [PATH...]` | `Super+E` / `Super+F` | Open Dual-Pane File Explorer |
| `neodesk terminal` | `Super+Return` / `Super+Q` | Open native frosted-glass PTY Terminal (`Ctrl+Shift+P` for PowerShell 7) |
| `neodesk task-manager [TAB]` | `Ctrl+Alt+Delete` | Open 7-tab Task Manager (`processes`, `performance`, `startup`, `users`, `details`, `services`, `health`) |
| `neodesk keyboard [toggle\|flip\|position ...]` | `Super+Ctrl+K` | Toggle resizable tiled Wayland On-Screen &amp; Full-Color Emoji Keyboard (5 layouts) |
| `neodesk clipboard [toggle\|type\|list\|clear]` | `Super+Shift+V` / `Super+Ctrl+V` | Open `0600` SQLite Clipboard History (`Super+Shift+V`), or type clipboard into any window (`Super+Ctrl+V`) |
| `neodesk bar menubar toggle` | `Super+Alt+M` / Top Bar Click | Toggle the 30 px Top Bar Slide-Out Menu Bar &amp; Smart Widget Strip (`⚙` gear customizes widgets &amp; alignment) |
| `neodesk screenshot {screen\|selection\|toolbar\|window\|stop}` | `Alt+Shift+Super+3/4/5`, `Print` | macOS-style screenshots (region, window, freehand lasso, inline annotate/crop) &amp; screen recording |
| `neodesk osd ACTION` | Media / Brightness / Vol keys | Hardware action + frosted-glass OSD card |
| `neodesk power-menu` | `XF86PowerOff` | Lock, Sleep, Restart, Shut down, Log out (`Super+L` locks immediately) |
| `neodesk apps` / `overview` / `emoji` / `colour-picker` | Dock / Launcher *(customizable in `shortcuts.toml`)* | All Applications, Workspace Overview, Emoji Picker, or Screen Colour Picker |
| `neodesk settings [PAGE]` | Dock / Launcher / Bar | Open Settings (24 hardware-adaptive pages including `maintenance`, `keyboard`, `datetime`, `gaming`) |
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

Full command reference: [docs/wiki/CLI-Reference.md](wiki/CLI-Reference.md).

---

<a id="architecture"></a>
## Architecture &amp; Configuration

- **29-Crate Rust Workspace (`crates/`):** 20 packaged native binaries (`neodesk`, `neodesk-comp`, `neodesk-shell`, `neodesk-bar`, `neodesk-explorer`, `neodesk-indexer`, `neodesk-lock`, `neodesk-greeter`, `neodesk-helper`, `neodesk-view`, `neodesk-player`, `neodesk-camera`, `neodesk-edit`, `neodesk-terminal`, `neodesk-notes`, `neodesk-calculator`, `neodesk-store`, `neodesk-setup`, `neodesk-compat`, `neodesk-installer`) + 9 shared/FFI libraries (`neodesk-core`, `neodesk-services`, `neodesk-explorer-core`, `neodesk-compat-core`, `wp`, `wp-sys`, `neodesk-pam`, `gtk4-session-lock`, `neodesk-test-glass`). See [docs/wiki/Architecture.md](wiki/Architecture.md).
- **Configuration:** Hot-reloaded, strictly validated `~/.config/neodesk/config.toml` plus modular companion files (`lock.toml`, `idle.toml`, `night-light.toml`, `oauth.toml`, `/etc/neodesk/greeter.toml`). See [docs/config.md](config.md).
- **Privacy:** Zero telemetry, zero automatic update pings. Optional Spotlight web suggestions (`web_suggestions = false`), local Chromium history lookup (`browser_history = false`), and captive-portal sign-in popups (`open_login_pages = false`) can all be disabled. Wi-Fi/VPN passwords stay in your Secret Service keyring; screenshots and clipboard history remain strictly owner-only on disk.

