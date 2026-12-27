# Top Bar & Control Center

`neodesk-bar` (`neodesk-bar.service`) is NeoDesk's native GTK 4 + Cairo + `gtk4-layer-shell` top bar. It renders crisp 1× and 2× HiDPI macOS-style vector status icons, live workspace hover thumbnails aligned directly beneath each workspace pill, a full `StatusNotifierItem` tray, and **six uniform 420 px frosted-glass Control Center flyouts**.

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/control-center-flyouts.png" alt="NeoDesk Top Bar Control Center Flyouts" width="86%">
</p>

---

## Bar Elements

- **Left — All-Monitor Compositor Workspaces, Theme-Matched Urgent Attention Pills & Shift-Enlarged HiDPI Hover Previews:** Every monitor's top bar lists **all workspaces** (active on this monitor highlighted prominently, workspaces displayed on other monitors shown with a subtle `.other-monitor` highlight, workspaces requesting attention—such as a background browser opening an OAuth/login link without stealing focus—illuminated with a theme-matched attention highlight until visited, and parked background workspaces available in 1 click). Hovering any workspace pill pops a crisp `InterpType::Hyper` 2×-supersampled live thumbnail preview; **holding `Shift` while hovering immediately enlarges the preview (`2.4×`, monitor-clamped with async HiDPI recapture)** for crystal-clear inspection of background windows.
- **Center — Clock, Calendar & Slide-Out App Menu Bar Indicator:** Opens the Clock, Calendar, Timers & Alarms flyout. When the focused application exports a menu bar (`com.canonical.AppMenu.Registrar` matched by Unix PID or native `org.neodesk.Bar.MenuBar` such as `neodesk-edit`), a discreet centered bottom hairline with a subtle glow appears on the bar.
- **Right — System Tray (Inline Horizontal Sliding Chevron Drawer), Hardware Privacy Dots & Vector Status Icons:**
  - **System Tray (`org.kde.StatusNotifierWatcher`):** Positioned immediately to the left of Bluetooth. Background/unpinned tray icons tuck behind a sleek **`‹` chevron** (visible only when hidden icons exist, with no badge clutter); clicking slides the hidden icons smoothly out to the left inline right inside the top bar (and flips the chevron to **`›`** to slide them back in), preserving full click/right-click context menus and a discreet hover/long-press pin button to pin or unpin any icon.
  - **Privacy Indicators:** 100% event-driven Linux `inotify` amber/green dots whenever any process opens a microphone or camera (`/dev/video*`, `/dev/snd/pcmC*D*c`).
  - **Bluetooth:** Rune icon with connected-device dot and detailed tooltip.
  - **Network:** Signal-strength Wi-Fi arcs, wired Ethernet glyph, or VPN lock badge.
  - **Volume:** Percentage + speaker with dynamic 0–3 wave arcs or muted slash.
  - **Battery:** Percentage + filled outline, lightning charging glyph, plug when full, warning red ≤ 20%.
  - **Notifications Bell:** Unread count & Do Not Disturb indicator.

---

## Always-Available Slide-Out Menu Bar & Customizable Smart Widget Strip

Clicking open space on the top bar or invoking `neodesk bar menubar toggle` (`Super+Alt+M` under `neodesk-comp`) smoothly slides down a bar-height (`30 px`) frosted-glass strip flush beneath the top bar:
- **Always available — even with no app menu bar:** When the focused window exports a menu bar (`File  Edit  View …`), the strip displays it and flips with a smooth 3D `FlipCard` animation when hovering and holding **`Shift`**. On empty workspaces or windows with no menu bar, the slide-out defaults directly to the **Smart Widget & Quick Actions Strip**.
- **Customizable Smart Widgets & Alignment (`⚙` Gear):** Click the right-side **Settings Gear (`⚙`)** (or run `neodesk bar menubar customize`) to toggle, reorder (`↑`/`↓`), and align (`Left` / `Center` / `Right` / `Split`) theme-matched frosted-glass widgets including **Quick Actions**, **Media Controls**, **Weather**, **System Monitor**, **Storage**, **Network Speed**, **Power & Battery**, and **System Uptime** — persisted live in `$XDG_CONFIG_HOME/neodesk/menubar-shift.toml` with `0%` CPU cost while closed.
- **Stateful across restarts & zero accidental dismissal:** Open/closed state persists cleanly in `$XDG_STATE_HOME/neodesk/menubar.state`. Clicking inside the app, clicking open space on the slide-out strip itself, picking a menu item, or pressing `Esc` never closes the strip—it stays open until you manually toggle it closed.
- **Universal app, Windows app & Console ROM support:** Works with XWayland/Qt/Electron apps (`com.canonical.AppMenu.Registrar`, matched reliably by Unix PID), native Wayland apps (`org.neodesk.Bar.MenuBar`, implemented in `neodesk-edit` and peers), AND every natively launched **Windows app** and **Console ROM** (`SetPidMenu` bridge in `neodesk-compat` — exposing Save/Load State, Fast Forward, Rewind, Pause, Reset, Screenshot, Video/Shader settings, and Fullscreen right inside the shared top bar tray with zero extra floating windows).

---

## The Six 420 px Control Center Flyouts

1. **Clock, Calendar, Reminders, Timers & Alarms:** Digital clock, interactive monthly calendar, inline `+` Event & Reminder quick-add form, clickable completion checkboxes & 1-click Dismiss on reminders, countdown timers, recurring alarms, OS-wide Google Calendar/Tasks & Microsoft Outlook/To Do OAuth2 + Apple iCloud CalDAV sync (`neodesk accounts`), and local on-device Reminders with resident due-time desktop notifications (**Mark Done**, **Snooze 15m**, **Dismiss**).
2. **Sound & Per-App Mixer:** Output & microphone sliders, device switcher, per-application PipeWire/WirePlumber volume mixer, and MPRIS Now Playing card.
3. **Wi-Fi, QR Sharing, VPN & Native `HOTSPOT` Section:** Live NetworkManager scan, signal bars, hidden network connect, captive-portal sign-in launcher, WireGuard/OpenVPN/L2TP toggles, pure-Rust **Wi-Fi QR code sharing** directly from your keyring, speed test, and an auto-detected native **`HOTSPOT`** section integrated cleanly beneath Actions (collapsed to a single vertically centered `Wi-Fi Hotspot · Off [Switch]` row when off; smoothly expands aligned Profile, Network, Password, Apply, and Settings gear controls inside the unified flyout only when turned on).
4. **Bluetooth:** Adapter toggle, paired device quick-connect/disconnect, battery percentages, nearby discovery, and Forget action.
5. **Power, Brightness & Night Light:** Real-time battery health/cycles/wattage draw, display & keyboard backlight sliders, Power Profiles (`Power saver` / `Balanced` / `Performance`), Keep Awake / Caffeine timers (including lid-closed mode), and Night Light toggle.
6. **Notification Centre:** Native `org.freedesktop.Notifications` history, Do Not Disturb toggle, per-app grouping, and one-click Clear All.

---

## Enabling the Native Top Bar

`neodesk-bar` is enabled by default (`[bar] enabled = true` in `~/.config/neodesk/config.toml`) and starts automatically via `neodesk-session.target`:

```sh
systemctl --user enable --now neodesk-bar.service
```

Any item's click handler can also be overridden with custom shell commands in `[bar]` (see [docs/config.md](https://github.com/RandyNorthrup/neodesk/blob/main/docs/config.md#bar)).
