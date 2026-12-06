# Theming & Glass Design

NeoDesk's signature visual language pairs warm, legible dark frosted glass with hardware-accelerated Hyprland backdrop blur and WCAG-compliant contrast floors across every panel, overlay, flyout, and app.

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/settings-appearance.png" alt="NeoDesk Settings Appearance" width="88%">
</p>

---

## Five Built-In Frosted-Glass Themes

Switch themes instantly from **Settings → Appearance**, `neodesk theme apply <name>`, or by editing `[appearance] theme` in `~/.config/neodesk/config.toml`:

| Theme | Aesthetic |
|---|---|
| **`rose-gold`** *(default)* | Warm rose-gold highlights over deep obsidian glass |
| **`slate`** | Crisp cool steel-slate neutrals over charcoal glass |
| **`powder-blue`** | Soft sky-blue accents over midnight glass |
| **`forest-green`** | Calm emerald-sage accents over deep pine glass |
| **`sand`** | Warm desert-sand champagne accents over espresso glass |

---

## Frosted-Glass Guardrails

NeoDesk enforces readability guardrails in code (`neodesk-core` + `neodesk-test-glass`):
- **Opacity Floor (`0.88`–`1.0`):** Prevents washed-out text even over pure-white wallpapers.
- **Blur Floor (`10`–`48 px`, default `22 px`):** Glass is always frosted — values below `10 px` clamp to `10 px` with a diagnostic warning.
- **Corner Radius (`6`–`36 px`, default `24 px`):** Uniform corner geometry across shell surfaces.
- **Reduced Motion:** Setting `animations = "reduced"` or `"off"` disables NeoDesk animations and synchronizes GTK's animation setting system-wide.

---

## System-Wide Surface Theming

Run `neodesk theme apply [NAME]` to theme external desktop surfaces cleanly while preserving byte-identical backups (`<file>.before-neodesk`):

- **GTK 3 & GTK 4** (`NeoDesk` + `NeoDesk-Glass` themes)
- **Icons** (`NeoDesk` accent-tinted folder icon theme built from `papirus-icon-theme`)
- **Hyprland** window borders & active glow (generated Lua colour table)
- **Kitty** terminal (`neodesk-theme.conf`)
- **Waybar, mako, hyprlock, hyprtoolkit, SDDM** (opt-in via `themed_surfaces` in `config.toml`)

Inspect or restore original files anytime:

```sh
neodesk theme list
neodesk theme status
neodesk theme apply slate
neodesk theme restore
```
