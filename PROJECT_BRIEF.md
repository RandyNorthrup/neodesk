# Project brief — NeoDesk

> **Historical Archive Notice (`v0.1.0` Product Contract, 2026-11–2026-12):** This document records the original `v0.1.0` product contract and early scope expansions (including early Hyprland/Python prototype context). NeoDesk OS (`v0.2.8+`) has since graduated to a 29-crate pure native Rust + GTK 4 OS with its own Wayland compositor (`neodesk-comp`), `slate` default theme, floating modal dialogs, Microsoft Store & Google Play Store integration, OAuth Calendar & Reminders, and Ed25519 PGP + ML-DSA-87 signed package repos. For current specifications see [`README.md`](README.md), [`ROADMAP.md`](ROADMAP.md), [`docs/config.md`](docs/config.md), and [`TRACKER.md`](TRACKER.md).

| Field | Value |
|---|---|
| Status | Confirmed |
| Product owner | Randy Northrup (GitHub: RandyNorthrup) |
| Technical owner | Randy Northrup; implementation by the coding agent under owner review |
| Last confirmed | 2026-11-19; scope corrected by the owner 2026-11-20 (own bar replacing Waybar; recreate, never replace; everything in v0.1.0, fully implemented and polished); expanded 2026-12-07 (full pure-Rust 25-crate desktop suite: Camera, Media Player, PDF Preview + Markup, Text Editor, PTY Terminal, full XDG Portals, event-driven Privacy Dots, Disks/SMART, Security Posture, Accessibility Magnifier & Keyboard Assists, zero-idle-CPU hardening); expanded 2026-12-08 (standalone pure-Rust Wayland compositor `neodesk-comp`, native Windows app & Game Mode subsystem `neodesk-compat`, turnkey 1-command Arch install, and standalone bootable **NeoDesk OS** Arch-based distro with silent UEFI+Legacy BIOS Sand boot, Sand-themed GUI installer `neodesk-installer` with background partitioning + parallel optional app bundles + LUKS2 256-bit Recovery Keys, performance/gaming kernel tuning, and NSA CNSA 2.0 / NIST FIPS 203-205 Post-Quantum Cryptography compliance); expanded 2026-12-12 (type the clipboard on Super+Ctrl+V, every screen size, refresh rate and touch, aarch64 devices: the owner's Switch on L4T Linux and phones that boot mainline Linux) |
| Decision authority | Randy Northrup resolves scope, security and release conflicts |

## Executive contract

- **Problem:** Randy's Hyprland desktop on Arch (a T2 MacBook Air) depends on a set of custom desktop components —
  a Spotlight-style launcher, a file-name indexer, a window switcher, on-screen key overlays, Waybar flyout menus
  and an image viewer — that exist only as Python prototypes in `~/.local/lib/desktop-menus` and
  `~/.local/lib/image-viewer`. They hard-code his home paths and call Hyprland-only commands, live outside version
  control, have no tests, and cannot be installed on his other Linux PCs or by anyone else.
- **Why now:** the prototypes have proven the designs in daily use; the owner wants to reuse them on his other
  machines and publish them, and each further feature added to the prototypes increases the cost of moving later.
- **First useful release (v0.1.0):** installed from a package and replacing the prototypes it covers:
  - the **theme engine** with five dark-glass themes (Rose Gold default, Slate, Powder Blue, Forest Green, Sand)
    applied desktop-wide;
  - the **Arc Burst dock / start menu**: a Siri-waveform orb at the bottom centre that wakes on approach or a wake
    key and bursts the pinned apps out onto an arc, with **All applications** as a centred overlay;
  - the **launcher** (the dock's search; also Super+Space / F4) — apps, files and folders, websites from browser
    history and bookmarks, typed web addresses, Google web search with live suggestions, calculator, usage ranking —
    backed by the **file indexer**;
  - **Settings** as a centred overlay with **every page fully built** (see "Settings contents" below), each with
    Basic settings shown first and Advanced settings in an expandable section. Settings sits alongside the
    flyouts; it does not replace them (owner, 2026-11-20);
  - **NeoDesk's own bar, replacing Waybar**, recreated exactly: the same layout and look, the same flyouts
    (Wi-Fi/VPN with password agent, Bluetooth, audio, battery/power, clock/time), Waybar's tooltips, the same tray
    and menus, and the same workspace hover thumbnails (`waybar-workspace-preview`). It replaced Waybar on the owner's
    machine on 2026-11-20 (`neodesk migrate --bar`, with rollback);
  - the rest of the desktop-menus prototypes, recreated exactly (owner, 2026-11-20: everything in v0.1.0): the
    **power menu** on the power key, the **window switcher** (Mission Control key), the **key OSD** for the
    brightness, volume and media keys, and the **image viewer** (the default app for images);
  - **the rest of a complete desktop environment** (owner, 2026-11-22: "add all of them"), native like everything
    else: a **notification daemon and notification centre** (replacing mako), the **lock screen** (replacing
    hyprlock), **idle management** (replacing hypridle), the **polkit authentication agent** (replacing
    hyprpolkitagent), the **login screen** (replacing SDDM), a **workspace overview**, **clipboard history**, a
    **screenshot and screen-recording tool**, an **emoji picker**, a **colour picker** and an **on-screen keyboard**.
    The first five recreate what the owner has today, exactly; the other six have no existing look, so each one's
    design is agreed with the owner before it is built;
  - **native desktop apps, portals & enterprise diagnostics** (owner, 2026-12-06/07: "all of it get started", with performance and resource preservation as a top priority): **Image & PDF Preview** with inline markup/crop/share (`neodesk-view`), **Camera & Photo Booth** (`neodesk-camera`), **Media Player** (`neodesk-player`), **Text & Codepad Editor** (`neodesk-edit`), **Frosted-Glass PTY Terminal** (`neodesk-terminal`), **Notes** (`neodesk-notes`), **Calculator** (`neodesk-calculator`), **App Store** (`neodesk-store`), **First-Run Setup Wizard** (`neodesk-setup`), full **XDG Desktop Portals** (`FileChooser`, `Settings` v2, `Inhibit` v3, `Screenshot` v2), **event-driven `inotify` mic/camera privacy indicators**, **solar Night Light** & **DDC/CI external monitor brightness**, **File Explorer AQS search & virtual archive inspection**, on-demand **Disks/SMART/Snapshots** and **Security/Firewall posture**, and **Accessibility** screen magnifier + Sticky/Slow/Bounce keys — all engineered for ~0% idle CPU and minimal RSS;
  - **OS-Wide Performance & Benchmarking Mandate (owner, 2026-12-08 — no exceptions):** Every component, process, service, click, drag, drop, transition, compositor frame, file operation, boot phase, and gaming workload (1%/0.1% frame-time lows, input-to-photon latency, idle CPU/RSS) must be continuously measured, benchmarked, and dialed to peak production efficiency so NeoDesk OS beats every competing desktop and gaming OS across the board.
  - **Tiling window management (owner, 2026-12-11):** every window tiles in the dwindle tree of NeoDesk's own Smithay compositor (`neodesk-comp`, owner pivot 2026-12-07); no window floats ever — snaps, the scratchpad and pointer drags reorder tiles instead of floating, and window gaps are small and user-configurable.
  - **Type the clipboard (owner, 2026-12-12):** a native action types the clipboard's text into the focused window as
    keystrokes, characters outside the active keyboard layout included; line breaks are typed as Enter without a
    confirmation, Esc stops typing, and nothing is typed while the session is locked. Default key: Super+Ctrl+V.
  - **Every screen, refresh rate and touch (owner, 2026-12-12):** every surface is responsive and polished from phone
    and Nintendo Switch screens through tablets, laptops of every size and widescreens to multi-monitor setups, at
    each display's own scale and refresh rate (variable refresh included); touchscreens work natively (tap, drag,
    long-press, edge swipes, pinch, the on-screen keyboard) with motion that tracks the finger.
  - **Multiple monitors (owner, 2026-12-12):** every monitor is its own workspace: windows tile on the workspace their
    monitor shows and never span monitors (with no floating windows, nothing straddles an edge). Pressing `Super + N`
    (or clicking workspace `N` on a monitor's bar) while active on monitor A swaps A's workspace with monitor B's if
    `N` is currently shown on B (keeping focus on A), or opens/switches to `N` on A and parks A's previous workspace in
    the background when it has open windows. Every monitor's bar displays all workspaces (click to switch/swap, hover
    to preview), highlighting the workspace shown on that monitor and subtly highlighting workspaces active on other
    monitors. A configurable primary display (Settings > Display; defaulting to the built-in panel when enabled, else
    the largest external monitor) hosts the full lock and login UI while secondary displays show a clean wallpaper
    backdrop. Any monitor can instead mirror any other: one source can feed several mirrors, and separate mirror pairs
    can run at once.
  - **aarch64 devices (owner, 2026-12-12):** NeoDesk boots as a real Linux session, never nested inside Android, on
    the owner's Nintendo Switch running L4T Linux (switchroot), and on a phone only once its model boots a mainline
    Linux kernel. The owner's phones are recent Galaxy S/Note models, which mainline Linux mostly does not support
    today, so phones wait until a model is confirmed bootable. Which L4T distribution the Switch runs, and whether its
    graphics stack can host `neodesk-comp`, is still to be checked.
  - one config file for all of it.
- **Success measures** (all measured on the owner's T2 MacBook Air, the reference machine):
  - launcher window visible ≤ 150 ms after the key press (p95, built-in timing over 50 opens);
  - results updated ≤ 50 ms after a keystroke (p95, benchmark with ≥ 20 000 history rows and ≥ 10 000 files);
  - a created/renamed/deleted file is searchable/gone ≤ 1 s later (integration test);
  - the dock's burst animation and overlays hold ≥ 55 fps on the reference machine (frame timing during the
    animation) and the orb's idle animation stays under 5 % of one CPU core;
  - switching theme restyles every themed surface listed under Experience, without logging out, in ≤ 3 s;
  - v0.1.0 installs from its PKGBUILD on a clean Arch machine by following only the README;
  - the prototype launcher is removed from the owner's machine and Super+Space/F4 run NeoDesk;
  - every quality gate passes in CI on the release tag.
- **Non-goals:** a floating window manager (every window tiles, see Tiling window management above; Hyprland remains only as the legacy fallback session while `neodesk-comp` is certified); redesigning any existing component: NeoDesk recreates what
  the owner built, same look and behaviour, and changes it only when he asks; Firefox support in v0.1.0; non-Arch distributions and non-Hyprland compositors being tested or
  promised in v0.1.0; light themes (except File Explorer's own light palette, owner 2026-11-23); Shift+click
  quick-action menus on dock
  icons (rejected in design review); telemetry of any kind.
- **Failure conditions:** slower or less reliable than the prototype it replaces; Super+Space left without a
  working launcher; installation that only works on the owner's machine; browser data or typed queries leaving
  the machine other than the documented Google suggestion requests.

## People

- Primary and secondary users: primary — the owner, on his Arch + Hyprland PCs. Secondary — other Linux users who
  find the public repository and install it themselves (public-friendly, no support promise).
- Excluded users: users of other compositors/distros in v0.1.0 (code must not preclude them later); users wanting a
  full desktop environment.
- Accessibility, language, device, and connectivity needs: keyboard-only operation; screen-reader names; WCAG AA
  contrast; reduced-motion respect; English UI only; works offline (web features degrade quietly); laptop and
  desktop screens at 1× and 2× scale.
- Product, engineering, design, security, operations, support, and release owners: all the owner; the agent
  implements, the owner reviews and merges.
- Approvers and external stakeholders: none. The AUR package listing requires the owner's AUR account (see ledger).

## Scope and journeys

- Critical journeys, in priority order:
  1. Press Super+Space (or F4), type part of an app name, Enter → the app launches; same key again closes.
  2. Type part of a file or folder name → it opens in its default app; Ctrl+Enter shows it in the file manager.
  3. Type a site name, address or search → open a site from history/bookmarks, a typed address, a Google search
     or a live suggestion in the default browser; Ctrl+Enter copies the link.
  4. Type arithmetic → the answer shows; Enter copies it.
  5. Create, rename or delete a file → the launcher reflects it within 1 s, with no manual reindex.
  6. Move the pointer toward the bottom centre or press the wake key → the orb grows; click it → the apps burst out
     onto the arc; click an app → it launches and the dock folds back into the orb. Open apps have tiles with a
     running badge; Super+M (or an app's own minimise, where Hyprland reports it) hides a window into the dock,
     and its tile brings it back onto the workspace shown (owner, 2026-11-29).
  7. Click All applications → a centred overlay lists every app; search, sort and filter by category; right-click an
     app to favourite, pin/unpin or uninstall it; the star flips to Favorites; click an app to launch it.
  8. Open Settings → Appearance, pick a theme → the whole desktop restyles; Settings → Apps → Installed apps →
     Uninstall → Confirm removes an app (administrator prompt when required); Modify changes its name, icon or
     command, and Reset to original undoes it; Apps → Default apps sets or resets the app for a role or file type.
  9. Every Settings page changes the real system setting it shows, and the change survives a reboot.
  10. Install NeoDesk on another Arch machine from the package and bind the keys from the README.
- Must-have capabilities (v0.1.0): launcher; indexer service; theme system with rose gold default; TOML config with
  documented defaults; warm-start service so the launcher opens within budget; systemd user units; PKGBUILD;
  Hyprland binding instructions; Chromium-family browser data (Chrome, Chromium, Brave, Edge, Vivaldi).
- Settings contents (all in v0.1.0; Basic first, Advanced expandable on each page):
  - **Appearance** — Basic: theme (five built-in), icon theme, font and text size, animations on/reduced/off.
    Advanced: glass blur strength and transparency, corner radius, cursor theme and size, per-surface theming
    toggles (Waybar, GTK apps, terminal, lock and login screens).
  - **Dock** — Basic: pinned apps and their order, wake key, wake on approach on/off. Advanced: wake distance, orb
    size, arc spacing and magnification, animation speed, which monitor shows the dock.
  - **Wallpaper** — Basic: image or colour, fit. Advanced: per-monitor wallpaper, slideshow folder and interval,
    separate lock-screen and login-screen wallpaper.
  - **Network** — Basic: Wi-Fi on/off, available networks (connect, forget, password prompt), wired status, VPN list
    with connect/disconnect. Advanced: per-connection IPv4/IPv6 (DHCP or manual address, gateway, DNS), metered
    connection, MAC address randomisation, hidden networks, auto-connect, proxy, VPN import (.ovpn and NetworkManager
    VPN types), captive-portal login.
  - **Bluetooth** — Basic: on/off, paired and nearby devices (pair with code confirmation, connect, disconnect,
    forget), battery level where reported. Advanced: discoverable, adapter name, auto-connect per device, trusted
    devices, audio profile/codec per device.
  - **Sound** — Basic: output and input device, volumes, mute, input level meter. Advanced: per-app volume, balance,
    device profiles, device priority (which device is default when several are connected), alert sounds.
  - **Display** — Basic: resolution, scale, brightness, night light on/off. Advanced: refresh rate, arrangement of
    several monitors (drag to place), rotation, mirroring, variable refresh rate, night light schedule and colour
    temperature. Applied through the compositor backend; changes revert automatically after 15 s unless kept.
  - **Power & battery** — Basic: battery status and health, power profile, keep awake, lid-close action, screen-off
    and sleep timers. Advanced: power-button action, idle-lock timeout, suspend behaviour, battery charge limit where
    the hardware supports it, low-battery action.
  - **Lock & login** — Basic: lock after idle, lock on suspend, fingerprint enrolment and removal. Advanced: login
    screen theme and wallpaper, failed-attempt lockout, show user list.
  - **Notifications** — Basic: do not disturb, notification position. Advanced: per-app allow/mute, timeout, history.
  - **Keyboard & touchpad** — Basic: keyboard layout, key repeat delay and rate, natural scrolling, tap to click,
    pointer speed. Advanced: multiple layouts and the switch shortcut, Caps Lock and Compose key options, keyboard
    backlight, disable touchpad while typing, gestures, acceleration profile, keyboard shortcuts editor.
  - **Date & time** — Basic: time zone, automatic time, 12/24-hour clock. Advanced: time servers, manual date and time
    when automatic is off, first day of week, date format.
  - **Printers & scanners** (CUPS), **Users & local accounts**, **Accessibility** (Orca, WCAG AAA high contrast, text scale/magnifier, sticky/slow/bounce keys), and **System updates** (`pacman` + AUR pending updates & optional bar badge) — added 2026-12-03.
  - **Search & privacy** — Basic: web suggestions on/off (states that typed text goes to Google), browser history on
    /off. Advanced: indexed folders and exclusions, browsers to read, clear launcher usage history, rebuild the index.
  - **Apps** — a submenu with two pages:
    - **Installed apps**: search, sort and filter; per app **Uninstall** (as designed: confirmation, admin prompt) and
      **Modify**, which edits the app's properties through a per-user override of its desktop entry (the original is
      never edited, so "Reset to original" removes the override): display name, icon, command and arguments,
      working folder, environment variables, run in a terminal, categories and search keywords, hide from menus,
      launch at login.
    - **Default apps**: Basic — one row per role (web browser, mail, calendar, music, video, images, PDF and
      documents, text editor, code editor, file manager, terminal, archives) with a dropdown of capable apps and a
      Reset button (back to the system default). Advanced — every file type, searchable, each with set/reset, and
      Reset all. Writes `mimeapps.list` the standard way, so every app respects it.
  - **About** — device name, OS and kernel, hardware, storage use, NeoDesk version.
- Later capabilities: the window switcher (grid/list/gallery), key OSD (brightness, keyboard backlight, volume,
  media) and image viewer with Edit in GIMP, once planned for v0.2.0, are in v0.1.0 (owner, 2026-11-20). **Later
  milestones** — Firefox history, other compositors via standard
  Wayland protocols, other distributions.
- Inputs, outputs, imports, exports, and integrations: reads installed `.desktop` entries, the home folder tree,
  Chromium-family `History`, `Favicons`, `Bookmarks`/`AccountBookmarks`; sends typed text to Google's suggestion
  endpoint when enabled; launches apps/files/URLs through GIO defaults (`mimeapps.list`); copies to the clipboard
  via `wl-copy`; shows files via `org.freedesktop.FileManager1`.
- Offline and degraded-mode behavior: everything except suggestions works offline; a failed suggestion request shows
  no suggestions and no error; a missing browser profile or locked database is skipped; if the indexer is not
  running the launcher still searches the last index and says nothing is wrong unless the index is missing, in
  which case it states that file search is unavailable.
- Migration and compatibility commitments: on v0.1.0 acceptance the prototype launcher, `file_index.py`,
  `web_index.py` and `file-index.service` are removed and keybindings point at NeoDesk (owner chose immediate
  replacement; rollback below). Other prototypes keep running from `~/.local/lib/desktop-menus` until their
  milestone. Config format and command names are versioned from v0.1.0 (see Architecture).
- Canonical scoped plans, existing requirement/task IDs, and acceptance obligations: `PLAN.md` in this repository is
  the single plan; requirement IDs are created there. No prior IDs exist.

## Experience and brand

- Product name and brand voice: **NeoDesk**; plain, calm, precise wording; no marketing language in the UI.
- Design references and prohibited directions: macOS Spotlight (search), Windows search (web section), the macOS
  dock (magnifying icons), Siri's waveform (the orb), Lucas Bebber's "Gooey Menu" (the burst); the owner's rose gold
  glass flyouts are the visual reference. Approved dock design ("Arc Burst"), on the owner's design canvas
  https://claude.ai/artifact/NHUB7fhNB2GdmSmwwP1bjb: the orb is a dark round disc with a slowly turning glow of
  theme colours and Siri-style waveform lobes that pulse, rotate and twist, with no outline or ring; it rests small
  and dim and grows on approach or the wake key; app tiles are frosted glass on an arc with no shelf behind them;
  All applications sits at the arc's apex; All applications and Settings open as centred glass overlays over a
  blurred backdrop. The orb's disc has a feathered edge (no hard outline). App icons are full-colour (each app's own
  icon from the icon theme), never tinted by the NeoDesk theme; the theme colours only NeoDesk's own chrome, with a
  single accent. All applications: search, sort (name A–Z/Z–A, most used, recently used, largest), category filter
  chips, a right-click menu per app (Open, Add/Remove favorites, Pin/Unpin from dock, Uninstall…), and one themed
  star at the bottom that flips the card to an identical Favorites view. Pinning changes the arc live; its overall
  width stays fixed and spacing tightens, symmetric around All applications. Rejected in review: orbiting-ring "atom" orbs, a glass shelf behind the icons, a curved band
  ("Crescent"), Shift+click pop-out menus. Avoid flat opaque panels, stock blue accents, and animations without a
  reduced-motion fallback.
- Existing brand assets: no logo, icon, wordmark or brand guide exists. Visual tokens exist in the prototypes'
  CSS (`~/.local/lib/desktop-menus/dropdown.py`, `launcher.py`) and the owner's GTK theme
  (`~/.local/share/themes/RoseGold`) — authoritative source of the palette; owner-made, MIT-compatible.
- Missing brand assets and creation/approval owner: app icon and README screenshots — created during v0.1.0, owner
  approves. README screenshots must show no personal data (stage neutral demo content).
- Color tokens; light, dark, high-contrast behavior: five built-in dark-glass themes, approved on the design
  canvas (accent / text / highlight / deep / base / background, plus four orb colours each):
  Rose Gold `#b76e79 #e0bfb8 #f6e4e0 #2b1a1e #1a1013 #0d0809`; Slate `#8a9db6 #c9d3df #eef2f7 #1f2630 #161b22 #0b0e12`;
  Powder Blue `#92bfe3 #cfe4f6 #eef6fd #172636 #111c28 #091019`; Forest Green `#6fab83 #bcdac5 #e9f5ec #172a1f #101d16
  #08100c`; Sand `#cdab7e #ecdcc3 #f8f1e6 #2c2419 #1e1912 #110e0a`. Selection is champagne glass, not the accent
  (rose selection washed out rose folders). A theme is one token file; NeoDesk renders it to every themed surface:
  NeoDesk's own UI, Waybar CSS, the GTK 3 theme and Thunar's glass variant (until File Explorer replaces Thunar), the folder colours of the icon theme,
  Hyprland borders/glow, mako, kitty, hyprlock, and SDDM (the login screen needs one administrator prompt per
  change). No light themes in v0.1.0. High-contrast: a theme variant meeting AAA for text is a later capability;
  v0.1.0 meets AA.
- Typography, icons, density, and navigation model: system UI font; icon theme from the desktop (Papirus/RoseGold on
  the owner's machine); one search field, sectioned result list, keyboard-first.
- Accessibility target and required evidence: keyboard-complete; WCAG 2.2 AA text contrast (4.5:1) measured over a
  bright and a dark backdrop; reduced-motion honored; every interactive element has an accessible name verified via
  AT-SPI in tests; manual Orca spot-check per milestone.
- Responsive devices, widths, orientations, and input modes: screens from 1280×720 logical up to 4K at 1× and 2×
  scale; keyboard, mouse, touchpad.
- Localization and content requirements: English only; strings kept in one place so translation is possible later.
- Design approver: the owner.

## Product shape and supported environments

- Product type and service model: installable local desktop software (user-session services + on-demand windows);
  no hosted service.
- Supported environments (v0.1.0): Arch Linux and Arch-based distributions on x86_64, and aarch64 for the owner's
  Switch on L4T Linux and phones that boot mainline Linux (owner, 2026-12-12); NeoDesk's own compositor `neodesk-comp`
  (Hyprland as the legacy fallback session); Wayland only; GTK 4 with gtk4-layer-shell. Browsers: Chrome, Chromium, Brave, Edge, Vivaldi. Assistive tech: Orca.
- Hosting, regions, data residency, and network constraints: N/A — runs locally; the only network use is the
  optional Google suggestion request over HTTPS.
- Development, test, staging, production, and recovery environments: development and production are the owner's
  machine; CI runs on GitHub-hosted Linux runners with a headless Wayland compositor for UI tests.
- Tenant, account, and offline model: single user per session, no accounts, fully offline-capable except
  suggestions.

## Distribution, signing, and updates

- Distribution channels: GitHub releases (tagged source archive + built artifacts) and an AUR package; the PKGBUILD
  lives in the repo from the start.
- Installation, configuration, update, rollback, repair, and uninstall path: install via AUR helper or `makepkg -si`
  from the repo; config in `$XDG_CONFIG_HOME/neodesk/config.toml` (created with documented defaults on first run if
  absent); update via the package manager; rollback by installing the previous package version (pacman cache or
  previous release); uninstall via the package manager plus documented removal of user data directories.
- Artifacts requiring signatures, notarization, or store approval: none required by Arch/AUR. Owner chose
  checksums + GitHub build attestations instead of personal signing keys.
- Signing identity owner, key custody, authorized CI, rotation, and revocation: no personal signing key. Release
  attestations are produced by the repository's GitHub Actions release workflow under the owner's GitHub account;
  revocation = deleting the release and attestation and publishing a notice.
- Checksum, signature, SBOM, provenance, and offline-verification requirements: SHA-256 checksums for every release
  artifact; GitHub artifact attestation (provenance); SBOM attached to releases; verifiable with `sha256sum` offline
  and `gh attestation verify` online.
- Telemetry, crash reporting, update checks, and opt-out behavior: zero telemetry or crash reporting. Local system update checking (`pacman` + optional AUR helper) is supported in Settings → System updates with an optional bar badge (owner, 2026-12-03).

## Data, security, privacy, and compliance

- Data classes and authoritative sources: file and folder names/paths under the home folder (personal); browser
  history titles/URLs, bookmarks and favicons (personal, read-only, the browser is authoritative); launch-usage
  counts (personal, created by NeoDesk); typed queries (personal, transient).
- Authentication, roles, permissions, sessions, and recovery: N/A — runs as the logged-in user with that user's
  permissions; no accounts.
- Privileged actions: uninstalling repository packages and applying the SDDM theme need root. They go through polkit
  (an action shipped by the package, administrator authentication each time, no stored rule granting it) running a
  fixed helper that accepts only a package name validated against the installed-package list (removal = `pacman -Rns`
  of that package) or a theme name — never a command line built from user input. Flatpak apps are removed per user
  without root.
- Trust boundaries and highest-impact abuse cases: the session bus and Unix sockets (only the user's own processes may
  talk to NeoDesk services: sockets mode 0600 in `$XDG_RUNTIME_DIR`); launching arbitrary commands (only `.desktop`
  entries, GIO defaults and URLs — never shell strings built from typed text); malicious file names or page titles
  (rendered as plain text, never markup); the Google suggestion response (untrusted JSON, size-limited, parsed
  defensively).
- Encryption, secrets, audit, retention, deletion, backup, and restore: no secrets. The file index and usage counts
  are stored in `$XDG_CACHE_HOME/neodesk` and `$XDG_STATE_HOME/neodesk`; the index is fully rebuildable; usage counts
  are capped in size; uninstall docs explain deleting both. No backups required.
- Privacy, legal, licensing, and qualified-review dependencies: live suggestions are **on by default** (owner
  decision): the README and default config state that every typed query is sent to Google, how to turn it off, and
  that browser history is read locally and never sent anywhere. MIT licence; all dependencies must be MIT-compatible
  for redistribution. No qualified legal review required for a personal open-source project.
- Vulnerability reporting, patching, and incident ownership: `SECURITY.md` with GitHub private vulnerability
  reporting; the owner patches and publishes a fixed release.

## Architecture and dependencies

- Architectural constraints and selected style (owner, 2026-11-21: fully native): a Rust workspace of native
  binaries: the resident desktop process (dock, launcher, All applications, Settings, key OSD, power menu, window
  switcher, wallpaper, prompts), the bar, the file index, the image viewer, the privileged helper and the `neodesk`
  command, on a shared core crate (config, theme, paths, launching, protocol); a compositor backend interface with
  a Hyprland implementation. Keys run the native `neodesk` command, which reaches the desktop process in about a
  millisecond and still works when that process is not running (the volume and brightness keys make their change
  themselves); Hyprland's global-shortcut protocol was weighed and not used, since it would leave those keys dead
  without the process. Services are spoken to directly over D-Bus.
- Existing work to reuse or extend (behaviour reference, migrated into the package, then removed from `~/.local`):
  `launcher.py`, `file_index.py`, `web_index.py`, `menud.py` + `menu-launch.sh` + `menu_protocol.py` (warm start),
  `dropdown.py` (shared CSS/flyout helpers), `window_switcher.py` (`focused_monitor`), the RoseGold GTK palette;
  for later milestones the remaining prototypes and the `waybar-workspace-preview` repository's capture and
  app-matching logic.
- Approved new implementations: config loading/validation, the theme engine and its renderers for each themed
  surface, the dock (orb, burst, wake), the All applications and Settings overlays, the uninstall helper and its
  polkit action, compositor backend interface, packaging, tests — none of these exist today. The dock's search pill
  is the launcher (one implementation, two entry points).
- Public APIs, schemas, events, file formats, and versioning promises: command names, config file keys, theme
  variable names and the socket protocol are public from v0.1.0; semantic versioning; breaking changes only with a
  major (or, before 1.0, minor) bump and a CHANGELOG migration note.
- Required integrations, quotas, sandboxes, and failure behavior: GIO/desktop entries, Chromium SQLite files read with
  immutable read-only access, Google suggestions (unauthenticated, rate-limited by debounce, 2 s timeout, silent
  failure), D-Bus FileManager1, wl-copy, systemd user units, Hyprland (keybinding docs; IPC only behind the backend
  interface).
- Expected and upper-bound scale: ~10 000 indexed entries and ~20 000 history rows today; must stay within budgets up
  to 200 000 indexed entries and 100 000 history rows.
- Build-versus-buy decisions and evidence: build — no existing launcher combines this feature set with this look on
  Hyprland (the owner previously replaced hyprlauncher for that reason).
- Selected stack: **Rust** with gtk4-rs (GTK 4.24, gtk4-layer-shell), zbus for D-Bus, SQLite, systemd user
  units — owner decision 2026-11-21 ("fully native: full rewrite"), replacing the Python stack chosen on 2026-11-19.
  The Python implementation is removed (owner, 2026-12-11): the desktop is native or it does not ship, and
  Python remains only as test and benchmark tooling. Exact versions are pinned in `PLAN.md`.

## Quality and reliability contract

- Acceptance evidence for each critical journey: an automated test per journey (unit or integration, UI tests under a
  headless compositor) plus a manual check on the reference machine recorded in `PLAN.md`.
- Requirements-readiness review owner and canonical delivery-plan location: the owner; `PLAN.md`.
- Required test levels and supported-platform matrix: unit, integration (indexer + filesystem, browser fixtures,
  config), UI (GTK under headless Wayland), performance benchmarks; matrix = Arch Linux x86_64 and aarch64 + the pinned
  Rust toolchain. The black-box UI and integration suites (and every pixel golden) drive the native binaries.
- Red-drill scope: every gate (lint, types, tests, security, secrets) and each critical journey's tests must be shown
  to fail on an injected defect and pass after restoration; drills run in CI on release and at each milestone;
  evidence recorded in `PLAN.md`; owner: the agent, reviewed by the owner.
- Accessibility and visual checks: AT-SPI name test, contrast check on theme tokens, reduced-motion test,
  screenshots of each state at 1× and 2× for milestone sign-off.
- Performance budgets: see success measures; plus resident memory of the indexer ≤ 80 MB at 200 000 entries and idle
  CPU ≈ 0 between filesystem events.
- Availability, durability, recovery, and graceful-degradation targets: services restart on failure via systemd; the
  index is rebuilt automatically if missing or corrupt; the launcher never blocks on the network.
- Certification criteria: a milestone is complete when its checklist in `PLAN.md` passes; a release when all gates
  and drills pass in CI on the tag and the reference-machine checks are recorded.

## Release pipeline

- Source host, branching, review, ownership, and protected-change rules: GitHub `RandyNorthrup/neodesk`, public;
  work on branches, merged to a protected `main` through pull requests only when CI passes.
- CI runners and trusted environments: GitHub-hosted `ubuntu-latest` with an Arch Linux container for the matrix;
  workflows pinned by commit SHA, read-only permissions by default.
- Commit, pull-request, merge, release, and promotion gates: pre-commit (format, lint, secrets); PR (all `quality:ci`
  gates); release tag (all gates, red drills, package build, checksums, attestation, SBOM).
- Artifact registry, retention, reproducibility, and traceability: GitHub releases; artifacts built only from the
  annotated tag; versions in the package metadata, CHANGELOG heading and tag must agree.
- Versioning, changelog, release notes, compatibility, and deprecation: SemVer starting at 0.1.0; Keep a Changelog.
- Deployment and environment-promotion strategy: N/A beyond tagging a release and updating the AUR PKGBUILD.
- Migration ordering, verification, and rollback: per component — install, verify on the reference machine, switch
  keybinding/units, remove the prototype. Rollback = install the previous release or, for v0.1.0, restore the
  prototype launcher: before removal the prototype files and units are archived under the owner's backup
  convention (`<file>.before-neodesk`, next to each original) and `hyprland.lua` is backed up as
  `hyprland.lua.before-neodesk`; restoring those and restarting the services returns the old launcher.
- Release approval, signing approval, rollback authority, and last-known-good artifact: the owner approves each
  release and rollback; the last-known-good artifact is the previous GitHub release.

## Operations, support, and lifecycle

- Logs, metrics, traces, audit events, health checks, dashboards, and alerts: services log to the systemd journal;
  optional debug timing via an environment variable/config flag; no remote telemetry.
- On-call, escalation, incident, and runbook ownership: N/A — personal open-source software; the owner fixes issues
  on his schedule.
- Support channels, severity levels, and response targets: GitHub issues, best effort, no response targets.
- Backup-restore and disaster-recovery exercise schedule: N/A — no irreplaceable data (index rebuildable, usage
  counts non-critical).
- Capacity, cost, quota, certificate, domain, and dependency-lifecycle alerts: Dependabot/Renovate for dependency
  and action updates; no domains or certificates.
- Maintenance window, support lifetime, deprecation, export, deletion, and retirement plan: maintained while the owner
  uses it; retirement = archive the repository and orphan the AUR package with a notice.

## Delivery constraints

- Milestones and real deadlines: no deadline (owner); milestones are defined in `PLAN.md`.
- Team size, skills, availability, and ownership gaps: one owner plus the coding agent across sessions.
- Budget and procurement limits: $0 — free GitHub plan, free CI minutes for public repositories.
- External approvals and dependencies: AUR account and SSH key, owned by the owner, created at first release.

## Decision ledger

| Decision | State | Choice or question | Why / evidence | Owner | Due | Blocking impact |
|---|---|---|---|---|---|---|
| Compositor | Confirmed | Keep Hyprland; no custom compositor | Reliability; owner decision 2026-11-18 | Owner | — | none |
| Audience | Confirmed | Owner first, public-friendly | Interview round 1 | Owner | — | none |
| Language | Confirmed | Rust, fully native (2026-11-21; replaces Python of 2026-11-19) | Owner: "fully native: full rewrite"; performance standard | Owner | — | none |
| Name | Confirmed | NeoDesk | Free on PyPI, crates.io, AUR; GitHub overlap accepted | Owner | — | none |
| First release | Confirmed | Launcher + file indexer | Most-used pieces, proves foundation | Owner | — | none |
| Theming | Confirmed | Themeable, rose gold default | Public-friendly | Owner | — | none |
| Platforms | Confirmed | Arch x86_64 first; aarch64 added for the owner's Switch (L4T Linux) and phones that boot mainline Linux (2026-12-12) | Interview round 2; owner 2026-12-12 | Owner | — | none |
| Distribution | Confirmed | AUR + GitHub releases | Interview round 2 | Owner | — | none |
| Licence | Confirmed | MIT | Matches owner's repos | Owner | — | none |
| Web defaults | Confirmed | History and live suggestions on by default, disclosed in README/config | Owner choice over recommended opt-in | Owner | — | none |
| Browsers | Confirmed | Chromium family (Chrome, Chromium, Brave, Edge, Vivaldi) | Shared file format | Owner | — | none |
| Speed | Confirmed | Open ≤150 ms, results ≤50 ms, index ≤1 s | Matches today | Owner | — | none |
| Release trust | Confirmed | SHA-256 + GitHub attestations + SBOM, no personal key | No key custody burden | Owner | — | none |
| Switch-over | Confirmed | Replace prototype immediately after tests pass | Owner choice | Owner | — | none |
| Accessibility | Confirmed | Keyboard + WCAG AA contrast + screen reader + reduced motion | Interview round 4 | Owner | — | none |
| AUR account | Open (non-blocking) | Owner creates AUR account + SSH key | Only owner can hold the credential | Owner | v0.1.0 release | Blocks AUR publication only |
| Workflow | Confirmed | Branches + PRs, protected main, CI required | Interview round 4 | Owner | — | none |
| Schedule | Confirmed | No deadline | Interview round 4 | Owner | — | none |
| Settings | Confirmed | Settings app in v0.1.0 (centred overlay), alongside the flyouts, not replacing them | Interview round 5; corrected by owner 2026-11-20 | Owner | — | none |
| Scope | Confirmed | NeoDesk is the entire desktop: it recreates the owner's components exactly (bar replacing Waybar with the same flyouts and workspace thumbnails, menus, launcher, power menu, window switcher, key OSD, image viewer) and never swaps them for other designs; all of it in v0.1.0, fully implemented and polished | Owner, 2026-11-20 | Owner | — | v0.1.0 is larger |
| Settings pages | Confirmed | All pages in v0.1.0, Basic + Advanced (see Settings contents) | Owner, 2026-11-19 | Owner | — | v0.1.0 is large |
| Apps submenu | Confirmed | Installed apps (Uninstall, Modify via per-user desktop-entry override, Reset) + Default apps (roles, file types, set/reset) | Owner, 2026-11-19 | Owner | — | none |
| Themes | Confirmed | Five dark-glass themes, desktop-wide incl. SDDM | Interview round 5; palettes approved on canvas | Owner | — | none |
| Dock | Confirmed | Arc Burst (see Experience); shows the open apps with a running badge (an accent pill inside the tile, the same for minimised apps; unpinned apps at the arc's ends; pins first within 16 tiles), minimised windows wait in it and come back onto the workspace shown; Super+M minimises the focused window into it; the window switcher leaves minimised windows out | Design canvas review 2026-11-18; open apps and minimise, owner 2026-11-29 (look approved from reports/dock-open-apps/; Super+M chosen for apps Hyprland gives no minimise) | Owner | — | none |
| Wake key | Confirmed | Super tap by default, configurable; a tap opens or closes the dock (Super used in a shortcut, such as Super+F, does not) | Owner said "a wake key"; tap behaviour confirmed 2026-11-20 | Owner | — | none |
| Uninstall | Confirmed | polkit-gated helper, admin prompt each time | Least privilege | Owner | — | none |
| Telemetry | Confirmed | None, no update checks | Consistent with local, private tool | Owner | — | none |
| File manager | Confirmed | File Explorer: a native port of files-community/Files (Windows 11 File Explorer look and behaviour; Windows features emulated with their nearest Linux meaning) is NeoDesk's only file manager, replacing Thunar; named "File Explorer" with no Files branding, links or About page in the UI (licence notices only in source and `/usr/share/licenses/`); its look reference is Files/Explorer, not the NeoDesk themes, with Files' light and dark palettes (dark by default) and the theme's accent; English only, no telemetry, no update checks, no review or sponsor prompts; plan `docs/native/files-port.md` | Owner, 2026-11-23 (decisions Q1-Q28 and the checklist) | Owner | — | v0.1.0 is larger |
| Data locations | Confirmed | XDG config/cache/state/runtime dirs under `neodesk/` | Portability; no home paths | Owner | — | none |
| Bar flyouts & Settings split | Confirmed | Every bar flyout gets a Settings gear button opening its Settings page; Wi-Fi & Bluetooth flyouts get on/off switches; Volume flyout gets clickable mute icons next to Output/Input that snap the slider to 0 on mute and restore prior level on unmute; Power flyout gets Lock/Log out/Restart/Shut down; Wi-Fi flyout prompts before disconnecting (password + auto-connect default on + interface picker), supports multiple Wi-Fi adapters & a default Wi-Fi interface, sorts recent networks to the top, supports monitor mode via `neodesk-helper` where hardware supports it, and shows the current Wi-Fi password in a centred frosted-glass overlay; heavy management moves to Settings (incl. Bar & Screenshots pages) | Owner, 2026-12-02 | Owner | — | none |
| Calendar & Reminders sync | Confirmed | Link Apple (iCloud CalDAV), Google, and Microsoft accounts in Settings (tokens stored in the system login keyring) to sync calendars and reminders into the Clock/Calendar flyout | Owner, 2026-12-02 | Owner | — | none |
| Task Manager | Confirmed | Built-in Task Manager as a centred frosted-glass overlay (Windows Task Manager feature set: Processes, Performance live graphs/charts, Startup apps, Users, Details, Services via `neodesk-helper`); once built and certified, bind to `Super+S` and remove `btop` from the device (and remove `thunar` once File Explorer is certified) | Owner, 2026-12-02 | Owner | — | none |
| Zero-fallback full OS desktop & mini-apps | Confirmed | Complete zero-fallback replacement of all remaining desktop daemons (`mako`, `hyprpolkitagent`, `hypridle`, `hyprlock`, `hyprsunset`, `sddm` via `greetd` + native `neodesk-greeter`) plus `xdg-desktop-portal-neodesk` FileChooser, OAuth loopback PKCE sign-in for Calendar/Reminders, UDisks2 removable media UX, Printers/Users/Accessibility/System Updates Settings pages, First-Run Setup Wizard, full Python removal, and three focused native mini-apps: Apple Notes-style Notes app, Windows 11-style Calculator app, and Timers & Alarms as Fluent UI icon tabs in the Clock flyout (PDF/media viewers explicitly kept external: Chrome/VLC/Papers). Clipboard History binds to `Super+Shift+V` (no float keybind). Bar volume item is icon-only (no percent text on bar); Power flyout icon buttons fit their icon width; Dock tiles have a right-click context menu (Open, Pin/Unpin, Close/Quit). | Owner, 2026-12-03 | Owner | — | expands roadmap through v1.0 |
| Exact dependency versions | Open (non-blocking) | Verified and pinned in PLAN.md before install | Compatibility check step | Agent | before scaffold | Blocks install only |

## Readiness confirmation

- [x] Primary user, problem, first release, success measures, and non-goals are confirmed.
- [x] Critical journeys and supported environments are confirmed.
- [x] Existing branding items and authoritative originals are inventoried; missing assets, accessibility, and
      responsive targets are confirmed or N/A.
- [x] Existing code, components, configuration, documentation, and assets have been scanned; reuse/extension
      decisions and justified new work are recorded.
- [x] Service, distribution, signing, and update models are confirmed or N/A.
- [x] Data, authentication, security, privacy, and compliance boundaries are confirmed or assigned to qualified
      review.
- [x] Release, promotion, rollback, operations, support, and retirement owners are confirmed or N/A.
- [x] Test evidence and red-drill scope, environments, and ownership are defined; unimplemented or deferred checks
      remain open verification work.
- [x] No open decision blocks stack selection or initial implementation.

**Confirmation:** Randy Northrup (owner), 2026-11-19 — scope: all of Settings in v0.1.0; defaults (Super-tap wake key,
admin prompt per uninstall, no telemetry, XDG data dirs) confirmed. Amended 2026-11-20: the bar replaces Waybar; the
power menu, window switcher, key OSD and image viewer move into v0.1.0 (the last three were planned for v0.2.0); the
Super tap opens the dock. Amended 2026-11-23: File Explorer, a native port of
files-community/Files, becomes the only file manager, replacing Thunar (see the decision ledger). Amended 2026-12-02:
bar flyout UX upgrades and Settings split, Apple/Google/Microsoft Calendar & Reminders sync, and built-in Task Manager
overlay (replacing `btop` on `Super+S` once certified, alongside removing `thunar` once File Explorer is certified).
