# The native desktop process (`neodesk-shell`)

One resident process replaces the Python warm host (`src/neodesk/warm.py`, `surfaces.py`): the dock, All
applications, the launcher, Settings, the key OSD, the power menu, the window switcher, the wallpaper and the
prompts. It serves the same socket (`$XDG_RUNTIME_DIR/neodesk-warm.sock`) with the same requests and replies, so
the native `neodesk` command and every existing test talk to it unchanged. Read `docs/native/BRIEF.md` first.

## The dock and All applications are one surface

Agreed with the owner on 2026-11-21: All applications is part of the dock system, not an overlay the dock hands
over to. Today the dock closes and a separate overlay appears; natively, one layer surface hosts the orb, the arc
of tiles and the All applications sheet, so opening it is one continuous motion:

1. A click on the dock's apps tile (or `neodesk apps`) starts the transition; the dock does not close.
2. The glass sheet grows out of the apps tile to its full size (the sheet's corner radius, glass and position are
   the current overlay's, pixel for pixel, once it has grown).
3. Each pinned tile glides from its place on the arc to its place in the sheet's grid; the other apps fade in
   around them.
4. Closing (Esc, a click outside, the apps tile or `neodesk apps` again) reverses it: the grid gathers back into
   the arc and the orb.
5. Reduced motion: no growth or glide; the sheet appears at once, as today's overlay does with reduced motion.
6. Motion holds 60 fps; the orb's resting animation stays at its own low rate.

The surface covers the output only while the sheet is open (input region and keyboard follow), so the desktop
under the resting dock stays clickable as now.

## Settings and its own thread (wave 3)

Every request is served by `neodesk-shell`; the Python helper that drew Settings until wave 3 (`neodesk.handover`,
its socket and its restart logic) is gone. `neodesk warm` (the unit's command) runs `neodesk-shell`;
`tests/integration/test_warm.py` drives it. The Python warm host (`python -m neodesk warm`) stays as the reference
the native process is certified against.

Settings (`crates/neodesk-shell/src/settings`) is in two halves on either side of a thread boundary:

* On GTK's thread, the overlay (`window.rs`: the sidebar of the sixteen pages, the page stack, the close button) and
  each page's widgets (`page.rs`), built exactly as `settings/window.py` and `settings/page.py` build them.
* On Settings' own thread (`service.rs`), with a GLib main loop of its own, everything the pages read and change:
  their controls (`controls.rs`, the twin of `settings/controls.py`), their backends (NetworkManager through the
  libnm-equivalent cache in `neodesk-services`, BlueZ, PipeWire's tools, logind, UPower, timedated, hostnamed,
  fprintd, mako, the config file, NeoDesk's Hyprland settings) and the agents that ask for Wi-Fi and VPN passwords
  and Bluetooth codes. The window sees only plain data: a page's layout, what its controls read, messages and
  prompts (`view.rs`); it sends back what the user did. A refresh reads every control in the page's order and
  shows the first problem, as the Python page did.

The Python warm host ran every backend on its main loop: a D-Bus service that was slow to answer, a `pw-dump` or an
administrator prompt (up to two minutes for timedated) froze the dock, the launcher and the socket with it. Here a
backend that waits holds up only Settings. Its thread starts with the desktop process (the agents answer
NetworkManager and BlueZ from the start, as the Python host's did). The page an opening shows is prepared in an idle
moment afterwards and the sheet drawn once offscreen (its fonts, glyphs and pipelines ready), so the first opening
costs what a later one does; the other pages are built one at a time in idle moments once Settings has first been
opened, so the desktop's start pays nothing for them and a page switch does not wait for its page. A page asked for
before it is built and read is shown when its first reading is in (the page on show stays until then): no frame
shows a page without its values, and `stats` times the opening to that frame.

## Looks and behaviour

Every surface is recreated from its Python implementation and certified against its pixel goldens
(`tests/golden/`) and its behaviour, re-expressed outside-in (requests, AT-SPI, simulated input). The latency
measurement (`stats`, `src/neodesk/ui/latency.py`) is ported, and the key-to-screen standard (≤ 50 ms) is
measured on the owner's machine.

* Pixels: `tests/ui/shell_goldens.py` photographs the same scenes from the Python warm host (the goldens,
  `tests/golden/shell/`) and `tests/ui/test_shell_goldens.py` requires the native process to match them within 2
  levels per channel (12 over the resting orb under All applications' scrim: GTK blends it within the one dock
  surface, the compositor blended two surfaces before). The prompt has its own golden (`prompt-vpn.png`).
* Behaviour: `tests/ui/test_shell_*.py` with `tests/ui/shell_driver.py` (headless Sway, a private accessibility
  bus, one virtual keyboard and pointer, `crates/neodesk-shell/examples/test_input.rs`).
* Measurements: `python -m tests.ui.shell_measure` (method in its docstring) writes
  `reports/shell-measurements.json`: key to screen per surface, idle CPU, wakeups and memory, against the Python
  warm host, on the headless compositor rendering on the GPU.

Measured on 2026-11-22 (release build, the headless compositor on this machine's GPU, 20 openings each; Python warm
host in brackets): key to screen, median / worst, dock 12.7 / 18.1 ms (11.3 / 17.2), All applications 30.8 / 65.7
ms (22.5 / 71.3), launcher 18.3 / 73.4 ms (11.7 / 46.6); the worst case of each is its first opening after start,
when the GPU first draws the surface's text and icons (an earlier run: 29.1 / 63.8, 12.8 / 37.6; Python 20.3 /
156.2, 14.3 / 71.5). At rest: 2.4 % CPU and 50 wakeups/s with the orb breathing (Python 3.2 %, 51/s). Memory:
`neodesk-shell` 143 MB resident, 49 MB proportional (Python host 189 / 80 MB), plus the Python part's 165 / 62 MB
until its surfaces are native. The transition draws a frame every 16.3 ms (median); the first opening after start
drops one frame (about 50 ms) when the sheet's content first draws; later openings and every closing hold 60 fps.

## Wave 2: the key OSD, the power menu and the window switcher

Both are recreated from their Python implementations (themselves recreations of desktop-osd and the owner's fuzzel
power menu).

* The key OSD (`crates/neodesk-shell/src/osd`): the card, its actions and arithmetic, on the shared services
  (`neodesk-services`: WirePlumber audio, MPRIS players, logind backlights reached on the system bus when a key needs
  them). Without the desktop process `neodesk osd ACTION` runs `neodesk-shell osd ACTION`, which makes the change
  natively without a card (the command still links neither WirePlumber nor GTK). `$NEODESK_TEST_LIGHTS` points the
  lights at a scratch tree for the tests. Certified by `tests/ui/test_shell_osd.py` (the keys outside-in, through the
  native command, with and without the desktop process; all twelve cards pixel-identical to the reference's goldens at
  2x), `tests/conformance/osd_cases.json` and red drills.
* The power menu (`crates/neodesk-shell/src/power_menu`): fuzzel's software rendering through the same C libraries
  (fontconfig, FreeType, HarfBuzz and pixman, bound in `native.rs`), fcft's font handling, fuzzel's search, bindings
  and layout, and the script's actions (logind; Log out asks Hyprland). Certified by
  `tests/ui/test_shell_power_menu.py` (fuzzel's own screenshots, pixel for pixel in the same place at 1x and 2x; every
  choice reaching a mocked logind or a stand-in Hyprland socket), `tests/conformance/power_menu_cases.json` (356 key
  sequences, fcft's load flags, ten fonts' metrics, glyphs, kerning and runs, and 110 rendered windows by SHA-256) and
  red drills.
* The window switcher (`crates/neodesk-shell/src/switcher`): its three views, sizes, keys, clicks, filter, remembered
  view and timed previews, with the windows, the output and the focus from Hyprland's request socket (as `hyprctl`
  sends them) and the thumbnails captured by `grim -T` off the main loop (`neodesk-services::capture`). Its cards, rows
  and filmstrip items are buttons with the window's name for assistive technology (the reference's had no name).
  Certified by `tests/ui/test_shell_switcher.py` (the reference's checks outside the process, against a stand-in
  Hyprland socket and a fake grim), `tests/conformance/switcher_cases.json` and red drills.
