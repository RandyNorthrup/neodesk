# On-Screen Keyboard & Emoji Picker

NeoDesk ships a fully native, resizable Wayland **On-Screen Keyboard (`neodesk keyboard`, `Super+Ctrl+K`)** supporting **5 native keyboard layouts (`QWERTY`, `AZERTY`, `QWERTZ`, `Dvorak`, `Colemak`)** paired with a standalone **Emoji & Symbol Picker (`neodesk emoji`)**, both rendered in full-color **Noto Color Emoji** over frosted glass.

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/demo-osk-flip.webp" alt="NeoDesk On-Screen Keyboard 3D Flip Animation between QWERTY and Full-Color Emoji" width="90%">
</p>

---

## Highlights

- **Non-Focus-Stealing Layer-Shell & Workspace Placement:** On `neodesk-comp`, opens via native `gtk4-layer-shell` (`Layer::Top`, `KeyboardMode::None`, dynamic `Bottom`/`Top`/`Left`/`Right`/`Floating` edge anchoring & exclusive zone reservation) so active `zwp_text_input_v3` text fields keep focus while surrounding windows cleanly resize around the keyboard — zero overlapping, zero visual jumping on open!
- **Persistent Starting Position:** Pick your preferred anchor directly from the keyboard's top-right position selector (`Bottom`, `Top`, `Left`, `Right`, or `Floating`) or via CLI:
  ```sh
  neodesk keyboard position bottom
  ```
  Your preference persists in `$XDG_STATE_HOME/neodesk/keyboard.json` and opens straight to that position on frame 1.
- **Responsive Landscape & Portrait Layouts:** Automatically reflows key geometry, spacing, and typography as the window resizes — from wide desktop landscape to narrow side-docked portrait (`Left`/`Right` split).
- **Live Physical Keyboard Highlighting:** Pressing keys on your physical keyboard lights up the matching on-screen keys in real time as a visual typing and accessibility aid.
- **3D FlipCard Full-Color Emoji Keyboard:** Tap the emoji key (or run `neodesk keyboard flip`) to flip smoothly to a full 10-category **Noto Color Emoji** keyboard with search, 6 Fitzpatrick skin-tone modifiers, and recents.

---

## Landscape & Portrait Gallery

| Landscape QWERTY | Landscape Emoji |
|---|---|
| ![OSK Landscape QWERTY](https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/osk-landscape-qwerty.png) | ![OSK Landscape Emoji](https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/osk-landscape-emoji.png) |

| Portrait QWERTY | Portrait Emoji | Standalone Emoji Picker (`neodesk emoji`) |
|---|---|---|
| ![OSK Portrait QWERTY](https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/osk-portrait-qwerty.png) | ![OSK Portrait Emoji](https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/osk-portrait-emoji.png) | ![Emoji Picker](https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/emoji-picker.png) |

---

## CLI Control

```sh
neodesk keyboard                     # Toggle visibility
neodesk keyboard open                # Open directly in saved default position (alias: show)
neodesk keyboard close               # Close (automatically resets flip to QWERTY; alias: hide)
neodesk keyboard flip                # Flip between QWERTY and Full-Color Emoji
neodesk keyboard position bottom     # Set default position: bottom|top|left|right|floating
neodesk emoji                        # Open standalone Emoji & Symbol Picker
```
