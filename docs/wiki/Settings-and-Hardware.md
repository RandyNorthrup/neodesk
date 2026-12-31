# Settings & Hardware

NeoDesk Settings (`neodesk settings [PAGE]`) provides **24 unified, hot-reloading, hardware-adaptive pages** covering every visual, gaming, console firmware, storage/diagnostics, online accounts, input, audio, network, power, printer, security, and update control on NeoDesk OS (`neodesk-comp` / Arch Linux).

---

## All 24 Settings Pages

Jump straight to any page from the CLI (e.g., `neodesk settings display`):

| Page Slug | Title | Backends / Controls |
|---|---|---|
| `appearance` | Appearance | 5 glass themes, icon theme, font & text scale, animations, glass opacity/blur/radius |
| `dock` | Dock | Pinned apps, Super-tap wake, pointer approach distance, orb & tile size, magnification, arc spacing, monitor |
| `bar` | Bar | Top bar toggle, workspace preview width/wallpaper, custom click overrides |
| `gaming` | Gaming & Consoles | Game Mode toggle, Per-Monitor Empty-Screen OLED Screensaver (`arc-drift` / `clock-drift` / `blackout`, idle delay, Game Mode blackout), and Optional Console Firmware Setup Guides & 1-Click Import |
| `network` | Network | NetworkManager Wi-Fi (including **802.1X Enterprise WPA-EAP**), saved profiles, universal 7-protocol VPN setup (WireGuard, OpenVPN, IKEv2/strongSwan, L2TP, OpenConnect, VPNC, PPTP + `.ovpn`/`.conf`/`.pcf` importer), Multi-Adapter Internet Sharing (Wi-Fi/Ethernet/Thunderbolt/USB/Bluetooth PAN with enforced `firewalld` privacy zones), saved Hotspot profiles (`Guest`/`Private`/custom with kernel `tc` bandwidth caps), captive-portal toggle, default Wi-Fi interface, [ad blocker](Security-and-Enterprise-Hardening#ad-blocker) switch and its allowed sites |
| `bluetooth` | Bluetooth | BlueZ adapter toggle, pairing (with PIN & passkey prompts), battery levels, trusted/forget devices |
| `sound` | Sound | PipeWire / WirePlumber outputs, inputs, device priority (`51-neodesk-priority.conf`), per-app streams |
| `display` | Display | Hardware-adaptive single- vs. multi-monitor layout (multi-display selector, arrangement, **Primary display**, and **Monitor Mirroring** appear automatically when 2+ displays are connected), resolution, refresh rate, VRR, HiDPI scale, rotation, **Night Light** (`wlr-gamma-control-v1` hardware CRTC gamma LUT + DisplayLink/virtual fallback tint, instant manual warmth or scheduled twilight ramp) |
| `power` | Power | Hardware-adaptive power controls: UPower battery telemetry, lid actions, critical-battery actions, and charge limit appear only on laptops/systems with battery or lid hardware; power profiles, idle/dim/lock/suspend timers (`idle.toml`), and power button (`logind`) |
| `lock` | Lock & login | `neodesk-lock` wallpaper, hardware-adaptive Touch ID (`fprintd` — hidden automatically when no fingerprint reader is present), **Optional Login & Lock PIN** (`4-digit`, `6-digit`, or `alphanumeric` with letters), `faillock` attempt policy, `neodesk-greeter` login settings |
| `notifications` | Notifications | Toast anchor position, timeout, history depth, Do Not Disturb, per-app mute list |
| `keyboard` | Keyboard & touchpad | Hardware-adaptive live connected input settings (`neodesk-comp` zero-logout reload): detected Mice, Trackpads, Touchscreens, Smart Pencils / Drawing Tablets & Keyboards + 1-click **Open Device Manager (`neodesk devices`)**; **120 Hz Smooth Scrolling** toggle in Mouse settings (ON by default); Trackpad click method, scroll speed, natural scroll, tap-to-click, disable-while-typing, 3-finger swipes; Touchscreen gestures, auto-OSK & long-press right-click; Smart Pencil pressure curve, tilt & orientation; XKB layout/repeat & compositor shortcut editor (`shortcuts.toml`) |
| `datetime` | Date & time | `systemd-timedated` timezone, NTP servers, 12h/24h & `LC_TIME` format, plus **Online Accounts, Calendar & Reminders** linking (Google Calendar/Tasks OAuth2, Microsoft Outlook/To Do OAuth2, Apple iCloud CalDAV) |
| `printers` | Printers & scanners | CUPS printer discovery, queues, default printer, test page |
| `users` | Users & accounts | Local accounts overview, groups, session info, and **Import from Windows, Mac, or Time Machine** Transfer Assistant (`neodesk-setup --restore`) |
| `accessibility` | Accessibility | High contrast, reduced motion, font scaling, native compositor screen magnifier, Sticky/Slow/Bounce Keys, and Orca screen reader |
| `maintenance` | Storage & Diagnostics | OneDrive Known Folder Backup, System Backup, 10 OS health diagnostics & auto-fix, Disk Cleanup, Codec Inspector, SSD TRIM / HDD Defrag + SMART health, and Filesystem Scan & Repair |
| `updates` | System updates | One-click Ed25519 PGP + ML-DSA-87 signed `[neodesk]` & Polkit system package upgrades (with automatic Btrfs pre-update snapshots) |
| `installed-apps` | Installed apps | Inspect desktop entries, toggle autostart, customize launch flags (`X-NeoDesk-Override=true`), reset overrides |
| `default-apps` | Default apps | Browser, File Manager, Image Viewer, Terminal (`~/.config/mimeapps.list` & `xdg-terminals.list`) |
| `wallpaper` | Wallpaper | Theme-matched 4K **Arc Burst Eclipse** wallpapers (auto-switch unless custom set), **Live Wallpapers** (`MP4`/`WebM`/`MKV`/`MOV`/`GIF`/`WebP`, Wallpaper Engine, Lively, Hidamari) with Game Mode pause, per-monitor overrides, slideshow |
| `screenshots` | Screenshots | Capture folder, recording audio source (`none`, `system`, `microphone`, `both`), shortcut reference |
| `privacy` | Security & privacy | Indexed & excluded folders, web suggestions toggle, browser history toggle & browser allowlist, OS security posture |
| `about` | About | System hardware summary, OS/kernel/compositor/NeoDesk versions |

---

## Live Hot-Reloading Configuration

Every setting writes atomically to `$XDG_CONFIG_HOME/neodesk/config.toml` and `$XDG_CONFIG_HOME/neodesk/shortcuts.toml`, immediately updating `neodesk-comp`, `neodesk-bar`, `neodesk-shell`, and all open native apps without restarting your session.
