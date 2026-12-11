# Troubleshooting & FAQ

---

## Common Diagnostics

### `XDG_RUNTIME_DIR is not set`
NeoDesk communicates over private sockets inside `$XDG_RUNTIME_DIR`. Ensure commands are run inside your active systemd user / Wayland graphical session (not inside a bare root shell or stripped SSH session).

### `the warm host is not running`
Check the status and logs of `neodesk-warm.service`:

```sh
systemctl --user status neodesk-warm.service
journalctl --user -u neodesk-warm.service -n 50 --no-pager
```

Restart all four NeoDesk services cleanly:

```sh
systemctl --user restart \
  neodesk-warm.service \
  neodesk-bar.service \
  neodesk-indexer.service \
  neodesk-explorer.service
```

### Top Bar does not appear after enabling `neodesk-bar.service`
Check `~/.config/neodesk/config.toml` — `[bar] enabled` defaults to `false` so it never collides with an existing Waybar setup until you opt in:

```toml
[bar]
enabled = true
```

Then run `systemctl --user restart neodesk-bar.service`.

### File Explorer does not appear for browser Open/Save dialogs
Verify `~/.config/xdg-desktop-portal/portals.conf` contains:

```ini
[preferred]
default=gtk
org.freedesktop.impl.portal.FileChooser=neodesk
```

Then restart `xdg-desktop-portal` and confirm `neodesk-explorer.service` is active:

```sh
systemctl --user restart xdg-desktop-portal neodesk-explorer.service
```

### Monochrome emojis in On-Screen Keyboard or Emoji Picker
Ensure `noto-fonts-emoji` is installed (included automatically in `packaging/arch/PKGBUILD`) and refresh the font cache:

```sh
sudo pacman -S --needed noto-fonts-emoji
fc-cache -fv
```

### On-Screen Keyboard opens in the wrong position
Set your preferred default frame-1 anchor via CLI or the keyboard's top-right position selector:

```sh
neodesk keyboard position bottom   # or: top, left, right, floating
```

---

## Frequently Asked Questions

**Does NeoDesk require Python at runtime?**
No. The Arch package compiles the entire 29-crate Rust workspace into 20 native binaries with zero Python runtime dependencies. Python is used only in the repository's development/CI test harness.

**Does NeoDesk have its own Wayland compositor?**
Yes. NeoDesk ships **`neodesk-comp`**, its own pure-Rust Smithay Wayland compositor (with bare-metal DRM/KMS, HiDPI auto-scaling, layer-shell, `ext-session-lock`, direct scanout / VRR Game Mode, and full MacBook/laptop hardware keybindings), as the default session via `greetd` + `neodesk-greeter`. Hyprland is not required.

**Can I use NeoDesk on non-Arch distros?**
NeoDesk OS / Arch Linux (`neodesk-comp`) is the primary supported target, though the Rust workspace builds anywhere GTK 4.24+, `gtk4-layer-shell`, `libwireplumber`, `libnm`, `libsecret`, `libsoup3`, `libseccomp`, and PAM are available.

**Where do I report bugs or request features?**
Open an issue on [GitHub Issues](https://github.com/RandyNorthrup/neodesk/issues).
