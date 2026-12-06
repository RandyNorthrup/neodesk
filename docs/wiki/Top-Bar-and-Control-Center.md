# Top Bar & Control Center

`neodesk-bar` (`neodesk-bar.service`) is NeoDesk's native GTK 4 + Cairo + `gtk4-layer-shell` top bar. It replaces Waybar with zero external scripting, rendering crisp 1× and 2× HiDPI macOS-style vector status icons, live Hyprland workspace hover thumbnails, a full `StatusNotifierItem` tray, and **six uniform 420 px frosted-glass Control Center flyouts**.

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/control-center-flyouts.png" alt="NeoDesk Top Bar Control Center Flyouts" width="86%">
</p>

---

## Bar Elements

- **Left — Hyprland Workspaces:** Active, occupied, and urgent indicators; hovering any workspace pill pops a live thumbnail preview (`preview_width` configurable in `[bar]`).
- **Center — Clock & Calendar:** Opens the Clock, Calendar, Timers & Alarms flyout.
- **Right — Vector Status Icons & System Tray:**
  - **Bluetooth:** Rune icon with connected-device dot and detailed tooltip.
  - **Network:** Signal-strength Wi-Fi arcs, wired Ethernet glyph, or VPN lock badge.
  - **Volume:** Percentage + speaker with dynamic 0–3 wave arcs or muted slash.
  - **Battery:** Percentage + filled outline, lightning charging glyph, plug when full, warning red ≤ 20%.
  - **Notifications Bell:** Unread count & Do Not Disturb indicator.
  - **System Tray:** Full `org.kde.StatusNotifierWatcher` / AppIndicator menus.

---

## The Six 420 px Control Center Flyouts

1. **Clock, Calendar, Timers & Alarms:** Digital clock, interactive monthly calendar, countdown timers, recurring alarms, and optional CalDAV / Google Calendar / Microsoft Graph OAuth2 sync (`~/.config/neodesk/oauth.toml`).
2. **Sound & Per-App Mixer:** Output & microphone sliders, device switcher, per-application PipeWire/WirePlumber volume mixer, and MPRIS Now Playing card.
3. **Wi-Fi, QR Sharing & VPN:** Live NetworkManager scan, signal bars, hidden network connect, captive-portal sign-in launcher, WireGuard/OpenVPN/L2TP toggles, and pure-Rust **Wi-Fi QR code sharing** directly from your keyring.
4. **Bluetooth:** Adapter toggle, paired device quick-connect/disconnect, battery percentages, nearby discovery, and Forget action.
5. **Power, Brightness & Night Light:** Real-time battery health/cycles/wattage draw, display & keyboard backlight sliders, Power Profiles (`Power saver` / `Balanced` / `Performance`), Keep Awake / Caffeine timers (including lid-closed mode), and Night Light toggle.
6. **Notification Centre:** Native `org.freedesktop.Notifications` history, Do Not Disturb toggle, per-app grouping, and one-click Clear All.

---

## Enabling the Native Top Bar

In `~/.config/neodesk/config.toml`:

```toml
[bar]
enabled = true
```

Then enable the user unit:

```sh
systemctl --user enable --now neodesk-bar.service
```

Any item's click handler can also be overridden with custom shell commands in `[bar]` (see [docs/config.md](https://github.com/RandyNorthrup/neodesk/blob/main/docs/config.md#bar)).
