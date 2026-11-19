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
git clone https://github.com/RandyNorthrup/neodesk && cd neodesk
version=$(python -c 'import tomllib; print(tomllib.load(open("pyproject.toml", "rb"))["project"]["version"])')
work=$(mktemp -d) && cp packaging/arch/PKGBUILD "$work/"
git archive --format=tar.gz --prefix="neodesk-$version/" -o "$work/neodesk-$version.tar.gz" HEAD
(cd "$work" && makepkg --syncdeps --install)
```

`makepkg` finds the tarball next to the PKGBUILD, builds the wheel, and installs `neodesk` with pacman (which
asks for your password).

## Switching from the desktop-menus prototypes

If you used the earlier prototypes (the flyout menus, the launcher script, the password agent, the captive
portal helper and the file index), let NeoDesk take over:

```sh
neodesk migrate
```

It stops and disables the prototypes' services, keeps every file it changes or moves as `<name>.before-neodesk`
(Hyprland's and Waybar's configuration, the prototypes' unit files and launch scripts), points Waybar's clock,
Bluetooth, Wi-Fi, sound and battery items at the matching Settings pages, binds `SUPER + SPACE` to
`neodesk launcher`, carries the wallpaper `swaybg` was showing into NeoDesk's `[wallpaper]` settings (and
stops starting `swaybg`, since NeoDesk draws the wallpaper), and starts `neodesk-warm` and `neodesk-indexer`.
The key OSD and the window switcher stay: NeoDesk replaces them in v0.2.0. Log out and in once afterwards.

To go back:

```sh
neodesk migrate --rollback
```

This restores every file byte-identical (it refuses, and tells you which file, if a kept copy was changed since)
and restarts the prototypes' services as they were.

## Without the prototypes

```sh
systemctl --user enable --now neodesk-warm.service neodesk-indexer.service
```

and add to `~/.config/hypr/hyprland.lua`:

```lua
hl.bind("SUPER + SPACE", hl.dsp.exec_cmd("neodesk launcher"))
hl.bind("SUPER + A", hl.dsp.exec_cmd("neodesk apps"))
```

## Removing NeoDesk

```sh
neodesk migrate --rollback     # if you migrated
neodesk theme restore          # your themed files, byte-identical
systemctl --user disable --now neodesk-warm.service neodesk-indexer.service
sudo pacman -Rns neodesk
```

Settings' own files stay until you delete them: `~/.config/neodesk/`, `~/.local/state/neodesk/` and the files
listed at the end of [config.md](config.md).
