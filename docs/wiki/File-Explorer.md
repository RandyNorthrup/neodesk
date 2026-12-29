# File Explorer

`neodesk-explorer` (`neodesk-explorer.service`) is NeoDesk's native Rust + GTK 4 File Explorer, architected around a platform-neutral core (`neodesk-explorer-core`) with Windows 11 Files-inspired usability, frosted-glass backdrops (`mica-alt`, `mica`, `acrylic`, `solid`), and enterprise-grade thumbnail isolation.

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/file-explorer.png" alt="NeoDesk File Explorer" width="90%">
</p>

---

## Key Capabilities

- **Dual-Pane & Multi-Tab Browsing:** Split any tab into side-by-side panes, drag-and-drop between panes/tabs, open cleanly to the **Home** tab on every launch (`startup = "new-tab"` default; optional `"continue"` / `"pages"` in Settings), and reopen prior tabs anytime with `Ctrl+Shift+T`.
- **Home Page Widgets, OS Drive Letters & Built-In Cloud Drives:** Quick Access, Favorites, **live Drive Capacity Bars** (`C:`, `D:`, … with instant refresh after deletes/mounts), and integrated **OneDrive** & **iCloud Drive** cloud sidebar entries, plus MTP phones/tablets and native `.apk`/`.xapk`/`.apkm`/`.apks` installation & icon thumbnails.
- **AQS Power Search & Natural Sorting:** Instant Advanced Query Syntax search (`kind:image`, `ext:pdf`, `size:>10mb`) plus **Details** (5 row densities, reorderable & resizable columns) and **Grid** (12 icon sizes), sorted with full Unicode **ICU4X** collation (`CompareOptions.IgnoreCase`).
- **Spacebar Quick Look:** Tap `Space` on any selected image, text/code file, or document for an instant inline preview.
- **Native Archive Creation:** Compress files/folders into `.zip` or `.tar.zst` archives with built-in zip-slip path-traversal protection.
- **Properties — General, Permissions & Hashes:** Inspect file/folder metadata, manage POSIX owner/group/mode permissions with an interactive 3×3 Read/Write/Execute matrix and executable toggle (**Permissions**), and compute streaming **SHA-256, SHA-1, MD5, and SHA-512** checksums with 1-click Copy and expected-hash verification (**Hashes**) — complete with Back navigation history.
- **Sandboxed Thumbnail Generation & Native Windows/ROM Icons:** External thumbnailers (including video filmstrip previews via `ffmpegthumbnailer` and embedded Windows `.exe` icon extraction via `neodesk-exe.thumbnailer`) run inside a **`bubblewrap` + `libseccomp`** sandbox so untrusted media files can never read your home directory or touch the network. All **43 native console ROM formats** render with 21 dedicated scalable vector console icons (`neodesk-rom-*.svg`) and launch with a single double-click via `neodesk-compat`.
- **System Integration (`FileManager1` + XDG `FileChooser` Portal):** Hosted directly by `neodesk-explorer.service`, so browsers, editors, and Flatpak apps open NeoDesk's native File Explorer for Open/Save dialogs.

---

## Useful Shortcuts

| Shortcut | Action |
|---|---|
| `Super + E` / `Super + F` | Open File Explorer |
| `Ctrl + T` / `Ctrl + W` | New tab / Close tab |
| `Ctrl + B` | Toggle compact / expanded sidebar |
| `Ctrl + H` | Show / hide hidden files |
| `Space` | Quick Look preview |
| `Ctrl + Alt + T` | Toggle Explorer Dark / Light / System theme |
| `Ctrl + ,` | Open File Explorer Settings |
| `F2` | Inline rename (with extension-change warning) |

All `[explorer]` configuration keys hot-reload live from `~/.config/neodesk/config.toml` (see [docs/config.md](https://github.com/RandyNorthrup/neodesk/blob/main/docs/config.md#explorer)).
