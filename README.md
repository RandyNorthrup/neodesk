<p align="center">
  <img src="docs/media/banner.png" alt="NeoDesk — Native Rust & GTK 4 Glass Desktop for Hyprland" width="100%">
</p>

<h1 align="center">NeoDesk</h1>

<p align="center">
  <strong>A pure native Rust &amp; GTK 4 frosted-glass desktop environment for Hyprland on Arch Linux.</strong><br>
  Arc Burst Dock · Top Bar &amp; 6 Control Center Flyouts · Spotlight Launcher · Dual-Pane File Explorer · 22-Page Settings · Task Manager · Wayland Lock Screen &amp; Greeter · Responsive On-Screen &amp; Emoji Keyboard · Native Apps
</p>

<p align="center">
  <a href="https://github.com/RandyNorthrup/neodesk/releases"><img src="https://img.shields.io/github/v/release/RandyNorthrup/neodesk?include_prereleases&style=flat-square&color=d48c9c&label=release" alt="Release"></a>
  <a href="https://github.com/RandyNorthrup/neodesk/releases"><img src="https://img.shields.io/github/downloads/RandyNorthrup/neodesk/total?style=flat-square&color=c47b8c&label=downloads" alt="Downloads"></a>
  <a href="https://github.com/RandyNorthrup/neodesk/stargazers"><img src="https://img.shields.io/github/stars/RandyNorthrup/neodesk?style=flat-square&color=e0a4b2&label=stars" alt="Stars"></a>
  <a href="https://github.com/RandyNorthrup/neodesk/actions"><img src="https://img.shields.io/github/actions/workflow/status/RandyNorthrup/neodesk/ci.yml?branch=main&style=flat-square&label=CI" alt="CI Status"></a>
  <a href="https://securityscorecards.dev/viewer/?uri=github.com/RandyNorthrup/neodesk"><img src="https://img.shields.io/ossf-scorecard/github.com/RandyNorthrup/neodesk?style=flat-square&label=OpenSSF%20Scorecard" alt="OpenSSF Scorecard"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/OSS-Open%20Source%20MIT-2ea44f?style=flat-square" alt="Open Source MIT"></a>
  <img src="https://img.shields.io/badge/Rust-Pure%20Native%20GTK%204-dea584?style=flat-square&logo=rust&logoColor=white" alt="Pure Native Rust + GTK 4">
  <img src="https://img.shields.io/badge/Wayland-Hyprland%20%7C%20Arch%20Linux-1793d1?style=flat-square&logo=archlinux&logoColor=white" alt="Arch Linux & Hyprland">
  <a href="https://github.com/sponsors/RandyNorthrup"><img src="https://img.shields.io/badge/Sponsor-GitHub%20Sponsors-ea4aaa?style=flat-square&logo=githubsponsors&logoColor=white" alt="Sponsor on GitHub"></a>
  <a href="https://www.paypal.com/donate/?hosted_button_id=Q9VC7B42R7K82"><img src="https://img.shields.io/badge/Donate-PayPal-00457C?style=flat-square&logo=paypal&logoColor=white" alt="Donate via PayPal"></a>
</p>

<p align="center">
  <a href="#showcase">Showcase</a> ·
  <a href="#highlights">Highlights</a> ·
  <a href="#install">Install</a> ·
  <a href="#shortcuts--commands">Shortcuts &amp; CLI</a> ·
  <a href="#architecture">Architecture</a> ·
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

### Desktop Gallery

<table>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/settings-appearance.png" alt="NeoDesk Settings (22 Pages)" width="100%"><br>
      <sub><strong>22-Page Settings App</strong> — 5 dark-glass themes, blur &amp; contrast controls</sub>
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
      <sub><strong>6-Tab Task Manager</strong> — Processes, per-core Performance graphs, Startup, Users, Details, Services</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="docs/media/app-store.png" alt="NeoDesk Native App Store" width="100%"><br>
      <sub><strong>Native App Store</strong> — Hand-picked Arch Linux catalog &amp; library management</sub>
    </td>
    <td width="50%" align="center">
      <img src="docs/media/notes.png" alt="NeoDesk Notes" width="100%"><br>
      <sub><strong>NeoDesk Notes</strong> — 3-pane glass notes &amp; checklists backed by 0600 SQLite</sub>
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
</table>

---

<a id="highlights"></a>
## Why NeoDesk

NeoDesk keeps **Hyprland** as your Wayland compositor and replaces every surrounding piece with a single cohesive, **100% pure native Rust + GTK 4** workspace (21 crates, zero Python runtime dependencies, zero Electron/WebView overhead):

- **Core Desktop Shell (`neodesk-shell`):** Arc Burst Dock with Siri-style orb and hover magnification, All Applications grid, Spotlight Launcher (exact BigInt calculator, unit converter, FTS5 file search, window search), Window Switcher (Grid/List/Gallery), Workspace Overview, Window Snap Zones (`1–8`), Clipboard History (`0600` SQLite), Screen Colour Picker, macOS-style Screenshots &amp; Screen Recording, Power Menu, Hardware Key OSD, Wallpaper engine, Notification Daemon (`org.freedesktop.Notifications`), Polkit Auth Agent, Wayland Idle (`ext-idle-notify-v1`), Night Light (`wlr-gamma-control-v1`), and UDisks2 Removable Media.
- **Native Top Bar &amp; Control Center (`neodesk-bar`):** Crisp 1×/2× macOS-style vector icons, Hyprland workspace hover thumbnails, `StatusNotifierItem` tray, and **6 uniform 420 px glass flyouts** (Clock/Calendar/Timers/Alarms + OAuth2 CalDAV/Google/Graph sync, Sound + Per-App WirePlumber Mixer + MPRIS Now Playing, Wi-Fi + Pure-Rust QR Sharing + VPN, Bluetooth, Power + Brightness + Keep Awake + Night Light, Notification Centre).
- **Dual-Pane File Explorer (`neodesk-explorer`):** Multi-tab dual-pane browsing, Home widgets with live Drive Capacity Bars, ICU4X natural sorting, Spacebar Quick Look, zip-slip-safe `.zip`/`.tar.zst` archives, **`bubblewrap` + `libseccomp`** thumbnail sandbox, `FileManager1`, and native **XDG `FileChooser` portal**.
- **Responsive On-Screen &amp; Full-Color Emoji Keyboard (`neodesk keyboard`):** Opens on frame 1 directly into your saved tiled or floating position (`Bottom`, `Top`, `Left`, `Right`, `Floating`), adapts cleanly between Landscape and Portrait geometry, lights up keys live as you type on a physical keyboard, and 3D-flips to a full 10-category **Noto Color Emoji** keyboard.
- **Native Lock Screen &amp; Login Greeter:** Isolated `ext-session-lock-v1` Lock Screen (`neodesk-lock`) with Linux PAM, `faillock`, and Touch ID (`fprintd`), plus native Wayland `greetd` Login Greeter (`neodesk-greeter`).
- **Complete Built-In Apps:** 22-page **Settings**, 6-tab **Task Manager**, **App Store**, **Notes**, **Calculator**, **Image Viewer**, and **First-Run Setup Wizard**.
- **Enterprise-Grade Engineering:** `unsafe_code = "deny"` workspace-wide, `clippy::pedantic` (`-D warnings`), `0600` private IPC sockets and SQLite stores, Polkit-gated `neodesk-helper`, 5 WCAG-checked frosted-glass themes (`rose-gold`, `slate`, `powder-blue`, `forest-green`, `sand`), 914 Rust tests, and automated red-drill verification.

---

<a id="install"></a>
## Requirements &amp; Install

> **Status:** Active pre-release (`0.1.0.dev0`). Full documentation lives in [docs/install.md](docs/install.md) and the [NeoDesk Wiki](docs/wiki/Home.md).

### System Requirements

- **OS &amp; Compositor:** Arch Linux (or Arch-based) with **Hyprland** (Wayland)
- **Runtime Libraries (auto-installed via `PKGBUILD`):** `glib2`, `gtk4>=4.24`, `gtk4-layer-shell`, `cairo`, `libglvnd`, `libnm`, `libsecret`, `libwireplumber`, `graphene`, `gdk-pixbuf2`, `pango`, `fontconfig`, `freetype2`, `harfbuzz`, `pixman`, `sqlite`, `libsoup3`, `libseccomp`, `pam`, `noto-fonts-emoji`
- **Build Dependency:** `rust` (edition 2024, MSRV 1.99)
- **Recommended Optionals:** `networkmanager`, `gnome-keyring`, `bluez`, `pipewire-pulse`, `power-profiles-daemon`, `upower`, `fprintd`, `bubblewrap`, `wl-clipboard`, `grim` 1.5+, `wf-recorder`, `ffmpeg`, `papirus-icon-theme`, `greetd`

### Build &amp; Install Arch Package

```sh
git clone https://github.com/RandyNorthrup/neodesk.git
cd neodesk
version=$(sed -n 's/^pkgver=//p' packaging/arch/PKGBUILD)
work=$(mktemp -d)
cp packaging/arch/PKGBUILD "$work/"
git archive --format=tar.gz --prefix="neodesk-$version/" -o "$work/neodesk-$version.tar.gz" HEAD
(cd "$work" && CARGO_BUILD_JOBS=1 makepkg --syncdeps --install)
rm -rf "$work"
```

### Enable Resident Services

```sh
systemctl --user enable --now \
  neodesk-warm.service \
  neodesk-bar.service \
  neodesk-indexer.service \
  neodesk-explorer.service

neodesk ping          # Verify resident host responds
neodesk config check  # Validate ~/.config/neodesk/config.toml
neodesk setup         # Optional First-Run Setup Wizard
```

See [docs/install.md](docs/install.md) for `greetd` greeter setup, XDG `FileChooser` portal activation, Hyprland keybindings, and clean uninstall instructions.

---

<a id="shortcuts--commands"></a>
## Shortcuts &amp; CLI Commands

| Command | Default Key | What It Does |
|---|---|---|
| `neodesk launcher [QUERY]` | `Super+Space` | Spotlight Launcher (apps, FTS5 files, BigInt math, unit conversion, windows) |
| `neodesk dock wake` / `toggle` | `Super` (tap) | Wake the orb or open/close the Arc Burst Dock |
| `neodesk apps` | `Super+A` | Open All Applications overlay |
| `neodesk overview` | `Super+Tab` | Open Workspace Overview |
| `neodesk switcher [--view grid\|list\|gallery]` | `F3` (`XF86LaunchA`) | Open Window Switcher with live thumbnails |
| `neodesk snap [open\|left\|right\|...]` | `Super+Z` | Visual Window Snap Zones (`1–8`) or immediate window snap |
| `neodesk explorer [PATH...]` | `Super+E` | Open Dual-Pane File Explorer |
| `neodesk settings [PAGE]` | `Super+,` | Open Settings (22 pages: `appearance`, `dock`, `bar`, `network`, `bluetooth`, `sound`, `display`, `power`, `lock`, `notifications`, `keyboard`, `datetime`, `printers`, `users`, `accessibility`, `updates`, `installed-apps`, `default-apps`, `wallpaper`, `screenshots`, `privacy`, `about`) |
| `neodesk task-manager [TAB]` | `Ctrl+Shift+Esc` | Open 6-tab Task Manager (`processes`, `performance`, `startup`, `users`, `details`, `services`) |
| `neodesk keyboard [toggle\|flip\|position ...]` | `Super+Ctrl+K` | Toggle resizable tiled Wayland On-Screen &amp; Full-Color Emoji Keyboard |
| `neodesk emoji` | `Super+.` | Open standalone Emoji &amp; Symbol Picker |
| `neodesk clipboard [toggle\|list\|clear]` | `Super+V` | Open or manage `0600` SQLite Clipboard History |
| `neodesk colour-picker` | `Super+Shift+C` | Open Screen Colour Picker (HEX, RGB, HSL, swatch history) |
| `neodesk screenshot {screen\|selection\|toolbar\|window\|stop}` | `Alt+Shift+Super+3/4/5`, `Print` | macOS-style screenshots (region, window, freehand lasso) &amp; screen recording |
| `neodesk osd ACTION` | Media / Brightness / Vol keys | Hardware action + frosted-glass OSD card |
| `neodesk power-menu` | `XF86PowerOff` | Lock, Sleep, Restart, Shut down, Log out |
| `neodesk view FILE...` | — | Open NeoDesk Image Viewer (off-thread decode, EXIF, 5%–3200% zoom) |
| `neodesk notes` / `calculator` / `store` / `setup` | — | Launch native Notes, Calculator, App Store, or Setup Wizard |
| `neodesk notifications [state\|dnd-toggle\|...]` | — | Inspect or control native desktop notifications &amp; Do Not Disturb |
| `neodesk media [list\|eject TARGET]` | — | List or safely power off UDisks2 removable drives |
| `neodesk theme {list\|apply\|status\|restore}` | — | Manage the 5 glass themes &amp; byte-identical external config backups |
| `neodesk config {check\|show\|path}` | — | Validate or inspect `~/.config/neodesk/config.toml` |
| `neodesk indexer {serve\|search\|status\|rebuild}` | — | Query or manage the live SQLite FTS5 file index |
| `neodesk ping` / `stats` / `--version` | — | Health check, live key-to-screen latency stats, and version |

Full command reference: [docs/wiki/CLI-Reference.md](docs/wiki/CLI-Reference.md).

---

<a id="architecture"></a>
## Architecture &amp; Configuration

- **21-Crate Rust Workspace (`crates/`):** 13 packaged native binaries (`neodesk`, `neodesk-shell`, `neodesk-bar`, `neodesk-explorer`, `neodesk-indexer`, `neodesk-lock`, `neodesk-greeter`, `neodesk-helper`, `neodesk-view`, `neodesk-notes`, `neodesk-calculator`, `neodesk-store`, `neodesk-setup`) + 8 shared/FFI libraries (`neodesk-core`, `neodesk-services`, `neodesk-explorer-core`, `wp`, `wp-sys`, `neodesk-pam`, `gtk4-session-lock`, `neodesk-test-glass`). See [docs/wiki/Architecture.md](docs/wiki/Architecture.md).
- **Configuration:** Hot-reloaded, strictly validated `~/.config/neodesk/config.toml` plus modular companion files (`lock.toml`, `idle.toml`, `night-light.toml`, `oauth.toml`, `/etc/neodesk/greeter.toml`). See [docs/config.md](docs/config.md).
- **Privacy:** Zero telemetry, zero automatic update pings. Optional Spotlight web suggestions (`web_suggestions = false`), local Chromium history lookup (`browser_history = false`), and captive-portal sign-in popups (`open_login_pages = false`) can all be disabled. Wi-Fi/VPN passwords stay in your Secret Service keyring; screenshots and clipboard history remain strictly owner-only on disk.

---

## Development &amp; Quality Gates

```sh
just setup          # Local dev venv + locked test/lint tools + pre-commit hook
just rust           # cargo fmt --check, clippy -D warnings, cargo test (914 tests)
just quality        # Format, lint, strict types, unit/integration/UI tests, security & build
just test-red       # Defect-injection red drills across acceptance criteria
just package        # Build & verify the Arch package in a clean container
```

All tests run inside an isolated PID namespace (`packaging/test-scope.sh`) with a private `HOME`, private headless Sway compositor, and private D-Bus so tests never touch your active desktop session. Contributor &amp; agent rules live in [AGENTS.md](AGENTS.md).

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

## License &amp; Security

- **License:** MIT — see [LICENSE](LICENSE) (File Explorer third-party notices in `crates/neodesk-explorer/NOTICE.md`).
- **Security:** Responsible disclosure policy in [SECURITY.md](SECURITY.md).
- **Changelog:** Tracked in [CHANGELOG.md](CHANGELOG.md).
