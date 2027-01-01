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
Check `~/.config/neodesk/config.toml` — `[bar] enabled` defaults to `true`, so confirm it was not set to `false`:

```toml
[bar]
enabled = true
```

Then run `systemctl --user restart neodesk-bar.service`.

### File Explorer does not appear for browser Open/Save dialogs
NeoDesk packages `/usr/share/xdg-desktop-portal/neodesk-portals.conf` automatically for `neodesk-comp`. If a custom override exists in `~/.config/xdg-desktop-portal/`, ensure it routes `FileChooser` to `neodesk`:

```ini
[preferred]
default=neodesk;gtk
org.freedesktop.impl.portal.FileChooser=neodesk
org.freedesktop.impl.portal.Settings=neodesk;gtk
```

Then restart `xdg-desktop-portal` and confirm `neodesk-explorer.service` is active:

```sh
systemctl --user restart xdg-desktop-portal neodesk-explorer.service
```

### Dumping Privacy-Sanitized Diagnostics for Issue Reports
Run `neodesk diag` (or click **Diagnostics & Support** in NeoDesk Games / Apps Hub) to generate a redacted summary with `$HOME`, username, hostname, IPs, MACs, emails, and tokens automatically scrubbed:

```sh
neodesk diag --markdown --copy            # Copy collapsible Markdown straight to clipboard
neodesk diag --hardware --app "AppName"   # Include PCI/USB hardware & specific app context
neodesk diag --bundle                     # Export a 0600 .tar.gz support bundle to ~/Downloads
```

Attach the output on the [Compatibility Index Submissions & Troubleshooting Hub](https://randynorthrup.github.io/neodesk/#submit).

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

### A site or an app does not work while the ad blocker is on

Switch the ad blocker off in the Top Bar's network flyout and try again. If that helps, switch it back on and add the site's name to the allowed sites in **Settings → Network**. A browser keeps names for up to a minute, so reload the page once more after that.

---

## Frequently Asked Questions

**Does NeoDesk require Python at runtime?**
No. The Arch package compiles the entire 31-crate Rust workspace into 21 native binaries with zero Python runtime dependencies. Python is used only in the repository's development/CI test harness.

**Does NeoDesk have its own Wayland compositor?**
Yes. NeoDesk ships **`neodesk-comp`**, its own pure-Rust Smithay Wayland compositor (with bare-metal DRM/KMS, HiDPI auto-scaling, layer-shell, `ext-session-lock`, direct scanout / VRR Game Mode, and full MacBook/laptop hardware keybindings), as the default session via `greetd` + `neodesk-greeter`. Hyprland is not required.

**Can I use NeoDesk on non-Arch distros?**
NeoDesk OS / Arch Linux (`neodesk-comp`) is the primary supported target, though the Rust workspace builds anywhere GTK 4.24+, `gtk4-layer-shell`, `libwireplumber`, `libnm`, `libsecret`, `libsoup3`, `libseccomp`, and PAM are available.

**Where do I report bugs or request features?**
Open an issue on [GitHub Issues](https://github.com/RandyNorthrup/neodesk/issues).
