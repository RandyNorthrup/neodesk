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
| `themed_surfaces` | all | any of `waybar`, `gtk`, `icons`, `hyprland`, `mako`, `kitty`, `hyprlock`, `hyprtoolkit`, `sddm` (no duplicates) | Programs NeoDesk themes; `sddm` asks for the administrator password |

## `[search]`

| Key | Default | Values | Meaning |
|---|---|---|---|
| `indexed_folders` | `["~"]` | folders, `~` or absolute | Folders the file index covers |
| `excluded_folders` | `[]` | folders, `~` or absolute | Folders left out of the index, with everything inside |
| `web_suggestions` | `true` | `true`, `false` | Live search suggestions in the launcher; what you type is sent to Google |
| `browser_history` | `true` | `true`, `false` | Websites from Chromium-family browsers' history and bookmarks |

## `[dock]`

| Key | Default | Values | Meaning |
|---|---|---|---|
| `pinned` | `["@file-manager", "@web-browser", "@terminal", "@text-editor"]` | desktop file ids or the role tokens shown | Pinned apps, left to right (at most 16) |
| `wake_on_approach` | `true` | `true`, `false` | Wake the orb when the pointer comes near |
| `wake_distance` | `140` | 40 to 400 | How near (logical pixels) the pointer must come |
| `orb_size` | `72` | 48 to 128 | Diameter of the awake orb |
| `animation_speed` | `1.0` | 0.25 to 4.0 | Burst animation speed |

Favourites are state, not configuration: `$XDG_STATE_HOME/neodesk/favorites.json`.
