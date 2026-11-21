# Installing NeoDesk

NeoDesk runs on Arch Linux (or an Arch-based system) with Hyprland. It is installed as an Arch package; the
Python package alone is not enough, because the package also installs the systemd user units, the polkit action
and the privileged helper.

## From the AUR (once released)

```sh
paru -S neodesk          # or: yay -S neodesk
```

## From a checkout

```sh
cd neodesk   # a checkout of the repository (not published yet)
version=$(python -c 'import tomllib; print(tomllib.load(open("pyproject.toml", "rb"))["project"]["version"])')
work=$(mktemp -d) && cp packaging/arch/PKGBUILD "$work/"
git archive --format=tar.gz --prefix="neodesk-$version/" -o "$work/neodesk-$version.tar.gz" HEAD
(cd "$work" && makepkg --syncdeps --install)
```

`makepkg` finds the tarball next to the PKGBUILD, builds the wheel, and installs `neodesk` with pacman (which
asks for your password).

## Switching from the desktop-menus prototypes

If you used the earlier prototypes (the launcher script, the password agent, the captive
portal helper and the file index), let NeoDesk take over:

```sh
neodesk migrate
```

It stops and disables the services of the prototypes NeoDesk recreates (the password agent, the captive portal
helper and the file index), keeps every file it changes or moves as `<name>.before-neodesk` (Hyprland's
configuration, those unit files and launch scripts), rebinds every key that ran the prototype
launcher (`SUPER + SPACE`, and F4) to `neodesk launcher`, carries the
wallpaper `swaybg` was showing into NeoDesk's `[wallpaper]` settings (and stops starting `swaybg`, since NeoDesk
draws the wallpaper), and starts `neodesk-warm` and `neodesk-indexer`. Your Waybar flyouts (the desktop-menus
service and the `*-menu` scripts), the power menu, the key OSD, the window switcher and the image viewer stay exactly
as they are, and Waybar's configuration is not touched: `neodesk migrate --bar` and then `neodesk migrate --desktop`
(below) move those over. Log out and back in once afterwards so Hyprland picks everything up.

To go back:

```sh
neodesk migrate --rollback
```

This undoes exactly the lines the migration changed, keeping whatever else changed in those files since (Settings' own
lines, your edits), and moves the archived files back; a file left as the migration wrote it comes back
byte-identical. It checks everything first and changes nothing if one of the migration's lines is no longer there
or a moved file is back with other content, and tells you which. It then restarts the prototypes' services as they
were. `neodesk migrate --bar --rollback` and `neodesk migrate --desktop --rollback` work the same way.

## Without the prototypes

```sh
systemctl --user enable --now neodesk-warm.service neodesk-indexer.service
```

and add to `~/.config/hypr/hyprland.lua`:

```lua
hl.bind("SUPER + SPACE", hl.dsp.exec_cmd("neodesk launcher"))
hl.bind("SUPER + A", hl.dsp.exec_cmd("neodesk apps"))
hl.bind("XF86LaunchA", hl.dsp.exec_cmd("neodesk switcher"))  -- the Mission Control key (F3)
```

## The power menu

`neodesk power-menu` opens the power menu that `~/.local/bin/power-menu` showed with fuzzel: the same window,
drawn pixel for pixel as fuzzel drew it, in the middle of the screen. Type to filter, move with the arrow keys (or
the pointer), Enter or a click chooses, Esc or a right click cancels, and running the command again closes it.
Lock, Sleep, Restart and Shut down go to logind over D-Bus (as `loginctl lock-session` and `systemctl suspend`,
`reboot` and `poweroff` did, so polkit asks for a password when they did); Log out quits Hyprland. Bind it to the
power key in `~/.config/hypr/hyprland.lua`, in place of the script:

```lua
hl.bind("XF86PowerOff", hl.dsp.exec_cmd("neodesk power-menu"))
```

The key must reach Hyprland, so logind must not act on it itself: Settings → Power → Power button → "Do nothing"
(`HandlePowerKey=ignore`). The warm host must be running (`neodesk-warm.service`).

## The top-row keys

`neodesk osd ACTION` makes a key's change and shows the card at the top right (the resident host draws it; without
the host the change is still made, without a card). Bind the keys in `~/.config/hypr/hyprland.lua`, in place of any
other command bound to them:

```lua
hl.bind("XF86AudioRaiseVolume", hl.dsp.exec_cmd("neodesk osd volume-up"), { locked = true, repeating = true })
hl.bind("XF86AudioLowerVolume", hl.dsp.exec_cmd("neodesk osd volume-down"), { locked = true, repeating = true })
hl.bind("XF86AudioMute", hl.dsp.exec_cmd("neodesk osd mute"), { locked = true })
hl.bind("XF86MonBrightnessUp", hl.dsp.exec_cmd("neodesk osd brightness-up"), { locked = true, repeating = true })
hl.bind("XF86MonBrightnessDown", hl.dsp.exec_cmd("neodesk osd brightness-down"), { locked = true, repeating = true })
hl.bind("XF86KbdBrightnessUp", hl.dsp.exec_cmd("neodesk osd kbd-up"), { locked = true, repeating = true })
hl.bind("XF86KbdBrightnessDown", hl.dsp.exec_cmd("neodesk osd kbd-down"), { locked = true, repeating = true })
hl.bind("XF86AudioPrev", hl.dsp.exec_cmd("neodesk osd media-previous"), { locked = true })
hl.bind("XF86AudioPlay", hl.dsp.exec_cmd("neodesk osd media-play-pause"), { locked = true })
hl.bind("XF86AudioPause", hl.dsp.exec_cmd("neodesk osd media-play-pause"), { locked = true })
hl.bind("XF86AudioNext", hl.dsp.exec_cmd("neodesk osd media-next"), { locked = true })
```

`locked = true` keeps the keys working on the lock screen; `repeating = true` repeats a held key. The screen steps
5 % and never goes fully dark, the keyboard backlight steps 10 % and can go off, the volume steps 5 % and volume up
stops at 100 %; the media keys control the player that is playing (or else the one last used). Brightness is set
through logind, so no extra permissions are needed.

## The image viewer

The package installs Image Viewer (`neodesk view`, desktop entry `org.neodesk.ImageViewer.desktop`) for every picture
type the prototype viewer handled; it needs no service. It becomes the app pictures open with once it is chosen for
**Images** in Settings › Default apps (or as the default for those types in `~/.config/mimeapps.list`), which
`neodesk migrate --desktop` does for you. Edit in GIMP needs `gimp`.

## The window switcher

`neodesk switcher` shows every open window as a thumbnail (captured with `grim`, which must be 1.5 or later); bind it
to the Mission Control key as above, or let `neodesk migrate --desktop` rebind the prototype's.

## Using NeoDesk's bar

The package installs `neodesk-bar.service` but does not enable it. To replace Waybar:

```sh
neodesk migrate --bar
```

It copies Waybar's click commands and the workspace-preview plugin's settings into `[bar]` (clicks that opened the
desktop-menus flyouts are left empty: the bar has those flyouts built in), sets `enabled = true`, takes the
`hl.exec_cmd("waybar")` line out of `hyprland.lua`, stops Waybar and enables `neodesk-bar.service`. Every file it
changes is kept as `<name>.before-neodesk-bar`. To go back to Waybar:

```sh
neodesk migrate --bar --rollback
```

## Retiring the prototypes

Once NeoDesk's bar has taken over (Waybar's flyouts need the desktop-menus service, so this refuses before
`neodesk migrate --bar`):

```sh
neodesk migrate --desktop
```

It rebinds the keys that ran the prototypes: the power key to `neodesk power-menu`, the top-row keys to
`neodesk osd ACTION` and the Mission Control key to `neodesk switcher` (with any options it had). It makes NeoDesk's
image viewer the default wherever `mimeapps.list` named the prototype's, stops `desktop-osd` and `desktop-menus`
and takes them out of the line Hyprland starts services with, and archives their unit files, the `osd`,
`power-menu`, `window-switcher` and `image-viewer` scripts and the prototype viewer's desktop entry (so the menus
list one Image Viewer). The switcher opens in the view the prototype's last used. Every file it changes or moves is
kept as `<name>.before-neodesk-desktop`; `neodesk migrate --desktop --rollback` brings it all back, and
`neodesk migrate --bar --rollback` waits until it has.

## Removing NeoDesk

```sh
neodesk migrate --desktop --rollback   # if you retired the prototypes
neodesk migrate --bar --rollback       # if NeoDesk's bar took over
neodesk migrate --rollback             # if you migrated
neodesk theme restore          # your themed files, byte-identical
systemctl --user disable --now neodesk-warm.service neodesk-indexer.service neodesk-bar.service
sudo pacman -Rns neodesk
```

Settings' own files stay until you delete them: `~/.config/neodesk/`, `~/.local/state/neodesk/` and the files
listed at the end of [config.md](config.md).
