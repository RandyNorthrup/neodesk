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
service and the `*-menu` scripts), the key OSD and the window switcher stay exactly as they are, and Waybar's
configuration is not touched. Log out and back in once afterwards so Hyprland picks everything up.

To go back:

```sh
neodesk migrate --rollback
```

This undoes exactly the lines the migration changed, keeping whatever else changed in those files since (Settings' own
lines, your edits), and moves the archived files back; a file left as the migration wrote it comes back
byte-identical. It checks everything first and changes nothing if one of the migration's lines is no longer there
or a moved file is back with other content, and tells you which. It then restarts the prototypes' services as they
were. `neodesk migrate --bar --rollback` works the same way.

## Without the prototypes

```sh
systemctl --user enable --now neodesk-warm.service neodesk-indexer.service
```

and add to `~/.config/hypr/hyprland.lua`:

```lua
hl.bind("SUPER + SPACE", hl.dsp.exec_cmd("neodesk launcher"))
hl.bind("SUPER + A", hl.dsp.exec_cmd("neodesk apps"))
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

## Removing NeoDesk

```sh
neodesk migrate --rollback     # if you migrated
neodesk theme restore          # your themed files, byte-identical
systemctl --user disable --now neodesk-warm.service neodesk-indexer.service neodesk-bar.service
sudo pacman -Rns neodesk
```

Settings' own files stay until you delete them: `~/.config/neodesk/`, `~/.local/state/neodesk/` and the files
listed at the end of [config.md](config.md).
