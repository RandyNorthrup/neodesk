# Configuration

NeoDesk reads one file: `$XDG_CONFIG_HOME/neodesk/config.toml` (normally `~/.config/neodesk/config.toml`). It is
created with every default the first time NeoDesk reads it (when the resident host or the file index starts, or on
`neodesk config check` or `show`). NeoDesk Settings rewrites it; values you edit
by hand are kept, comments are regenerated. The running resident host and the bar follow the file: a change saved by
hand applies at once, without a restart (a `theme` changed this way recolours NeoDesk; `neodesk theme apply` also
themes the other programs). A file that does not parse is ignored until it does, and the running desktop keeps its
settings meanwhile.

An unknown section or key, a value of the wrong type or outside its range, or a list with duplicates stops NeoDesk
with a message naming the file, line and key. Colours, image paths and folders are checked where they are used: a bad
colour or image is ignored, and a relative search folder stops the file index. Check a file with `neodesk config check`; list the effective values with `neodesk config show`.

## `[appearance]`

| Key | Default | Values | Meaning |
|---|---|---|---|
| `theme` | `"rose-gold"` | `rose-gold`, `slate`, `powder-blue`, `forest-green`, `sand` | Desktop theme |
| `animations` | `"full"` | `full`, `reduced`, `off` | Animation level: `reduced` and `off` (the same today) turn NeoDesk's animations off, and Settings also turns them off in GTK apps |
| `glass_opacity` | `0.88` | 0.88 to 1.0 | Glass opacity; the minimum keeps text readable over a white wallpaper |
| `glass_blur` | `22` | 10 to 48 | Blur behind glass panels (px). Glass is always frosted: below 10 px it shows clear, so a lower value is read as 10, with a warning naming the file, line and key; `neodesk config check` reports it as out of range |
| `corner_radius` | `24` | 6 to 36 | Corner radius of NeoDesk panels (px) |
| `themed_surfaces` | all | any of `waybar`, `gtk`, `icons`, `hyprland`, `mako`, `kitty`, `hyprlock`, `hyprtoolkit`, `sddm` | Programs NeoDesk themes; `sddm` asks for the administrator password |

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
| `pinned` | `["@file-manager", "@web-browser", "@terminal", "@text-editor"]` | desktop file ids or the role tokens shown | Pinned apps, left to right (at most 16; extra entries, unknown ids and apps that are not installed are left out) |
| `wake_key` | `"super-tap"` | `super-tap`, `none` | A tap of Super opens or closes the dock (NeoDesk binds it in Hyprland when it starts and when this changes) |
| `wake_on_approach` | `true` | `true`, `false` | Wake the orb when the pointer comes near |
| `wake_distance` | `90` | 40 to 400 | How near (logical pixels) the pointer must come |
| `orb_size` | `72` | 48 to 128 | Diameter of the awake orb |
| `tile_size` | `56` | 40 to 72 | Size of a dock tile in logical pixels: the glass square, its corners and rim, the icon, the running badge and its glow scale together, and magnification grows the whole tile (Settings > Dock > Tile size). With many apps on the arc the tiles still shrink to fit (never below 32) |
| `arc_spacing` | `1.0` | 0.6 to 1.6 | Gap between the tiles on the arc, as a multiple of the dock's own (the arc never grows past its full width: with many pins the tiles shrink instead) |
| `magnify` | `true` | `true`, `false` | Magnify the tiles under the pointer while the dock is open, as the macOS dock (Settings > Dock > Magnification) |
| `magnification` | `1.5` | 1.0 to 2.0 | How much the tile under the pointer grows when `magnify` is on; its neighbours grow less (none with reduced or no animations) |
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
`hypridle.conf.before-neodesk`), `~/.config/hypr/hyprsunset.conf` (night light; the original is kept as
`hyprsunset.conf.before-neodesk`), and
`~/.config/wireplumber/wireplumber.conf.d/51-neodesk-priority.conf` (sound device priority). With the
administrator password it writes `/etc/systemd/logind.conf.d/80-neodesk.conf` (lid and power keys),
`/etc/UPower/UPower.conf.d/80-neodesk.conf` (low-battery action), `/etc/tmpfiles.d/neodesk-charge-limit.conf`
(charge limit), `/etc/systemd/timesyncd.conf.d/80-neodesk.conf` (time servers), the `deny`/`unlock_time` lines of
`/etc/security/faillock.conf` (a `.before-neodesk` copy is kept), and the SDDM theme's `theme.conf.user` and
`Main.qml` (the original kept as `Main.qml.before-neodesk`) when NeoDesk themes the login screen.

## `[network]`

| Key | Default | Values | Meaning |
|---|---|---|---|
| `open_login_pages` | `true` | `true`, `false` | When NetworkManager detects a sign-in page (hotel, café Wi-Fi), open `http://neverssl.com/` in the browser so the network can redirect to it |

Network and Bluetooth settings themselves live in NetworkManager and BlueZ, not in this file. Wi-Fi and VPN
passwords you choose to save are kept in your login keyring (the Secret Service, the same entries nm-applet uses).

## `[bar]`

NeoDesk's bar recreates the Waybar setup it replaces: workspaces on the left, the clock in the middle, Bluetooth,
network, volume, battery and the tray on the right, with the same text and look. Hovering a workspace button
shows a thumbnail of that workspace, as the waybar-workspace-preview plugin did, and hovering an item shows Waybar's
tooltip for it: the network item's text, the default output's name, and the battery's time to empty or full (or
its state); the clock and Bluetooth have none. The bar stays off until it takes over
from Waybar with `neodesk migrate --bar` (docs/install.md), which fills this section from Waybar's configuration. Changes to `[bar]` apply at
once while the bar runs (a file that does not check out is ignored and the bar keeps its settings), and setting
`enabled = false` ends it. The bar, its flyouts, tray menus and tooltips follow `[appearance] theme`, at once when it changes (in Rose
Gold they look exactly as Waybar and the desktop-menus flyouts did).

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

Left empty, a left click on the clock, volume, battery, Bluetooth or network item opens its flyout, built into the
bar: the clock (with the calendar and time & date settings, changed through systemd-timedated), sound, power,
Bluetooth and Wi-Fi & VPN (the last needs NetworkManager). A second click on the item closes it. A command, when
set, runs instead; an empty right-click command does nothing. A new Wi-Fi network's password is asked by NeoDesk's password agent, as
NetworkManager asks for every other secret.

Click commands run through `sh -c`, as Waybar ran them. Each one gets `DROPDOWN_ANCHOR="x,width,bar_width"`, the
clicked item's place on the bar in logical pixels, so a flyout can hang from the item it belongs to.

## `[explorer]`

File Explorer. Its Settings (Ctrl+, or the sidebar's Settings button) and its keys write here, so its next start has
the same; a change made here by hand takes effect in File Explorer at once. The names follow Files' own settings
(docs/native/files-port.md, section 25).

| Key | Default | Values | Meaning |
|---|---|---|---|
| `theme` | `"dark"` | `default`, `light`, `dark` | File Explorer's palette (Ctrl+Alt+T in it); `default` follows the desktop's colour scheme |
| `show_hidden_items` | `false` | `true`, `false` | Show items with the Hidden attribute (Ctrl+H) |
| `show_dot_files` | `false` | `true`, `false` | Show files whose name starts with a dot |
| `date_format` | `"application"` | `application`, `system`, `universal` | Dates: "5 minutes ago" within a week; the locale's date and time; `2026-11-25 15:04:55` |
| `startup` | `"continue"` | `new-tab`, `continue`, `pages` | What a window opened with nothing given shows: Home, the tabs open when the last window closed, or `startup_pages` |
| `startup_pages` | `[]` | folders (absolute paths), `Home` | The pages `startup = "pages"` opens, one tab each |
| `show_quick_access_widget` | `true` | `true`, `false` | Show Quick access on Home |
| `show_drives_widget` | `true` | `true`, `false` | Show Drives on Home |
| `show_favorites_widget` | `true` | `true`, `false` | Show Favorites on Home |
| `backdrop` | `"mica-alt"` | `solid`, `acrylic`, `thin-acrylic`, `mica`, `mica-alt` | The window's backdrop: none, the compositor's blur of what is behind, or the wallpaper (Mica) |
| `show_status_bar` | `true` | `true`, `false` | Show the status bar |
| `default_layout` | `"details"` | `details`, `grid` | The layout folders open in |
| `default_sort` | `"name"` | `name`, `date-modified`, `date-created`, `size`, `type` | What items are sorted by |
| `default_sort_descending` | `false` | `true`, `false` | Sort in descending order |
| `default_sort_priority` | `"folders-first"` | `folders-first`, `files-first`, `together` | Where folders go among files |
| `details_auto_size_columns` | `false` | `true`, `false` | Fit Details' columns to their content |
| `show_size_column`, `show_type_column`, `show_date_column` | `true` | `true`, `false` | Details' Size, Type and Date modified columns |
| `show_date_deleted_column`, `show_original_path_column`, `show_path_column` | `true` | `true`, `false` | Details' Date deleted and Original path columns (the Recycle Bin) and Path column (search results) |
| `name_column_width`, `date_modified_column_width`, `type_column_width`, `size_column_width`, `date_deleted_column_width`, `original_path_column_width`, `path_column_width` | `240`, `200`, `140`, `100`, `200`, `200`, `200` | 50 to 800 (Name to 1000; the paths to 500) | Details' column widths for a folder with none of its own (the column header's menu, "Set as default") |
| `column_order` | `[]` | `name`, `path`, `original_path`, `date_deleted`, `date_modified`, `type`, `size` | Details' column order (empty: Files' order; a column not named goes to its place in it) |
| `show_file_extensions` | `true` | `true`, `false` | Show extensions for known file types |
| `show_thumbnails` | `true` | `true`, `false` | Show pictures' thumbnails in place of their icons |
| `open_files_with_single_click`, `open_folders_with_single_click` | `"touch"` | `never`, `touch`, `mouse`, `always` | When one click (a tap, or a mouse click) opens |
| `delete_confirmation` | `"always"` | `always`, `permanent-only`, `never` | When deleting asks first |
| `show_file_extension_warning` | `true` | `true`, `false` | Warn before a file's extension is changed |
| `size_format` | `"binary"` | `binary`, `decimal` | Sizes in KiB, MiB … (1 024) or KB, MB … (1 000) |
| `show_pinned_section` | `true` | `true`, `false` | Show the sidebar's Pinned section ("Hide Pinned section" in its menu) |
| `show_favorites_section` | `true` | `true`, `false` | Show the sidebar's Favorites section |
| `show_drives_section` | `true` | `true`, `false` | Show the sidebar's Drives section |
| `pinned_section_expanded` | `true` | `true`, `false` | The sidebar's Pinned section is open (a click on its header folds it) |
| `favorites_section_expanded` | `true` | `true`, `false` | The sidebar's Favorites section is open |
| `drives_section_expanded` | `true` | `true`, `false` | The sidebar's Drives section is open |
| `sidebar_expanded` | `true` | `true`, `false` | The sidebar beside the content shows names, or only icons (`false`: Files' compact sidebar; Ctrl+B and the sidebar's divider switch it) |
| `open_tab_in_existing_window` | `true` | `true`, `false` | A folder opened from elsewhere (a file manager request, `neodesk-explorer PATH`) is a new tab in the last window, not a window of its own |
| `status_bar_item_count` | `"total"` | `total`, `files_and_folders` | The status bar's count: "5 items", or "3 files, 2 folders" |
| `status_center_visibility` | `"always"` | `always`, `during-operations` | When the status center's button is in the toolbar: always, or only while the status center lists an operation, a finished one included (Files' "Show status center button") |
| `details_view_size` | `"small"` | `compact`, `small`, `medium`, `large`, `extra-large` | The Details layout's size (the Layout menu's slider, Ctrl+plus/minus) |
| `grid_view_size` | `"large"` | `small`, `medium`, `three` … `seven`, `large`, `nine` … `eleven`, `extra-large` | The Grid layout's size, one of twelve |
| `sync_folder_preferences` | `false` | `true`, `false` | Every folder has the same layout and sort; otherwise each folder remembers its own |
| `quick_access_widget_expanded`, `drives_widget_expanded`, `favorites_widget_expanded` | `true` | `true`, `false` | Home's widgets are open (a click on a widget's header folds it) |

## `[screenshots]`

Screenshots and screen recording (docs/native/screenshots.md). The toolbar (Alt+Shift+Super+5 or Print Screen)
writes the sound you choose here, so the next recording takes the same.

| Key | Default | Values | Meaning |
|---|---|---|---|
| `sound` | `"none"` | `none`, `system`, `microphone`, `both` | What a screen recording hears: nothing, the sound the computer plays, the microphone, or both mixed |

Screenshots and recordings are saved to `Screenshots` in your Pictures folder (`XDG_PICTURES_DIR`, else
`~/Pictures`); a screenshot is also put on the clipboard. The keys are NeoDesk's own bindings in the generated
Hyprland file below, bound when the desktop process starts.

The keyboard shortcut editor never changes the bindings in `hyprland.lua`: a changed or removed shortcut is taken away with
`hl.unbind` in NeoDesk's generated file (which loads last) and Reset gives it back. The date format is
`LC_TIME` in the same file, for programs Hyprland starts afterwards.

Installed apps > Modify writes `~/.local/share/applications/<id>.desktop` marked `X-NeoDesk-Override=true`
(and, for launch at login, a marked copy in `~/.config/autostart`); Reset removes only those marked files. Default
apps change `~/.config/mimeapps.list` through GIO and the terminal in `~/.config/xdg-terminals.list`.

NeoDesk also changes Hyprland (when the resident host starts and whenever Settings changes a Hyprland value): it
keeps its values in `$XDG_STATE_HOME/neodesk/hyprland-settings.json`, renders
them to `~/.config/neodesk/generated/hyprland-settings.lua`, and appends one `dofile` line to the end of
`hyprland.lua` (after a one-time `hyprland.lua.before-neodesk-settings` backup).
