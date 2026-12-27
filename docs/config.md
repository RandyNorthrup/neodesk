# Configuration

NeoDesk's primary configuration lives in `$XDG_CONFIG_HOME/neodesk/config.toml` (normally `~/.config/neodesk/config.toml`). It is generated with validated defaults the first time any NeoDesk component starts, or on `neodesk config check` / `neodesk config show`.

- **Hot-reloaded live:** Edits saved by hand (or by NeoDesk Settings) apply immediately across `neodesk-shell`, `neodesk-bar`, and `neodesk-explorer` without restarting services.
- **Strict validation:** Unknown sections or keys, wrong types, out-of-range numbers, or duplicate list entries fail validation with the exact file, line, and key name. Invalid edits while running are safely ignored so your live desktop never breaks.
- **Inspect or validate anytime:**

```sh
neodesk config path
neodesk config check
neodesk config show
```

---

## Primary File: `config.toml`

### `[appearance]`

| Key | Default | Values | Meaning |
|---|---|---|---|
| `theme` | `"slate"` | `rose-gold`, `slate`, `powder-blue`, `forest-green`, `sand` | Active frosted-glass desktop theme |
| `animations` | `"full"` | `full`, `reduced`, `off` | Animation level (`reduced` / `off` disable NeoDesk animations and sync GTK animation settings) |
| `glass_opacity` | `0.88` | `0.88` to `1.0` | Frosted panel opacity (minimum enforces WCAG readability over bright wallpapers) |
| `glass_blur` | `22` | `10` to `48` | Compositor backdrop blur radius in pixels (clamped to `10` at runtime with a warning if lower) |
| `corner_radius` | `24` | `6` to `36` | Corner radius of NeoDesk glass surfaces (px) |
| `themed_surfaces` | all | `waybar`, `gtk`, `icons`, `hyprland`, `mako`, `kitty`, `hyprlock`, `hyprtoolkit`, `sddm` | External programs themed by `neodesk theme apply` |

### `[search]`

| Key | Default | Values | Meaning |
|---|---|---|---|
| `indexed_folders` | `["~"]` | `~` or absolute paths | Root folders watched by `neodesk-indexer` (`inotify` + SQLite FTS5) |
| `excluded_folders` | `[]` | `~` or absolute paths | Subtrees excluded from indexing |
| `web_suggestions` | `true` | `true`, `false` | Live Google search suggestions in the Spotlight launcher |
| `browser_history` | `true` | `true`, `false` | Local history and bookmarks from Chromium-family browsers |
| `browsers` | all | `google-chrome`, `chromium`, `brave`, `vivaldi`, `microsoft-edge` | Browsers scanned when `browser_history = true` |

### `[dock]`

| Key | Default | Values | Meaning |
|---|---|---|---|
| `pinned` | `["@file-manager", "@web-browser", "@terminal", "@text-editor"]` | desktop IDs or `@role` tokens | Pinned dock apps, left to right (up to 16) |
| `wake_key` | `"super-tap"` | `super-tap`, `none` | Single tap of `Super` wakes/toggles the Arc Burst dock |
| `wake_on_approach` | `true` | `true`, `false` | Wake the glass orb when the pointer approaches the bottom edge |
| `wake_distance` | `90` | `40` to `400` | Pointer approach distance in logical pixels |
| `orb_size` | `72` | `48` to `128` | Diameter of the awake orb (px) |
| `tile_size` | `56` | `40` to `72` | Base glass tile size (scales down gracefully to `32` when many apps are open) |
| `arc_spacing` | `1.0` | `0.6` to `1.6` | Spacing multiplier between tiles along the arc |
| `magnify` | `true` | `true`, `false` | macOS-style smooth hover magnification |
| `magnification` | `1.5` | `1.0` to `2.0` | Peak magnification scale factor |
| `animation_speed` | `1.0` | `0.25` to `4.0` | Arc burst animation speed multiplier |
| `monitor` | `""` | output name | Specific monitor for the dock (empty = compositor default) |
| `monitors` | `[]` | list of output names or `["all"]` | Multi-monitor synchronized dock placement (`[]` = primary monitor only) |

### `[wallpaper]`

| Key | Default | Values | Meaning |
|---|---|---|---|
| `mode` | `"image"` | `image`, `colour` | Render a static/live wallpaper or solid colour |
| `image` | `""` | file or folder path | Wallpaper path across all monitors — empty automatically uses the theme-matched 4K **Arc Burst Eclipse** wallpaper; supports static images (`png`, `jpg`, `webp`), animated/video live wallpapers (`mp4`, `webm`, `mkv`, `mov`, `gif`, animated `webp`), and Wallpaper Engine (`project.json`), Lively (`LivelyInfo.json`), or Hidamari folders (live wallpapers pause automatically during Game Mode or fullscreen apps) |
| `colour` | `"#0d0809"` | `#rrggbb` | Solid background colour |
| `fit` | `"fill"` | `fill`, `fit`, `centre`, `stretch` | Image scaling behaviour |
| `per_monitor` | `[]` | `OUTPUT=path` | Monitor-specific static or live wallpaper overrides |
| `slideshow_folder` | `""` | folder path | Directory for automatic wallpaper slideshow (empty = off) |
| `slideshow_minutes` | `30` | `1` to `1440` | Slideshow interval in minutes |
| `live_playing` | `true` | `true`, `false` | Play or pause active video/animated live wallpapers |
| `live_muted` | `true` | `true`, `false` | Mute audio track of video live wallpapers |
| `live_volume` | `0.25` | `0.0` to `1.0` | Live wallpaper audio volume when unmuted |
| `live_pause_fullscreen` | `true` | `true`, `false` | Automatically pause live wallpapers when a fullscreen app or Game Mode is active |
| `live_pause_battery` | `false` | `true`, `false` | Automatically pause live wallpapers while running on battery power |

### `[notifications]`

NeoDesk runs its own native `org.freedesktop.Notifications` daemon inside `neodesk-shell` (with a Notification Centre flyout in `neodesk-bar`).

| Key | Default | Values | Meaning |
|---|---|---|---|
| `position` | `""` | `top-right`, `top-center`, `top-left`, `bottom-right`, `bottom-center`, `bottom-left` | On-screen toast anchor |
| `timeout_seconds` | `-1` | `-1` to `600` | Default toast lifetime (`0` = persistent, `-1` = default) |
| `history` | `-1` | `-1` to `500` | Maximum notifications retained in Notification Centre history |
| `muted` | `[]` | app names | Applications silenced from toast popups |

Control notifications from the CLI with `neodesk notifications [state|dnd-on|dnd-off|dnd-toggle|dismiss-all|clear|restore]`.

### `[network]`

| Key | Default | Values | Meaning |
|---|---|---|---|
| `open_login_pages` | `true` | `true`, `false` | Open captive-portal sign-in pages automatically when NetworkManager detects a captive network |
| `default_wifi_interface` | `""` | interface name (e.g. `wlan0`) | Preferred Wi-Fi interface when multiple wireless adapters are present (empty = auto) |

Network profiles live in NetworkManager; saved Wi-Fi and VPN credentials are stored in your Secret Service login keyring (`libsecret`).

### `[bar]`

The native Top Bar (`neodesk-bar.service`) displays `neodesk-comp` workspaces with hover thumbnails, a centered clock, macOS-style vector status icons (Bluetooth, Wi-Fi/VPN, Volume, Battery), a `StatusNotifierItem` tray with an **inline horizontal sliding chevron drawer (`‹`/`›`)** to the left of Bluetooth (discreet hover/long-press pinning), an always-available **Slide-Out App Menu Bar & customizable Smart Widget Strip**, and **6 uniform 420 px Control Center flyouts** (Clock, Calendar & interactive Reminders / Timers / Alarms, Sound + Per-App Mixer + Now Playing, Wi-Fi + QR + VPN, Bluetooth, Power + Brightness + Night Light, Notification Centre).

| Key | Default | Values | Meaning |
|---|---|---|---|
| `enabled` | `true` | `true`, `false` | Enable `neodesk-bar` (when `false`, `neodesk bar` exits immediately) |
| `clock_click` | `""` | shell command | Custom click override (empty = built-in Calendar/Timers/Alarms flyout) |
| `bluetooth_click`, `bluetooth_right_click` | `""` | shell command | Custom click overrides (empty = built-in Bluetooth flyout) |
| `network_click`, `network_right_click` | `""` | shell command | Custom click overrides (empty = built-in Wi-Fi/QR/VPN flyout) |
| `volume_click` | `""` | shell command | Custom click override (empty = built-in Sound & Per-App Mixer flyout) |
| `battery_click` | `""` | shell command | Custom click override (empty = built-in Power/Brightness/Night Light flyout) |
| `preview_width` | `320` | `80` to `1280` | Workspace hover thumbnail width (px) |
| `preview_wallpaper` | `""` | image path | Background image inside workspace thumbnails |
| `preview_wallpaper_fit` | `"fill"` | `fill`, `fit`, `center`, `stretch` | Thumbnail wallpaper scaling |
| `preview_background` | `"#00000000"` | `#rrggbb` or `#rrggbbaa` | Fallback thumbnail background colour |

Custom click commands receive `DROPDOWN_ANCHOR="x,width,bar_width"` in logical pixels.

### `[explorer]`

Dual-pane native File Explorer (`neodesk-explorer.service`). All settings hot-reload immediately and are editable in-app (`Ctrl+,`).

| Key | Default | Values | Meaning |
|---|---|---|---|
| `theme` | `"dark"` | `default`, `light`, `dark` | File Explorer palette (`Ctrl+Alt+T`) |
| `backdrop` | `"mica-alt"` | `solid`, `acrylic`, `thin-acrylic`, `mica`, `mica-alt` | Window backdrop material |
| `show_hidden_items`, `show_dot_files` | `false` | `true`, `false` | Show hidden attributes (`Ctrl+H`) / dotfiles |
| `date_format` | `"application"` | `application`, `system`, `universal` | Relative ("5 minutes ago"), locale, or ISO-8601 |
| `startup` | `"new-tab"` | `new-tab`, `continue`, `pages` | Initial tab set on launch (Home by default) |
| `startup_pages` | `[]` | absolute paths or `"Home"` | Tabs opened when `startup = "pages"` |
| `show_quick_access_widget`, `show_drives_widget`, `show_favorites_widget` | `true` | `true`, `false` | Visibility of Home page widgets |
| `quick_access_widget_expanded`, `drives_widget_expanded`, `favorites_widget_expanded` | `true` | `true`, `false` | Collapse state of Home page widgets |
| `show_status_bar` | `true` | `true`, `false` | Bottom status bar visibility |
| `status_bar_item_count` | `"total"` | `total`, `files_and_folders` | Item count format |
| `status_center_visibility` | `"always"` | `always`, `during-operations` | File operation progress button visibility |
| `default_layout` | `"details"` | `details`, `grid` | Default folder view |
| `details_view_size` | `"small"` | `compact`, `small`, `medium`, `large`, `extra-large` | Details row density |
| `grid_view_size` | `"large"` | `small`, `medium`, `three`…`eleven`, `extra-large` | Grid icon size |
| `default_sort` | `"name"` | `name`, `date-modified`, `date-created`, `size`, `type` | Default sort column |
| `default_sort_descending` | `false` | `true`, `false` | Reverse sort direction |
| `default_sort_priority` | `"folders-first"` | `folders-first`, `files-first`, `together` | Folder grouping |
| `sync_folder_preferences` | `false` | `true`, `false` | Share one view/sort globally vs remember per folder |
| `details_auto_size_columns` | `false` | `true`, `false` | Auto-fit Details columns |
| `show_size_column`, `show_type_column`, `show_date_column`, `show_date_deleted_column`, `show_original_path_column`, `show_path_column` | `true` | `true`, `false` | Column visibility flags |
| `*_column_width` | `240` / `200` / `140` / `100` | `50` to `1000` | Default Details column widths |
| `column_order` | `[]` | column keys | Custom column ordering |
| `show_file_extensions`, `show_thumbnails`, `show_file_extension_warning` | `true` | `true`, `false` | Extensions, sandboxed thumbnails, rename warning |
| `open_files_with_single_click`, `open_folders_with_single_click` | `"touch"` | `never`, `touch`, `mouse`, `always` | Single-click open trigger |
| `delete_confirmation` | `"always"` | `always`, `permanent-only`, `never` | Delete prompt behaviour |
| `size_format` | `"binary"` | `binary`, `decimal` | IEC (`KiB`/`MiB`) vs SI (`KB`/`MB`) |
| `show_pinned_section`, `show_favorites_section`, `show_drives_section` | `true` | `true`, `false` | Sidebar section visibility |
| `pinned_section_expanded`, `favorites_section_expanded`, `drives_section_expanded`, `sidebar_expanded` | `true` | `true`, `false` | Sidebar expansion states (`Ctrl+B`) |
| `open_tab_in_existing_window` | `true` | `true`, `false` | Reuse existing window as new tab for external open requests |

### `[screenshots]`

| Key | Default | Values | Meaning |
|---|---|---|---|
| `sound` | `"none"` | `none`, `system`, `microphone`, `both` | Audio source remembered by the macOS-style recording toolbar |

Captures save to `$XDG_PICTURES_DIR/Screenshots` (owner-only permissions) and copy to the Wayland clipboard.

### `[compositor]`

NeoDesk's own tiling compositor (`neodesk-comp`). Top-level application windows tile cleanly while modal/small dialogs auto-float and center cleanly (and any window can toggle floating via `neodesk comp float [ADDR]`). Settings → Appearance → Windows edits these keys.

| Key | Default | Values | Meaning |
|---|---|---|---|
| `backend` | `"auto"` | `auto`, `native`, `hyprland` | Compositor NeoDesk's programs talk to: `auto` uses `neodesk-comp` when its socket is live, else Hyprland; read by each program when it starts |
| `gaps_in` | `2` | `0` to `16` | Gap between neighbouring windows in logical pixels (`0` lets windows touch) |
| `gaps_out` | `4` | `0` to `32` | Gap between the windows and the screen edges in logical pixels |
| `cursor_theme` | `""` | cursor theme name | Mouse cursor theme (empty: the system cursor theme) |
| `cursor_size` | `24` | `12` to `128` | Mouse cursor size in pixels |
| `game_mode` | `false` | `true`, `false` | Starts with Game Mode on: variable refresh on displays that support it, a fullscreen window may be scanned out directly, and idle dimming, locking and sleep are held off |

`neodesk-comp` supports live zero-logout config & shortcut reloads via IPC (`reload_config`, `reload_shortcuts`, and `scripts/dev-live-reload.sh`), updating gaps, cursor theme/size, Game Mode, and `shortcuts.toml` without disconnecting windows.
Variable refresh and direct scanout require a real display (the DRM backend); nested and headless sessions hold off idle timers.

### `[screensaver]`

Independent per-monitor empty-screen OLED burn-in protection (`neodesk-shell`). Only activates on monitors with **no open windows** and **no recent pointer/keyboard activity** on that display, waking instantly (<16 ms) on motion or window open.

| Key | Default | Values | Meaning |
|---|---|---|---|
| `enabled` | `true` | `true`, `false` | Run an independent screensaver on any idle monitor with no open windows |
| `idle_seconds` | `180` | `30` to `3600` | Seconds an untouched empty monitor waits before starting its screensaver |
| `style` | `"arc-drift"` | `arc-drift`, `clock-drift`, `blackout` | Gentle pixel-shifting orb (`arc-drift`), drifting clock (`clock-drift`), or pure zero-power `#000000` (`blackout`) |
| `game_mode_blackout` | `true` | `true`, `false` | Automatically drop idle empty monitors to 0% CPU / 0% GPU pure `#000000` blackout while Game Mode or any fullscreen app is active |

---

## Companion Config & State Files

### User Config (`~/.config/neodesk/`)

| File | Owner Component | Purpose |
|---|---|---|
| `lock.toml` | `neodesk-lock` | Lock screen wallpaper override (`image`), Touch ID / `fprintd` toggle (`fingerprint`), input pill styling |
| `idle.toml` | Native `ext-idle-notify-v1` idle manager | Screen dim, lock, DPMS off, and suspend timeouts (AC vs battery) |
| `night-light.toml` | Native `wlr-gamma-control-v1` Night Light | Enabled state, colour temperature (K), and schedule |
| `oauth.toml` | Online Accounts, Calendar & Reminders (`neodesk-services` / `neodesk accounts`) | OS-wide Google & Microsoft OAuth2 clients, Apple iCloud CalDAV, Calendar sync & Reminders |
| `menubar-shift.toml` | Top Bar Smart Widget Strip (`neodesk-bar`) | Enabled widgets, display order, and left/center/right alignment for the Slide-Out Smart Widget Strip |
| `tray-visibility.toml` | Top Bar System Tray (`neodesk-bar`) | Pinned vs hidden background tray icons for the inline horizontal sliding chevron drawer |
| `shortcuts.toml` | `neodesk-comp` | Live-reloaded compositor keyboard shortcuts (editable in Settings → Keyboard & touchpad) |
| `templates/` | `neodesk theme apply` | Editable theme templates for external programs |

### System Config (`/etc/neodesk/`)

#### `/etc/neodesk/greeter.toml`

Controls the native Wayland `greetd` login screen (`neodesk-greeter` running under silent `neodesk-comp --greeter --quiet`):

```toml
theme = "rose-gold"       # Built-in NeoDesk theme name
wallpaper = ""            # Optional full-bleed background image path
default_session = "NeoDesk"
hide_users = false        # Set true for manual username entry
clock_24h = false         # false = 12-hour clock, true = 24-hour clock
```

#### `/etc/neodesk/pins/`

Stores optional per-user Login & Lock PINs (`4-digit`, `6-digit`, or `alphanumeric` with letters) hashed with pure-Rust PBKDF2-HMAC-SHA256 (`600,000` rounds, `0640` hash files + `0644` public kind metadata) and verified by `pam_neodesk_pin.so`.

### Runtime State & Private Data (`~/.local/state/neodesk/` & `~/.local/share/neodesk/`)

| File | Permissions | Purpose |
|---|---|---|
| `$XDG_STATE_HOME/neodesk/keyboard.json` | `0600` | Persistent On-Screen Keyboard default starting position (`bottom`, `top`, `left`, `right`, `floating`) |
| `$XDG_STATE_HOME/neodesk/favorites.json` | `0600` | Dock / All Apps favourites |
| `$XDG_STATE_HOME/neodesk/hyprland-settings.json` | `0600` | Input/pointer preferences (applied live by `neodesk-comp` and optional Hyprland fallback) |
| `$XDG_DATA_HOME/neodesk/clipboard.db` | `0600` | Local SQLite Clipboard History store |
| `$XDG_DATA_HOME/neodesk/notes/` | `0700` | Local NeoDesk Notes storage |
| `$XDG_RUNTIME_DIR/neodesk-*.sock` | `0600` | Private Unix IPC sockets (`neodesk-warm.sock`, `neodesk-indexer.sock`, `neodesk-explorer.sock`) |

### System Settings Written Through Polkit (`neodesk-helper`)

When you adjust privileged system settings in NeoDesk Settings, `neodesk-helper` asks for Polkit authorization and writes validated drop-ins only:

- `/etc/systemd/logind.conf.d/80-neodesk.conf` (lid switch & power button)
- `/etc/UPower/UPower.conf.d/80-neodesk.conf` (critical low-battery action)
- `/etc/tmpfiles.d/neodesk-charge-limit.conf` (battery charge threshold)
- `/etc/systemd/timesyncd.conf.d/80-neodesk.conf` (NTP servers)
- `/etc/security/faillock.conf` (`deny`/`unlock_time` with `.before-neodesk` backup)
- `~/.config/wireplumber/wireplumber.conf.d/51-neodesk-priority.conf` (audio device priority)
- `~/.local/share/applications/<id>.desktop` (per-app overrides marked `X-NeoDesk-Override=true`)
- `~/.config/mimeapps.list` & `~/.config/xdg-terminals.list` (Default apps)
