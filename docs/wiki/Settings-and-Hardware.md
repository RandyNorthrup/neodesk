# Settings & Hardware

NeoDesk Settings (`neodesk settings [PAGE]`, `Super+,`) provides **22 unified, hot-reloading pages** covering every visual, input, audio, network, power, printer, security, and update control on NeoDesk OS (`neodesk-comp` / Arch Linux).

---

## All 22 Settings Pages

Jump straight to any page from the CLI (e.g., `neodesk settings display`):

| Page Slug | Title | Backends / Controls |
|---|---|---|
| `appearance` | Appearance | 5 glass themes, icon theme, font & text scale, animations, glass opacity/blur/radius |
| `dock` | Dock | Pinned apps, Super-tap wake, pointer approach distance, orb & tile size, magnification, arc spacing, monitor |
| `bar` | Bar | Top bar toggle, workspace preview width/wallpaper, custom click overrides |
| `network` | Network | NetworkManager Wi-Fi, saved profiles, VPN (WireGuard/OpenVPN/L2TP), captive-portal toggle, default Wi-Fi interface |
| `bluetooth` | Bluetooth | BlueZ adapter toggle, pairing, battery levels, trusted/forget devices |
| `sound` | Sound | PipeWire / WirePlumber outputs, inputs, device priority (`51-neodesk-priority.conf`), per-app streams |
| `display` | Display | Multi-monitor arrangement, resolution, refresh rate, HiDPI scale, rotation, Night Light (`wlr-gamma-control-v1`) |
| `power` | Power | UPower battery telemetry, power profiles, idle/dim/lock/suspend timers (`idle.toml`), lid & power button (`logind`), battery charge limit |
| `lock` | Lock & login | `neodesk-lock` wallpaper & Touch ID (`fprintd`), `faillock` attempt policy, `neodesk-greeter` login settings |
| `notifications` | Notifications | Toast anchor position, timeout, history depth, Do Not Disturb, per-app mute list |
| `keyboard` | Keyboard & touchpad | Keymap/layout, repeat rate/delay, touchpad tap-to-click, natural scroll, accel, compositor shortcut editor (`shortcuts.toml`) |
| `datetime` | Date & time | `systemd-timedated` timezone, NTP servers, 12h/24h & `LC_TIME` format |
| `printers` | Printers & scanners | CUPS printer discovery, queues, default printer, test page |
| `users` | Users & accounts | Local accounts overview, groups, session & authentication info |
| `accessibility` | Accessibility | High contrast, reduced motion, font scaling, screen reader & keyboard accessibility controls |
| `updates` | System updates | One-click SHA-256 verified NeoDesk OS releases & Polkit system package upgrades |
| `installed-apps` | Installed apps | Inspect desktop entries, toggle autostart, customize launch flags (`X-NeoDesk-Override=true`), reset overrides |
| `default-apps` | Default apps | Browser, File Manager, Image Viewer, Terminal (`~/.config/mimeapps.list` & `xdg-terminals.list`) |
| `wallpaper` | Wallpaper | Image / colour mode, per-monitor wallpapers, fit mode, automatic slideshow folder & interval |
| `screenshots` | Screenshots | Capture folder, recording audio source (`none`, `system`, `microphone`, `both`), shortcut reference |
| `privacy` | Search & privacy | Indexed & excluded folders, web suggestions toggle, browser history toggle & browser allowlist |
| `about` | About | System hardware summary, OS/kernel/compositor/NeoDesk versions |

---

## Live Hot-Reloading Configuration

Every setting writes atomically to `$XDG_CONFIG_HOME/neodesk/config.toml` and `$XDG_CONFIG_HOME/neodesk/shortcuts.toml`, immediately updating `neodesk-comp`, `neodesk-bar`, `neodesk-shell`, and all open native apps without restarting your session.
