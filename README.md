# NeoDesk

Glass desktop components for [Hyprland](https://hyprland.org/) on Arch Linux: an Arc Burst dock with a Siri-style
orb, a Spotlight-style launcher backed by a live file index, a window switcher, an All applications overlay, a
complete Settings app and an image viewer, in five dark-glass themes. NeoDesk keeps Hyprland as the compositor and recreates the rest of the desktop as it is,
including its own bar in place of Waybar (`neodesk bar`, off until `[bar] enabled = true`): the same items, tray and
workspace thumbnails, with the clock, volume, battery, Bluetooth and Wi-Fi & VPN flyouts built in (`neodesk migrate --bar` switches over
from Waybar).

> **Status: in development (v0.1.0 not yet released).** What works today: the validated config file, the resident
> host process, the desktop-wide theme engine (five themes), the live file index, the launcher, the window switcher
> (`neodesk switcher`), the Arc Burst dock, All applications, Settings (all 16 pages), the privileged helper,
> `neodesk migrate`, the bar (see above), the power menu (`neodesk power-menu`), the key OSD (`neodesk osd`) and the
> image viewer (`neodesk view`). What is left is tracked in [PLAN.md](PLAN.md); this README lists only what exists.

## Requirements

Arch Linux (or Arch-based) with Hyprland, Python 3.14, GTK 4.24+, `gtk4-layer-shell`, `python-gobject`,
`python-cairo`, `python-tomli-w`, `libglvnd`, `libnm`, `libsecret`, `libwireplumber` (the bar and the volume keys),
`grim` (1.5 or later: the bar's and the window switcher's thumbnails), and `fontconfig`, `freetype2`, `harfbuzz` and
`pixman` (the power menu draws its text as fuzzel did), `wf-recorder` (screen recording) and `ffmpeg` (a recording with
both the system's sound and the microphone); optional `papirus-icon-theme` for themed folder icons,
NetworkManager for the Network page, BlueZ for the Bluetooth page and a Secret Service (such as `gnome-keyring`) to save Wi-Fi and
VPN passwords.

## Install

See [docs/install.md](docs/install.md) (Arch package, switching from the prototypes, removing).

## Install from source

```console
cd packaging/arch
git -C ../.. archive --format=tar.gz --prefix=neodesk-0.1.0.dev0/ -o neodesk-0.1.0.dev0.tar.gz HEAD
makepkg -si
systemctl --user enable --now neodesk-warm.service neodesk-indexer.service
```

To use NeoDesk's bar instead of Waybar, run `neodesk migrate --bar` (`--bar --rollback` puts Waybar back).

## Commands

| Command | What it does |
|---|---|
| `neodesk config check` | Create the config with defaults if missing, then validate it |
| `neodesk config show` | Print every effective setting |
| `neodesk config path` | Print the config file's location |
| `neodesk --version` | Print NeoDesk's version |
| `neodesk warm` | Run the resident host, the native desktop process `neodesk-shell` (normally started by `neodesk-warm.service`) |
| `neodesk bar` | Run the bar in place of Waybar (normally `neodesk-bar.service`); exits at once while `[bar] enabled = false` |
| `neodesk ping` | Check that the resident host answers |
| `neodesk launcher [QUERY]` | Open or close the launcher (bind it to Super+Space; the same key closes it) |
| `neodesk launcher --print QUERY` | Print the launcher's results as text |
| `neodesk switcher [--view grid\|list\|gallery]` | Open or close the window switcher: every open window as a thumbnail to switch to (bind it to the Mission Control key, F3; the same key closes it). Without `--view` it opens in the view used last |
| `neodesk switcher --print` | List the open windows as text (workspace, app, title) |
| `neodesk switcher --preview SECONDS [--view VIEW]` | Show the window switcher for SECONDS without taking the keyboard (for screenshots) |
| `neodesk dock wake` | Wake the orb (bind to a tap of Super) |
| `neodesk dock toggle` | Open or close the dock |
| `neodesk power-menu` | Open or close the power menu: Lock, Sleep, Restart, Shut down, Log out, Cancel (bind it to the power key; pressing it again closes the menu) |
| `neodesk apps` | Open or close All applications |
| `neodesk view FILE…` | Show pictures, each file in its own window (the image viewer; a second call opens its windows in the viewer already running) |
| `neodesk settings [PAGE]` | Open or close Settings (`appearance`, `dock`, `network`, `bluetooth`, `sound`, `display`, `power`, `lock`, `notifications`, `keyboard`, `datetime`, `installed-apps`, `default-apps`, `wallpaper`, `privacy`, `about`) |
| `neodesk osd ACTION` | A top-row key: make its change and show the rose gold card at the top right for 1.6 s. `brightness-up`/`-down` (screen, through logind), `kbd-up`/`-down` (keyboard backlight), `volume-up`/`-down` and `mute` (the default output, through WirePlumber), `media-play-pause`/`-next`/`-previous` (MPRIS), `show-brightness`/`-kbd`/`-volume`/`-media` (a card without a change). Without the resident host the change is still made, without a card |
| `neodesk screenshot ACTION` | Screenshots and screen recording, macOS-style ([docs/native/screenshots.md](docs/native/screenshots.md)): `screen` saves the whole screen (the one under the pointer), `selection` freezes the screen for a rectangle you adjust (Space picks a window instead; Enter or Capture takes it, Esc cancels), `toolbar` shows every mode (whole screen, window, portion, freehand outline, and recording the screen, a window or a portion, with its sound) and stops a recording, `window` saves the focused window, `stop` stops a recording. Pictures go to `~/Pictures/Screenshots` and the clipboard; a thumbnail floats bottom right (click opens it, drag drops the file into an app, swipe right deletes it) |
| `neodesk migrate [--rollback]` | Replace the desktop-menus prototypes with NeoDesk, or put them back ([docs/install.md](docs/install.md)) |
| `neodesk migrate --bar [--rollback]` | NeoDesk's bar in place of Waybar, with Waybar's settings, or Waybar back |
| `neodesk migrate --desktop [--rollback]` | NeoDesk's power menu, switcher, key OSD and image viewer in place of the prototypes (keys rebound, image default moved, desktop-osd and desktop-menus retired), or the prototypes back |
| `neodesk indexer serve` | Run the file index (normally `neodesk-indexer.service`) |
| `neodesk indexer search WORDS` | Search file and folder names |
| `neodesk indexer status` / `rebuild` | Show index counts / rebuild it now |
| `neodesk theme list` | List the five themes (`*` marks the configured one) |
| `neodesk theme apply [NAME]` | Theme every enabled program (Waybar, GTK 3 apps, folder icons, Hyprland borders, mako, kitty, hyprlock, hyprtoolkit apps, the SDDM login screen) and reload them |
| `neodesk theme status` | Show which programs are themed |
| `neodesk theme restore` | Put back every original file NeoDesk changed |

### Image viewer

`neodesk view` (Image Viewer in the app menus, `org.neodesk.ImageViewer.desktop`) is the owner's rose gold image
viewer, recreated: a dark canvas under a rose gold header with the file name, its place in the folder and its size.

- ←/→, PgUp/PgDn, Space/Backspace, Home/End, or the scroll wheel while fitted: the previous or next picture in the
  same folder, in natural name order (`img2` before `img10`); hidden files and files that are not pictures are
  skipped. A touchpad moves one picture per 120 px of scrolling.
- F or a double click: fitted to the window / actual size. +, − and Ctrl+scroll (or a touchpad pinch) zoom from 5 %
  to 3200 %, keeping the point under the pointer still; 0 fits, 1 is actual size; drag to pan a zoomed picture.
- R / Shift+R turn the view (the file is not changed); photos are shown the right way up (EXIF orientation).
- E opens the picture in GIMP, Ctrl+Enter shows it in the file manager, F11 is full screen; Esc leaves full screen,
  then closes the window; Ctrl+W closes it.
- Pictures are decoded off the main loop, so a large photo never freezes the window; a file that cannot be read
  says so. Formats are whatever GdkPixbuf reads (PNG, JPEG, GIF, WebP, AVIF, HEIC, JPEG XL, SVG, TIFF, BMP, …);
  animated pictures show their first frame.

### How theming changes your files

The first `neodesk theme apply` keeps each original as `<file>.before-neodesk` next to it, then replaces the theme's
colour values with references NeoDesk can re-render: Waybar's `style.css` imports generated `@neodesk_*` colours,
`hyprland.lua` reads a generated colour table, kitty includes `neodesk-theme.conf`, and files without variables
(mako, hyprlock, hyprtoolkit) are rendered from editable templates in `~/.config/neodesk/templates/`. Your layout and
any colours that are not theme colours stay as they are. NeoDesk installs its own GTK 3 theme (`NeoDesk`, plus
`NeoDesk-Glass` for file managers) and a `NeoDesk` icon theme made from Papirus-Dark with folders in the accent
colour (needs `papirus-icon-theme`). The login screen is themed by `neodesk-helper` through polkit and asks for the
administrator password each time. Leave programs out with `themed_surfaces` in the config.

## Configuration

`~/.config/neodesk/config.toml` (respecting `XDG_CONFIG_HOME`); every key is documented in
[docs/config.md](docs/config.md).

## Privacy

NeoDesk collects no telemetry and never checks for updates (your package manager handles updates). The only thing
that ever leaves your machine is what you type into the launcher, sent to Google's suggestion service for live
suggestions; turn that off with `web_suggestions = false`. Browser history and bookmarks are read locally and only
while the launcher is open (`browser_history = false` turns that off). When NetworkManager detects that a Wi-Fi network wants you
to sign in, NeoDesk opens `http://neverssl.com/` in your browser so the network can show its sign-in page
(`[network] open_login_pages = false` turns that off). Saved Wi-Fi and VPN passwords stay in your login keyring.
The screen is copied only when you press a screenshot key, and screenshots and recordings stay on your machine: in
`~/Pictures/Screenshots` (owner-only files) and the clipboard.

### Keybinding (Hyprland Lua config)

```lua
hl.bind("SUPER + SPACE", hl.dsp.exec_cmd("neodesk launcher"))
hl.bind("SUPER + A", hl.dsp.exec_cmd("neodesk apps"))
hl.bind("XF86PowerOff", hl.dsp.exec_cmd("neodesk power-menu"))
hl.bind("XF86AudioRaiseVolume", hl.dsp.exec_cmd("neodesk osd volume-up"), { locked = true, repeating = true })
hl.bind("XF86LaunchA", hl.dsp.exec_cmd("neodesk switcher"))  -- the Mission Control key (F3)
```

All the top-row keys are in [docs/install.md](docs/install.md#the-top-row-keys). NeoDesk binds the screenshot keys
itself, in its generated Hyprland file, when the desktop process starts: Alt+Shift+Super+3 (`neodesk screenshot
screen`), Alt+Shift+Super+4 (`selection`), Alt+Shift+Super+5 and Print Screen (`toolbar`); Shift+Super+N keeps moving
windows to workspace N. Super+M minimises the focused window into the dock (Hyprland moves it itself; its dock tile
brings it back onto the workspace shown).

## Development

```console
just setup          # .venv with system site packages + locked dev tools + pre-commit hook
just quality        # format, lint, types, tests with coverage floor, dead code, security, build
just test-red       # red drills: every gate must fail on an injected defect and pass again
just package        # build and check the Arch package in a clean container
```

UI and integration tests run GTK inside a headless Sway compositor; `sway`, `grim` and `wtype` must be
installed.
Project rules for contributors and coding agents are in [AGENTS.md](AGENTS.md).

## Troubleshooting

- *`XDG_RUNTIME_DIR is not set`*: NeoDesk must run inside your graphical login session.
- *`the warm host is not running`*: `systemctl --user status neodesk-warm.service`.

## License

MIT — see [LICENSE](LICENSE). Security issues: see [SECURITY.md](SECURITY.md).
