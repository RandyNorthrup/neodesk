# Bar status icons (owner, 2026-11-22)

> **Status:** Implemented and certified in `crates/neodesk-bar` across all 5 themes at 1× and 2× HiDPI scales, alongside the 6 uniform 420 px Control Center flyouts (Calendar/Timers/Alarms, Sound + Per-App Mixer, Wi-Fi + QR + VPN, Bluetooth, Power + Brightness + Night Light, and Notification Centre).

The bar's Bluetooth, network, volume and battery items change from text ("BT On", "Wi-Fi HomeNet",
"Vol 40%", "Plugged in 100%") to icons in the macOS menu-bar style. This is an owner-requested change to the
recreated bar; it is made on the native bar after it is certified identical to the Python bar, so the
certification still proves nothing else changed.

## Drawing

- Original vector icons drawn by NeoDesk in the macOS menu-bar style (thin even strokes, rounded caps and joins,
  the same proportions and optical weight as macOS's status icons). Apple's SF Symbols are licensed for Apple
  platforms only, so they are not copied or bundled.
- Drawn at the output's scale (crisp at 1x and 2x), vertically centred on the bar's text, sized to the bar's text.
- Colours come from the theme: the bar's text colour for the glyphs, its dimmed form for "off", and the theme's
  warning red for a low battery; switching theme recolours them at once, as the rest of the bar.

## Items

| Item | States |
|---|---|
| Battery | Percentage **left of** the icon ("85%" then the battery outline filled to the level). Charging: a lightning bolt inside. 20 % and below: the fill turns red. Full on power: a plug. |
| Volume | Percentage **left of** the icon ("40%" then a speaker with 0 to 3 waves by level). Muted: the speaker with a slash and the percentage dimmed. |
| Network | Icon only, the name in the tooltip. Wi-Fi: the macOS fan of arcs filled by signal strength (dim arcs above the strength). Wired: a network icon. VPN connected: a small lock badge. Offline: the empty, dim fan. |
| Bluetooth | Icon only, device details in the tooltip. On: the Bluetooth rune. A device connected: the rune with a small dot. Off: the rune dimmed. |
| Hidden tray icons | A chevron that points to where the icons go with the next click: left when they are hidden, right when they are shown (mirrored in right-to-left languages). Never the icon theme's "back" and "forward": some themes draw those as arrows. |

Clicks, flyouts, tooltips and placement stay as they are. Each state is a pixel golden at 1x and 2x in every theme,
and an accessibility name says the state in words ("Battery 85 %, charging").
