# CLI Reference

Every command below is implemented by the native `/usr/bin/neodesk` binary (`neodesk --help`).

---

## Core Desktop Overlays

| Command | Description |
|---|---|
| `neodesk launcher [QUERY]` | Open or close the Spotlight Launcher (optionally pre-filled with `QUERY`) |
| `neodesk launcher --print QUERY` | Print launcher search results as plain text |
| `neodesk dock wake` | Wake the Arc Burst glass orb |
| `neodesk dock toggle` | Open or close the Arc Burst Dock |
| `neodesk apps` | Open or close the All Applications grid |
| `neodesk switcher [--view grid\|list\|gallery]` | Open or close the Window Switcher |
| `neodesk switcher --print` | List open windows as text |
| `neodesk overview` | Open or close Workspace Overview |
| `neodesk snap [toggle\|open\|close\|left\|right\|top-left\|top-right\|bottom-left\|bottom-right\|center\|maximize]` | Open visual Snap Zones or immediately snap the focused window |
| `neodesk shortcuts [toggle\|open\|close]` | Open or close the live searchable Keyboard Shortcuts & Help overlay (`Super+H` / `Super+F1`) |
| `neodesk game-mode [toggle\|on\|off\|status]` | Toggle, enable, disable, or inspect NeoDesk Game Mode with frosted-glass OSD feedback (`Super+G`) |
| `neodesk power-menu` | Open or close the Power Menu (Lock, Sleep, Restart, Shut down, Log out) |
| `neodesk session {log-out\|restart\|shut-down}` | End the session: every app closes first, and one with unsaved work asks what to do with it |

---

## Input, Media & Capture

| Command | Description |
|---|---|
| `neodesk keyboard [toggle\|open\|close\|flip\|emoji\|dock]` | Control the resizable Wayland On-Screen Keyboard (`Super+Ctrl+K`) |
| `neodesk keyboard position [bottom\|top\|left\|right\|floating]` | Read or persist the OSK's default frame-1 starting position |
| `neodesk emoji` | Open or close the standalone full-color Emoji & Symbol Picker |
| `neodesk clipboard [toggle\|open\|close\|type\|clear\|clear-all\|list\|copy TEXT...]` | Open/manage `0600` SQLite Clipboard History, or `type` clipboard as direct keystrokes (`Super+Ctrl+V`) |
| `neodesk colour-picker` | Open Screen Colour Picker (HEX, RGB, HSL, swatch history) |
| `neodesk screenshot {screen\|selection\|toolbar\|window\|stop}` | Capture screenshots or control screen recordings |
| `neodesk window list [--workspace N] [--json]` | List live compositor windows across all workspaces (including off-workspace background windows) with ID, workspace, title, app_id, geometry, and focus state |
| `neodesk window capture TARGET OUT.png` | Off-screen render and capture any window (by hex/decimal ID, app_id, or title substring) to PNG without switching the active workspace or disturbing focus |
| `neodesk window click TARGET X Y [--button left\|right\|middle] [--double]` | Deliver targeted Wayland pointer motion & click events in window-local logical coordinates to any window on any workspace without switching workspaces |
| `neodesk window key TARGET KEY [--mod ctrl,shift,alt,super]` | Deliver targeted Wayland keyboard keystrokes to any window on any workspace without switching workspaces |
| `neodesk window type TARGET TEXT` | Deliver targeted UTF-8 text input to any window on any workspace without switching workspaces |
| `neodesk workspace capture N OUT.png` | Off-screen composite and capture an entire background or active workspace (`1..=9`) to PNG without switching the active workspace |
| `neodesk osd ACTION` | Execute hardware action + show OSD card (`brightness-up`/`-down`, `kbd-up`/`-down`, `volume-up`/`-down`, `mute`, `media-play-pause`/`-next`/`-previous`, `show-*`) |
| `neodesk notifications [state\|dnd-on\|dnd-off\|dnd-toggle\|dismiss-all\|clear\|restore]` | Inspect or control NeoDesk's native notification daemon |
| `neodesk media [list\|eject TARGET]` | List mounted removable drives or safely unmount & power off `TARGET` |

---

## Native Applications

| Command | Description |
|---|---|
| `neodesk explorer [PATH...]` | Open File Explorer window(s) or tabs |
| `neodesk settings [PAGE]` | Open Settings (optionally jumping to any of the 24 page slugs, including `maintenance`, `datetime`, `gaming`) |
| `neodesk devices [toggle\|open\|close\|scan\|list [--all\|--json]]` | Open the native frosted-glass Windows-style Device Manager, trigger a hardware rescan, or print the live hardware inventory |
| `neodesk accounts {list\|sign-in\|sync\|add-event\|delete-event\|reminders\|add-reminder\|complete-reminder\|snooze-reminder\|dismiss-reminder\|delete-reminder\|check-reminders\|remove\|configure-google}` | Manage Google, Microsoft & Apple accounts, OAuth2 tokens in keyring, bidirectional calendar sync, and full native Reminders lifecycle |
| `neodesk diag [--markdown\|--copy\|--hardware\|--app NAME\|--bundle [OUT.tar.gz]]` | Collect privacy-sanitized OS, GPU, hardware, runtime & app troubleshooting diagnostics (`support-bundle` alias exports `.tar.gz`) |
| `neodesk drives [list\|path WIN_PATH\|sync\|autoplay]` | Inspect OS drive letters, translate `D:\...` paths, sync automounts, or test removable-media AutoPlay |
| `neodesk task-manager [TAB]` | Open Task Manager (`processes`, `performance`, `startup`, `users`, `details`, `services`, `health`) |
| `neodesk games` | Open NeoDesk Games Hub (unified PC & 43-system Console ROM library, community game scripts, runners & firmware) |
| `neodesk compat [--launchers\|--runners\|--play-store\|--gsf-id\|--certify-play-device\|--sync-android\|--prune-orphans\|--search-msstore Q\|--install-msstore ID\|--caps\|--recipes\|--systems\|--firmware\|--inspect FILE]` | Run/install Windows apps, Microsoft Store Win32/MSIX apps, Android APKs & Google Play apps, and 43-system Console ROMs |
| `neodesk view [--markup] FILE...` | Open one or more images or PDFs in NeoDesk Image Viewer (`--markup` expands inline Annotate & Crop) |
| `neodesk play FILE...` | Open video or audio in NeoDesk Media Player |
| `neodesk camera` | Open NeoDesk Camera |
| `neodesk edit [FILE...]` | Open Text Editor (tabbed text & code editor with native DBusMenu) |
| `neodesk terminal` | Open NeoDesk Terminal (frosted-glass native Wayland terminal with live theme-synced watermark & `Ctrl+Shift+P` PowerShell 7) |
| `neodesk notes` | Open NeoDesk Notes |
| `neodesk calculator` | Open NeoDesk Calculator |
| `neodesk store [--msstore-app\|--play\|--gaming\|--category NAME]` | Open NeoDesk App Store, or pass `--msstore-app` for the standalone Windows 11 Fluent Microsoft Store window |
| `neodesk setup [--restore\|--check-components\|--install-components]` | Open the 7-step First-Run Setup Wizard, jump straight to Windows/Mac/Time Machine Data Transfer (`--restore`), or verify mandatory components |
| `neodesk-installer [--demo]` | Launch the centered Sand frosted-glass NeoDesk OS bare-metal installer |
| `neodesk drive-share [toggle\|open\|close\|stop\|status]` | Open Thunderbolt / USB-C Target Drive Share mode to expose selected drives R/W strictly while enabled (Windows, macOS, iOS, iPadOS, Linux) |
| `neodesk cluster [toggle\|open\|close\|status\|probe\|worker\|encode\|llm\|offload]` | Open or manage the Thunderbolt Daisy-Chain Supercomputer Cluster (pool multi-device CPU, RAM & GPU for local LLMs, distributed `ffmpeg` encoding, and Moonlight GPU offload) |
| `neodesk comp [float [ADDR] \| reload-config \| reload-shortcuts \| --auto \| --headless \| --nested \| --greeter \| --quiet]` | Run NeoDesk's standalone pure-Rust Wayland compositor (`neodesk-comp`), toggle floating, or live-reload config & shortcuts |
| `neodesk bar [menubar {toggle\|show\|hide\|state\|shift-on\|shift-off\|shift-state\|customize\|edit-shift}]` | Run the native Top Bar or control/customize the always-available Slide-Out Menu Bar & Smart Widget Strip (`⚙` gear customizer) |
| `neodesk migrate [--rollback] [--bar\|--desktop\|--explorer]` | Migrate legacy Hyprland, Waybar, or Thunar settings to NeoDesk, or roll back cleanly |
| `scripts/dev-live-reload.sh [all\|shell\|bar\|compat\|explorer\|setup\|assets\|comp-preview]` | Live hot-swap updated NeoDesk binaries, ROM/MIME icons, wallpapers, and compositor config/shortcuts with zero logout |

---

## Configuration, Themes, Indexer & Services

| Command | Description |
|---|---|
| `neodesk config check` | Create default `config.toml` if missing, then validate strictly |
| `neodesk config show` | Print all effective configuration values |
| `neodesk config path` | Print the resolved `config.toml` path |
| `neodesk theme list` | List the 5 glass themes (`*` marks active) |
| `neodesk theme apply [NAME]` | Apply theme across NeoDesk and all enabled external surfaces |
| `neodesk theme status` | Show which external programs are currently themed |
| `neodesk theme restore` | Restore byte-identical backups of every file NeoDesk themed |
| `neodesk indexer serve` | Run the live file indexer (`neodesk-indexer.service`) |
| `neodesk indexer search WORDS` | Query indexed files and folders |
| `neodesk indexer status` / `rebuild` | Show index counts or trigger a full rebuild |
| `neodesk warm` | Run the resident desktop host (`neodesk-warm.service`) |
| `neodesk bar` | Run the native Top Bar (`neodesk-bar.service`) |
| `neodesk ping` | Verify the resident host socket answers |
| `neodesk stats` | Show recorded key-to-screen latency measurements |
| `neodesk --version` | Print NeoDesk version |
