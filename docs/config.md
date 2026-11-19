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
