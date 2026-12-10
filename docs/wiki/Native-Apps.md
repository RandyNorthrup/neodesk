# Native Apps

Beyond the core shell and File Explorer, NeoDesk includes a cohesive suite of pure native Rust + GTK 4 desktop applications that share your active glass theme automatically.

---

## Seamless Apps & Game Library (`neodesk-compat`)

Install desktop installers and launch your unified **Steam** and **Heroic** game libraries with zero configuration and zero exposed compatibility jargon. Built-in automatic recipes optimize **Ableton Live**, **FL Studio**, **DaVinci Resolve**, **Affinity Suite**, **Microsoft Office**, **QuickBooks Desktop**, **Adobe Creative**, and PC game launchers, automatically matching your active NeoDesk theme palette.

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/theme-sand-compat.png" alt="NeoDesk Installed Apps & Game Library in Sand Theme" width="88%">
</p>

---

## App Store (`neodesk store`)

An Apple App Store-inspired native frosted-glass storefront with **Editorial Today** showcase cards, authentic full-color OEM icons, rich developer descriptions, horizontal **Graphic Preview** galleries, **Ratings & Reviews**, universal slide-down App Menu integration, zero-idle-CPU event dispatch, and one-click installs across **Arch Official Repos** (`core`/`extra`/`multilib`/`[neodesk]`, including dynamic **OST**), **Flathub** (`flatpak --user`, automatic remote bootstrap — Brave, Slack, Zoom, Heroic Games Launcher, Bottles, Postman, PyCharm), and **Official Vendor Direct** (SHA-256 / SHA-512 verified HTTPS manifests for **Claude Code**, **Antigravity CLI**, **Cursor**, and **Visual Studio Code** — zero pinned versions).

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/app-store.png" alt="NeoDesk App Store" width="88%">
</p>

---

## Task Manager (`neodesk task-manager`, `Ctrl+Shift+Esc`)

A 6-tab Windows 11-inspired native system monitor:
- **Processes** — live CPU, memory, and disk usage with terminate/kill controls
- **Performance** — real-time CPU (per-core), Memory, Disk, Network, and GPU telemetry graphs
- **Startup Apps** — toggle XDG autostart entries
- **Users** — active logged-in sessions
- **Details** — full PID/PPID/state/cmdline table
- **Services** — inspect and control systemd services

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

Every applicable NeoDesk native app (**File Explorer, App Store, Notes, Calculator, Media Player, Image Viewer, Text Editor, Terminal, Camera**) publishes a native `com.canonical.dbusmenu` menu tree to the manual slide-down **App Menu Bar Tray**.

---

## First-Run Setup Wizard (`neodesk setup`)

Guided onboarding wizard for new installs: welcome screen, Wi-Fi connection, 5-theme glass selector, wallpaper picker, keyboard & touchpad tuning, and ready summary.
