# Theming & Glass Design

NeoDesk's signature visual language pairs warm, legible dark frosted glass with hardware-accelerated backdrop blur and WCAG-compliant contrast floors across every panel, overlay, flyout, installer, and installed app.

---

## Five Built-In Frosted-Glass Themes

Switch themes instantly from **Settings → Appearance**, `neodesk theme apply <name>`, or by editing `[appearance] theme` in `~/.config/neodesk/config.toml`:

| Theme | Aesthetic |
|---|---|
| **`sand`** | Warm desert-sand champagne accents (`#cdab7e`) over espresso glass (`#110e0a`) — also the signature theme of the NeoDesk OS Installer |
| **`slate`** | Crisp cool steel-slate neutrals over charcoal glass |
| **`forest-green`** | Calm emerald-sage accents over deep pine glass |
| **`powder-blue`** | Soft sky-blue accents over midnight glass |
| **`rose-gold`** *(default)* | Warm rose-gold highlights over deep obsidian glass |

### Theme-Matched 4K Wallpapers & Live Wallpapers

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/wallpapers-arc-burst.png" alt="NeoDesk Arc Burst Eclipse 4K Theme-Matched Wallpapers" width="94%">
</p>

Every built-in theme ships with its own bespoke 4K (3840×2160) **Arc Burst Eclipse** wallpaper (`data/wallpapers/neodesk-<theme>.png`) tuned for ultrawide, 16:10 Retina, 16:9, and portrait displays:
- **Automatic Theme Switching:** Leaving `[wallpaper] image = ""` automatically transitions your desktop, lock screen, and login greeter to the matching **Arc Burst Eclipse** wallpaper whenever you switch themes. Setting any custom static or live wallpaper preserves your custom choice across theme switches.
- **Native Live Wallpapers (Zero Performance Tax During Gaming):** Point Settings → Wallpaper (or `[wallpaper] image`) at any `MP4`, `WebM`, `MKV`, `MOV`, animated `GIF`, animated `WebP`, or unpacked **Wallpaper Engine** (`project.json`), **Lively Wallpaper** (`LivelyInfo.json`), or **Hidamari** folder. Live wallpapers automatically pause playback and yield 100% of GPU/CPU resources the moment Game Mode or any fullscreen game/video activates.

### Theme Gallery

<table>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/theme-sand-installer.png" alt="Sand Theme — Centered OS Installer" width="100%"><br>
      <sub><strong>Sand</strong> — Centered frosted-glass OS Installer</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/theme-slate-settings.png" alt="Slate Theme — Settings Gaming & Consoles" width="100%"><br>
      <sub><strong>Slate</strong> — Settings → Gaming &amp; Consoles</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/theme-forest-green-snap.png" alt="Forest Green Theme — Snap Zones" width="100%"><br>
      <sub><strong>Forest Green</strong> — Visual Window Snap Zones</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/theme-powder-blue-performance.png" alt="Powder Blue Theme — Task Manager" width="100%"><br>
      <sub><strong>Powder Blue</strong> — Task Manager Performance</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/theme-sand-compat.png" alt="Sand Theme — NeoDesk Games Hub" width="100%"><br>
      <sub><strong>Sand</strong> — Built-in NeoDesk Games Hub</sub>
    </td>
    <td width="50%" align="center">
      <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/settings-appearance.png" alt="Rose Gold Theme — Settings" width="100%"><br>
      <sub><strong>Rose Gold</strong> — Settings Appearance</sub>
    </td>
  </tr>
</table>

---

## Frosted-Glass Guardrails

NeoDesk enforces readability guardrails in code (`neodesk-core` + `neodesk-test-glass`):
- **Opacity Floor (`0.88`–`1.0`):** Prevents washed-out text even over pure-white wallpapers.
- **Blur Floor (`10`–`48 px`, default `22 px`):** Glass is always frosted — values below `10 px` clamp to `10 px` with a diagnostic warning.
- **Corner Radius (`6`–`36 px`, default `24 px`):** Uniform corner geometry across shell surfaces.
- **Reduced Motion:** Setting `animations = "reduced"` or `"off"` disables NeoDesk animations and synchronizes GTK's animation setting system-wide.

---

## System-Wide & Installed-App Surface Theming

Run `neodesk theme apply [NAME]` to theme external desktop surfaces and re-sync every installed compatibility app palette automatically while preserving byte-identical backups (`<file>.before-neodesk`):

- **GTK 3 & GTK 4** (`NeoDesk` + `NeoDesk-Glass` themes)
- **Installed Apps (`neodesk-compat`)** — automatically re-synced via `Win32Palette::from_theme` on every `neodesk theme apply` and silently synced on launch
- **Icons** (`NeoDesk` 15 bespoke Windows 11 Fluent scalable app SVGs + 21 Console ROM MIME SVGs + Win11 icon theme)
- **Boot & Shutdown Splash** (5 theme-matched **Arc Burst Eclipse** Plymouth themes synced automatically via `neodesk-helper plymouth-theme <theme>`)
- **Compositor** window borders & active glow (`neodesk-comp`)
- **NeoDesk Terminal** (live theme-synced Arc Burst Eclipse wallpaper watermark + palette via `gio::FileMonitor`)
- **Optional third-party surfaces** (Waybar, mako, hyprlock, hyprtoolkit, SDDM — opt-in via `themed_surfaces` in `config.toml`)

Inspect or restore original files anytime:

```sh
neodesk theme list
neodesk theme status
neodesk theme apply sand
neodesk theme apply slate
neodesk theme restore
```
