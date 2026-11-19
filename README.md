# NeoDesk

Glass desktop components for [Hyprland](https://hyprland.org/) on Arch Linux: an Arc Burst dock with a Siri-style
orb, a Spotlight-style launcher backed by a live file index, an All applications overlay and a complete Settings
app, in five dark-glass themes. NeoDesk keeps Hyprland as the compositor and Waybar as the bar.

> **Status: in development (v0.1.0 not yet released).** What works today: the validated config file, the resident
> host process and the development tooling. The components above are being built milestone by milestone
> (see [PLAN.md](PLAN.md)); this README lists only what exists.

## Requirements

Arch Linux (or Arch-based) with Hyprland, Python 3.14, GTK 4.24+, `gtk4-layer-shell`, `python-gobject`,
`python-tomli-w`.

## Install from source

```console
cd packaging/arch
git -C ../.. archive --format=tar.gz --prefix=neodesk-0.1.0.dev0/ -o neodesk-0.1.0.dev0.tar.gz HEAD
makepkg -si
systemctl --user enable --now neodesk-warm.service
```

## Commands

| Command | What it does |
|---|---|
| `neodesk config check` | Create the config with defaults if missing, then validate it |
| `neodesk config show` | Print every effective setting |
| `neodesk config path` | Print the config file's location |
| `neodesk warm` | Run the resident host (normally started by `neodesk-warm.service`) |
| `neodesk ping` | Check that the resident host answers |

## Configuration

`~/.config/neodesk/config.toml` (respecting `XDG_CONFIG_HOME`); every key is documented in
[docs/config.md](docs/config.md).

## Privacy

NeoDesk collects no telemetry and never checks for updates (your package manager handles updates).

## Development

```console
just setup          # .venv with system site packages + locked dev tools + pre-commit hook
just quality        # format, lint, types, tests with coverage floor, dead code, security, build
just test-red       # red drills: every gate must fail on an injected defect and pass again
just package        # build and check the Arch package in a clean container
```

UI and integration tests run GTK inside a headless Sway compositor; `sway` and `grim` must be installed.
Project rules for contributors and coding agents are in [AGENTS.md](AGENTS.md).

## Troubleshooting

- *`XDG_RUNTIME_DIR is not set`*: NeoDesk must run inside your graphical login session.
- *`the warm host is not running`*: `systemctl --user status neodesk-warm.service`.

## License

MIT — see [LICENSE](LICENSE). Security issues: see [SECURITY.md](SECURITY.md).
