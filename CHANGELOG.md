# Changelog

All notable changes to NeoDesk are recorded here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses [Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added

- Project foundation: validated TOML config with documented defaults (`neodesk config check|show|path`), XDG paths,
  a private Unix-socket request protocol, the resident `neodesk warm` host (`neodesk ping`), quality gates, CI and an
  Arch package skeleton.
- Theme engine with five dark-glass themes (Rose Gold, Slate, Powder Blue, Forest Green, Sand) applied to Waybar,
  GTK 3 apps, folder icons, Hyprland borders, mako, kitty, hyprlock, hyprtoolkit apps and SDDM (`neodesk theme`),
  with one-time backups and byte-identical `neodesk theme restore`.
- Live file index (`neodesk indexer`, `neodesk-indexer.service`): names of files and folders in the indexed
  folders, kept current within a second through inotify, rebuilt automatically if missing or corrupt; configurable
  indexed and excluded folders.
- Launcher (`neodesk launcher`): apps, folders, files, websites from Chromium-family browsers, typed web
  addresses, a calculator, web search and live suggestions (only sent when enabled).
- Arc Burst dock (`neodesk dock`): a Siri-style orb that wakes as the pointer approaches and bursts the pinned
  apps onto an arc; All applications (`neodesk apps`) with search, sort, category filters, favourites, pinning
  and uninstalling.
- Settings (`neodesk settings`): Appearance, Dock, Wallpaper, Search & privacy and About, each with Basic and
  Advanced settings; NeoDesk now draws the wallpaper itself (per monitor, slideshow, lock and login images).
- Settings: Network (Wi-Fi with in-place passwords, wired, VPN connect and import, hidden networks, fixed
  addresses, DNS, metered, hardware-address privacy, proxy, sign-in pages) and Bluetooth (pairing with code
  confirmation, connect, forget, battery, trust, visibility, name). The warm host answers NetworkManager's password
  requests and BlueZ pairing requests in a NeoDesk prompt; saved passwords go to the login keyring.
- Settings: Sound (devices, volume, mute, input meter, per-app volume, balance, profiles, device priority, alert
  sounds), Display (resolution, scale, refresh, drag-to-place arrangement, rotation, mirroring, VRR, brightness,
  night light; monitor changes are undone after 15 s unless kept), Power (battery and health, power mode, keep
  awake, idle timers, lid and power-button actions, low-battery action, charge limit where supported), Lock &
  login (lock after idle, lock on sleep, fingerprints, login screen theme and images, wrong-password lockout) and
  Notifications (do not disturb, position, per-app mute, timeout, history).
- Settings: Keyboard & touchpad (layouts and the switch key, key repeat, Caps Lock and Compose, keyboard
  backlight, natural scrolling, tap to click, pointer speed and acceleration, disable while typing, the three-finger
  workspace swipe, and a shortcut editor that overrides shortcuts in `hyprland.lua` without editing it, with Reset)
  and Date & time (time zone, automatic or manual time, time servers, 12/24-hour clock, date format and first day
  of the week).
- Settings: Installed apps (search, sort, filter; Uninstall with a second press and the administrator prompt;
  Modify name, icon, command, working folder, environment, terminal, categories, keywords, hide from menus and
  launch at login through a per-user override that never edits the app's own entry, with Reset to original) and
  Default apps (one row per role with Reset, every file type searchable, Reset all), written to `mimeapps.list` the
  standard way; the terminal role uses `xdg-terminals.list`, which the dock's terminal pin now follows.
- `neodesk migrate [--rollback]`: replaces the desktop-menus prototypes (services, launcher, Waybar menus) with
  NeoDesk and carries the swaybg wallpaper over, keeping every changed file as `.before-neodesk`; rollback
  restores them byte-identical.
- A release workflow (gates, sdist and wheel, checksums, an AUR-ready PKGBUILD, build-provenance attestations, a
  draft release) and `docs/install.md`.
- `neodesk-helper`, a polkit-authorised root helper limited to theming the login screen, removing packages, the
  lid and power-key actions, the low-battery action, the battery charge limit, the wrong-password lockout and the time servers.

### Changed

- Accent text colours are slightly lighter than the design canvas so text keeps WCAG AA contrast on glass over a
  white wallpaper.
