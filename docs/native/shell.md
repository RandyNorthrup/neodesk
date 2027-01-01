# The native desktop process (`neodesk-shell`)

> **Archived Historical Port Specification (Completed):** The pure-Rust `neodesk-shell` replacement is 100% shipped (`src/neodesk/` removed; Settings now has 24 pages; native `neodesk-comp`, `neodesk-lock`, `neodesk-greeter`, and `neodesk-shell`'s notification daemon replaced Hyprland/hyprlock/mako; `Super+M` minimize was replaced by workspace parking). Preserved as historical design context.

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
backend that waits holds up only Settings. Its thread starts first thing in the desktop process, off the main loop
(`settings::Thread`: the agents answer NetworkManager and BlueZ from the start, as the Python host's did); the
overlay is made in the start-up queue after the surfaces a key needs, or at once by a request for it or by an
agent's question. What the thread reports before then has no page to be shown on and goes, as in the Python window
before its first page was built. The page an opening shows is prepared in an idle
moment afterwards and the window realized (its surface and renderer made), so the first opening does not pay for
them; the other pages are built one at a time in idle moments once Settings has first been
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
* The end of the session (`crates/neodesk-shell/src/session_end.rs`), for the power menu, the bar's power flyout,
  `Super+Shift+E` and `neodesk session`: every window is asked once to close, a dialog before the window it blocks;
  helper windows that nobody sees (`auxiliary`, from the compositor) don't count. While apps are open, or while logind
  has a block inhibitor for the shutdown, a panel lists them. The keyboard stays with an app that may be asking
  something and goes to the panel when none is left; **Cancel** has the focus, so that Enter loses nothing. Certified
  by `tests/integration/test_session_end.py` (the real compositor and desktop process, a mocked logind).
* The power menu (`crates/neodesk-shell/src/power_menu`): fuzzel's software rendering through the same C libraries
  (fontconfig, FreeType, HarfBuzz and pixman, bound in `native.rs`), fcft's font handling, fuzzel's search, bindings
  and layout, and logind's actions. Certified by
  `tests/ui/test_shell_power_menu.py` (fuzzel's own screenshots, pixel for pixel in the same place at 1x and 2x; every
  choice reaching a mocked logind), `tests/conformance/power_menu_cases.json` (356 key
  sequences, fcft's load flags, ten fonts' metrics, glyphs, kerning and runs, and 110 rendered windows by SHA-256) and
  red drills.
* The window switcher (`crates/neodesk-shell/src/switcher`): its three views, sizes, keys, clicks, filter, remembered
  view and timed previews, with the windows, the output and the focus from Hyprland's request socket (as `hyprctl`
  sends them) and the thumbnails captured by `grim -T` off the main loop (`neodesk-services::capture`). Its cards, rows
  and filmstrip items are buttons with the window's name for assistive technology (the reference's had no name).
  Certified by `tests/ui/test_shell_switcher.py` (the reference's checks outside the process, against a stand-in
  Hyprland socket and a fake grim), `tests/conformance/switcher_cases.json` and red drills.

## Wave 2 on the owner's machine: what was found and fixed (2026-11-22)

* **One list of installed apps** (`src/apps.rs`): read once as the process starts, again on a worker thread when GIO
  says they changed; the launcher, All applications, the dock's pins and the switcher take it. The switcher read the
  desktop files on every opening (13 to 35 ms live).
* **Start-up work in steps** (`src/ui/warmup.rs`; each step names itself in its `NEODESK_TRACE` line): the surfaces'
  preparation (the key OSD's looks first, then the
  launcher, All applications and the switcher) is a queue of steps of one drawing or one layout each, one step per
  turn of the main loop at a priority below the socket, input and drawing. As whole pieces they held the main loop
  for up to 3.2 s and keys right after a restart waited 253 ms to 1.9 s. The drawings made ahead are parts of a
  surface (quarters, the middle, a band), never all of it at once (`src/ui/rehearse.rs`); before a drawing's first
  view its parts are drawn one per step, since the renderer makes each kind of node's GL programs (3 to 8 ms each)
  the first time it draws one. Measured 2026-11-24 at idle (release, load 1.3 to 1.5): the longest steps went from
  43, 41 and 35 ms to 35, 29 and 26 ms (a part that still meets several new programs, the switcher's preparation,
  the dock's quarters of All applications); steps over 10 ms are each a first drawing's programs.
* **Start-up beside the main thread** (`src/preload.rs`): with the owner's icon theme, GTK's first icon lookup
  indexes Papirus-Dark and every theme it inherits (Papirus, breeze-dark, breeze, Adwaita, hicolor), about 470 ms
  of CPU (perf, the main thread before its first key); GTK's application start-up made that lookup on the main
  thread, and the first surface realized loaded the GL driver there (glvnd opening Mesa's EGL library and
  libgallium, about 74 ms). The process now makes the first lookup on a worker (GTK allows lookups from other
  threads once the theme is set up on the main thread) and opens the GL driver glvnd will open on another, while the
  main thread makes the surfaces. GTK's start-up added the application's resource path to the icon theme, which
  threw the index away and made it again on the main thread (390 ms); the process has no resources, so its resource
  base path is unset. The loader's own start-up (137 libraries, bound at once) is 7 to 10 million cycles, a few
  milliseconds. Every surface draws theme icons, so a key before the index is made (about 0.55 s after start) waits
  for it; Settings' start is one step of under 11 ms and its first page 0.2 to 1.4 ms on the main thread (its thread
  builds it). Keys after start, the owner's icon theme, Settings in, before / after, the two builds alternated at the
  same load (2.5 to 3.0, so not a verdict): at 0.2 s 899 to 1243 / 557 to 706 ms; at 0.5 s 632 to 694 / 201 to
  307 ms; at 1 s 87 to 396 / 24 to 114 ms (the switcher before its views are drawn ahead, at 1.44 s at that load).
* **The switcher's first opening**: the windows' icons are loaded (on GTK's loader thread) while the view is built
  ahead, not in the opening's frame (69 ms live).
* **Memory**: window captures are written by grim into a file in memory and read once at their size, one capture at
  a time on one thread (`neodesk-services::capture`, the switcher's capture pool). Read from a pipe on a new thread
  each time, the full-size pictures left their memory with each thread's allocator (370 MB after ten openings at
  2560 x 1600 in the harness, 383 MB live). The drawings made ahead are parts, not whole full-screen downloads.
* **Freed memory goes back** (`src/memory.rs`): glibc's mmap threshold is fixed at 1 MiB, so every picture is a
  mapping of its own and unmapped when freed (glibc raised the threshold to the largest picture freed so far, and
  later pictures stayed in the heap). And once a burst of work is over (the start-up work done, any window hidden,
  2 s after the last), `malloc_trim` hands back the free pages in the middle of the heap and the threads' arenas, which
  glibc otherwise keeps. Live the process was at 92.7 MB anonymous after start and 126.4 MB after use; the harness
  reproduces that only with the owner's icon theme (Papirus-Dark: 91.0 / 126.1 MB, GTK's default 73 / 88 MB).
  heaptrack there: 64 MB still allocated at exit against a 98 MB peak. The rest was the start-up burst's freed memory
  (Mesa compiling the renderer's shaders for the rehearsals, 24 MB at peak and 9 MB kept; GTK indexing the icon theme,
  14 MB kept; SVG icons parsed) held among what it kept. With both: 80.9 MB after start, 93.7 MB after ten switcher
  openings and every surface; each hand-back takes 0.8 to 2.7 ms at low priority. But that harness closed the
  switcher at once, before its pictures came, so it never kept one. Held open for a second as a person does
  (`LOOK_S`), it keeps the three windows' last pictures (1280 x 762 RGB, 2.9 MB each, by design: they show at once
  on the next opening) and gives 100 to 101 MB after use. Live is 110 MB (load 2.2); heaptrack shows the same
  allocated memory in both (76.6 MB live, 76.2 harness, 110 / 111 MB peaks), and neither the owner's RoseGold icon
  theme, an accessibility client listening, nor one allocator arena for all threads changes it. What was left was
  memory in use: the wallpaper's decoded picture (12 MB) and the kept window pictures (8.8 MB), each also held by
  the GPU renderer as its own copy; one app icon decoded at 1024 x 1024 (4.2 MB); GTK's index of the icon theme
  (14 MB); Mesa's compiled shaders and state (about 20 MB).
* **One copy of each picture** (`src/ui/pictures.rs`): the wallpaper and the switcher's window pictures are uploaded
  into textures of a GL context shared with the display's and handed to GTK with `GdkGLTextureBuilder`, so its GL
  renderer samples them as they are, and their pixels in memory go. The renderer waits on each texture's fence;
  GTK's release function deletes the texture and its fence (on the main loop, in the context they were made in)
  when it is replaced or its window goes. A window drawn by another renderer (`GSK_RENDERER=cairo`, Vulkan), a
  display without GL 3, or a format GL is not handed here (deeper than eight bits a channel) keeps a memory
  texture. The switcher's pictures carry mipmaps (its strip and grid draw them at less than half their size, where
  GTK samples mipmaps); the wallpaper has them only when it is more than twice its monitor. Pixel for pixel the
  same as before (tests/golden/shell/pictures-*.png, taken from the memory textures). **App icons larger than any
  tile** (Sniffnet's 1024 x 1024 PNG in `/usr/share/pixmaps`, in no icon theme) are decoded at 256 px on a worker
  (`src/apps.rs`) and the app list is published again with them; GTK's own loader decodes them (gdk-pixbuf's file
  loaders run glycin's loader processes). Harness, the owner's setup with the switcher held open: 62.8 MB anonymous
  after start, 73.9 MB after use (100.7 before; pictures on the GPU alone: 67.0 and 77.4).
* **The dock's click catcher** is shown once the dock's frame on the overlay layer is out, so it maps under the dock:
  shown at once, it could map above it for a moment, the pointer resting on the dock left it, and the open dock
  closed itself after 1.2 s (in the Python dock too; fixed in both). It is on the top layer, so a fullscreen window
  covers it; the open dock and All applications also close when they lose the keyboard, which a click there takes.
* **The open dock has the keyboard.** NeoDesk's compositor gives it to a layer surface that starts to ask for it
  "on demand" when that surface was on the screen already or comes up on the overlay layer, and takes it back when the
  surface stops asking. A surface that is there from the start and only may have the keyboard gets it with a click.
* **GTK's warning** `gdk_frame_timings_throttling_hint: runtime check failed (self->result != GDK_FRAME_PREPARING)`
  is GTK 4.24.1's: a frame clock cycle that only delivers events still makes frame timings, which stay "preparing",
  and the next start of the clock (a surface shown) checks them. GTK fixed it in 03ca5821 ("gdk/frameclock: avoid
  throttling event-only cycles", merge request 10685, in 4.25.1), not backported to 4.24; nothing of ours touches
  the frame clock. It goes with a GTK that has the fix.
* `python -m tests.ui.shell_measure` now also measures the switcher as on the owner's desktop and keys pressed right
  after start, waits for an idle machine before each part (and records the load), and fails when the native
  process's memory after use is over its budget.
* **The wave-2 measurement's "connection refused"** was the Python warm host crashing (SIGSEGV in `g_variant_new`
  from GTK's accessibility root: GTK 4.24.1's GetChildAtIndex bug, fixed upstream in 21d3eb76), which the native
  process guards against and the Python host does not; the measurement read the accessibility tree around every key.
  It now judges an opening by the host's own timing (the frame that shows it was drawn).

Measured 2026-11-22 (release, the headless compositor on this machine's GPU, 20 openings each; the load at the start
of each part 1.4 to 1.5, rising to 2.8 as other sessions worked): key to screen p95 dock 16.6 ms, All applications
23.4, launcher 16.3, key OSD 28.5, power menu 17.5; the switcher as on the owner's desktop (scale 2, three windows,
full-size captures) median 14.4 / worst 60.4 ms. Keys after start: at 0.2 s 167 to 366 ms (the process is still
being made), at 0.5 s 4 to 58 ms but the switcher 154, at 1 s up to 104 ms (the switcher), at 2 s all at most
45 ms. Memory: 149 MB resident after use, 171 MB after the switcher at 2560 x 1600 (370 MB before). Transition:
16.3 ms median frame, worst 19.2.

## Screenshots and screen recording (new, docs/native/screenshots.md)

Built in the desktop process (`crates/neodesk-shell/src/screenshot`) to the design agreed with the owner on
2026-11-23; there is no Python reference.

* **Keys**: `neodesk screenshot screen|selection|toolbar|window|stop`, bound by NeoDesk itself among its own keys in
  the generated `hyprland-settings.lua` (Alt+Shift+Super+3, 4, 5 and Print Screen), through the one store of
  NeoDesk's Hyprland settings that binds the dock key (Settings' thread, or the process when Settings has none). A
  start that finds them bound changes nothing and does not reload Hyprland.
  Super+M, which minimises the focused window into the dock (`dock/keys.rs`), is bound the same way, as Hyprland's own
  move to `special:minimized` (no process started).
* **The frozen screen**: a key copies every output at once with wlr-screencopy on a connection and thread of the
  process's own (`wayland.rs`; no `grim`), without the pointer, while the windows and the pointer are asked of
  Hyprland beside it (`windows.rs`). The copy goes into a buffer on the GPU (`gpu.rs`: libgbm allocates a
  buffer, exported as a DMA-BUF and handed to the compositor through linux-dmabuf) and GTK shows that buffer as it is
  (`GdkDmabufTextureBuilder`): the compositor blits instead of reading the screen back, nothing is read or uploaded
  on the key's path, and the pixels are read back only on the save worker. Where there is
  no GPU buffer (no linux-dmabuf, no render node, a compositor rendering in software, a turned output, a buffer the
  compositor or GTK will not take) the copy goes into shared memory as before. One overlay layer surface per output
  shows its picture as a texture drawn one texture pixel to one device pixel: the screen looks exactly as it did (0
  pixels differ in the tests, both ways), and what is saved is what was on screen at the key. A floating thumbnail is
  taken off the screen (and the compositor has taken that in) before the copy, so it is never in a picture.
* **Selection** (`select.rs`, plain state): every point snaps to a device pixel's edge of the output it is on, at any
  scale; a picture is made at the highest scale of the outputs it covers (a lower-scale output's pixels are
  repeated), each pixel the source pixel under its centre (`pixels.rs`). A rectangle stays to be moved and resized
  (size shown in pixels, Cancel and Capture beside it, Enter or a double click takes it); Space picks a window
  (Hyprland's frame of the window under the pointer, special workspace and floating windows on top); the lasso keeps
  the pixels whose centres are inside the outline (non-zero winding) and makes the rest transparent.
* **A window alone** (owner, 2026-11-24): a window picked with Space, in the toolbar's window mode or by
  `neodesk screenshot window` is copied by itself with Hyprland's toplevel export (`protocols.rs`, generated from
  `protocols/hyprland-toplevel-export-v1.xml`), at its output's scale: another window or a panel over it is not in
  its picture, as on macOS. Where the compositor has no such protocol (Sway, the test compositor) the window is its
  frame cut from the frozen screen.
* **All screens** (owner, 2026-11-24): one file per screen, as macOS saves them, `… (1).png`, `… (2).png` left to
  right, each at its own scale; the clipboard and the thumbnail have the pointer's screen's.
* **Saving**: on one worker thread, the cut, then GTK's own PNG writer (in process), written owner-only through a
  temporary file renamed into place, named `Screenshot YYYY-MM-DD at HH.MM.SS.png` for the moment of the key (` (2)`
  for a second in the same second). The clipboard gets the PNG through wlr-data-control from the capture thread, so
  no focus is needed and no `wl-copy` runs; it is served until another copy replaces it, and withdrawn when the
  capture is swiped away.
* **Thumbnail** (`thumbnail.rs`): its own small overlay layer surface bottom right, never taking the keyboard; its
  picture is made at the output's device pixels (sharp at 2x). Click opens the picture in NeoDesk's image viewer (a
  video in the default player), a drag offers the file (a file list: `text/uri-list`), a two-finger swipe right
  deletes it; it goes after 5 s, not while the pointer is on it.
* **Toolbar** (`toolbar.rs`): macOS's layout with its icons drawn in code (the same under any icon theme), frosted
  glass in the theme, every control named for assistive technology; it remembers its mode, region and screens choice
  for the next opening, and the sound in `[screenshots] sound`.
* **Recording** (`record.rs`): `wf-recorder` records (an output, or a region as `x,y WxH`), with PulseAudio's
  `@DEFAULT_MONITOR@` or `@DEFAULT_SOURCE@`; for both sounds `ffmpeg` records the microphone beside it and mixes it in
  when the recording stops (the video copied). Each program gets SIGINT if the process dies, so its file is
  finished. While it runs, `$XDG_RUNTIME_DIR/neodesk-recording.json` holds its start; the bar
  (`crates/neodesk-bar/src/recording.rs`) shows a red dot and the time recorded, first on the right, and a click asks
  the desktop process to stop. Why programs: recording is a video encoder fed by screencopy for as long as it runs;
  `wf-recorder` is exactly that, on the same protocol, and installed.
* **Ahead of the first key**: the warm-up queue starts the capture thread and its connection, realizes every
  output's surface and the thumbnail's, and draws the toolbar and a texture once offscreen. Nothing is copied ahead.
* **Certified by** `tests/ui/test_shell_screenshot.py` (every mode against `grim`'s copy of a patterned screen at 1x,
  2x, two outputs and mixed scales; the clipboard by `wl-paste`; the thumbnail's click, drag into a test app,
  swipe and timeout; recording with stand-in programs and with the real `wf-recorder`), `test_bar_recording.py`,
  `test_shell_screenshot_goldens.py` (overlay, toolbar and thumbnail in five themes at 1x and 2x), the glass audit
  (`test_glass.py`: the toolbar and the thumbnail), unit tests in each module and red drills.

Measured 2026-11-23, before the copy was kept on the GPU: key to the overlay's first frame median 76.7, p95 126.8 ms,
over the 50 ms budget; one opening was the compositor copying the output into shared memory (42 ms: its read back
from the GPU), reading that copy (13 ms) and GTK's first frame uploading the 16 MB picture (19 ms).

Measured 2026-11-24 on the final build (`python -m tests.ui.screenshot_measure [--outputs 2 | --hyprland]`, release, this
machine's GPU, 20 openings alternating selection and toolbar, then the toolbar once more after 20 s without a key;
reports/screenshot-measurements{,-2,-hyprland}.json), every copy kept on the GPU:

| Compositor, outputs | Load | First key | Median | p95 | Worst |
|---|---|---|---|---|---|
| Sway, 2560 x 1600 at 2 | 1.14 to 1.49 | 5.1 ms | 16.8 ms | 19.9 ms | 22.4 ms |
| Sway, that and 1920 x 1080 at 1 | 0.72 to 1.23 | 5.1 ms | 24.1 ms | 33.1 ms | 35.0 ms |
| Hyprland (nested, the owner's blur), 2560 x 1600 at 2 | 1.36 to 1.45 | 16.6 ms | 24.6 ms | 41.6 ms | 43.5 ms |

**What a copy costs on Hyprland** (0.57.1's source, and `examples/copy_probe.rs`). A share ends 500 ms after its last
copy, so every key's is a first one: Hyprland damages the whole monitor, schedules a frame, draws all of it again (blur
included), and only then, as that frame is committed, draws the copy; it says `ready` when the GPU has done both
(`ScreenshareFrame::share`, `ScreenshareManager::onOutputCommit`, `GLRenderer::endRender`). `copy_with_damage` and
ext-image-copy-capture go through the same `share()`. A copy kept warm would have to be repeated every 500 ms, which
would capture without a key. What is ours to choose is where the copy is drawn: 12 copies a way, request to `ready`,
nested, load 1.4:

| Way | Median | Range |
|---|---|---|
| shared memory | 38.3 ms | 31.2 to 63.1 |
| GPU, linear, allocated at the key | 21.9 | 19.0 to 25.4 |
| GPU, linear, spare | 18.9 | 13.0 to 26.9 |
| **GPU, tiled (X or Y), spare** | **10.8** | 9.1 to 12.6 |
| `copy_with_damage`, linear, spare | 19.3 | 14.8 to 21.8 |
| ext-image-copy-capture, linear, spare | 20.0 | 16.9 to 20.9 |
| `copy`, linear, spare, the last one 200 ms ago | 19.8 | 19.2 to 20.8 |

So the buffer is tiled, in a single-plane layout both the compositor and GTK take (linear when they share none), and is
read back through `gbm_bo_map`, where the driver turns it into rows. Each output keeps a spare of its size (allocating
16 MB at the key took 2 to 12 ms), made again 500 ms after a copy used it, replaced when the output's mode changes and
dropped with the output (about 16 MB for 2560 x 1600, 8 for 1920 x 1080, on the GPU). Once a copy has shown the
format, Hyprland is sent `copy` with the capture request, without waiting for its offer. The GPU's clock: a linear copy
took it from 300 to 1000 MHz; a tiled one was done at 300 to 550, before the clock had risen.

**The GPU's clock** (`boost.rs`, i915 only). An ordinary client can have it raised at once, against what this page said
before 2026-11-25 without having tested it. In Linux 7.2.7 (`drivers/gpu/drm/i915`): `DRM_IOCTL_I915_GEM_WAIT` is allowed
on a render node (`i915_driver.c`, `DRM_RENDER_ALLOW`) and waits with `I915_WAIT_PRIORITY`; before it waits at all,
`i915_gem_object_boost` (`gem/i915_gem_wait.c`) calls `intel_rps_boost` for every fence of the buffer whose request has
not started, and `rps_work` (`gt/intel_rps.c`) then sets the boost clock. With `timeout_ns` 0 it boosts and returns
`ETIME` without waiting. So from the moment the copy is asked the capture thread asks this of the buffer it goes into,
every 250 microseconds, until it is done (150 ms at most): the GPU is at its highest clock before it starts the copy,
nothing of ours is submitted to it, and nothing waits. Between keys nothing is asked (0 wakeups). The other ways do not
do it: i915's fences have no `set_deadline` (`i915_request.c`, `i915_fence_ops`), so neither `SYNC_IOC_SET_DEADLINE` nor
a syncobj wait's deadline reaches the clock; `DMA_BUF_IOCTL_SYNC` reaches the same `i915_gem_object_boost`, but it then
waits for the copy to be done while it holds the buffer's lock, and flushes the CPU's cache
(`i915_gem_object_set_to_cpu_domain`). The ioctl's number is i915's own, so a node whose driver is any other
(`DRM_IOCTL_VERSION`) is never asked, and GEM handles belong to the open file, so this one's node is its own.

Measured 2026-11-25 (reports/screenshot-boost-ab.json; nested Hyprland, one 2560 x 1600 output at 2, release; the GPU's
clock read every 2 ms), **at load 1.4 to 2.0**, where a quiet machine (0.6) had been asked for: another agent's suites
ran throughout, and a busy machine flatters the figures without the boost. Two builds' blocks in an order drawn anew
each round, 48 openings each:

| | Without | With |
|---|---|---|
| copy asked to `ready`, median / p95 | 10.9 / 13.5 ms | 6.1 / 8.5 ms |
| key to the overlay's first frame, median / p95 / worst | 17.4 / 30.5 / 39.9 ms | 12.9 / 25.6 / 26.4 ms |
| GPU at 1000 MHz or more at some time | 34 of 48 | 48 of 48 |

The copy was shorter in all six rounds (by 4.0 to 5.5 ms, a round's median); the key to the overlay was shorter in five
of six (sign-flip over rounds p = 0.09): the rest is GTK's frame and the machine, not the copy. The copy probe alone
(`copy_probe boost`, 60 a way, load 1.6 to 2.2): 10.7 / 11.5 ms against 5.9 / 7.1, 1000 MHz reached in 6 of 60 against
60 of 60.

**On the owner's screen** (2026-11-25; eDP-1, release, both builds installed in turn, load 0.33 to 0.75, 6 rounds of 8
openings a build, the order drawn anew), 48 openings each, all 48 with the boost urged:

| | Without | With |
|---|---|---|
| copy asked to `ready`, median | 24.1 ms | 20.6 ms |
| request to after-paint, median | 30.1 ms | 26.9 ms |
| request to after-paint, p95 / worst | 54.9 / 319.6 ms | 48.8 / 51.5 ms |
| p95 without each block's first opening (42) | 41.1 ms | 48.8 ms |

The copy is shorter (by 0.6 to 5.2 ms a round, in all six; sign-flip over rounds p = 0.03). From the request to the
screen the gain is within the noise (-0.8 to 7.4 ms a round, p = 0.19), and **the tail is not fixed**: without the first
openings the p95 is the worse of the two with the boost. The nested figures above do not stand for the owner's screen.

With the boost a copy is: asked to queued, median 13.7 ms (4.0 to 34.3); queued to `ready`, median 6.7 (5.8 to 12.3);
`ready` to after-paint, median 5.2, p95 13.7. The GPU's part is steady; what varies is before Hyprland queues the copy.
With `NEODESK_TRACE` the trace says when Hyprland began the copy, its redraw and commit done (the time its `ready`
carries), so the two can be told apart; not yet measured live. It is not a wait for the display in general: from Hyprland's offer to the queueing the median is 11.2 ms, the quartiles
10.4 and 13.1 (a wait for a refresh would spread over 0 to 16.7), and where those 11 ms go is not known. Seven of the 48
took 21.5 to 30.2 instead, and every opening over 40 ms is one of them; the builds have as many (seven copies over 33 ms
without). Likely, not shown: a frame was in flight, and Aquamarine 0.16.0 begins none until its page flip is done
(`CDRMOutput::scheduleFrame`, `CFrameScheduler::canSchedule`); the resting orb alone puts one in flight 20 times a second
(`orb.rs`, `REST_FPS`). The p95 of `ready` to after-paint is mostly the first two openings of a process (below): paint
5.5 ms (p95 9.0) there, 0.9 (1.8) in the other 36. One opening without the boost, the first of the first round, spent
305 ms between the copy's asking and `ready`: unexplained (no GPU hang or reset in the kernel's log; Hyprland had half of
its memory in swap, read afterwards).

**The first opening after a start.** Within about 1.5 s of a start the warm-up holds the main thread (the request was
read up to 76 ms late, the finished copy picked up 25 ms late); the compositor's copy took 8 to 10 ms then as at any
other time, and a 74 ms copy did not come again in the nested Hyprland. In Hyprland 0.57.1 nothing of the copy happens
only after our start but the mirror framebuffer, the screen's copy that ours is drawn from: it is made at a connection's
first copy and then kept (`MonitorResources::shouldKeepMirrorFB` asks whether a share is active, which it stays until
the monitor goes; this page said it was released with every share). The `wl_buffer` is imported anew for each spare, and
shader variants are compiled once a Hyprland. Ours: the first copy waits for the compositor's offer (the format is not
known yet: 0.1 to 0.5 ms nested, 0.5 to 10 live), and exactly the first two
openings' frames allocate the overlay's two window buffers (`strace`: `GEM_CREATE_EXT`, and `GEM_SET_DOMAIN` 1.7 to 2.3 ms
while the kernel makes 16 MB), 3 to 5 ms of paint where later ones took 1. They are there afterwards, a 20 s pause
included.

**Hyprland crashes as it exits within 500 ms of a copy** (0.57.1; 16 of 16 stored cores of nested Hyprlands, 2026-11-24
and 25, one and the same stack). A share still counted as running when `exit()` destroys the screenshare manager posts
its end to the event socket `CCompositor::cleanup` has already destroyed (`exit`, `~CScreenshareSession`, `stop`,
`screenshareEvents`, `CSocket2::postEvent` on null). It is after everything else is done and after Hyprland has told its
watchdog it is ending, so nothing is lost and it is not started again. It takes a share that outlives its client
(wlr-screencopy's and toplevel export's: the process's own; ext-image-copy-capture's, `grim`'s, ends with it), and
Hyprland's exit: a client that exits does not cause it. Measured 2026-11-25 (reports/screenshot-kill-test.json, one nested
Hyprland a run, debug build): the process was killed (SIGKILL) 130 times during a whole-screen copy, 20 times before the
copy was queued on the GPU, 54 while it was and 56 after it was ready; Hyprland answered after each and was the same
process throughout. A window's copy was not killed that way. The tests' nest waits 0.6 s before it stops Hyprland, and
fails when Hyprland crashed.

A key more than 15 s after the last had been 60 to 100 ms: GTK's renderer drops what it made and has not used for 15 s,
its GL programs too, so the toolbar's first frame made seven again (`GSK_DEBUG=shaders`); the process now has it keep
them two minutes (`memory.rs`, `GSK_CACHE_TIMEOUT`; an hour at first). At rest the capture thread made 0 wakeups in 10 s
before and after 41 captures, which left the anonymous memory within 3.5 MB of where it was.

## Wave 3 follow-up: four defects and the resting orb (2026-11-23)

* **Glass is always frosted.** GTK hands a glass panel's `backdrop-filter: blur()` to the compositor only from a
  radius of 10 px: on the owner's Hyprland 0.57.1 with GTK 4.24.1 the glass audit (`tests/ui/test_glass.py`) found
  0 to 9 px clear (sharp share 1.01) and 10 px and above frosted alike (0.01 to 0.04), whatever Hyprland's own blur
  size. `[appearance] glass_blur` therefore starts at 10; a file holding less is read as 10 with a warning naming
  the file, line and key (the bar and the desktop still start), and `neodesk config check` reports it.
* **Brightness belongs to one screen.** Display's Brightness row changes the backlight, which lights one screen: the
  connector a raw backlight sits in, else (ACPI, firmware, platform backlights, as the owner's `acpi_video0`) the
  built-in eDP/LVDS/DSI screen. The row shows only while that screen is the one chosen under "Screen".
* **One keep awake.** The bar's power flyout and Settings' Power page use one implementation
  (`neodesk_services::keep_awake`, `neodesk.keep_awake`) whose state is the user unit keep-awake.service: either shows
  and changes it, an open page follows it at once, and it outlives the desktop process. Settings' switch is the
  flyout's "Until I turn it off" with its lid choice. `tests/ui/test_keep_awake.py` drives the bar and Settings as
  two processes on a stand-in systemd user manager (`tests/systemd_user_template.py`).
* **Checked checks and radios** on NeoDesk's glass take the theme accent: GTK 4.24 paints them with a gradient image
  over the colour, which the theme now clears (`tests/ui/test_check_colours.py`).
* **Idle CPU is the resting orb.** With the orb still (`animations = "off"`) the resting process uses 0.05 % CPU and
  under one wakeup a second; with it breathing at its 20 frames a second, 1.4 to 5.75 % (once 20 %) and 31 to 52 wakeups,
  the same binary varying from run to run for a reason not found, at scale 1, not the owner's scale 2
  (`reports/idle-cpu-2026-11-23.json`, `python -m tests.ui.idle_probe`). Each frame is one GTK frame of the dock
  surface (only the orb's 40 x 40 pixels damaged) and the GLArea's own pass; neither a graphics offload nor drawing
  the orb into a texture of its own was measurably cheaper within that spread.
* **The orb stops when it cannot be seen** (owner, 2026-11-24: "stop when not seen"). It keeps its look and 20 frames
  a second whenever it can be seen, and draws no frame at all while its output is off (DPMS, idle blanking), the
  session is locked, or a fullscreen window covers the resting dock on its output (the open dock is on the overlay
  layer, over it); it moves on at once when it can be seen again. NeoDesk's compositor says itself which outputs a
  fullscreen window covers (`panels_covered` in its `monitors` answer, read again after `window_fullscreen_changed`):
  the same answer that puts the windows of the background, bottom and top layers behind that window. What can be seen is followed from the compositor's
  events, never asked again and again (`neodesk_services::compositor::sight`): each output's power from
  wlr-output-power-management's `mode` events (Hyprland's event socket says nothing of DPMS), the lock from Hyprland's
  lock notifier (hyprlock tells logind nothing: its `LockedHint` stays false), fullscreen windows from Hyprland's
  events (a window made fullscreen, a workspace shown, a window opened, closed or moved: its windows and outputs
  read once after each). Only the dock's own output counts. On the nested Hyprland (`tests/ui/test_shell_orb_unseen.py`,
  `python -m tests.ui.orb_unseen_measure`, release, load 0.71 to 0.92, 15 s each; reports/orb-unseen-measurements.json):
  seen 5.3 % CPU, 87 wakeups a second, 20 frames a second; screen off 0.2 %, 0.6 wakeups, no frame; locked 0.13 %,
  0.9, none; under a fullscreen window 0.07 %, 0.7, none; seen again 2.1 %, 102, 20 frames a second. The Python dock
  (the reference) keeps drawing: following these states needs Wayland protocols PyGObject does not reach.
