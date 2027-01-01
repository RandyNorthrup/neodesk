# Native Apps

Beyond the core shell and File Explorer, NeoDesk includes a cohesive suite of pure native Rust + GTK 4 desktop applications that share your active glass theme automatically.

---

## Seamless Windows Apps, 43-System Native Console ROMs & Gaming Hub (`neodesk-compat`)

Double-click any Windows installer/portable `.exe`/`.msi` **or** any console ROM file directly in File Explorer to launch and run it as a native NeoDesk app with zero configuration and zero exposed technical jargon:

- **1-Click Native-Feel Windows Apps:** Pure-Rust static PE32/PE32+/MSI/CLR/`VS_VERSION_INFO`/import/installer/anti-cheat inspection (`neodesk-compat-core`) automatically identifies apps, synthesizes a zero-config runtime plan, runs portable executables in-place so sibling DLLs work immediately, registers newly installed Start Menu `.lnk` shortcuts + real embedded `.exe` icons automatically, syncs HiDPI + ClearType + your active NeoDesk glass theme palette, and exposes app actions right in NeoDesk's existing **Top Bar Slide-Out Menu Bar Tray** (`Super+Alt+M`).
- **Native 1-Click Console ROM Execution (43 Systems):** Run NES, SNES, N64, GameCube, Wii, Wii U, Switch, GB/GBC/GBA, NDS/3DS, PS1/PS2/PS3/PSP/Vita, Master System, Game Gear, Genesis/Mega Drive, 32X, Sega CD, Saturn, Dreamcast, Atari 2600/5200/7800/Lynx/Jaguar, PC Engine/CD, Neo Geo/Pocket, WonderSwan, 3DO, Xbox/360, Arcade, C64, Amiga, DOS, and ScummVM titles natively via bounded cartridge/disc header disambiguation (including automatic provisioning of the official upstream **RPCS3** Linux AppImage from `RPCS3/rpcs3-binaries-linux` with dark zero-popup configuration and native Linux **`xenia_canary`** Vulkan builds). Every ROM file shows its own crisp **scalable console MIME SVG icon** in File Explorer and across the OS, and exposes live settings (**Save/Load State, Fast Forward, Rewind, Pause, Reset, Screenshot, Fullscreen, Video/Shader controls**) right in NeoDesk's **Top Bar Slide-Out Menu Bar Tray**.
- **Optional Console Firmware Setup:** Systems that require console BIOS/firmware (e.g. PS1, PS2, Saturn, Dreamcast, GBA, Sega CD, NDS, Switch) are clearly documented as optional setup items inside **Settings → Gaming & Consoles** and the **Consoles & Firmware** tab of `neodesk-compat`, with plain-English legal instructions for dumping from your own hardware and 1-click import into NeoDesk's unified firmware vault.
- **Built-In NeoDesk Games Hub, Scripted Game Installer Engine & Runner Manager (`neodesk games`):** Replaces external third-party game managers directly inside NeoDesk OS with a clean separation from App Store — install PC storefronts and native game launchers in one place via **App Store → Gaming**, then organize, configure, and launch your entire **Steam**, **Epic Games**, **GOG**, **Amazon Games**, **Minecraft (native & Flatpak Prism Launcher instances with icons & playtime)**, native Linux, standalone Windows, and **43-system Console ROM** library in **NeoDesk Games**. Includes a pure-Rust YAML/JSON scripted game installer engine (`--install-script`), live community game catalog search (`--search-games`), a built-in GE-Proton/Steam Proton/Wine 11/DXVK/VKD3D-Proton/`umu-run` Runner Manager (`--runners`), full per-game Gamescope/MangoHud/DLL-override/env tuning, **63 automatic app recipes**, automatic orphan `.desktop` launcher pruning, 1-click **Diagnostics & Support** export (`neodesk diag`), and 1-click Game Mode (`/dev/ntsync` + `scx_lavd`).

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/theme-sand-compat.png" alt="NeoDesk Games Hub in Sand Theme" width="88%">
</p>

---

## App Store (`neodesk store`), Microsoft Store & Google Play Store

NeoDesk OS integrates native Linux, Windows, and Android storefronts seamlessly into Applications:
- **NeoDesk App Store (`neodesk store`):** Apple App Store-inspired native frosted-glass storefront with **Editorial Today** showcase cards, full-color OEM & Fluent icons, **Graphic Preview** galleries, **Ratings & Reviews**, and one place to install/update apps across **Arch Official Repos** (`core`/`extra`/`multilib`/`[neodesk]`), **Flathub**, **11 Built-In 1-Click PC Storefronts** (`neodesk-store --category gaming`), and **Official Vendor Direct** manifests (Claude Code, Antigravity CLI, Cursor, Visual Studio Code).
- **Microsoft Store (`neodesk store --msstore-app` / `org.neodesk.MicrosoftStore.desktop`):** Dedicated Windows 11 Fluent/Mica dark Store application featuring a slim `76 px` left icon rail (`Home`, `Apps`, `Gaming`, `Library`), live `storeedgefd.dsx.mp.microsoft.com` catalog search, circular Microsoft Account OAuth profile badge, official Win32 (`XP*`) SHA-256 verification, and Microsoft Root 2011 CA-pinned MSIX/APPX (`9*`) FE3 installation with automatic Applications menu launchers and 1-click uninstall.
- **Google Play Store & Invisible Android Runtime (`org.neodesk.GooglePlayStore.desktop`):** Built-in GApps + Google Play Store with GSF device certification (`neodesk-compat --certify-play-device`) and real-time `neodesk-android-sync.service` that automatically registers every app installed from Google Play Store or sideloaded `.apk`/`.xapk`/`.apkm`/`.apks` directly in Applications with extracted icons and full 10/10 bare-metal hardware I/O (FUSE `$HOME`, Vulkan/GLES, audio/mic, Bluetooth/BLE, USB Host, V4L2 camera, clipboard).

| App Store — Featured Showcase | App Store — Unified Gaming & Storefronts |
|---|---|
| ![NeoDesk App Store](https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/app-store.png) | ![NeoDesk App Store Gaming](https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/app-store-gaming.png) |

---

## Hardware, Cluster & Everyday Utilities

- **Device Manager (`neodesk devices`):** Native Windows-style frosted-glass hardware tree with PCI/USB vendor/device ID resolution, problem-device alerts, 4-tab Properties inspector, and safe `neodesk-helper` rescan/driver actions.
- **Target Drive Share (`neodesk drive-share`):** Expose selected drives read/write over direct Thunderbolt 4 / USB-C (`SMB3 fruit:aapl`, `426.7 MiB/s` verified writes) strictly while enabled, accessible from Windows, macOS, iOS, iPadOS, and Linux.
- **Thunderbolt Supercomputer Cluster (`neodesk cluster`):** Pool multi-device CPU, RAM, and GPU VRAM over direct Thunderbolt 4 (`12.35 Gbps`) for ETA-work-stealing distributed `ffmpeg` encodes, pooled-VRAM `llama.cpp --rpc` local LLMs, and Moonlight GPU offload.
- **Camera (`neodesk camera`) & Text Editor (`neodesk edit`):** Native frosted-glass V4L2 Photo Booth/Video Recorder and tabbed syntax-aware Text & Codepad Editor.
- **Terminal (`neodesk terminal`) & PowerShell 7 (`Ctrl+Shift+P`):** Built-in native PowerShell 7 profile tab alongside Bash/Zsh/Fish inside the frosted-glass Wayland terminal.

---

## Terminal (`neodesk terminal`)

A pure-Rust native GTK 4 Wayland terminal built to be your daily driver (replacing external Kitty):
- **Ultra-Slim 26 px Top Strip:** Discreet macOS/Kitty-style window handle with inline multi-tab pills (inheriting CWD) and compact `+ / □ / ×` controls verified cleanly at `1×` and `2×` Retina scales.
- **Cached 2× HiDPI Live Theme-Synced Arc Burst Eclipse Watermark:** Displays your active theme's centered Arc Burst Eclipse wallpaper behind translucent terminal text using a cached surface blit and switches automatically via `gio::FileMonitor` whenever you change themes.
- **Zero-Tear 60 FPS Rolling & Full VT100/VT220/xterm-256color/TrueColor TUI Support:** Double-buffered `DEC 2026` synchronized-output snapshots, per-row vertical clipping, bounded PTY chunk draining, anchored scrollback while output rolls, `DECSTBM` scroll regions, `tab_stops`/`CHT`/`CBT`, `IRM` insert mode, `DECOM` origin mode, `DECRQM`, SGR mouse forwarding, bracketed atomic paste (`Ctrl+Shift+V` / `Super+V` with escape-injection sanitization), clean `Ctrl+Click` URL opening on release, inline `Ctrl+Shift+F` search, 10,000-line scrollback, and drag-and-drop shell-quoted file paths.

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/terminal.png" alt="NeoDesk Terminal with Live Theme-Synced Arc Burst Eclipse Watermark" width="88%">
</p>

---

## Task Manager (`neodesk task-manager`, `Ctrl+Alt+Delete` or `Ctrl+Shift+Esc`)

A **7-tab** Windows 11-inspired native system monitor:
- **Processes** — live CPU, memory, and disk usage with terminate/kill controls
- **Performance** — real-time CPU (per-core), Memory, Disk, Network, and GPU telemetry graphs
- **Startup Apps** — toggle XDG autostart entries
- **Users** — active logged-in sessions
- **Details** — full PID/PPID/state/cmdline table
- **Services** — inspect and control systemd services
- **Health & Security** — live CNSA 2.0 TLS/SSH, LUKS2, firewall, kernel sync, and systemd service health checks

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/task-manager.png" alt="NeoDesk Task Manager" width="88%">
</p>

---

## Notes (`neodesk notes`) & Calculator (`neodesk calculator`)

| NeoDesk Notes (3-Pane Glass Editor, `0600` SQLite) | NeoDesk Calculator (Standard, Scientific, Programmer, Converters) |
|---|---|
| ![NeoDesk Notes](https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/notes.png) | ![NeoDesk Calculator](https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/calculator.png) |

- **Notes:** Folders, pinned notes, checklist toggles (`Ctrl+Shift+L`), headings/bold/italic formatting, Copy Markdown, instant search, and Recently Deleted recovery — stored privately on disk in `0600` SQLite.
- **Calculator:** Windows 11 Fluent glass layout with Standard, Scientific, Programmer (HEX/DEC/OCT/BIN), and Unit Converter modes plus calculation history and memory registers.

---

## Media Player (`neodesk play`) & Image Viewer (`neodesk view`)

| Media Player (Arc-Curved Floating Deck in Slate) | Image & PDF Viewer (Welcome, Drag-and-Drop & Inline Markup) |
|---|---|
| ![NeoDesk Media Player](https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/media-player.png) | ![NeoDesk Image Viewer](https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/image-viewer.png) |

- **Media Player:** Hardware-accelerated GTK 4 video & audio playback with a frosted-glass **arc-curved floating transport deck** and interactive seek scrubber positioned cleanly over the bottom Arc Burst dock, plus full slide-down App Menu support.
- **Image & PDF Viewer:** Opens directly into a file-chooser & drag-and-drop welcome screen when launched without arguments, supporting PNG, JPEG, GIF, WebP, AVIF, HEIC, JPEG XL, SVG, TIFF, BMP, and PDF with off-main-thread decoding, `5%`–`3200%` zoom, inline Markup & Crop, and slide-down App Menu controls.
  - `←` / `→`, `Space` / `Backspace`, scroll wheel: browse folder in natural order (`img2` before `img10`)
  - `F` or double-click: toggle fit-to-window vs 1:1 actual size · `R` / `Shift+R`: rotate · `M`: Markup & Crop · `E`: open in GIMP · `F11`: fullscreen

Every applicable NeoDesk native app (**File Explorer, App Store, Notes, Calculator, Media Player, Image Viewer, Document Viewer, Text Editor, Terminal, Camera**) publishes a native `com.canonical.dbusmenu` menu tree to the always-available **Slide-Out Menu Bar & customizable Smart Widget Strip**.

---

## First-Run Setup & Cross-OS Data Restore Wizard (`neodesk setup`)

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/setup-transfer.png" alt="NeoDesk Onboarding Transfer Your Data Assistant" width="88%">
</p>

Guided 7-step frosted-glass onboarding wizard launched automatically on first login after OS setup (and anytime via `neodesk setup --restore` or **Settings → Users & accounts**):

1. **Choose Your Glass Theme** (live recolouring across all 5 built-in themes + Reduced Animations toggle)
2. **Pick a Wallpaper** (defaults cleanly to the theme-matched 4K Arc Burst Eclipse wallpaper)
3. **Display & Night Light** (Wayland gamma warmth schedule + 12h/24h clock)
4. **Security & Lock Screen** (auto-lock timeout & Touch ID / fingerprint unlock)
5. **Mandatory System Components** (verifies and installs all core desktop & gaming components)
6. **Transfer Your Data (Optional):** Restore from any attached **Windows OS drive**, **Windows File History / Backup**, **macOS OS drive**, **macOS Time Machine** (`Backups.backupdb` & APFS `*.backup`), **Linux drive**, or custom backup folder:
   - **Encrypted Drive Support:** Detects **BitLocker**, **FileVault 2 (APFS / CoreStorage)**, and **LUKS/LUKS2** volumes automatically and unlocks them strictly **read-only** inline using your recovery key or password (passed over stdin to `neodesk-helper`, never logged or placed in process arguments).
   - **Flexible Multi-User Mapping:** Select any combination of discovered Windows/Mac user profiles to restore into your active NeoDesk account or automatically create brand-new local NeoDesk user accounts with proper ownership.
   - **Complete Mapping:** Restores personal files (`Desktop`, `Documents`, `Downloads`, `Pictures`, `Music`, `Videos`/`Movies`, `Fonts`, `Wallpapers`), browser profiles & bookmarks (`Chrome`, `Brave`, `Edge`, `Vivaldi`, `Chromium`, `Firefox` with automatic `profiles.ini` path normalization, `Safari` bookmarks + HTML export — skipping transient caches), app & developer settings (`VS Code`, `Cursor`, `.ssh` with strict `0700`/`0600` perms, `.gitconfig`, `.gnupg`, `Thunderbird`, `OBS Studio`, `Blender`, `GIMP`, `VLC`, `Obsidian`, `RetroArch` saves/states/firmware, PC Game Saves), installs matched native NeoDesk packages, notes Windows-ready apps, and saves a Desktop `NeoDesk Migration Summary.md`.
7. **Finalize & Launch NeoDesk:** Displays your full setup summary, runs any chosen data transfer with a live progress bar, cleans up temporary read-only mounts, and launches your desktop.
