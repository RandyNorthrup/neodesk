# Desktop Shell & Shortcuts

Every core desktop interaction in NeoDesk is hosted by the resident `neodesk-shell` (`neodesk-warm.service`) for instant key-to-screen responsiveness.

---

## Arc Burst Dock & All Applications

Tap `Super` (or approach the bottom edge with the pointer) to wake the frosted-glass **Arc Burst Orb**, which expands into a smooth curved arc of pinned and running applications with macOS-style hover magnification, running badges, and instant focus/workspace switching. With the keyboard, `Left` and `Right` choose an app, `Enter` opens it, and `Esc` closes the dock. A fullscreen window covers the resting orb and the Top Bar; `Super` opens the dock over it.

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/dock-arc-burst.png" alt="NeoDesk Arc Burst Dock" width="90%">
</p>

Click the grid tile on the dock or open via Launcher (`neodesk apps`, bindable in `shortcuts.toml`) to open **All Applications** — a frosted-glass app launcher with instant search, category filters (`Internet`, `Development`, `Media`, `Graphics`, `Office`, `Utilities`, `System`, `Other`), sorting, and Favorites.

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/all-apps.png" alt="NeoDesk All Applications" width="88%">
</p>

---

## Spotlight Launcher

Press `Super+Space` (`neodesk launcher`) to launch apps, jump to open windows, search files through `neodesk-indexer` (SQLite FTS5), perform exact arbitrary-precision math (`2^100`), convert units (`72 f to c`, `5 km to mi`), and optionally search browser history or live web suggestions.

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/launcher.png" alt="NeoDesk Spotlight Launcher" width="82%">
</p>

---

## Multi-Monitor Workspace Swapping, Parking & Snap Zones

- **Multi-Monitor `Super + 1–9` Swapping & Parking:** Pressing `Super + N` (or clicking workspace `N` on any monitor's Top Bar) while active on Monitor A **swaps** A's workspace with Monitor B's if `N` is currently shown on B (keeping keyboard focus on A and re-tiling both workspaces cleanly onto their new monitors). If `N` is not on any monitor, it activates `N` on A and **parks** A's previous occupied workspace in the background — replacing legacy window minimizing (`Super + M` minimize is intentionally removed in favor of workspace parking).
- **Per-Monitor Empty-Screen OLED Screensaver:** Any secondary or primary monitor with **no open windows** and no recent pointer/keyboard activity enters an independent burn-in-safe screensaver (`arc-drift`, `clock-drift`, or `blackout`) after `idle_seconds` (configurable in **Settings → Gaming & Consoles**). While Game Mode or any fullscreen game is active, empty monitors drop automatically to **0% CPU / 0% GPU pure `#000000` OLED blackout**, waking in `<16 ms` the moment you move the mouse onto that screen or open a window.
- **Window Snap Zones (`Super+Alt+S` / `neodesk snap`):** Hover or press `1–8` to snap the focused window into Left/Right Halves, Quarters, Center Focus, or Maximize with a real-time frosted-glass target preview.
- **Window Switcher & Overview (`Alt+Tab` / `Super+Tab` / `F3` / `neodesk switcher`, plus `neodesk overview`):** Grid, List, and Gallery views with crisp HiDPI `ext-image-copy-capture-v1` window thumbnails across active and parked workspaces.

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/snap-zones.png" alt="NeoDesk Window Snap Zones" width="88%">
</p>

---

## Screenshots, Screen Recording, Clipboard & Colour Picker

- **macOS-Style Screenshots & Recording (`Alt+Shift+Super+3/4/5`, `Print`):** Full screen, single isolated window (native Wayland capture), adjustable region, freehand transparent lasso, inline **Annotate & Crop** editor, and video recording with selectable system/mic/mixed audio (`wf-recorder` + `ffmpeg`). Saves to `~/Pictures/Screenshots` and copies to clipboard with a floating bottom-right preview thumbnail.
- **Clipboard History (`Super+Shift+V` / `neodesk clipboard`):** Local `0600` SQLite clipboard history with instant search, pinning, and clear controls.
- **Native Send Clipboard as Typed Text (`Super+Ctrl+V` / `neodesk clipboard type`):** Types the current Wayland clipboard text directly into the focused window as real keystrokes via `zwp_virtual_keyboard_v1` — ideal for remote consoles, VM prompts, BIOS/KVM viewers, or fields that block paste.
- **Screen Colour Picker (`neodesk colour-picker`):** Magnified pixel picker with instant HEX, RGB, HSL copy and swatch history (launchable from Spotlight/Apps or custom shortcut).
- **Touchscreen & Touchpad Gestures + Automatic Touch OSK:** Native `wl_touch` panel-to-monitor mapping with bottom-edge swipe up (Dock), top-edge swipe down (Workspace Overview), left/right edge & 3-finger horizontal swipes (Workspace switch), 3-finger vertical swipes (Overview/Dock), 2-finger pinch zoom, 550 ms long-press right-click, and automatic `zwp_text_input_v3` On-Screen Keyboard show/hide when tapping text fields on touchscreens.
- **Interactive Keyboard Shortcuts Overlay (`Super+H` / `Super+F1` / `neodesk shortcuts`):** Live searchable frosted-glass shortcut cheat-sheet reflecting your active `shortcuts.toml` keybindings, grouped by category with a 1-click **Customize in Settings…** button.

![NeoDesk Keyboard Shortcuts & Help Overlay (Super+H)](https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/shortcuts-overlay.png)

- **Key OSD (`neodesk osd`) & Power Button / Menu (`XF86PowerOff` / `neodesk power-button` / `neodesk power-menu`):** Instant rose-gold glass cards for brightness, keyboard backlight, volume, mute, and MPRIS media playback. While signed in, the session inhibits `handle-power-key` in `systemd-logind` so pressing the power button runs your chosen action in **Settings → Power → Power button** (default: open the power menu; or Sleep, Hibernate, Shut down after closing apps, Lock, or Do nothing) without requiring an administrator password, and keeps unsaved work safe while locked.
- **Log Out, Restart & Shut Down:** every open app is asked to close, as if its window were closed by hand, so an app with unsaved work can ask what to do with it. If one stays open, a panel lists it (**Show** brings it to the front) and says what happens after that. **Cancel** keeps the session, **Log Out / Restart / Shut Down Anyway** goes on without waiting. An app that does not respond, and a program that must not be interrupted, such as an installation of updates, are listed there too.

---

## Default Keyboard Shortcuts

| Shortcut | Command | Action |
|---|---|---|
| `Super` (tap) / `Ctrl + Esc` | `neodesk dock toggle` | Wake / toggle Arc Burst Dock |
| `Super + H` / `Super + F1` | `neodesk shortcuts` | Toggle live searchable Keyboard Shortcuts & Help Overlay |
| `Super + Space` / `Super + S` / `XF86LaunchB` | `neodesk launcher` | Toggle Spotlight Launcher |
| `Alt + Tab` / `Alt + Shift + Tab` | `@switch-windows` / `@switch-windows back` | Switch to the last used window when `Alt` is let go; each further `Tab` goes one window on. Hold `Alt` a moment to see the Window Switcher |
| `Super + Tab` / `F3` (`XF86LaunchA`) | `neodesk switcher` | Toggle Window Switcher with live thumbnails |
| `Super + Return` / `Super + Q` | `neodesk terminal` | Open native frosted-glass Terminal (`Ctrl+Shift+P` for PowerShell 7) |
| `Super + E` / `Super + F` | `neodesk explorer` | Open Dual-Pane File Explorer |
| `Alt + F4` | `@close-window` | Close what has the keyboard, a window or an overlay such as Start or Task Manager. With nothing to close, open the Power Menu. Windows apps get the key themselves, as some of them use it in their own way |
| `Super + C` | `@close-focused` | Close what has the keyboard. An app that does not answer within 5 seconds is not ended by itself: NeoDesk asks whether to wait for it or to close it |
| `Super + L` | `@lock-session` | Lock session immediately (`neodesk-lock`) |
| `Super + Shift + E` | `@exit-session` | Log out; every app closes first |
| `Super + G` | `neodesk game-mode toggle` | Toggle NeoDesk Game Mode (VRR, direct scanout, low latency, OLED empty-screen blackout + OSD) |
| `Super + Alt + S` | `neodesk snap toggle` | Open Window Snap Zones (`1–8` to snap focused window) |
| `Super + Arrows` / `Shift + Arrows` / `Ctrl + Arrows` | `@focus` / `@swap` / `@resize` | Focus, swap, or resize tiled windows |
| `Super + 1–9` | `@workspace` | Swap workspace with another monitor or park current workspace in background |
| `Super + Shift + 1–9` | `@move-to-workspace` | Move focused window to workspace `1–9` |
| `Super + Alt + M` / Click Open Top Bar | `neodesk bar menubar toggle` | Toggle Top Bar Slide-Out Menu Bar & Smart Widget Strip (hold `Shift` on app menu bar to flip; click right-side `⚙` gear to customize widgets & Left/Center/Right alignment) |
| `Super + I` | `neodesk settings` | Open Settings |
| `Super + U` | `neodesk settings accessibility` | Open the Accessibility page of Settings |
| `Super + V` / `Super + Shift + V` | `neodesk clipboard` | Open Clipboard History |
| `Super + Ctrl + V` | `neodesk clipboard type` | Type current clipboard directly into the focused window |
| `Super + .` / `Super + ;` | `neodesk emoji` | Open the Emoji & Symbol Picker |
| `Super + Shift + C` | `neodesk color-picker` | Pick a color from the screen |
| `Super + Ctrl + K` | `neodesk keyboard` | Toggle On-Screen Keyboard (5 layouts + full-color Emoji flip) |
| `Ctrl + Alt + Delete` / `Ctrl + Shift + Esc` | `neodesk task-manager` | Open 7-tab Task Manager |
| `Alt + Shift + Super + 3` / `Super + Print` | `neodesk screenshot screen` | Capture full screen |
| `Alt + Shift + Super + 4` / `Super + Shift + S` | `neodesk screenshot selection` | Freeze screen for region / Space window pick |
| `Alt + Print` | `neodesk screenshot window` | Capture the active window |
| `Alt + Shift + Super + 5` / `Print` | `neodesk screenshot toolbar` | Open full capture & recording toolbar |
| `Power Key` (`XF86PowerOff`) | `neodesk power-button` | Run Settings → Power → Power button (default: open Lock / Sleep / Restart / Shut down / Log out) |

*(Additional surfaces like `neodesk apps` and `neodesk overview` are accessible from the Dock, Spotlight Launcher, or custom bindings in `~/.config/neodesk/shortcuts.toml`.)*
