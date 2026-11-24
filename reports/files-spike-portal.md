# File Explorer spike: the FileChooser portal per toolkit (WIN-11, Q21)

Run 2026-11-23 in the private test session (its own session bus, the headless test compositor):

```sh
packaging/test-scope.sh .venv/bin/python -m tests.spikes.portal_filechooser report.json
```

`xdg-desktop-portal` 1.22.1 ran with a test back end (`tests/spikes/portal_backend.py`, owning
`org.freedesktop.impl.portal.desktop.neodesktest`, answering every OpenFile with one staged file) selected by
`[preferred] org.freedesktop.impl.portal.FileChooser=neodesktest`. Each client asked for a file; "reached" = the back
end logged the call, "got the file" = the client reported the file the back end chose.

## Results

| Client | Switch | Reached the back end | Got the file | Otherwise |
|---|---|---|---|---|
| GTK 4 `Gtk.FileDialog` (Python) | none | no | no | GTK's own dialog opened |
| GTK 4 | `GDK_DEBUG=portals` | yes | yes | |
| GTK 3 `Gtk.FileChooserNative` (Python) | none | no | no | GTK's own dialog |
| GTK 3 | `GTK_USE_PORTAL=1` | yes | yes | |
| zenity (GTK 4) | none | no | no | own dialog |
| Qt 5.15 `QFileDialog` (wayland) | none, `xdgdesktopportal`, `qt5ct` | no | no | Qt's own dialog in every case |
| Qt 6.12 `QFileDialog` (offscreen platform: qt6-wayland is not installed) | none, `xdgdesktopportal`, `qt5ct` | no | no | no window (offscreen) |
| Electron 42 `dialog.showOpenDialog` | none | yes | yes | |
| Google Chrome 154 `<input type=file>` | none | yes (`app_id` com.google.Chrome) | yes | |

## Findings

- Chrome and Electron use the portal by default when a FileChooser back end exists.
- GTK 3 and GTK 4 programs use it only when told to (`GTK_USE_PORTAL=1`, `GDK_DEBUG=portals`) outside a sandbox.
  zenity is GTK 4 and follows the same rule.
- Qt did not reach the portal here even with `QT_QPA_PLATFORMTHEME=xdgdesktopportal`. The test portal provided only
  FileChooser (`default=none`); Qt's portal theme probably also wants the Settings portal (to be confirmed with
  `QT_LOGGING_RULES=qt.qpa.*=true` in Phase 5). Qt 6 could not show a window: `qt6-wayland` is not installed.
- On the owner's system the configuration goes in `~/.config/xdg-desktop-portal/hyprland-portals.conf`
  (`XDG_CURRENT_DESKTOP=Hyprland`; the system file says `default=hyprland;gtk`), with only the FileChooser line
  pointing at File Explorer, so every other portal stays as it is.

## Decision (Phase 5, WIN-11)

- File Explorer implements `org.freedesktop.impl.portal.FileChooser` (OpenFile, SaveFile, SaveFiles; version 4) in
  its resident process, with a `.portal` file in `/usr/share/xdg-desktop-portal/portals/`.
- `neodesk migrate --explorer` writes the FileChooser preference into `hyprland-portals.conf` and sets
  `GTK_USE_PORTAL=1` and `GDK_DEBUG=portals` in the session environment (the Hyprland config's `hl.env`, so every app
  launched from the desktop inherits them), with rollback.
- Qt: investigate in Phase 5 (Settings portal, `qt6-wayland`); fallback until then: Qt apps keep their own dialog.
- Chrome/Electron need nothing.

## Phase 1 changes

None; this is Phase 5 work. The plan's Q21 text should name `GDK_DEBUG=portals` for GTK 4 next to `GTK_USE_PORTAL`.
