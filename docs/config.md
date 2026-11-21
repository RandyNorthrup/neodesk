# Configuration

NeoDesk reads one file: `$XDG_CONFIG_HOME/neodesk/config.toml` (normally `~/.config/neodesk/config.toml`). It is
created with every default the first time any `neodesk` command runs. NeoDesk Settings rewrites it; values you edit
by hand are kept, comments are regenerated.

An unknown section or key, or a value outside its range, stops NeoDesk with a message naming the file, line and key.
Check a file with `neodesk config check`; list the effective values with `neodesk config show`.

## `[appearance]`

| Key | Default | Values | Meaning |
|---|---|---|---|
| `theme` | `"rose-gold"` | `rose-gold`, `slate`, `powder-blue`, `forest-green`, `sand` | Desktop theme |
| `animations` | `"full"` | `full`, `reduced`, `off` | Animation level; `reduced` and `off` also follow the system setting |
| `glass_opacity` | `0.88` | 0.88 to 1.0 | Glass opacity; the minimum keeps text readable over a white wallpaper |
| `glass_blur` | `22` | 0 to 48 | Blur behind glass panels (px) |
| `corner_radius` | `24` | 6 to 36 | Corner radius of NeoDesk panels (px) |
| `themed_surfaces` | all | any of `waybar`, `gtk`, `icons`, `hyprland`, `mako`, `kitty`, `hyprlock`, `hyprtoolkit`, `sddm` (no duplicates) | Programs NeoDesk themes; `sddm` asks for the administrator password |

## `[search]`

| Key | Default | Values | Meaning |
|---|---|---|---|
| `indexed_folders` | `["~"]` | folders, `~` or absolute | Folders the file index covers |
| `excluded_folders` | `[]` | folders, `~` or absolute | Folders left out of the index, with everything inside |
| `web_suggestions` | `true` | `true`, `false` | Live search suggestions in the launcher; what you type is sent to Google |
| `browser_history` | `true` | `true`, `false` | Websites from Chromium-family browsers' history and bookmarks |
| `browsers` | all | any of `google-chrome`, `chromium`, `brave`, `vivaldi`, `microsoft-edge` | Browsers whose history is read |

## `[dock]`

| Key | Default | Values | Meaning |
|---|---|---|---|
| `pinned` | `["@file-manager", "@web-browser", "@terminal", "@text-editor"]` | desktop file ids or the role tokens shown | Pinned apps, left to right (at most 16) |
| `wake_key` | `"super-tap"` | `super-tap`, `none` | Key that wakes the orb (bound in Hyprland by Settings) |
| `wake_on_approach` | `true` | `true`, `false` | Wake the orb when the pointer comes near |
| `wake_distance` | `140` | 40 to 400 | How near (logical pixels) the pointer must come |
| `orb_size` | `72` | 48 to 128 | Diameter of the awake orb |
| `animation_speed` | `1.0` | 0.25 to 4.0 | Burst animation speed |
| `monitor` | `""` | an output name | Output that shows the dock (empty: the compositor chooses) |

Favourites are state, not configuration: `$XDG_STATE_HOME/neodesk/favorites.json`.

## `[wallpaper]`

| Key | Default | Values | Meaning |
|---|---|---|---|
| `mode` | `"colour"` | `image`, `colour` | Show an image or a plain colour |
| `image` | `""` | image path | Image for every monitor |
| `colour` | `"#0d0809"` | `#rrggbb` | Background colour |
| `fit` | `"fill"` | `fill`, `fit`, `centre`, `stretch` | How the image fits |
| `per_monitor` | `[]` | `OUTPUT=path` entries | Different images per monitor |
| `slideshow_folder` | `""` | a folder | Cycle through its images (empty: off) |
| `slideshow_minutes` | `30` | 1 to 1440 | Minutes per slideshow image |

## `[notifications]`

| Key | Default | Values | Meaning |
|---|---|---|---|
| `position` | `""` | `top-right`, `top-center`, `top-left`, `bottom-right`, `bottom-center`, `bottom-left` | Where notifications appear (empty: mako's own setting) |
| `timeout_seconds` | `-1` | -1 to 600 | Seconds before a notification goes away; 0 keeps it; -1 leaves mako's setting |
| `history` | `-1` | -1 to 500 | Notifications kept in the history (-1: mako's setting) |
| `muted` | `[]` | app names | Apps whose notifications are not shown |

NeoDesk writes these into mako's configuration between `# >>> NeoDesk notifications` markers (into its themed
template when NeoDesk themes mako). Do not disturb is a mako mode and lasts until the next login.

Other files Settings owns: `~/.config/hypr/hypridle.conf` (idle, lock and sleep timers; the original is kept as
`hypridle.conf.before-neodesk`), `~/.config/hypr/hyprsunset.conf` (night light), and
`~/.config/wireplumber/wireplumber.conf.d/51-neodesk-priority.conf` (sound device priority). With the
administrator password it writes `/etc/systemd/logind.conf.d/80-neodesk.conf` (lid and power keys),
`/etc/UPower/UPower.conf.d/80-neodesk.conf` (low-battery action), `/etc/tmpfiles.d/neodesk-charge-limit.conf`
(charge limit) and the `deny`/`unlock_time` lines of `/etc/security/faillock.conf` (a `.before-neodesk` copy is
kept).

## `[network]`

| Key | Default | Values | Meaning |
|---|---|---|---|
| `open_login_pages` | `true` | `true`, `false` | When NetworkManager detects a sign-in page (hotel, café Wi-Fi), open `http://neverssl.com/` in the browser so the network can redirect to it |

Network and Bluetooth settings themselves live in NetworkManager and BlueZ, not in this file. Wi-Fi and VPN
passwords you choose to save are kept in your login keyring (the Secret Service, the same entries nm-applet uses).

## `[bar]`

NeoDesk's bar recreates the Waybar setup it replaces: workspaces on the left, the clock in the middle, Bluetooth,
network, volume, battery and the tray on the right, with the same text and look. Hovering a workspace button
shows a thumbnail of that workspace, as the waybar-workspace-preview plugin did. The bar stays off until it takes
over from Waybar.

The bar is a program of its own, `neodesk bar`, started by `neodesk-bar.service` (as Waybar was its own program).
It draws text the way GTK 3 did for Waybar, glyph for glyph, and while `enabled` is false it exits at once, so it
never shows a second bar next to Waybar.

| Key | Default | Values | Meaning |
|---|---|---|---|
| `enabled` | `false` | `true`, `false` | Show NeoDesk's bar (in place of Waybar) |
| `clock_click` | `""` | a shell command | Run when the clock is clicked (Waybar's `on-click`) |
| `bluetooth_click`, `bluetooth_right_click` | `""` | a shell command | Run when the Bluetooth item is clicked or right-clicked |
| `network_click`, `network_right_click` | `""` | a shell command | Run when the network item is clicked or right-clicked |
| `volume_click` | `""` | a shell command | Run when the volume item is clicked |
| `battery_click` | `""` | a shell command | Run when the battery item is clicked |
| `preview_width` | `320` | 80 to 1280 | Width of a workspace thumbnail (px) |
| `preview_wallpaper` | `""` | an image, `~/…` or absolute | Drawn behind the windows in thumbnails (empty: none) |
| `preview_wallpaper_fit` | `"fill"` | `fill`, `fit`, `center`, `stretch` | How that image fills a thumbnail |
| `preview_background` | `"#00000000"` | `#rrggbb` or `#rrggbbaa` | Colour behind the windows in thumbnails |

Left empty, a click on the volume, battery, Bluetooth or network item opens its flyout, built into the bar: the
sound, power, Bluetooth and Wi-Fi & VPN menus. A new Wi-Fi network's password is asked by NeoDesk's password
agent, as NetworkManager asks for every other secret.

Click commands run through `sh -c`, as Waybar ran them. Each one gets `DROPDOWN_ANCHOR="x,width,bar_width"`, the
clicked item's place on the bar in logical pixels, so a flyout can hang from the item it belongs to.

The keyboard shortcut editor never edits `hyprland.lua`: a changed or removed shortcut is taken away with
`hl.unbind` in NeoDesk's generated file (which loads last) and Reset gives it back. The date format is
`LC_TIME` in the same file, for programs Hyprland starts afterwards.

Installed apps > Modify writes `~/.local/share/applications/<id>.desktop` marked `X-NeoDesk-Override=true`
(and, for launch at login, a marked copy in `~/.config/autostart`); Reset removes only those marked files. Default
apps change `~/.config/mimeapps.list` through GIO and the terminal in `~/.config/xdg-terminals.list`.

Settings also changes Hyprland: it keeps its values in `$XDG_STATE_HOME/neodesk/hyprland-settings.json`, renders
them to `~/.config/neodesk/generated/hyprland-settings.lua`, and appends one `dofile` line to the end of
`hyprland.lua` (after a one-time `hyprland.lua.before-neodesk-settings` backup).
