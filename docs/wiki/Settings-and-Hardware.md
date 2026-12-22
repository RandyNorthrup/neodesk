# Settings & Hardware

NeoDesk Settings (`neodesk settings [PAGE]`, `Super+,`) provides **23 unified, hot-reloading pages** covering every visual, gaming, console firmware, input, audio, network, power, printer, security, and update control on NeoDesk OS (`neodesk-comp` / Arch Linux).

---

## All 23 Settings Pages

Jump straight to any page from the CLI (e.g., `neodesk settings display`):

| Page Slug | Title | Backends / Controls |
|---|---|---|
| `appearance` | Appearance | 5 glass themes, icon theme, font & text scale, animations, glass opacity/blur/radius |
| `dock` | Dock | Pinned apps, Super-tap wake, pointer approach distance, orb & tile size, magnification, arc spacing, monitor |
| `bar` | Bar | Top bar toggle, workspace preview width/wallpaper, custom click overrides |
| `gaming` | Gaming & Consoles | Game Mode toggle, Per-Monitor Empty-Screen OLED Screensaver (`arc-drift` / `clock-drift` / `blackout`, idle delay, Game Mode blackout), and Optional Console Firmware Setup Guides & 1-Click Import |
| `network` | Network | NetworkManager Wi-Fi, saved profiles, universal 7-protocol VPN setup (WireGuard, OpenVPN, IKEv2/strongSwan, L2TP, OpenConnect, VPNC, PPTP + `.ovpn`/`.conf`/`.pcf` importer), Multi-Adapter Internet Sharing (Wi-Fi/Ethernet/Thunderbolt/USB/Bluetooth PAN with enforced `firewalld` privacy zones), saved Hotspot profiles (`Guest`/`Private`/custom with kernel `tc` bandwidth caps), captive-portal toggle, default Wi-Fi interface |
| `bluetooth` | Bluetooth | BlueZ adapter toggle, pairing, battery levels, trusted/forget devices |
| `sound` | Sound | PipeWire / WirePlumber outputs, inputs, device priority (`51-neodesk-priority.conf`), per-app streams |
| `display` | Display | Multi-monitor arrangement, **Primary display** selection (lock & login screens), **Monitor Mirroring** (1-to-many scaled mirror with root-chain resolution & safe disconnect promotion), resolution, refresh rate, VRR, HiDPI scale, rotation, **Night Light** (`wlr-gamma-control-v1` hardware CRTC gamma LUT + DisplayLink/virtual fallback tint, instant manual warmth or scheduled twilight ramp) |
| `power` | Power | UPower battery telemetry, power profiles, idle/dim/lock/suspend timers (`idle.toml`), lid & power button (`logind`), battery charge limit |
| `lock` | Lock & login | `neodesk-lock` wallpaper & Touch ID (`fprintd`), **Optional Login & Lock PIN** (`4-digit`, `6-digit`, or `alphanumeric` with letters), `faillock` attempt policy, `neodesk-greeter` login settings |
| `notifications` | Notifications | Toast anchor position, timeout, history depth, Do Not Disturb, per-app mute list |
| `keyboard` | Keyboard & touchpad | Live `libinput` & XKB reload in `neodesk-comp` (zero logout): keymap/layout, repeat rate/delay, touchpad tap-to-click, natural scroll, disable-while-typing, pointer speed & acceleration profile (`adaptive`/`flat`), 3-finger workspace swipes, compositor shortcut editor (`shortcuts.toml`) |
| `datetime` | Date & time | `systemd-timedated` timezone, NTP servers, 12h/24h & `LC_TIME` format |
| `printers` | Printers & scanners | CUPS printer discovery, queues, default printer, test page |
| `users` | Users & accounts | Local accounts overview, groups, session info, and **Import from Windows, Mac, or Time Machine** Transfer Assistant (`neodesk-setup --restore`) |
| `accessibility` | Accessibility | High contrast, reduced motion, font scaling, screen reader & keyboard accessibility controls |
| `updates` | System updates | One-click SHA-256 verified NeoDesk OS releases & Polkit system package upgrades |
| `installed-apps` | Installed apps | Inspect desktop entries, toggle autostart, customize launch flags (`X-NeoDesk-Override=true`), reset overrides |
| `default-apps` | Default apps | Browser, File Manager, Image Viewer, Terminal (`~/.config/mimeapps.list` & `xdg-terminals.list`) |
| `wallpaper` | Wallpaper | Theme-matched 4K **Arc Burst Eclipse** wallpapers (auto-switch unless custom set), **Live Wallpapers** (`MP4`/`WebM`/`MKV`/`MOV`/`GIF`/`WebP`, Wallpaper Engine, Lively, Hidamari) with Game Mode pause, per-monitor overrides, slideshow |
| `screenshots` | Screenshots | Capture folder, recording audio source (`none`, `system`, `microphone`, `both`), shortcut reference |
| `privacy` | Search & privacy | Indexed & excluded folders, web suggestions toggle, browser history toggle & browser allowlist |
| `about` | About | System hardware summary, OS/kernel/compositor/NeoDesk versions |

---

## Live Hot-Reloading Configuration

Every setting writes atomically to `$XDG_CONFIG_HOME/neodesk/config.toml` and `$XDG_CONFIG_HOME/neodesk/shortcuts.toml`, immediately updating `neodesk-comp`, `neodesk-bar`, `neodesk-shell`, and all open native apps without restarting your session.
