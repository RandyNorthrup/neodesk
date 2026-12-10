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

A curated native Arch Linux App Store organized by category (`Featured`, `Browsers & Chat`, `Productivity`, `Media & Audio`, `Graphics & Design`, `Development`, `Gaming`, `Utilities`) with `Installed` and `Updates` views and live pacman package integration.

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

## Image Viewer (`neodesk view`)

Hardware-accelerated, off-main-thread image viewer supporting PNG, JPEG, GIF, WebP, AVIF, HEIC, JPEG XL, SVG, TIFF, and BMP with automatic EXIF orientation:

- `←` / `→`, `Space` / `Backspace`, scroll wheel: browse folder in natural order (`img2` before `img10`)
- `F` or double-click: toggle fit-to-window vs 1:1 actual size
- `+` / `−`, `Ctrl+Scroll`, touchpad pinch: zoom `5%` to `3200%` anchored under the cursor; drag to pan
- `R` / `Shift+R`: rotate view without modifying the file
- `E`: open in GIMP · `Ctrl+Enter`: reveal in File Explorer · `F11`: fullscreen

---

## First-Run Setup Wizard (`neodesk setup`)

Guided onboarding wizard for new installs: welcome screen, Wi-Fi connection, 5-theme glass selector, wallpaper picker, keyboard & touchpad tuning, and ready summary.
