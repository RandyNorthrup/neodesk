"""Red drills: prove each gate and key behaviour test rejects a defect it exists to catch.

For every drill, in a disposable copy of the repository (never the working tree):
baseline green -> inject exactly one defect -> the same command fails with the expected diagnostic ->
restore the original bytes (verified by hash) -> green again.
The harness exits non-zero if any defect survives, fails for the wrong reason, or restoration fails.
Evidence (commands, exit codes, matched diagnostics) is written to reports/red-drills.json.

Usage: python tests/red/drills.py [drill-name ...]
"""

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from collections.abc import Callable

ROOT = Path(__file__).resolve().parents[2]
REPORT = ROOT / "reports" / "red-drills.json"
COMMAND_TIMEOUT_S = 900
ANSI = re.compile(r"\x1b\[[0-9;]*m")
GIT = shutil.which("git") or "git"
JUST = shutil.which("just") or "just"
CARGO = shutil.which("cargo") or "cargo"


@dataclass(frozen=True)
class Drill:
    """One injected defect and the failure it must cause."""

    name: str
    claim: str
    path: str
    old: str
    new: str
    command: tuple[str, ...]
    diagnostic: str
    prepare: Callable[[Path], None] | None = field(default=None)


def _just(recipe: str) -> tuple[str, ...]:
    return (JUST, recipe)


def _pytest(*args: str) -> tuple[str, ...]:
    return (".venv/bin/pytest", "-p", "no:cacheprovider", "-q", *args)


def _core_test(target: str, *names: str) -> tuple[str, ...]:
    """One test target of the native core (the copy keeps its own build folder between drills)."""
    return (CARGO, "test", "-p", "neodesk-core", "--locked", "--test", target, *names)


def _commit_all(copy: Path) -> None:
    subprocess.run([GIT, "add", "-A"], cwd=copy, check=True, capture_output=True)  # noqa: S603
    subprocess.run(  # noqa: S603
        [GIT, "-c", "user.name=drill", "-c", "user.email=drill@invalid", "commit", "-qm", "drill"],
        cwd=copy,
        check=True,
        capture_output=True,
    )


def _relock(copy: Path) -> None:
    subprocess.run(["uv", "lock", "-q"], cwd=copy, check=True, capture_output=True)  # noqa: S607


FAKE_KEY = "AKIA" + "Q3EGRT7UMPBZ6XWN"  # synthetic, split so the real repository never contains it

SPAWN_WITH_GIO = (  # launching.spawn's body: GIO collects the process when it ends
    "    launcher = Gio.SubprocessLauncher.new("
    "Gio.SubprocessFlags.STDOUT_SILENCE | Gio.SubprocessFlags.STDERR_SILENCE)\n"
    "    if env is not None:\n"
    '        launcher.set_environ([f"{key}={value}" for key, value in env.items()])\n'
    "    try:\n"
    "        process = launcher.spawnv([*SYSTEMD_RUN, *argv])\n"
    "    except GLib.Error as error:\n"
    "        raise OSError(error.message) from error\n"
    "    process.wait_async(None, None)  # holds the process until it ends; GIO reaps it then\n"
)
SPAWN_WITH_POPEN = (  # the old way: the process was never collected
    "    subprocess.Popen([*SYSTEMD_RUN, *argv], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)  # noqa: S603\n"
)

DRILLS = [
    Drill(
        "format",
        "ruff format --check rejects unformatted code",
        "src/neodesk/paths.py",
        'APP_NAME = "neodesk"',
        'APP_NAME   =   "neodesk"',
        _just("format-check"),
        r"would be reformatted\s+--> src/neodesk/paths\.py",
    ),
    Drill(
        "lint",
        "ruff rejects an unused import",
        "src/neodesk/paths.py",
        "import os\n",
        "import os\nimport json\n",
        _just("lint"),
        r"F401 .*json",
    ),
    Drill(
        "typecheck",
        "mypy rejects a wrong return type",
        "src/neodesk/paths.py",
        "        return self.config_home / APP_NAME / CONFIG_FILE_NAME",
        "        return str(self.config_home / APP_NAME / CONFIG_FILE_NAME)",
        _just("typecheck"),
        r'Incompatible return value type \(got "str",\s+expected "Path"\)',
    ),
    Drill(
        "test-config-default",
        "AC-CONFIG-1: the documented default theme is asserted",
        "src/neodesk/config.py",
        'theme: str = _setting("rose-gold",',
        'theme: str = _setting("slate",',
        _pytest("tests/unit/test_config.py"),
        r"assert 'theme = \"rose-gold\"' in",
    ),
    Drill(
        "test-config-line",
        "AC-CONFIG-2: errors name the line of the offending key",
        "src/neodesk/config.py",
        "    for number, raw in enumerate(text.splitlines(), start=1):",
        "    for number, raw in enumerate(text.splitlines(), start=2):",
        _pytest("tests/unit/test_config.py"),
        r"Regex pattern did not match",
    ),
    Drill(
        "test-xdg-relative",
        "AC-CONFIG-3: relative XDG values are ignored",
        "src/neodesk/paths.py",
        "    return path if path.is_absolute() else None",
        "    return path",
        _pytest("tests/unit/test_paths.py"),
        r"test_absolute_overrides_are_used_and_relative_ones_ignored",
    ),
    Drill(
        "test-socket-mode",
        "AC-SEC-2: sockets are created 0600",
        "src/neodesk/ipc.py",
        "SOCKET_MODE = 0o600",
        "SOCKET_MODE = 0o666",
        _pytest("tests/unit/test_ipc.py"),
        r"test_listening_socket_is_private_and_removed",
    ),
    Drill(
        "test-protocol-version",
        "Requests with an unknown protocol version are rejected",
        "src/neodesk/ipc.py",
        '    if payload.get("v") != PROTOCOL_VERSION:',
        '    if payload.get("v") not in (PROTOCOL_VERSION, 2):',
        _pytest("tests/unit/test_ipc.py"),
        r"DID NOT RAISE",
    ),
    Drill(
        "test-warm-dispatch",
        "The warm host rejects unknown commands by name",
        "src/neodesk/ipc.py",
        'return reply_error(f"unknown command {request.cmd!r}")',
        "return reply_ok(None)",
        _pytest("tests/integration/test_warm.py"),
        r"DID NOT RAISE",
    ),
    Drill(
        "test-ui-anchor",
        "Layer surfaces anchored to every edge cover the whole output",
        "src/neodesk/ui/layer_shell.py",
        "getattr(_lib.Edge, edge.value), edge in edges)",
        "getattr(_lib.Edge, edge.value), False)",
        _pytest("tests/ui/test_harness.py"),
        r"assert \[\(255, 0, 0\),.*\(0, 0, 0\)\] == \[\(255, 0, 0\)",
    ),
    Drill(
        "test-theme-golden",
        "AC-THEME-1: renderer output is pinned by golden files",
        "src/neodesk/theme/render/kitty.py",
        "SELECTION_TOWARDS_BG = 0.45",
        "SELECTION_TOWARDS_BG = 0.5",
        _pytest("tests/unit/test_theme_render.py"),
        r"test_output_matches_golden\[\w+-gold-kitty-theme\.conf\]|test_output_matches_golden\[rose-gold-kitty",
    ),
    Drill(
        "test-theme-contrast",
        "AC-THEME-4: glass opacity keeps text at AA over a white wallpaper",
        "src/neodesk/theme/render/neodesk_css.py",
        'GLASS_STOPS = (("glass", 0.88), ("deep", 0.86), ("bg", 0.88))',
        'GLASS_STOPS = (("glass", 0.75), ("deep", 0.86), ("bg", 0.88))',
        _pytest("tests/unit/test_theme_contrast.py"),
        r"assert \{\('glass', 'white'\): [\d.]+\} == \{\}",
    ),
    Drill(
        "test-theme-restore",
        "AC-THEME-3: restore puts originals back byte for byte",
        "src/neodesk/theme/apply.py",
        "        if existed and backup.exists():\n            backup.replace(target)",
        "        if existed and backup.exists():\n            backup.unlink()",
        _pytest("tests/integration/test_theme_apply.py"),
        r"test_restore_returns_byte_identical_originals",
    ),
    Drill(
        "test-theme-argb",
        "QML #aarrggbb colours keep their alpha when adopted",
        "src/neodesk/theme/literals.py",
        '            return f"{hashes}{digits[:2]}{{{{{argb_name}}}}}"',
        '            return f"{hashes}{{{{{argb_name}}}}}"',
        _pytest("tests/unit/test_theme_literals.py"),
        r"assert 'c: \"#\{\{accent\}\}\"' == 'c: \"#73\{\{accent\}\}\"'",
    ),
    Drill(
        "test-helper-validation",
        "AC-SEC-1: the root helper refuses names that are not package names",
        "src/neodesk/helper/main.py",
        'PACKAGE_NAME = re.compile(r"[a-z0-9@_+][a-z0-9@._+-]{0,127}")',
        'PACKAGE_NAME = re.compile(r".{1,128}")',
        _pytest("tests/unit/test_helper.py"),
        r"test_remove_package_runs_pacman_only_for_valid_installed_unprotected_names",
    ),
    Drill(
        "test-a11y-names",
        "AC-A11Y-1: UI-kit tiles expose their accessible name",
        "src/neodesk/ui/glass.py",
        "    a11y.name(button, label)\n    return button",
        "    return button",
        _pytest("tests/ui/test_uikit.py", "-k", "named"),
        r"Extra items in the left set:\s+E\s+'Files'",
    ),
    Drill(
        "test-overlay-outside-click",
        "Overlays close on a click outside the sheet but not inside",
        "src/neodesk/ui/overlay.py",
        "        if not inside:",
        "        if inside:",
        _pytest("tests/ui/test_uikit.py", "-k", "escape"),
        r"click inside keeps open: False",
    ),
    Drill(
        "test-index-live-move",
        "AC-INDEX-1: files moved with their folder stay searchable",
        "src/neodesk/indexer/service.py",
        "        if path is None or monitor.is_cancelled() or path == folder or self.monitors.get(folder) is not monitor:",  # noqa: E501 - exact source line
        "        if path is None:",
        _pytest("tests/integration/test_indexer_live.py"),
        r"did not reflect the change within the budget",
    ),
    Drill(
        "test-index-exclusion",
        "AC-INDEX-2: configured exclusions leave the folder and its contents out",
        "src/neodesk/indexer/walker.py",
        " and not (rules.excluded and rules.is_excluded(c.path))",
        "",
        _pytest("tests/unit/test_indexer_walker.py"),
        r"the folder itself is left out too",
    ),
    Drill(
        "test-index-unavailable",
        "AC-INDEX-3: an index being built is unavailable, not an empty result",
        "src/neodesk/indexer/store.py",
        "        if state_row is None or state_row[0] != IndexState.READY:",
        "        if state_row is None:",
        _pytest("tests/unit/test_indexer_store.py"),
        r"DID NOT RAISE",
    ),
    Drill(
        "test-suggestions-privacy",
        "AC-LAUNCH-5: nothing is sent when web suggestions are off",
        "src/neodesk/launcher/sources_web.py",
        "    if not enabled or len(text) < SUGGEST_MIN_CHARS:",
        "    if len(text) < SUGGEST_MIN_CHARS:",
        _pytest("tests/unit/test_sources_web.py", "-k", "disabled"),
        r"network access attempted",
    ),
    Drill(
        "test-calculator-exponent",
        "AC-LAUNCH-3: huge exponents are refused instead of hanging the launcher",
        "src/neodesk/launcher/calculator.py",
        "MAX_EXPONENT = 1000",
        "MAX_EXPONENT = 10**12",
        _pytest("tests/unit/test_calculator.py", "-k", "not_arithmetic"),
        r"calculating '9\*\*9\*\*9' did not finish within 2.0 s",
    ),
    Drill(
        "test-address-file-names",
        "AC-LAUNCH-2: file names like notes.md stay file searches",
        "src/neodesk/launcher/sources_web.py",
        '    if "://" not in text and "/" not in text and text.rsplit(".", 1)[-1].lower() in FILE_SUFFIXES:\n        return None\n',  # noqa: E501
        "",
        _pytest("tests/unit/test_sources_web.py", "-k", "not_addresses"),
        r"test_file_names_and_words_are_not_addresses\[notes\.md\]",
    ),
    Drill(
        "test-dock-symmetry",
        "AC-DOCK-3: both halves of the arc span the same angle",
        "src/neodesk/dock/layout.py",
        "    right_step = half_span / right if right else 0.0",
        "    right_step = MAX_STEP_RAD if right else 0.0",
        _pytest("tests/unit/test_dock_layout.py", "-k", "odd"),
        r"test_odd_pin_counts_keep_both_halves_the_same_width",
    ),
    Drill(
        "test-dock-burst-finishes",
        "AC-DOCK-3/4: the burst always ends, on time, with every tile in place",
        "src/neodesk/dock/window.py",
        "            self._finish_source = None\n            self._stop_animation()\n",
        "            self._finish_source = None\n",
        _pytest("tests/ui/test_dock.py", "-k", "acts_on"),
        r"the animation speed sets how long the burst takes: False",
    ),
    Drill(
        "test-allapps-system-apps",
        "AC-ALL-2: system apps are never offered for uninstalling",
        "src/neodesk/settings/backends/packages.py",
        "        return not self.system and self.source in",
        "        return self.source in",
        _pytest("tests/unit/test_backend_packages.py"),
        r"test_system_and_unowned_apps_are_never_uninstalled|assert not .*removable",
    ),
    Drill(
        "test-settings-rejects-invalid",
        "AC-SHELL-1: an invalid value is explained and never saved",
        "src/neodesk/settings/context.py",
        "        except config.ConfigError as err:\n            raise SettingError(str(err)) from err\n        config.write(",  # noqa: E501
        "        except config.ConfigError:\n            return\n        config.write(",
        _pytest("tests/unit/test_settings_backends.py", "-k", "context"),
        r"DID NOT RAISE",
    ),
    Drill(
        "test-settings-sidebar-names",
        "AC-A11Y-1: Settings pages in the sidebar are named",
        "src/neodesk/settings/window.py",
        "                a11y.name(list_row, spec.title)",
        "                pass",
        _pytest("tests/ui/test_settings.py", "-k", "named and about"),
        r"'role': 'list item', 'name': ''",
    ),
    Drill(
        "test-hypr-include-last",
        "NeoDesk's Hyprland settings are loaded last so they win",
        "src/neodesk/compositor/hyprland_settings.py",
        'target.write_text(f"{text}{separator}dofile(',
        'target.write_text(f"dofile(',
        _pytest("tests/unit/test_hyprland_settings.py"),
        r"the user's config is kept, first",
    ),
    Drill(
        "test-helper-image-magic",
        "AC-SEC-1: the login background must really be a PNG or JPEG",
        "src/neodesk/helper/main.py",
        '    if suffix is None:\n        msg = f"{path} is not a PNG or JPEG image"\n        raise Refused(msg)\n',
        '    suffix = suffix or ".png"\n',
        _pytest("tests/unit/test_helper.py", "-k", "sddm_background"),
        r"test_sddm_background_refuses_anything_but_a_small_png_or_jpeg\[fake\.png",
    ),
    Drill(
        "test-agent-answers-once",
        "AC-NETWORK-1: the password agent answers NetworkManager exactly once",
        "src/neodesk/settings/backends/password_agent.py",
        "        if not self.answered:\n            self.answered = True\n            self.callback(",
        "        if True:\n            self.answered = True\n            self.callback(",
        _pytest("tests/unit/test_password_agent.py"),
        r"test_dismissing_cancels_and_answers_once",
    ),
    Drill(
        "test-agent-rejected-password",
        "AC-NETWORK-1: a password NetworkManager rejected is asked again, not re-sent from the keyring",
        "src/neodesk/settings/backends/password_agent.py",
        "        if not request_new:\n",
        "        if True:\n",
        _pytest("tests/unit/test_password_agent.py"),
        r"test_ask_every_time_clears_an_old_saved_password",
    ),
    Drill(
        "test-agent-keyring",
        "AC-NETWORK-1: a saved password reaches the real keyring through the registered agent",
        "src/neodesk/settings/backends/password_agent.py",
        "            if answer.remember:\n",
        "            if not answer.remember:\n",
        _pytest("tests/integration/test_backend_network.py", "-k", "agents"),
        r"the password is in the keyring: False",
    ),
    Drill(
        "test-network-gateway-cleared",
        "AC-NETWORK-2: switching back to automatic addressing drops the fixed gateway",
        "src/neodesk/settings/backends/network.py",
        "            setting.set_property(NM.SETTING_IP_CONFIG_GATEWAY, None)"
        "  # a gateway without an address is invalid\n",
        "",
        _pytest("tests/integration/test_backend_network.py", "-k", "network_backend"),
        r"gateway cannot be set if there are no addresses",
    ),
    Drill(
        "test-network-details-read-back",
        "AC-NETWORK-2: Settings shows a connection's saved metered value, not a default",
        "src/neodesk/settings/backends/network.py",
        '        metered = next((k for k, v in METERED.items() if v == base.get_metered()), "unknown")',
        '        metered = "unknown"',
        _pytest("tests/integration/test_backend_network.py", "-k", "network_backend"),
        r"metered is saved: False",
    ),
    Drill(
        "test-bluetooth-beacons",
        "AC-BLUETOOTH-1: nearby devices without a name are not listed",
        "src/neodesk/settings/backends/bluetooth.py",
        '            if not name or (not paired and name.replace("-", ":") == str(props.get("Address", ""))):',
        "            if not name:",
        _pytest("tests/integration/test_backend_network.py", "-k", "bluetooth"),
        r"paired first, unnamed beacons hidden: False",
    ),
    Drill(
        "test-network-page-password",
        "AC-NETWORK-1: a secured network not yet saved asks for its password in place",
        "src/neodesk/settings/pages/network.py",
        'actions = [c.RowAction("Connect", connect, text_hint="Password", secret=True)]',
        'actions = [c.RowAction("Connect", connect)]',
        _pytest("tests/unit/test_settings_connectivity_pages.py"),
        r"test_each_network_offers_what_fits_its_state",
    ),
    Drill(
        "test-prompt-queue",
        "AC-NETWORK-1: requests arriving while the prompt is open wait their turn",
        "src/neodesk/ui/prompt.py",
        "        if self.current is None:\n            self._next()",
        "        self._next()",
        _pytest("tests/ui/test_prompt.py", "-k", "behaviour"),
        r"later requests wait their turn: False",
    ),
    Drill(
        "test-prompt-names",
        "AC-A11Y-1: prompt fields, password fields included, have accessible names",
        "src/neodesk/ui/prompt.py",
        "            a11y.name(entry, item.label)\n",
        "",
        _pytest("tests/ui/test_prompt.py", "-k", "named"),
        r"Extra items in the left set",
    ),
    Drill(
        "test-fast-url-split",
        "AC-LAUNCH-7: the fast URL parser agrees with urllib on every generated URL",
        "src/neodesk/launcher/sources_web.py",
        '            host = netloc.rpartition("@")[2].partition(":")[0].lower()',
        '            host = netloc.rpartition("@")[2].partition(":")[0]',
        _pytest("tests/unit/test_sources_web.py", "-k", "agrees"),
        r"FAILED tests/unit/test_sources_web\.py::test_fast_url_split_agrees_with_urlsplit",
    ),
    Drill(
        "test-display-revert",
        "AC-DISPLAY-2: a monitor change nobody keeps is undone",
        "src/neodesk/settings/pages/display.py",
        "        self._close_question()\n        self._revert()\n        self.pending = None\n        return False",
        "        self._close_question()\n        self.pending = None\n        return False",
        _pytest("tests/unit/test_display.py", "-k", "unkept"),
        r"test_unkept_changes_are_undone",
    ),
    Drill(
        "test-display-shared-edge",
        "AC-DISPLAY-2: a dragged screen always shares an edge with another",
        "src/neodesk/settings/arrangement.py",
        "SHARED_PX = 100",
        "SHARED_PX = -5000",
        _pytest("tests/unit/test_display.py", "-k", "touches or snap"),
        r"FAILED tests/unit/test_display\.py::test_(a_dropped_screen|snap)",
    ),
    Drill(
        "test-sound-balance",
        "AC-SOUND-2: balance shifts one side without changing loudness",
        "src/neodesk/settings/backends/sound.py",
        "        left = device.volume * min(1.0, 1 - balance)",
        "        left = device.volume * (1 - balance)",
        _pytest("tests/unit/test_backend_sound.py", "-k", "balance"),
        r"test_balance_keeps_loudness_and_shifts_sides",
    ),
    Drill(
        "test-meter-sample-split",
        "AC-SOUND-1: the input meter keeps samples aligned across reads",
        "src/neodesk/settings/backends/sound.py",
        "            carry = data[whole:]\n",
        '            carry = b""\n',
        _pytest("tests/unit/test_backend_sound.py", "-k", "meter"),
        r"test_meter_reads_the_peak_level",
    ),
    Drill(
        "test-helper-logind-keys",
        "AC-SEC-1: the helper writes only the allowed logind keys",
        "src/neodesk/helper/main.py",
        'LOGIND_KEYS = frozenset({"HandleLidSwitch",',
        'LOGIND_KEYS = frozenset({"KillUserProcesses", "HandleLidSwitch",',
        _pytest("tests/unit/test_helper.py", "-k", "refused"),
        r"test_system_settings_outside_the_allowed_values_are_refused\[args0\]",
    ),
    Drill(
        "test-logind-order",
        "AC-POWER-2: the lid action shown is the one logind uses (later drop-ins win)",
        "src/neodesk/settings/backends/power.py",
        "                    value = found.strip()",
        "                    value = value or found.strip()",
        _pytest("tests/integration/test_backend_power.py"),
        r"later drop-ins win, comments ignored: False",
    ),
    Drill(
        "test-keep-awake-released",
        "AC-POWER-1: switching keep awake off releases logind's lock",
        "src/neodesk/settings/backends/power.py",
        "                os.close(self._inhibitor)\n",
        "",
        _pytest("tests/integration/test_backend_power.py"),
        r"switching it off releases the lock: False",
    ),
    Drill(
        "test-mako-precedence",
        "AC-NOTIFY-1: NeoDesk's notification position wins over the user's own global setting",
        "src/neodesk/settings/backends/notifications.py",
        '    body = "".join(lines[:first_section]) + top + "".join(lines[first_section:])',
        '    body = top + "".join(lines)',
        _pytest("tests/unit/test_backend_idle_notify.py", "-k", "blocks"),
        r"test_mako_blocks_go_before_the_first_section_and_at_the_end",
    ),
    Drill(
        "test-meter-only-while-shown",
        "AC-SOUND-1: the microphone meter stops when its page is hidden",
        "src/neodesk/settings/window.py",
        "            self.pages[previous].set_shown(False)",
        "            pass",
        _pytest("tests/ui/test_settings.py", "-k", "behaviour"),
        r"the input level meter runs only while shown: False",
    ),
    Drill(
        "test-shortcut-unbind",
        "AC-KEYS-2: changing one of the user's shortcuts takes its keys away first",
        "src/neodesk/settings/backends/keyboard.py",
        "        unbinds += [k for k in (keys, old) if k in yours]\n",
        "",
        _pytest("tests/unit/test_backend_keyboard.py", "-k", "overrides"),
        r"test_editing_a_user_shortcut_overrides_it_and_reset_gives_it_back",
    ),
    Drill(
        "test-shortcut-letter-case",
        "AC-KEYS-2: a shortcut typed in lower case matches the user's own (no duplicate binding)",
        "src/neodesk/settings/backends/keyboard.py",
        "key.upper() if len(key) == 1 else key",
        "key",
        _pytest("tests/unit/test_backend_keyboard.py", "-k", "overrides"),
        r"test_editing_a_user_shortcut_overrides_it_and_reset_gives_it_back",
    ),
    Drill(
        "test-xkb-keeps-options",
        "AC-KEYS-1: choosing a Caps Lock action keeps the user's other XKB options",
        "src/neodesk/settings/backends/keyboard.py",
        "        kept = [o for o in self.xkb_options() if o not in GROUPS[name]]",
        "        kept = []",
        _pytest("tests/unit/test_backend_keyboard.py", "-k", "groups"),
        r"test_xkb_groups_replace_only_their_own_option",
    ),
    Drill(
        "test-helper-time-servers",
        "AC-SEC-1: the helper accepts only host names as time servers",
        "src/neodesk/helper/main.py",
        "    if len(servers) > MAX_TIME_SERVERS or not all(TIME_SERVER.fullmatch(s) for s in servers):",
        "    if len(servers) > MAX_TIME_SERVERS:",
        _pytest("tests/unit/test_helper.py", "-k", "time_servers"),
        r"test_time_servers",
    ),
    Drill(
        "test-manual-time-guard",
        "AC-TIME-2: the clock is not set by hand while automatic time is on",
        "src/neodesk/settings/backends/datetime_backend.py",
        '        if self.automatic():\n            msg = "turn automatic time off first"',
        '        if False:\n            msg = "turn automatic time off first"',
        _pytest("tests/integration/test_backend_power.py"),
        r"manual time refused while automatic: False",
    ),
    Drill(
        "test-override-original-untouched",
        "AC-APPS-2: Modify never edits the app's own desktop entry",
        "src/neodesk/app_overrides.py",
        "        keys.save_to_file(str(self.override_path(app_id)))",
        "        keys.save_to_file(str(self.original(app_id)))",
        _pytest("tests/integration/test_apps.py"),
        r"the original is untouched: False",
    ),
    Drill(
        "test-reset-spares-own-override",
        "AC-APPS-3: Reset removes only what NeoDesk wrote",
        "src/neodesk/app_overrides.py",
        "            if is_ours(path):\n                path.unlink()",
        "            if path.exists():\n                path.unlink()",
        _pytest("tests/integration/test_apps.py"),
        r"a hand-made override is never removed: False",
    ),
    Drill(
        "test-default-app-capable",
        "AC-DEF-1: only an app that opens a file type can become its default",
        "src/neodesk/settings/backends/default_apps.py",
        "        if info is None or app_id not in {i for i, _ in self.capable(content_type)}:",
        "        if info is None:",
        _pytest("tests/integration/test_apps.py"),
        r"an app that cannot open the type is refused: False",
    ),
    Drill(
        "test-uninstall-confirmation",
        "AC-APPS-1: Uninstall needs a second press",
        "src/neodesk/settings/pages/installed_apps.py",
        "        if self.confirming != app_id:",
        "        if False:",
        _pytest("tests/unit/test_settings_m10_pages.py", "-k", "twice"),
        r"test_uninstall_asks_twice",
    ),
    Drill(
        "test-migrate-rollback-identical",
        "AC-MIG-1: rollback restores every file byte-identical",
        "src/neodesk/migrate.py",
        "        backup.replace(path)\n",
        '        path.write_text(backup.read_text(encoding="utf-8").rstrip())\n',
        _pytest("tests/unit/test_migrate.py", "-k", "identical"),
        r"test_migrate_then_roll_back_byte_identical",
    ),
    Drill(
        "test-migrate-keeps-osd",
        "AC-MIG-1: the migration leaves the key OSD running (NeoDesk replaces it in v0.2.0)",
        "src/neodesk/migrate.py",
        'REPLACED_UNITS = ("password-agent", "captive-portal", "file-index")',
        'REPLACED_UNITS = ("password-agent", "captive-portal", "file-index", "desktop-osd")',
        _pytest("tests/unit/test_migrate.py", "-k", "identical"),
        r"test_migrate_then_roll_back_byte_identical",
    ),
    Drill(
        "test-suppressions-listed",
        "AGENTS.md: a new suppression must be listed with its reason in PLAN.md",
        "src/neodesk/paths.py",
        'SOCKET_SUFFIX = ".sock"\n',
        'SOCKET_SUFFIX = ".sock"  # noqa: ERA001\n',
        _pytest("tests/unit/test_suppressions.py"),
        r"test_every_suppressed_rule_has_a_reason",
    ),
    Drill(
        "coverage-floor",
        "the coverage floor rejects untested code",
        "src/neodesk/paths.py",
        'SOCKET_SUFFIX = ".sock"\n',
        'SOCKET_SUFFIX = ".sock"\n\n\ndef untested(n: int) -> int:\n'
        + "".join(f"    n += {i}\n" for i in range(60))
        + "    return n\n",
        _just("test"),
        r"FAIL Required test coverage of \d+(\.\d+)?% not reached",
    ),
    Drill(
        "vulture",
        "vulture rejects an unused function",
        "src/neodesk/paths.py",
        'SOCKET_SUFFIX = ".sock"\n',
        'SOCKET_SUFFIX = ".sock"\n\n\ndef _never_called() -> None:\n    """Unused."""\n',
        _just("deadcode"),
        r"unused function '_never_called'",
    ),
    Drill(
        "deptry",
        "deptry rejects an undeclared dependency",
        "src/neodesk/paths.py",
        "import os\n",
        "import os\n\nimport requests  # noqa: F401\n",
        _just("deadcode"),
        r"DEP00[134] 'requests'",
    ),
    Drill(
        "bandit",
        "bandit rejects a shell command",
        "src/neodesk/paths.py",
        'SOCKET_SUFFIX = ".sock"\n',
        'SOCKET_SUFFIX = ".sock"\n\n\ndef _run(cmd: str) -> None:\n    """Run."""\n'
        "    import subprocess  # noqa: PLC0415\n\n    subprocess.run(cmd, shell=True, check=False)  # noqa: S602\n",
        _just("security-audit"),
        r"B602",
    ),
    Drill(
        "semgrep",
        "the project semgrep rules reject eval",
        "src/neodesk/paths.py",
        "    path = Path(value)\n",
        "    path = Path(eval(value))  # noqa: S307  # nosec B307\n",
        (
            "uvx",
            "--from",
            "semgrep==1.185.0",
            "semgrep",
            "scan",
            "--error",
            "--quiet",
            "--metrics=off",
            "--config",
            "semgrep/rules.yml",
            "src",
        ),
        r"no-eval-exec",
    ),
    Drill(
        "gitleaks",
        "gitleaks rejects a committed AWS key",
        "src/neodesk/paths.py",
        'SOCKET_SUFFIX = ".sock"\n',
        f'SOCKET_SUFFIX = ".sock"\nAWS_KEY = "{FAKE_KEY}"\n',
        ("gitleaks", "git", "--redact", "--no-banner", "."),
        r"leaks found: [1-9]",
        prepare=_commit_all,
    ),
    Drill(
        "pip-audit",
        "pip-audit rejects a locked dependency with a known vulnerability",
        "pyproject.toml",
        '    "bandit==1.9.4",\n',
        '    "bandit==1.9.4",\n    "jinja2==2.11.2",\n',
        (
            "bash",
            "-c",
            (
                "uv export --locked --format requirements-txt --no-emit-project -q -o .r.txt && "
                ".venv/bin/pip-audit -r .r.txt --require-hashes --disable-pip --progress-spinner off"
            ),
        ),
        r"jinja2\s+2\.11\.2\s+\S+",
        prepare=_relock,
    ),
    Drill(
        "osv-scanner",
        "osv-scanner rejects a vulnerable package in the lockfile",
        "pyproject.toml",
        '    "bandit==1.9.4",\n',
        '    "bandit==1.9.4",\n    "jinja2==2.11.2",\n',
        ("osv-scanner", "scan", "source", "--lockfile", "uv.lock"),
        r"jinja2\s*\|\s*2\.11\.2",
        prepare=_relock,
    ),
    Drill(
        "shellcheck",
        "shellcheck rejects an unchecked cd in the PKGBUILD",
        "packaging/arch/PKGBUILD",
        '\tcd "$pkgname-$pkgver" || exit 1\n\tpython -m build',
        '\tcd "$pkgname-$pkgver"\n\tpython -m build',
        _just("lint"),
        r"SC2164",
    ),
    Drill(
        "actionlint",
        "actionlint rejects an invalid workflow expression",
        ".github/workflows/ci.yml",
        "group: ci-${{ github.ref }}",
        "group: ci-${{ github.nonexistent_context_key( }}",
        ("actionlint",),
        r"\[expression\]",
    ),
    Drill(
        "zizmor",
        "zizmor rejects a checkout that keeps credentials",
        ".github/workflows/ci.yml",
        "        with:\n          persist-credentials: false\n          fetch-depth: 0\n",
        "        with:\n          fetch-depth: 0\n",
        ("zizmor", "--offline", "--min-severity=low", ".github/workflows"),
        r"artipacked",
    ),
    Drill(
        "orb-clock",
        "the orb test rejects motion computed from the raw clock (the GPU's 32-bit floats garble it after days)",
        "src/neodesk/ui/orb.py",
        "spin = (1 if layer == 0 else -1) * 2 * math.pi * cycle(t, SPIN_PERIOD_S[layer])",
        "spin = (1 if layer == 0 else -1) * 2 * math.pi * t / SPIN_PERIOD_S[layer]",
        _pytest("tests/unit/test_orb.py"),
        r"test_motion_is_the_same_however_long_the_clock_has_run",
    ),
    Drill(
        "theme-runner",
        "the CLI theme test rejects a theme engine that runs the real desktop tools instead of the test's",
        "src/neodesk/theme/apply.py",
        '    def run(self, argv: Sequence[str]) -> Result:\n        """Run a command for a surface."""\n'
        "        return (self.runner or run_command)(argv)",
        # The original defect: the real runner captured when the module loads, so replacing it later has no effect.
        "    def run(self, argv: Sequence[str], real: Runner = run_command) -> Result:\n"
        '        """Run a command for a surface."""\n        return (self.runner or real)(argv)',
        _pytest("tests/unit/test_cli.py"),
        r"test tried to run the real|assert .*makoctl",
    ),
    Drill(
        "dock-click-away",
        "the dock test rejects an open dock without the click catcher",
        "src/neodesk/dock/window.py",
        "        self.catcher.set_visible(True)\n",
        "",
        _pytest("tests/ui/test_dock.py"),
        r"opening shows the click catcher: False",
    ),
    Drill(
        "dark-widgets",
        "the All applications test rejects GTK's light style for its own parts (scrollbars, checks) on the glass",
        "src/neodesk/ui/style.py",
        "        settings.props.gtk_interface_color_scheme = Gtk.InterfaceColorScheme.DARK\n",
        "",
        _pytest("tests/ui/test_all_apps.py"),
        r"GTK draws its own parts dark: False",
    ),
    Drill(
        "search-typing",
        "the All applications test rejects the hidden side's search overwriting what is typed (cursor jumps back)",
        "src/neodesk/all_apps/window.py",
        "        if self is not self.owner.shown:\n            return\n        self.owner.query = entry.get_text()",
        "        self.owner.query = entry.get_text()",
        _pytest("tests/ui/test_all_apps.py"),
        r"typing keeps every letter in order: False",
    ),
    Drill(
        "dock-key",
        "the settings test rejects a dock key that is saved but never bound in Hyprland",
        "src/neodesk/settings/pages/dock_page.py",
        "    hypr.set_binds(wanted)\n    hypr.reload()\n",
        "    hypr.set_binds(wanted)\n",
        _pytest("tests/unit/test_settings_pages.py"),
        r"a new binding takes effect at once|assert 0 == 1",
    ),
    Drill(
        "slider-track",
        "the Settings test rejects slider knobs styled without a border (GTK then draws no track)",
        "src/neodesk/theme/render/neodesk_css.py",
        "  background: {theme.hi.hex}; border-color: transparent; box-shadow: none;\n}}",
        "  background: {theme.hi.hex}; border: none; box-shadow: none;\n}}",
        _pytest("tests/ui/test_settings.py", "-k", "behaviour"),
        r"a slider shows its track: False",
    ),
    Drill(
        "field-refresh",
        "the Settings test rejects a page refresh that rewrites the field being typed in",
        "src/neodesk/settings/page.py",
        "            if not editing and entry.get_text() != control.get():",
        "            if entry.get_text() != control.get():",
        _pytest("tests/ui/test_settings.py", "-k", "behaviour"),
        r"a refresh keeps a field being typed in: False",
    ),
    Drill(
        "orb-easing",
        "the dock test rejects an orb that jumps to its new size instead of easing there",
        "src/neodesk/dock/window.py",
        "        if self.reduced_motion or not self.window.get_mapped():\n            self._show_look(look)",
        "        if True:\n            self._show_look(look)",
        _pytest("tests/ui/test_dock.py"),
        r"the orb does not jump when the pointer comes near: False",
    ),
    Drill(
        "menu-focus",
        "the Settings test rejects an overlay that closes when its own dropdown menu takes focus",
        "src/neodesk/ui/overlay.py",
        "        elif self.close_on_focus_loss and self._was_active and not _popover_open(self.window):",
        "        elif self.close_on_focus_loss and self._was_active:",
        _pytest("tests/ui/test_settings.py", "-k", "behaviour"),
        r"a dropdown's menu does not close Settings: False",
    ),
    Drill(
        "apex-sequence",
        "the dock test rejects All applications opening while the dock is still showing",
        "src/neodesk/dock/window.py",
        "        self.close()  # at once, so All applications never appears over the dock (or moves as it goes)\n"
        "        if app is None:\n            self.open_all_apps()",
        "        if app is None:\n            self.open_all_apps()\n        self.close()\n        if app is None:\n"
        "            pass",
        _pytest("tests/ui/test_dock.py"),
        r"the dock is gone the moment All applications opens: False",
    ),
    Drill(
        "test-dock-spacing",
        "AC-DOCKSET-2: the layout test rejects an arc that ignores the spacing setting",
        "src/neodesk/dock/layout.py",
        "(TILE_PX + spacing * NATURAL_GAP_PX)",
        "(TILE_PX + NATURAL_GAP_PX)",
        _pytest("tests/unit/test_dock_layout.py", "-k", "spacing"),
        r"FAILED tests/unit/test_dock_layout\.py::test_arc_spacing_scales_the_gap_between_tiles",
    ),
    Drill(
        "test-dock-magnification",
        "AC-DOCKSET-2: the layout test rejects magnification that does not fall off along the arc",
        "src/neodesk/dock/layout.py",
        "        near = _falloff(along, slot.size * MAGNIFY_REACH_TILES)",
        "        near = 1.0",
        _pytest("tests/unit/test_dock_layout.py", "-k", "magnification"),
        r"FAILED tests/unit/test_dock_layout\.py::test_magnification_grows_the_tile_under_the_pointer_and_less_farther",
    ),
    Drill(
        "dock-spacing-setting",
        "AC-DOCKSET-2: the dock test rejects a dock that ignores the arc spacing setting",
        "src/neodesk/dock/window.py",
        "layout.arc(len(apps), self.settings.arc_spacing)",
        "layout.arc(len(apps))",
        _pytest("tests/ui/test_dock.py", "-k", "behaviour"),
        r"arc spacing scales the gap between tiles: False",
    ),
    Drill(
        "dock-magnification",
        "AC-DOCKSET-2: the dock test rejects tiles that do not grow under the pointer",
        "src/neodesk/dock/window.py",
        "frame.scale * grow, half)",
        "frame.scale, half)",
        _pytest("tests/ui/test_dock.py", "-k", "behaviour"),
        r"the tile under the pointer grows by the magnification, and less farther along: False",
    ),
    Drill(
        "dock-magnify-motion",
        "AC-DOCKSET-2: the dock test rejects magnification under reduced motion",
        "src/neodesk/dock/window.py",
        "        return 1.0 if self.reduced_motion else self.settings.magnification",
        "        return self.settings.magnification",
        _pytest("tests/ui/test_dock.py", "-k", "behaviour"),
        r"reduced motion turns magnification off: False",
    ),
    Drill(
        "dock-magnify-stacking",
        "AC-DOCKSET-2: the dock test rejects a grown tile drawn under its neighbours",
        "src/neodesk/dock/window.py",
        "        if order == self._stacking:\n            return",
        "        if order:\n            return",
        _pytest("tests/ui/test_dock.py", "-k", "behaviour"),
        r"the tile under the pointer is drawn over its neighbours: False",
    ),
    Drill(
        "dock-sharp-icons",
        "AC-DOCKSET-2: the dock test rejects icons rendered only for the resting tile (blurred when grown)",
        "src/neodesk/dock/window.py",
        "round(size * ICON_FRACTION * self.settings.magnification)",
        "round(size * ICON_FRACTION)",
        _pytest("tests/ui/test_dock.py", "-k", "behaviour"),
        r"icons are rendered for the grown tile, so they stay sharp: False",
    ),
    Drill(
        "dock-orb-rebuilt",
        "the dock test rejects an orb left in the surface's corner when the tiles are rebuilt",
        "src/neodesk/dock/window.py",
        "        self._show_look(self._look)\n        self._place_orb()\n        self._place_tiles(elapsed_ms=None)",
        "        self._place_orb()\n        self._place_tiles(elapsed_ms=None)",
        _pytest("tests/ui/test_dock.py", "-k", "behaviour"),
        r"the orb keeps its place when the settings change: False",
    ),
    Drill(
        "test-dockset-ranges",
        "AC-DOCKSET-2: the Settings test rejects a magnification outside the documented range",
        "src/neodesk/config.py",
        "        min=1.0,\n        max=2.0,",
        "        min=1.0,\n        max=3.0,",
        _pytest("tests/unit/test_settings_pages.py", "-k", "dock_controls"),
        r"DID NOT RAISE",
    ),
    Drill(
        "settings-gap",
        "the Settings test rejects a sidebar that touches the page",
        "src/neodesk/settings/window.py",
        "        sheet = Gtk.Box(spacing=COLUMN_GAP_PX)",
        "        sheet = Gtk.Box()",
        _pytest("tests/ui/test_settings.py", "-k", "behaviour"),
        r"the sidebar stands apart from the page: False",
    ),
    Drill(
        "long-names",
        "the Settings test rejects a long network name stretching the sheet instead of ending in an ellipsis",
        "src/neodesk/settings/page.py",
        "        text.append(Gtk.Label(label=row.title, xalign=0, ellipsize=Pango.EllipsizeMode.END))",
        "        text.append(Gtk.Label(label=row.title, xalign=0))",
        _pytest("tests/ui/test_settings.py", "-k", "behaviour"),
        r"every page fits one fixed sheet: (False|\[)",
    ),
    Drill(
        "helper-leak",
        "the tools test rejects a followed helper that outlives NeoDesk (the leaked pactl watchers)",
        "src/neodesk/settings/backends/tools.py",
        '[setpriv, "--pdeathsig", "TERM", "--", tool, *argv[1:]]',
        "[tool, *argv[1:]]",
        _pytest("tests/unit/test_tools.py"),
        r"the helper outlived its parent",
    ),
    Drill(
        "bar-hover-wait",
        "the bar test rejects a workspace preview that shows without GTK 3's 500 ms hover wait",
        "src/neodesk/bar/tooltip.py",
        "        return BROWSE_MS if self.browsing else HOVER_MS",
        "        return BROWSE_MS",
        _pytest("tests/ui/test_bar.py"),
        r"no preview before the hover wait: False",
    ),
    Drill(
        "bar-hover-restart",
        "the bar test rejects a hover wait that moving the pointer does not restart",
        "src/neodesk/bar/window.py",
        '        motion.connect("motion", lambda _m, x, _y: preview.hover(name, button, x))\n',
        "",
        _pytest("tests/ui/test_bar.py"),
        r"moving on the button restarts the wait: False",
    ),
    Drill(
        "bar-preview-size",
        "the bar test rejects a 2x capture drawn at twice the thumbnail's size",
        "src/neodesk/bar/thumbnails.py",
        "        return round(texture.get_width() / scale), round(texture.get_height() / scale)",
        "        return texture.get_width(), texture.get_height()",
        _pytest("tests/ui/test_bar.py"),
        r"the preview is the thumbnail at 320 px: False",
    ),
    Drill(
        "bar-preview-slide",
        "the bar test rejects a preview kept off the screen edge, where GTK 3 slid the tooltip flush to it",
        "src/neodesk/bar/tooltip.py",
        "    return Placement(max(0, min(left, bar_width - tooltip_width)), bottom - bar_height)",
        "    return Placement(max(padding, min(left, bar_width - tooltip_width - padding)), bottom - bar_height)",
        _pytest("tests/ui/test_bar.py"),
        r"it hangs 4 px under the bar, slid to stay on screen: False",
    ),
    Drill(
        "bar-tooltip-text",
        "the bar test rejects a network item without Waybar's default tooltip, its own text",
        "src/neodesk/bar/window.py",
        '        "network": text.network_tooltip(state.network),',
        '        "network": "",',
        _pytest("tests/ui/test_bar.py", "-k", "bar_behaviour"),
        r"resting on the network item shows its text, as Waybar did: False",
    ),
    Drill(
        "bar-tooltip-pointer",
        "the bar test rejects a tooltip centred under a wide item, where GTK 3 kept it within 32 px of the pointer",
        "src/neodesk/bar/tooltip.py",
        "        offset = distance + MAX_POINTER_DISTANCE_PX",
        "        offset = 0",
        _pytest("tests/ui/test_bar.py", "-k", "bar_behaviour"),
        r"it hangs 4 px under the bar, within 32 px of the pointer: False",
    ),
    Drill(
        "battery-estimate-truncated",
        "the text test rejects a battery estimate rounded to the nearest minute, where Waybar truncates",
        "src/neodesk/bar/text.py",
        "    minutes = int(f32(MINUTES_PER_HOUR * f32(hours - whole)))",
        "    minutes = round(f32(MINUTES_PER_HOUR * f32(hours - whole)))",
        _pytest("tests/unit/test_bar_text.py"),
        r"FAILED .*test_(time_remaining_is_waybars_format|the_battery_tooltip_is_the_estimate_or_the_state)",
    ),
    Drill(
        "battery-charger-order",
        "the sources test rejects taking the first charger listed, where Waybar takes the last (the MacBook's battery)",
        "src/neodesk/bar/sources.py",
        "            charger = folder\n",
        "            charger = charger or folder\n",
        _pytest("tests/unit/test_bar_sources.py"),
        r"FAILED .*test_the_charger_is_the_last_supply_listed_with_online_or_status",
    ),
    Drill(
        "bar-special-workspaces",
        "the sources test rejects buttons for special workspaces (the GBA overlay), which Waybar hid",
        "src/neodesk/bar/sources.py",
        '            if "id" in w and not str(w.get("name", "")).startswith(SPECIAL_PREFIX)',
        '            if "id" in w',
        _pytest("tests/unit/test_bar_sources.py"),
        r"special:",
    ),
    Drill(
        "bar-flyout-anchor",
        "the commands test rejects a flyout command that is not told where its item is",
        "src/neodesk/bar/window.py",
        "if k not in DROPPED_ENV} | {ANCHOR_ENV: anchor}",
        "if k not in DROPPED_ENV}",
        _pytest("tests/unit/test_bar_commands.py"),
        r"assert '\|none",
    ),
    Drill(
        "bar-thumbnail-placement",
        "the thumbnails test rejects windows drawn at their size but not where they sit",
        "src/neodesk/bar/thumbnails.py",
        "        x, y, w, h = window.x * factor, window.y * factor, window.width * factor, window.height * factor",
        "        x, y, w, h = 0, 0, window.width * factor, window.height * factor",
        _pytest("tests/unit/test_bar_thumbnails.py"),
        r"FAILED .*test_windows_are_drawn_where_they_sit",
    ),
    Drill(
        "tray-no-menu",
        "the tray test rejects treating /NO_DBUSMENU as a menu (the app's own menu would never open)",
        "src/neodesk/bar/tray.py",
        '        menu="" if menu in NO_MENU else menu,',
        "        menu=menu,",
        _pytest("tests/unit/test_bar_tray.py"),
        r"FAILED .*test_clicks_call_the_item",
    ),
    Drill(
        "thumbnail-background",
        "the thumbnails test rejects an unreadable background colour turning opaque white instead of transparent",
        "src/neodesk/bar/thumbnails.py",
        "        rgba = Gdk.RGBA(red=0, green=0, blue=0, alpha=0)  # the plugin's default, transparent",
        '        rgba.parse("transparent")',
        _pytest("tests/unit/test_bar_thumbnails.py"),
        r"FAILED .*test_options_come_from_the_bar_settings",
    ),
    Drill(
        "bar-new-monitor",
        "the bar test rejects a new monitor's bar filed under a made-up name (it would show no workspaces)",
        "src/neodesk/bar/bars.py",
        """            connector = monitor.get_connector()
            if connector:""",
        """            connector = monitor.get_connector() or f"monitor-{index}"
            if connector:""",
        _pytest("tests/ui/test_bar.py", "-k", "bars_follow"),
        r"a new monitor gets its own bar, named for its output: False",
    ),
    Drill(
        "bar-text-rendering",
        "the bar test rejects GTK 4's fractional glyph placement, which drew every item 1-3 px off Waybar's",
        "src/neodesk/bar/label.py",
        "    options.set_hint_metrics(cairo.HINT_METRICS_ON)",
        "    options.set_hint_metrics(cairo.HINT_METRICS_OFF)",
        _pytest("tests/ui/test_bar.py", "-k", "bars_follow"),
        r"the bar draws text as Waybar's GTK 3 did: False",
    ),
    Drill(
        "tray-menu-style",
        "the bar test rejects tray menus left in GTK 4's default look instead of Waybar's GTK 3 RoseGold menus",
        "src/neodesk/bar/bars.py",
        "        traymenu.install_css(display)\n",
        "",
        _pytest("tests/ui/test_bar.py", "-k", "bars_follow"),
        r"its items are GTK 3's 26 px: False",  # the first line the unstyled menu fails (GTK 4's sizes)
    ),
    Drill(
        "bar-look",
        "the bar's golden picture rejects text no longer centred as a label centres it",
        "src/neodesk/bar/label.py",
        "        left = (self.get_width() - width) // 2",
        "        left = 0",
        _pytest("tests/ui/test_bar.py", "-k", "looks"),
        r"FAILED .*test_the_bar_looks_as_reviewed",
    ),
    Drill(
        "thumbnail-off-main-loop",
        "the thumbnails test rejects capturing on the bar's main loop (it held the bar up ~110 ms per workspace)",
        "src/neodesk/bar/thumbnails.py",
        "        self._worker.submit(work).add_done_callback(finished)",
        "        done: Future[GdkPixbuf.Pixbuf] = Future()\n        done.set_result(work())\n        finished(done)",
        _pytest("tests/unit/test_bar_thumbnails.py"),
        r"FAILED .*test_capturing_never_holds_up_the_bar",
    ),
    Drill(
        "flyout-click-away",
        "the sound flyout test rejects a flyout that a click elsewhere does not close",
        "src/neodesk/bar/flyouts/frame.py",
        "            self._catcher()\n",
        "",
        _pytest("tests/ui/test_bar.py", "-k", "sound"),
        r"the flyout opens under its item: False",  # no click-catcher: the flyout has one window, not two
    ),
    Drill(
        "flyout-stops-following",
        "the sound flyout test rejects a closed flyout that keeps following the devices",
        "src/neodesk/bar/flyouts/sound.py",
        "            self.output.listeners.remove(self._changed)",
        "            pass",
        _pytest("tests/ui/test_bar.py", "-k", "sound"),
        r"and it stops following the devices: False",
    ),
    Drill(
        "keep-awake-follows",
        "the power test rejects keep awake that is only read when asked (the flyout opened showing a stale state)",
        "src/neodesk/bar/power.py",
        "        if isinstance(params, GLib.Variant) and params.get_child_value(2).get_string() == KEEP_AWAKE_UNIT:",
        "        if False:",
        _pytest("tests/integration/test_bar_power.py"),
        r"FAILED .*test_keep_awake_follows_its_unit_and_starts_and_stops_it",
    ),
    Drill(
        "battery-charge-rounding",
        "the power test rejects a charge rounded to nearest where Waybar (the kernel) rounds down",
        "src/neodesk/bar/flyouts/battery.py",
        'f"{int(_number(capacity))}%"',
        'f"{round(_number(capacity))}%"',
        _pytest("tests/integration/test_bar_power.py"),
        r"FAILED .*test_the_battery_and_power_mode_are_read_and_followed",
    ),
    Drill(
        "bluetooth-scan-stops",
        "the Bluetooth flyout test rejects a scan left running after the flyout closes",
        "src/neodesk/bar/flyouts/bluetooth.py",
        "        self.bluez.scan(on=False)\n        if action is not None:",
        "        if action is not None:",
        _pytest("tests/ui/test_bar.py", "-k", "bluetooth"),
        r"closing stops the scan: False|while off, nothing scans and the menu says so: False",
    ),
    Drill(
        "bluez-cache-follows",
        "the Bluetooth flyout test rejects a cache that ignores BlueZ's property changes",
        "src/neodesk/bar/bluez.py",
        "        props.update(changed)\n",
        "",
        _pytest("tests/ui/test_bar.py", "-k", "bluetooth"),
        r"choosing a paired device connects it: False",
    ),
    Drill(
        "wifi-internal-links-hidden",
        "the Wi-Fi flyout test rejects listing the machine's internal links (one click on the T2 bridge ends Touch ID)",
        "src/neodesk/bar/flyouts/network.py",
        " and not self._is_internal(c)",
        "",
        _pytest("tests/ui/test_bar.py", "-k", "network_flyout"),
        r"one row per network, strongest first, then VPN, wired and the actions in wifi-menu's order: False",
    ),
    Drill(
        "wifi-forget-hides-internal-links",
        "the Wi-Fi flyout test rejects offering the T2 bridge for deletion (deleting it ends Touch ID)",
        "src/neodesk/bar/flyouts/network.py",
        "[c for c in self._connections() if not self._is_internal(c)]",
        "self._connections()",
        _pytest("tests/ui/test_bar.py", "-k", "network_flyout"),
        r"forget lists every saved connection but the machine's internal links: False",
    ),
    Drill(
        "flyout-second-click-closes",
        "the bar test rejects a second click on an item that opens its flyout again instead of closing it",
        "src/neodesk/bar/bars.py",
        "        if was_open == item:\n            return True\n",
        "",
        _pytest("tests/ui/test_bar.py", "-k", "network_flyout"),
        r"a second click on the item closes it: False",
    ),
    Drill(
        "clock-stops-ticking",
        "the clock flyout test rejects a clock that keeps redrawing every second after the flyout closed",
        "src/neodesk/bar/flyouts/clock.py",
        "            GLib.source_remove(self._tick)\n            self._tick = None\n",
        "            pass\n",
        _pytest("tests/ui/test_bar.py", "-k", "clock_flyout"),
        r"closing stops the clock and stops following timedated: False",
    ),
    Drill(
        "clock-built-in",
        "the clock flyout test rejects a bar whose clock item opens nothing without a command",
        "src/neodesk/bar/bars.py",
        'FLYOUT_ITEMS = frozenset({"clock", "volume", "battery", "bluetooth", "network"})',
        'FLYOUT_ITEMS = frozenset({"volume", "battery", "bluetooth", "network"})',
        _pytest("tests/ui/test_bar.py", "-k", "clock_flyout"),
        r"the clock item opens the built-in flyout: False",
    ),
    Drill(
        "bar-settings-reload",
        "the reload test rejects a bar that ignores a changed config file until it restarts",
        "src/neodesk/bar/main.py",
        "            self.apply(settings)\n",
        "            pass\n",
        _pytest("tests/unit/test_bar_reload.py"),
        r"FAILED .*test_a_changed_click_command_applies_at_once",
    ),
    Drill(
        "bar-switch-built-in-flyouts",
        "the switch-over test rejects copying desktop-menus' flyout scripts instead of using the built-in flyouts",
        "src/neodesk/migrate.py",
        'found[key] = "" if script in BUILT_IN_FLYOUTS else command',
        "found[key] = command",
        _pytest("tests/unit/test_migrate_bar.py"),
        r"FAILED .*test_waybar_settings_become_bar_settings",
    ),
    Drill(
        "rollback-keeps-later-changes",
        "the migration test rejects a rollback that puts back the whole file instead of the migration's own lines",
        "src/neodesk/migrate.py",
        "        lines[start:end] = before\n",
        "        lines[:] = before\n",
        _pytest("tests/unit/test_migrate.py"),
        r"FAILED .*test_line_changes_find_their_way_back",
    ),
    Drill(
        "flyout-no-blue",
        "the sound flyout test rejects GTK's blue outline on the volume sliders",
        "src/neodesk/bar/flyouts/frame.py",
        "               border: none; outline: none; box-shadow: none; }",
        "               }",
        _pytest("tests/ui/test_bar.py", "-k", "sound"),
        r"nothing in it is GTK's blue: sliders, focus and selection use the theme: False",
    ),
    Drill(
        "focused-field-no-blue",
        "the clock flyout test rejects GTK's blue focus ring and selection on a focused field",
        "src/neodesk/bar/flyouts/frame.py",
        "window.dropdown selection { background: rgba(183, 110, 121, 0.55); color: #ffffff; }\n",
        "",
        _pytest("tests/ui/test_bar.py", "-k", "clock_flyout"),
        r"a focused field and its selection use the theme, no blue: False",
    ),
    Drill(
        "wallpaper-decoded-once",
        "the wallpaper test rejects decoding the same image again on every check",
        "src/neodesk/wallpaper/surface.py",
        "        if self._images.get(name, False) == wanted:\n            return\n",
        "",
        _pytest("tests/ui/test_settings.py", "-k", "wallpaper_image"),
        r"AssertionError",
    ),
    Drill(
        "dock-reduced-motion-reaches-orb",
        "the dock test rejects turning animations off without stopping the orb",
        "src/neodesk/dock/window.py",
        "        self.orb.reduced_motion = reduced\n",
        "",
        _pytest("tests/ui/test_dock.py", "-k", "behaviour"),
        r"reduced motion stops the orb: False",
    ),
    Drill(
        "bar-follows-theme",
        "the bar test rejects a theme change that leaves the running bar in its old colours",
        "src/neodesk/bar/theming.py",
        "    for provider, css in _state.providers:\n        provider.load_from_string(recolour(css, theme))\n",
        "",
        _pytest("tests/ui/test_bar.py", "-k", "follows_the_theme"),
        r"AssertionError",
    ),
    Drill(
        "volume-follows-playing-output",
        "the bar shows the output that plays when the default is quiet, as Waybar did",
        "src/neodesk/bar/audio.py",
        "        self.sink = shown_sink(self.defaults[SINK], list(self.devices.values()))\n",
        "        self.sink = self.defaults[SINK]\n",
        _pytest("tests/integration/test_bar_audio.py", "-k", "plays"),
        r"AssertionError",
    ),
    Drill(
        "bluetooth-names-last-connected",
        "the Bluetooth item names the device that connected last, as Waybar did",
        "src/neodesk/bar/bluez.py",
        "        for device in reversed(self.connected):\n",
        "        for device in self.connected:\n",
        _pytest("tests/unit/test_bar_bluez.py", "-k", "connected_last"),
        r"AssertionError",
    ),
    Drill(
        "all-apps-keeps-tiles",
        "reopening All applications keeps its tiles instead of rebuilding the grid",
        "src/neodesk/all_apps/window.py",
        "        if [_tile_key(app) for app in apps] == [_tile_key(app) for _tile, app in self.tiles]:\n",
        "        if not apps and not self.tiles:\n",
        _pytest("tests/ui/test_all_apps.py", "-k", "behaviour"),
        r"opening again keeps the tiles and reads the packages once: False",
    ),
    Drill(
        "all-apps-follows-installs",
        "an app installed while All applications shows appears in it",
        "src/neodesk/all_apps/window.py",
        '        self._app_monitor.connect("changed", self._apps_changed)\n',
        "",
        _pytest("tests/ui/test_all_apps.py", "-k", "behaviour"),
        r"an app installed while it shows appears: False",
    ),
    Drill(
        "all-apps-one-package-read",
        "reopening All applications does not read the packages again",
        "src/neodesk/all_apps/window.py",
        "        if files == self._catalogued:\n            return\n",
        "",
        _pytest("tests/ui/test_all_apps.py", "-k", "behaviour"),
        r"opening again keeps the tiles and reads the packages once: False",
    ),
    Drill(
        "desktop-switch-needs-the-bar",
        "the desktop switch refuses before the bar switch (Waybar's menus need desktop-menus)",
        "src/neodesk/migrate.py",
        "        if not self.layout.bar_manifest.is_file():\n",
        "        if False:\n",
        _pytest("tests/unit/test_migrate_desktop.py", "-k", "refuses_and_changes_nothing"),
        r"FAILED .*test_run_refuses_and_changes_nothing",
    ),
    Drill(
        "desktop-switch-moves-the-image-default",
        "the desktop switch makes NeoDesk's viewer the image default",
        "src/neodesk/migrate.py",
        "(self.layout.mimeapps, edit_image_default)",
        "(self.layout.mimeapps, lambda text: text)",
        _pytest("tests/unit/test_migrate_desktop.py", "-k", "retires"),
        r"FAILED .*test_run_retires_the_prototypes_and_rollback_brings_them_back",
    ),
    Drill(
        "desktop-switch-keeps-switcher-options",
        "the desktop switch keeps the switcher's options when it rebinds the key",
        "src/neodesk/migrate.py",
        """r'hl.dsp.exec_cmd("neodesk switcher\\1")'""",
        """'hl.dsp.exec_cmd("neodesk switcher")'""",
        _pytest("tests/unit/test_migrate_desktop.py", "-k", "keys_go_to_neodesk"),
        r"the switcher's options are kept",
    ),
    Drill(
        "bar-rollback-waits-for-the-prototypes",
        "Waybar does not come back while the prototypes it needs are retired",
        "src/neodesk/migrate.py",
        "        if (self.layout.state_dir / DESKTOP_MANIFEST).is_file():\n",
        "        if False:\n",
        _pytest("tests/unit/test_migrate_bar.py", "-k", "prototypes_are_retired"),
        r"FAILED .*test_waybar_does_not_come_back_while_the_prototypes_are_retired",
    ),
    Drill(
        "host-surfaces-follow-the-theme",
        "a theme change recolours the warm host's recreated surfaces (the key OSD card)",
        "src/neodesk/surfaces.py",
        "        self.dock.orb.set_theme(self.stylesheet.theme)\n        theming.use(self.stylesheet.theme)\n",
        "        self.dock.orb.set_theme(self.stylesheet.theme)\n",
        _pytest("tests/integration/test_warm.py", "-k", "recolours"),
        r"the card kept its colour",
    ),
    Drill(
        "power-menu-pixels-follow-the-theme",
        "the power menu draws its own pixels in the theme",
        "src/neodesk/power_menu/render.py",
        "        return Rgba((r << 24) | (g << 16) | (b << 8) | (rgba.hex & 0xFF))\n",
        "        return rgba\n",
        _pytest("tests/unit/test_bar_theming.py", "-k", "power_menu"),
        r"FAILED .*test_the_power_menus_own_pixels_follow_the_theme",
    ),
    Drill(
        "dock-real-launch",
        "a dock tile starts its app through gio launch in a systemd scope",
        "src/neodesk/launching.py",
        '    run(["gio", "launch", desktop_file, *files])\n',
        '    run(["true", desktop_file, *files])\n',
        _pytest("tests/ui/test_dock.py", "-k", "real_launch"),
        r"the tile starts its app: False",
    ),
    Drill(
        "settings-theme-reaches-every-surface",
        "a theme chosen in Settings recolours the orb and the recreated surfaces, not only the stylesheet",
        "src/neodesk/surfaces.py",
        "hypr, self._restyle, apply_theme)",
        "hypr, self.stylesheet.use, apply_theme)",
        _pytest("tests/ui/test_uikit.py", "-k", "every_surface"),
        r"a theme chosen in Settings reaches every surface: False",
    ),
    Drill(
        "host-follows-the-config-file",
        "the warm host applies a config file edited by hand without a restart",
        "src/neodesk/surfaces.py",
        '        self.config_follow = config_watch.Follow(xdg.config_file, self._file_changed, "the warm host")\n',
        "",
        _pytest("tests/integration/test_warm.py", "-k", "by_hand"),
        r"the host kept the theme the file no longer names",
    ),
    Drill(
        "animations-reach-the-dock",
        "the Animations setting reaches the running dock",
        "src/neodesk/surfaces.py",
        '        self.dock.set_reduced_motion(changed.appearance.animations != "full")',
        "        pass",
        _pytest("tests/ui/test_uikit.py", "-k", "every_surface"),
        r"the Animations setting reaches the running dock: False",
    ),
    Drill(
        "bar-items-are-buttons",
        "a screen reader is told the bar's items are buttons (a click opens their flyout)",
        "src/neodesk/bar/window.py",
        'BarLabel(css_classes=["item", name], role=Gtk.AccessibleRole.BUTTON)',
        'BarLabel(css_classes=["item", name])',
        _pytest("tests/ui/test_bar.py", "-k", "items_are_named"),
        r"assert 2 >= 6",
    ),
    Drill(
        "dock-wake-on-approach-off",
        "with wake on approach off, the pointer near the orb does not wake it",
        "src/neodesk/dock/window.py",
        "        if self.pointer is None or not self.settings.wake_on_approach:\n",
        "        if self.pointer is None:\n",
        _pytest("tests/ui/test_dock.py", "-k", "acts_on"),
        r"with wake on approach off it does not: False",
    ),
    Drill(
        "dock-animation-speed",
        "the animation speed sets how long the burst takes",
        "src/neodesk/dock/window.py",
        "burst_frame(slot, self.apex, elapsed_ms, speed=self.settings.animation_speed)",
        "burst_frame(slot, self.apex, elapsed_ms, speed=1.0)",
        _pytest("tests/ui/test_dock.py", "-k", "acts_on"),
        r"the animation speed sets how long the burst takes: False",
    ),
    Drill(
        "flyouts-start-no-program",
        "opening a flyout starts no program (they are built into the bar)",
        "src/neodesk/bar/bars.py",
        '        if item == "clock":\n',
        '        __import__("neodesk.launching").launching.spawn(["true"])\n        if item == "clock":\n',
        _pytest("tests/ui/test_bar.py", "-k", "inside_the_bars"),
        r"and no program was started: False",
    ),
    Drill(
        "power-flyout-follows-while-open",
        "the open power flyout follows the battery, the power mode and keep awake",
        "src/neodesk/bar/flyouts/battery.py",
        "        self.menu.update(build(self.source, self.awake), info=info_of(self.source))\n",
        "        pass\n",
        _pytest("tests/ui/test_bar.py", "-k", "follows_its_sources"),
        r"the power mode follows while open: False",
    ),
    Drill(
        "dock-pins-hidden-default",
        "a role pin whose default app is a hidden alias pins the shown app running the same program",
        "src/neodesk/dock/pins.py",
        "    return next((a.id for a in apps if program and a.executable == program), None)\n",
        "    return info.get_id()\n",
        _pytest("tests/unit/test_all_apps_model.py", "-k", "hidden_default"),
        r"FAILED .*test_a_hidden_default_pins_the_shown_app",
    ),
    Drill(
        "dock-magnify-off",
        "with magnify off, the tile under the pointer does not grow",
        "src/neodesk/dock/window.py",
        "        return 1.0 if self.reduced_motion or not self.settings.magnify else self.settings.magnification\n",
        "        return 1.0 if self.reduced_motion else self.settings.magnification\n",
        _pytest("tests/ui/test_dock.py", "-k", "acts_on"),
        r"magnify off: it does not: False",
    ),
    Drill(
        "launcher-history-off-the-main-loop",
        "the launcher opens without waiting for the browsers' history",
        "src/neodesk/launcher/window.py",
        "            self._read_websites()\n",
        "            self.websites = sources_web.Websites(\n"
        "                sources_web.profiles(self.env.dirs.config_home, self.env.settings.browsers)\n"
        "            )\n",
        _pytest("tests/ui/test_launcher.py", "-k", "history"),
        r"it opens without waiting for the history: False",
    ),
    Drill(
        "flyout-sliders-named",
        "the accessibility test rejects a flyout slider a screen reader cannot name",
        "src/neodesk/bar/flyouts/frame.py",
        "            a11y.name(slider, control.label)\n",
        "",
        _pytest("tests/ui/test_bar.py", "-k", "reachable"),
        r"AssertionError",
    ),
    Drill(
        "wifi-one-row-per-network",
        "the Wi-Fi flyout test rejects a network listed once per access point",
        "src/neodesk/bar/flyouts/network.py",
        "        if name not in names:",
        "        if True:",
        _pytest("tests/unit/test_bar_network_flyout.py"),
        r"FAILED .*test_one_access_point_per_network_strongest_first_and_the_one_in_use_kept",
    ),
    Drill(
        "wifi-follows-while-open",
        "the Wi-Fi flyout test rejects a flyout that misses networks found while it is open",
        "src/neodesk/bar/flyouts/network.py",
        '("access-point-added", "access-point-removed", "notify::active-access-point")',
        '("notify::active-access-point",)',
        _pytest("tests/ui/test_bar.py", "-k", "network_flyout"),
        r"a network found while it is open appears: False",
    ),
    Drill(
        "wifi-activation-watch-ends",
        "the activation test rejects a watch that still says 'did not finish' after the device has finished",
        "src/neodesk/bar/flyouts/network.py",
        "                GLib.source_remove(timer)\n",
        "",
        _pytest("tests/unit/test_bar_network_flyout.py"),
        r"FAILED .*test_an_activation_that_finishes_is_not_told",
    ),
    Drill(
        "dock-monitor-applied",
        "the dock test rejects a dock that ignores its monitor setting (Settings offered it; nothing applied it)",
        "src/neodesk/dock/window.py",
        "            layer_shell.set_monitor(window, monitor)\n",
        "            pass\n",
        _pytest("tests/ui/test_dock.py", "-k", "behaviour"),
        r"the dock moves to the monitor its settings name: False",
    ),
    Drill(
        "dock-follows-apps",
        "the dock test rejects pins that ignore apps being installed (a removed app's tile did nothing)",
        "src/neodesk/dock/window.py",
        '        self._app_monitor.connect("changed", lambda *_: self.apps_changed())\n',
        "",
        _pytest("tests/ui/test_dock.py", "-k", "behaviour"),
        r"installing it adds its tile: False",
    ),
    Drill(
        "dock-stale-pins-on-close",
        "the dock test rejects a change that came while the dock was open and never shows up",
        "src/neodesk/dock/window.py",
        """        if self.pins_stale:
            self.apps_changed()
""",
        "",
        _pytest("tests/ui/test_dock.py", "-k", "behaviour"),
        r"removing it takes its tile away, once the dock closes: False",
    ),
    Drill(
        "tray-watcher-takeover",
        "the tray test rejects a tray that goes empty when Waybar (the watcher) quits",
        "src/neodesk/bar/tray.py",
        """        self.watcher = Watcher(self.bus, self.reload)
        for key, item in self.items.items():""",
        """        return
        for key, item in self.items.items():""",
        _pytest("tests/unit/test_bar_tray.py"),
        r"FAILED .*test_neodesk_takes_over_when_the_watcher_quits",
    ),
    Drill(
        "tray-burst-reads",
        "the tray test rejects reading an item once per change signal instead of once per burst",
        "src/neodesk/bar/tray.py",
        """        if followed.reading:
            followed.stale = True
            return
""",
        "",
        _pytest("tests/unit/test_bar_tray.py"),
        r"FAILED .*test_a_burst_of_changes_is_read_once",
    ),
    Drill(
        "tray-unchanged-redraw",
        "the tray test rejects redrawing an item whose icon and text did not change",
        "src/neodesk/bar/tray.py",
        "return (self.width, self.height) == (other.width, other.height) and self.data.equal(other.data)",
        "return self is other",
        _pytest("tests/unit/test_bar_tray.py"),
        r"FAILED .*test_an_unchanged_item_redraws_nothing",
    ),
    Drill(
        "spawn-zombies",
        "the launching test rejects starting programs without collecting them when they end (zombie processes)",
        "src/neodesk/launching.py",
        SPAWN_WITH_GIO,
        SPAWN_WITH_POPEN,
        _pytest("tests/unit/test_launching.py"),
        r"FAILED .*test_spawn_wraps_in_a_user_scope_and_leaves_no_zombie",
    ),
    Drill(
        "audio-reconnect",
        "the audio test rejects a bar whose volume stops for good when PipeWire restarts",
        "src/neodesk/bar/audio.py",
        "            self._retry = GLib.timeout_add_seconds(RETRY_S, self._reconnect)",
        "            self._retry = 1",
        _pytest("tests/integration/test_bar_audio.py"),
        r"FAILED .*test_pipewire_restarting_is_followed",
    ),
    Drill(
        "audio-realtime-limit",
        "the audio test rejects a PipeWire connection that zeroes the realtime limit the bar's children inherit",
        "src/neodesk/bar/audio.py",
        '    properties.set("module.rt", "false")\n',
        "",
        _pytest("tests/integration/test_bar_audio.py"),
        r"FAILED .*test_the_realtime_limit_children_inherit_is_left_alone",
    ),
    Drill(
        "audio-startup-race",
        "the audio test rejects calling the bar back while it is still starting (it crashed when PipeWire was late)",
        "src/neodesk/bar/audio.py",
        "        GLib.idle_add(self._first_connect)",
        "        self._first_connect()",
        _pytest("tests/integration/test_bar_audio.py"),
        r"FAILED .*test_a_bar_started_before_pipewire_is_not_called_back_while_it_starts",
    ),
    Drill(
        "power-menu-corners",
        "the power menu's pixels are fuzzel's: exact maths for the inner corner is caught (fuzzel rounds in float)",
        "src/neodesk/power_menu/render.py",
        "    inner_radius = int(radius_scaled * (1.0 - f32(f32(border_scaled) / f32(radius_scaled))))",
        "    inner_radius = int(radius_scaled * (1.0 - border_scaled / radius_scaled))",
        _pytest("tests/unit/test_power_menu.py", "-k", "drawing"),
        r"FAILED .*test_drawing_matches_fuzzels_screenshot\[1x-1\.0",
    ),
    Drill(
        "power-menu-incremental-search",
        "the power menu's search narrows the current matches while typing, as fuzzel's does",
        "src/neodesk/power_menu/model.py",
        "        source = [m.entry for m in self.matches] if incremental else list(self.entries)",
        "        source = list(self.entries)",
        _pytest("tests/unit/test_power_menu.py", "-k", "search_order"),
        r"FAILED .*test_search_order_follows_fuzzel\[ lo-expected",
    ),
    Drill(
        "power-menu-lock-session",
        "Lock asks logind for the user's display session, which a user service outside the session can lock",
        "src/neodesk/power_menu/actions.py",
        'CURRENT_SESSION = "auto"',
        'CURRENT_SESSION = ""',
        _pytest("tests/unit/test_power_menu.py", "-k", "logind"),
        r"FAILED .*test_actions_call_logind_interactively\[Action\.LOCK",
    ),
    Drill(
        "power-menu-look",
        "the power menu test rejects a window that is not transparent around fuzzel's translucent pixels",
        "src/neodesk/power_menu/window.py",
        'CSS = f"window.{CSS_CLASS} {{ background: none; }}"',
        'CSS = f"window.{CSS_CLASS} {{ }}"',
        _pytest("tests/ui/test_power_menu.py", "-k", "pixel"),
        r"AssertionError: assert \{'1x': \d+,",
    ),
    Drill(
        "power-menu-second-press",
        "a second press of the power key closes the menu without choosing",
        "src/neodesk/power_menu/window.py",
        "        if self.is_open:\n            self.close()\n            return False\n",
        "",
        _pytest("tests/ui/test_power_menu.py", "-k", "behaviour"),
        r"and a second press closes it: False",
    ),
    Drill(
        "osd-volume-step",
        "the OSD tests reject a volume step other than wpctl's 5 %",
        "src/neodesk/osd/actions.py",
        "VOLUME_STEP = 0.05",
        "VOLUME_STEP = 0.04",
        _pytest("tests/unit/test_osd.py"),
        r"FAILED .*test_volume_keys_step_as_wpctl_does",
    ),
    Drill(
        "osd-volume-limit",
        "the OSD tests reject volume up going past 100 %",
        "src/neodesk/osd/actions.py",
        "            return audio.Level(min(VOLUME_LIMIT, level.volume + VOLUME_STEP), level.muted)",
        "            return audio.Level(level.volume + VOLUME_STEP, level.muted)",
        _pytest("tests/unit/test_osd.py"),
        r"FAILED .*test_volume_keys_step_as_wpctl_does\[before2-volume-up-after2\]",
    ),
    Drill(
        "osd-screen-floor",
        "the OSD tests reject a screen that can be stepped fully dark",
        "src/neodesk/settings/backends/backlight.py",
        "    return max(lowest, min(top, current + steps * max(1, top * step_percent // PERCENT)))",
        "    return max(0, min(top, current + steps * max(1, top * step_percent // PERCENT)))",
        _pytest("tests/unit/test_osd.py"),
        r"FAILED .*test_a_light_steps_as_desktop_osd_stepped",
    ),
    Drill(
        "osd-light-read-back",
        "the OSD tests reject a card that shows the level asked for instead of the one the device has",
        "src/neodesk/settings/backends/backlight.py",
        "            self._set_raw(device, value)\n            now, top = _levels(device)",
        "            self._set_raw(device, value)\n            now = value",
        _pytest("tests/unit/test_osd.py"),
        r"FAILED .*test_a_light_shows_what_the_device_has_after_the_change",
    ),
    Drill(
        "osd-muted-dims",
        "the OSD tests reject a muted volume card that is not dimmed",
        "src/neodesk/osd/cards.py",
        '"Volume", value, device, percent / PERCENT, muted)',
        '"Volume", value, device, percent / PERCENT, False)',
        _pytest("tests/unit/test_osd.py"),
        r"FAILED .*test_level_cards",
    ),
    Drill(
        "osd-playing-player",
        "the OSD tests reject media keys that do not go to the player that is playing",
        "src/neodesk/osd/players.py",
        "        if playing:\n            return playing[0]\n",
        "",
        _pytest("tests/unit/test_osd.py"),
        r"FAILED .*test_the_playing_player_is_chosen_and_the_proxy_never",
    ),
    Drill(
        "osd-fallback",
        "the OSD tests reject keys that stop working when the warm host is not running",
        "src/neodesk/cli.py",
        "        return _osd_without_host(action)",
        "        return EXIT_NOT_RUNNING",
        _pytest("tests/unit/test_osd.py"),
        r"FAILED .*test_without_the_host_the_command_makes_the_change_itself",
    ),
    Drill(
        "osd-not-twice",
        "the OSD tests reject making a change again after the host reported a failure",
        "src/neodesk/cli.py",
        '    except (OSError, ipc.RemoteError) as err:\n        print(f"neodesk: {err}", file=sys.stderr)\n'
        "        return EXIT_FAILED\n    return EXIT_OK\n\n\ndef _osd_without_host",
        "    except (OSError, ipc.RemoteError):\n        return _osd_without_host(action)\n"
        "    return EXIT_OK\n\n\ndef _osd_without_host",
        _pytest("tests/unit/test_osd.py"),
        r"FAILED .*test_a_failure_in_the_host_is_reported_and_not_made_again",
    ),
    Drill(
        "osd-held-key",
        "the volume test rejects steps that start from a level PipeWire has not reported yet (a held key lost steps)",
        "src/neodesk/bar/audio.py",
        "        return asked if asked is not None else level_of(self._volume(device))",
        "        return level_of(self._volume(device))",
        _pytest("tests/integration/test_osd_volume.py", "-k", "faster"),
        r"FAILED .*test_presses_faster_than_pipewire_reports_each_take_a_step",
    ),
    Drill(
        "osd-timing",
        "the OSD scenario rejects a card that stays up longer than desktop-osd's 1.6 s",
        "src/neodesk/osd/card/window.py",
        "VISIBLE_MS = 1600",
        "VISIBLE_MS = 2800",
        _pytest("tests/ui/test_osd.py", "-k", "change_and_show"),
        r"the card goes 1\.6 s after the last press: False",
    ),
    Drill(
        "osd-position",
        "the OSD scenario rejects a card that is not 12 px from the top and right edges",
        "src/neodesk/osd/card/window.py",
        "MARGIN = 12",
        "MARGIN = 16",
        _pytest("tests/ui/test_osd.py", "-k", "change_and_show"),
        r"it is drawn 12 px from the top and right edges, 320 px wide: False",
    ),
    Drill(
        "osd-look",
        "the OSD look test rejects a card that differs from desktop-osd's (its corner radius)",
        "src/neodesk/osd/card/window.py",
        "border-radius: 20px; padding: 14px 18px;",
        "border-radius: 16px; padding: 14px 18px;",
        _pytest("tests/ui/test_osd.py", "-k", "look"),
        r"cards that differ from the reviewed pictures \(pixels\): \{'brightness': [1-9]",
    ),
    Drill(
        "flyout-look-row-padding",
        "AC-BAR-6: the flyout look test rejects a menu row padded otherwise than desktop-menus' rows",
        "src/neodesk/bar/flyouts/frame.py",
        "window.dropdown row { padding: 6px 10px;",
        "window.dropdown row { padding: 7px 10px;",
        _pytest("tests/ui/test_flyouts.py"),
        r"flyouts that differ from desktop-menus' \(pixels\): \{'sound': [1-9]",
    ),
    Drill(
        "flyout-look-edge-gap",
        "AC-BAR-6: the flyout look test rejects a flyout kept farther from the screen edge than the original was",
        "src/neodesk/bar/flyouts/frame.py",
        "EDGE_GAP = 8  # minimum distance from the screen edges",
        "EDGE_GAP = 10  # minimum distance from the screen edges",
        _pytest("tests/ui/test_flyouts.py"),
        r"flyouts that differ from desktop-menus' \(pixels\): \{'sound': [1-9]",
    ),
    Drill(
        "flyout-look-clock-face",
        "AC-BAR-6: the flyout look test rejects a clock face padded otherwise than clock_menu's",
        "src/neodesk/bar/flyouts/clock.py",
        "padding: 12px 16px 14px 16px;",
        "padding: 12px 16px 12px 16px;",
        _pytest("tests/ui/test_flyouts.py"),
        r"flyouts that differ from desktop-menus' \(pixels\): \{'clock': [1-9]",
    ),
    # The Settings criteria's gaps (PLAN.md assessment 2026-11-20): the bugs their tests found, and a sample.
    Drill(
        "test-icon-theme-installed",
        "AC-APPEARANCE-1: Icons refuses an icon theme that is not installed (it used to save any name)",
        "src/neodesk/settings/pages/appearance.py",
        "        if name not in icon_themes(self.desktop.dirs.data_home):",
        "        if False:",
        _pytest("tests/unit/test_settings_pages.py", "-k", "icon_theme"),
        r"DID NOT RAISE",
    ),
    Drill(
        "test-cursor-theme-installed",
        "AC-APPEARANCE-2: Cursor theme refuses a theme without cursors (it used to save any name)",
        "src/neodesk/settings/pages/appearance.py",
        "        if theme is not None and theme not in cursor_themes(self.desktop.dirs.data_home):",
        "        if False:",
        _pytest("tests/unit/test_settings_pages.py", "-k", "cursor_theme"),
        r"DID NOT RAISE",
    ),
    Drill(
        "test-animations-reach-gtk",
        "AC-APPEARANCE-1: Animations turns GTK's animations off, kept across a restart",
        "src/neodesk/settings/pages/appearance.py",
        '        self.interface.set_bool("enable-animations", level == "full")',
        '        self.interface.set_bool("enable-animations", True)',
        _pytest("tests/unit/test_settings_pages.py", "-k", "survive_a_restart"),
        r"GTK apps animate no more after the restart",
    ),
    Drill(
        "test-wake-on-approach-saved",
        "AC-DOCKSET-1: the approach switch saves the dock's wake_on_approach",
        "src/neodesk/settings/pages/dock_page.py",
        'self.desktop.setter("dock", "wake_on_approach"),',
        "lambda _on: None,",
        _pytest("tests/unit/test_settings_pages.py", "-k", "wake_on_approach"),
        r"FAILED .*test_wake_on_approach_is_saved_followed_and_kept",
    ),
    Drill(
        "test-wallpaper-fit-saved",
        "AC-WALLPAPER-1: Fit decides how the wallpaper surface draws the image",
        "src/neodesk/settings/pages/wallpaper_page.py",
        'lambda: self.settings().fit, self.desktop.setter("wallpaper", "fit")),',
        "lambda: self.settings().fit, lambda _fit: None),",
        _pytest("tests/unit/test_settings_pages.py", "-k", "fit_reach"),
        r"FAILED .*test_wallpaper_show_colour_and_fit_reach_the_background",
    ),
    Drill(
        "test-slideshow-interval-saved",
        "AC-WALLPAPER-2: Change every sets how long each slideshow image stays",
        "src/neodesk/settings/pages/wallpaper_page.py",
        'lambda v: self.desktop.set_config("wallpaper", "slideshow_minutes", int(v)),',
        "lambda v: None,",
        _pytest("tests/unit/test_settings_pages.py", "-k", "slideshow_interval"),
        r"FAILED .*test_slideshow_interval",
    ),
    Drill(
        "test-browser-history-saved",
        "AC-PRIVACY-1: the browser-history switch saves browser_history, not another key",
        "src/neodesk/settings/pages/privacy.py",
        'self.desktop.setter("search", "browser_history"),',
        'self.desktop.setter("search", "web_suggestions"),',
        _pytest("tests/unit/test_settings_pages.py", "-k", "browser_history"),
        r"FAILED .*test_browser_history_switch",
    ),
    Drill(
        "test-input-numbers-in-range",
        "AC-INPUT-1: Repeat rate refuses a rate outside 10 to 80 (any number used to reach Hyprland)",
        "src/neodesk/settings/backends/keyboard.py",
        "        if not low <= value <= high:",
        "        if False:",
        _pytest("tests/unit/test_settings_m9_pages.py", "-k", "repeat_rate"),
        r"DID NOT RAISE",
    ),
    Drill(
        "test-accel-profile-known",
        "AC-INPUT-2: Pointer acceleration refuses an unknown profile (any text used to reach Hyprland)",
        "src/neodesk/settings/backends/keyboard.py",
        "        if profile not in ACCEL:",
        "        if False:",
        _pytest("tests/unit/test_settings_m9_pages.py", "-k", "acceleration"),
        r"DID NOT RAISE",
    ),
    Drill(
        "test-switch-layout-key",
        "AC-INPUT-2: Switch layout with sets the XKB switch option, keeping the others",
        "src/neodesk/settings/pages/keyboard.py",
        'lambda v: self.kb.set_group("switch", v),',
        'lambda v: self.kb.set_group("caps", v),',
        _pytest("tests/unit/test_settings_m9_pages.py", "-k", "acceleration"),
        r"FAILED .*test_switch_shortcut_typing_and_acceleration",
    ),
    Drill(
        "test-keyboard-backlight-level",
        "AC-INPUT-2: Keyboard backlight sends logind the level scaled to the device's maximum",
        "src/neodesk/settings/backends/backlight.py",
        "        value = round(top * percent / PERCENT)",
        "        value = round(percent)",
        _pytest("tests/integration/test_settings_services.py", "-k", "backlight"),
        r"FAILED .*test_keyboard_backlight_goes_through_logind",
    ),
    Drill(
        "test-gtk-setting-range",
        "AC-DATETIME-1: a GTK setting out of its schema's range is refused as such (it was reported as locked)",
        "src/neodesk/settings/backends/interface.py",
        "        if schema is not None and not schema.get_key(key).range_check(value):",
        "        if False:",
        _pytest("tests/unit/test_settings_backends.py", "-k", "schema"),
        r"Actual message: 'clock-format cannot be changed \(it is locked\)'",
    ),
    Drill(
        "test-device-static-name",
        "AC-ABOUT-1: the device name gives hostnamed a static name of letters, digits and dashes",
        "src/neodesk/settings/backends/about.py",
        '        static = "".join(ch if ch.isalnum() else "-" for ch in name.lower()).strip("-") or "localhost"',
        "        static = name",
        _pytest("tests/integration/test_settings_services.py", "-k", "device_name"),
        r"FAILED .*test_device_name",
    ),
    Drill(
        "test-dbus-error-plain",
        "a service's refusal is shown as it wrote it (GDBus's prefix used to stay: stripping it in C had no effect)",
        "src/neodesk/dbus_error.py",
        '    return error.message.removeprefix(f"{REMOTE_PREFIX}{name}: ") if name else error.message',
        "    return error.message",
        _pytest("tests/unit/test_settings_backends.py", "tests/integration/test_settings_services.py"),
        r"FAILED .*test_a_services_error_is_shown_as_it_wrote_it",
    ),
    Drill(
        "test-rebuild-rereads-folders",
        "AC-PRIVACY-2: Rebuild applies the folders saved in Settings since the indexer started (it used the old ones)",
        "src/neodesk/indexer/service.py",
        "            self.rules = self.load_rules()",
        "            self.load_rules()",
        _pytest("tests/integration/test_indexer_service.py", "-k", "settings_rebuild"),
        r"FAILED .*test_settings_rebuild_applies_the_folders_saved_since_the_start",
    ),
    Drill(
        "test-rebuild-refusal-shown",
        "AC-PRIVACY-2: a rebuild the indexer refuses is shown on the page (it escaped as an unhandled error)",
        "src/neodesk/settings/pages/privacy.py",
        "        except (ipc.RemoteError, ipc.ProtocolError) as err:",
        "        except ipc.ProtocolError as err:",
        _pytest("tests/integration/test_indexer_service.py", "-k", "settings_rebuild"),
        r"RemoteError: rebuild: .*unknown key",
    ),
    Drill(
        "test-default-reset-keeps-associations",
        "AC-DEF-2: resetting a default keeps the user's [Added Associations] (GIO's reset removed them)",
        "src/neodesk/settings/backends/default_apps.py",
        "        self._change_defaults({content_type: None})",
        "        Gio.AppInfo.reset_type_associations(content_type)",
        _pytest("tests/integration/test_apps.py"),
        r"a file type's reset removes only its default line: False",
    ),
    Drill(
        "test-mimeapps-lines-kept",
        "AC-DEF-2: lines other than the chosen defaults are kept byte for byte (GIO's rewrite dropped comments)",
        "src/neodesk/settings/backends/default_apps.py",
        "        kept.append(line)\n",
        '        kept.append(line if not line.startswith("#") else "")\n',
        _pytest("tests/unit/test_settings_backends.py", "-k", "default"),
        r"FAILED .*test_only_the_chosen_default_lines_change",
    ),
    Drill(
        "viewer-never-enlarges",
        "the viewer test rejects a small image drawn larger than its actual size",
        "src/neodesk/viewer/window.py",
        "content_fit=Gtk.ContentFit.SCALE_DOWN",
        "content_fit=Gtk.ContentFit.CONTAIN",
        _pytest("tests/ui/test_viewer.py", "-k", "behaviour"),
        r"a small image is not enlarged past its actual size: False",
    ),
    Drill(
        "viewer-message-wraps",
        "the viewer test rejects an error message that widens the window",
        "src/neodesk/viewer/window.py",
        "Gtk.Label(wrap=True, wrap_mode=Pango.WrapMode.WORD_CHAR, justify=Gtk.Justification.CENTER)",
        "Gtk.Label()",
        _pytest("tests/ui/test_viewer.py", "-k", "behaviour"),
        r"its message wraps instead of widening the window: False",
    ),
    Drill(
        "viewer-natural-order",
        "the viewer test rejects plain name order (img10 before img2)",
        "src/neodesk/viewer/folder.py",
        "    return [int(part) if part.isdigit() else part.lower() for part in _DIGITS.split(name)]",
        "    return [name.lower()]",
        _pytest("tests/unit/test_viewer.py"),
        r"FAILED .*test_natural_order_counts_numbers_and_ignores_case",
    ),
    Drill(
        "viewer-hidden-files",
        "the viewer test rejects stepping onto hidden pictures",
        "src/neodesk/viewer/folder.py",
        "    if name.startswith(HIDDEN_PREFIX):\n        return False\n",
        "",
        _pytest("tests/unit/test_viewer.py"),
        r"FAILED .*test_folder_images_are_the_visible_images_in_natural_order",
    ),
    Drill(
        "viewer-step-clamp",
        "the viewer test rejects stepping past the first or last picture",
        "src/neodesk/viewer/folder.py",
        "    return max(0, min(count - 1, index + delta))",
        "    return (index + delta) % count",
        _pytest("tests/unit/test_viewer.py"),
        r"FAILED .*test_stepping_stops_at_the_first_and_last_image",
    ),
    Drill(
        "viewer-fit-cap",
        "the viewer test rejects reporting a small fitted picture above 100 %",
        "src/neodesk/viewer/zoom.py",
        "    return min(width / image_width, height / image_height, ACTUAL_SIZE)",
        "    return min(width / image_width, height / image_height)",
        _pytest("tests/unit/test_viewer.py"),
        r"FAILED .*test_fitted_scale",
    ),
    Drill(
        "viewer-zoom-anchor",
        "the viewer test rejects zooming that moves the point under the pointer",
        "src/neodesk/viewer/zoom.py",
        "    return (offset + anchor) / max(old, TINY_ZOOM) * new - anchor",
        "    return offset / max(old, TINY_ZOOM) * new",
        _pytest("tests/unit/test_viewer.py"),
        r"FAILED .*test_zooming_keeps_the_anchored_point_in_place",
    ),
    Drill(
        "viewer-packaged",
        "the viewer test rejects a package without the viewer's desktop entry",
        "packaging/arch/PKGBUILD",
        "\tinstall -Dm644 data/applications/org.neodesk.ImageViewer.desktop \\\n"
        '\t\t"$pkgdir/usr/share/applications/org.neodesk.ImageViewer.desktop"\n',
        "",
        _pytest("tests/unit/test_viewer.py"),
        r"FAILED .*test_the_package_installs_the_desktop_entry",
    ),
    Drill(
        "viewer-decode-off-main-loop",
        "the viewer scenario rejects decoding pictures on the main loop (a large photo froze the window)",
        "src/neodesk/viewer/window.py",
        "        self._decoder.submit(work).add_done_callback(done)",
        "        now: Future[Shown | None] = Future()\n        now.set_result(work())\n        done(now)",
        _pytest("tests/ui/test_viewer.py", "-k", "behaviour"),
        r"decoded off the main thread: False",
    ),
    Drill(
        "viewer-exif-orientation",
        "the viewer scenario rejects photos shown on their side (EXIF orientation ignored)",
        "src/neodesk/viewer/window.py",
        "    return pixbuf.apply_embedded_orientation() or pixbuf",
        "    return pixbuf",
        _pytest("tests/ui/test_viewer.py", "-k", "behaviour"),
        r"photos are shown the right way up: False",
    ),
    Drill(
        "viewer-single-instance",
        "the viewer scenario rejects a second `neodesk view` that starts another viewer instead of a window",
        "src/neodesk/viewer/app.py",
        "flags=Gio.ApplicationFlags.HANDLES_OPEN)",
        "flags=Gio.ApplicationFlags.HANDLES_OPEN | Gio.ApplicationFlags.NON_UNIQUE)",
        _pytest("tests/ui/test_viewer.py", "-k", "behaviour"),
        r"a second neodesk view opens a window in the running viewer: False",
    ),
    Drill(
        "viewer-turn-while-loading",
        "the viewer scenario rejects R during a decode turning the old picture and dropping the new one",
        "src/neodesk/viewer/window.py",
        "        if self.pixbuf_path == self.path:",
        "        if self.pixbuf_path or self.path:",
        _pytest("tests/ui/test_viewer.py", "-k", "behaviour"),
        r"R while the next picture loads turns that picture: False",
    ),
    Drill(
        "switcher-grid-ties",
        "the switcher layout test rejects a grid that takes more columns for less than a pixel",
        "src/neodesk/switcher/model.py",
        "        if width > best[1] + TIE_MARGIN_PX:  # ties go to fewer columns",
        "        if width > best[1]:",
        _pytest("tests/unit/test_switcher_model.py"),
        r"FAILED .*test_ties_go_to_fewer_columns",
    ),
    Drill(
        "switcher-grid-arrows",
        "the switcher keyboard test rejects up/down that ignore the centred short row",
        "src/neodesk/switcher/model.py",
        "    shifted = round(col + offset(row) - offset(target))",
        "    shifted = col",
        _pytest("tests/unit/test_switcher_model.py"),
        r"FAILED .*test_arrows_in_the_grid_follow_the_cards_as_drawn",
    ),
    Drill(
        "switcher-previous-window",
        "the switcher scenario rejects starting on the current window instead of the one before",
        "src/neodesk/switcher/model.py",
        "        return entries[1]",
        "        return entries[0]",
        _pytest("tests/ui/test_switcher.py"),
        r"the previous window starts selected: False",
    ),
    Drill(
        "switcher-print-format",
        "the switcher --print test rejects a line laid out differently from the original",
        "src/neodesk/switcher/model.py",
        "{workspace_label(w.workspace)[0]:>4}  {lookup(apps, w).name}  ·  {w.title}",
        "{workspace_label(w.workspace)[0]:<4}  {lookup(apps, w).name}  ·  {w.title}",
        _pytest("tests/unit/test_switcher_model.py", "tests/unit/test_cli.py"),
        r"FAILED .*test_print_lines_put_the_workspace_first",
    ),
    Drill(
        "switcher-unmanaged-windows",
        "the Hyprland windows test rejects listing windows that are on no workspace",
        "src/neodesk/compositor/hyprland.py",
        '            if not item.get("mapped") or workspace.get("id", 0) == UNMANAGED_WORKSPACE:',
        '            if not item.get("mapped"):',
        _pytest("tests/unit/test_compositor_hyprland.py"),
        r"FAILED .*test_windows_are_the_mapped_ones_on_a_workspace_most_recent_first",
    ),
    Drill(
        "switcher-focus-order",
        "the Hyprland windows test rejects windows that are not most recently focused first",
        "src/neodesk/compositor/hyprland.py",
        "    return [window for _history, window in sorted(listed, key=lambda pair: pair[0])]",
        "    return [window for _history, window in listed]",
        _pytest("tests/unit/test_compositor_hyprland.py"),
        r"FAILED .*test_windows_are_the_mapped_ones_on_a_workspace_most_recent_first",
    ),
    Drill(
        "switcher-focus-address",
        "the Hyprland focus test rejects passing anything but a window address to hyprctl",
        "src/neodesk/compositor/hyprland.py",
        "        if not _ADDRESS.fullmatch(window.address):",
        "        if not window.address:",
        _pytest("tests/unit/test_compositor_hyprland.py"),
        r"FAILED .*test_anything_but_a_window_address_never_reaches_hyprctl",
    ),
    Drill(
        "switcher-capture-off-loop",
        "the switcher scenario rejects capturing windows on the main loop",
        "src/neodesk/switcher/window.py",
        "            self.pool.submit(self._capture_one, generation, entry.address, entry.window.stable_id, width_px)",
        "            self._capture_one(generation, entry.address, entry.window.stable_id, width_px)"
        " or self.pool.submit(int)",
        _pytest("tests/ui/test_switcher.py"),
        r"thumbnails fill in from worker threads: False",
    ),
    Drill(
        "switcher-escape",
        "the switcher scenario rejects a switcher that Esc does not close",
        "src/neodesk/switcher/window.py",
        "CLOSE_KEYS = (Gdk.KEY_Escape, Gdk.KEY_LaunchA)",
        "CLOSE_KEYS = (Gdk.KEY_LaunchA,)",
        _pytest("tests/ui/test_switcher.py"),
        r"esc closes without switching: False",
    ),
    Drill(
        "switcher-toggle",
        "the switcher scenario rejects a second press of the key that does not close it",
        "src/neodesk/switcher/window.py",
        "            if preview_seconds is None:\n                return False",
        "            if preview_seconds is None:\n                pass",
        _pytest("tests/ui/test_switcher.py"),
        r"the key again closes: False",
    ),
    Drill(
        "switcher-preview-remembers",
        "the switcher scenario rejects a preview that changes the remembered view",
        "src/neodesk/switcher/window.py",
        "        if not self.preview_seconds:",
        "        if True:",
        _pytest("tests/ui/test_switcher.py"),
        r"a preview does not change the remembered view: False",
    ),
    Drill(
        "switcher-late-click",
        "the switcher scenario rejects a click landing after it closed being focused on the next close",
        "src/neodesk/switcher/window.py",
        "        if not self.is_open:\n            return  # a click that lands after it closed chooses nothing\n",
        "",
        _pytest("tests/ui/test_switcher.py"),
        r"the key again closes: False",
    ),
    Drill(
        "overlay-caret-redraw",
        "the switcher scenario rejects a search box whose caret stays hidden until the first key",
        "src/neodesk/ui/overlay.py",
        "            focused = self.window.get_focus()\n            if focused is not None:\n"
        "                focused.queue_draw()\n",
        "",
        _pytest("tests/ui/test_switcher.py"),
        r"the search box shows its caret at once: False",
    ),
    # The native file index (crates/neodesk-indexer) and the defects found in the reference while porting it.
    Drill(
        "native-index-moved-in",
        "AC-INDEX-1 (native): files moved into an indexed folder become searchable within a second",
        "crates/neodesk-indexer/src/service.rs",
        "            if mask.intersects(EventMask::CREATE | EventMask::MOVED_TO) {",
        "            if mask.intersects(EventMask::CREATE) {",
        _pytest("tests/integration/test_indexer_live.py", "-k", "native"),
        r"did not reflect the change within the budget \(native\)",
    ),
    Drill(
        "native-index-watches-on-scan",
        "AC-INDEX-1 (native): the scan watches every folder it indexes",
        "crates/neodesk-indexer/src/service.rs",
        "            watches.watch_once(folder);",
        "            let _ = (&watches, folder);",
        _pytest("tests/integration/test_indexer_live.py", "-k", "native"),
        r"did not reflect the change within the budget \(native\)",
    ),
    Drill(
        "native-index-root-returns",
        "AC-INDEX-1 (native): a deleted indexed folder is indexed again within a second of coming back",
        "crates/neodesk-indexer/src/service.rs",
        "                self.find_root(&root); // it is back, or one more folder on the way to it is",
        "                let _ = &root;",
        _pytest("tests/integration/test_indexer_follow.py", "-k", "deleted_indexed_folder or made_later"),
        r"did not reflect the change within the budget \(native\)",
    ),
    Drill(
        "native-index-overflow-rescan",
        "AC-INDEX-1 (native): changes lost to a full inotify queue are picked up at once by a rescan",
        "crates/neodesk-indexer/src/service.rs",
        "            self.rescan_pending = true;\n            return;\n",
        "            return;\n",
        _pytest("tests/integration/test_indexer_follow.py", "-k", "full_queue"),
        r"did not reflect the change within the budget \(native\)",
    ),
    Drill(
        "native-index-exclusion",
        "AC-INDEX-2 (native): configured exclusions leave the folder and its contents out",
        "crates/neodesk-indexer/src/walker.rs",
        "        if !rules.excluded.is_empty() && rules.is_excluded(&path) {",
        "        if rules.excluded.is_empty() && rules.is_excluded(&path) {",
        ("cargo", "test", "-p", "neodesk-indexer", "--lib"),
        r"the folder itself is left out",
    ),
    Drill(
        "native-index-late-marker",
        "AC-INDEX-2 (native): a build marker in an indexed folder's subfolder hides its contents, not the root's",
        "crates/neodesk-indexer/src/service.rs",
        "        if walker::SKIP_MARKERS.contains(&name) && !self.rules.roots.iter().any(|r| r == parent) {",
        "        if walker::SKIP_MARKERS.contains(&name) {",
        _pytest("tests/integration/test_indexer_live.py", "-k", "native and marker"),
        r"FAILED .*test_a_build_marker_in_the_indexed_folder_itself_hides_nothing\[native\]",
    ),
    Drill(
        "native-index-same-file",
        "the native index file is the reference's byte for byte (the Python launcher reads it)",
        "crates/neodesk-indexer/src/store.rs",
        "    path   TEXT PRIMARY KEY,",
        "    path   TEXT PRIMARY KEY ,",
        _pytest("tests/integration/test_indexer_native.py", "-k", "byte_for_byte or each_reads"),
        r"FAILED .*test_both_build_the_same_file_byte_for_byte",
    ),
    Drill(
        "native-index-replies",
        "the native indexer's socket answers status exactly as the reference does",
        "crates/neodesk-indexer/src/service.rs",
        '            "watched": self.watches.followed(),',
        '            "watching": self.watches.followed(),',
        _pytest("tests/integration/test_indexer_native.py", "-k", "socket"),
        r"FAILED .*test_the_socket_answers_as_the_reference_does",
    ),
    Drill(
        "native-index-corrupt-kept",
        "a corrupt index is moved aside whole, its write-ahead log too, before a fresh one is built",
        "crates/neodesk-indexer/src/store.rs",
        "            Err((failed, _)) => failed,",
        "            Err((failed, _)) => {\n                drop(failed);\n"
        "                None::<Connection>\n            }",
        _pytest("tests/integration/test_indexer_service.py", "-k", "corrupt and native"),
        r"FAILED .*test_a_corrupt_index_is_moved_aside_and_rebuilt\[native\]",
    ),
    Drill(
        "native-command-runs-indexer",
        "`neodesk indexer serve` (the unit's command) runs the native indexer, not the Python one",
        "crates/neodesk/src/main.rs",
        "        Native::Indexer(words) => return indexer(words),",
        "        Native::Indexer(_) => return hand_over(args),",
        _pytest("tests/integration/test_indexer_service.py", "-k", "missing and native"),
        r"the native indexer runs as python",
    ),
    Drill(
        "index-low-priority",
        "the file index runs at low CPU and idle I/O priority",
        "data/systemd/neodesk-indexer.service",
        "Nice=10\n",
        "Nice=0\n",
        _pytest("tests/unit/test_units.py", "-k", "low_priority"),
        r"FAILED .*test_the_index_runs_at_low_priority",
    ),
    Drill(
        "index-watch-before-ready",
        "the reference watches each folder as it scans it: changes right after the index reads ready were lost",
        "src/neodesk/indexer/service.py",
        "                yield from walker.walk(str(root), root, self.rules, folders, self.watch_once)\n\n"
        "        count = self.db.replace_all(entries())  # type: ignore[arg-type]  # generator of Entry\n"
        "        for folder in set(self.monitors) - set(folders):\n"
        "            self.monitors.pop(folder).cancel()\n"
        "        self.db.set_state(store.IndexState.READY)\n",
        "                yield from walker.walk(str(root), root, self.rules, folders)\n\n"
        "        count = self.db.replace_all(entries())  # type: ignore[arg-type]  # generator of Entry\n"
        "        self.db.set_state(store.IndexState.READY)\n"
        "        for folder in set(self.monitors) - set(folders):\n"
        "            self.monitors.pop(folder).cancel()\n"
        "        for folder in set(folders) - set(self.monitors):\n"
        "            self.watch(folder)\n",
        _pytest("tests/integration/test_indexer_live.py", "-k", "python"),
        r"did not reflect the change within the budget \(python\)",
    ),
    Drill(
        "index-not-utf8",
        "a name that is not UTF-8 is left out (one stopped the reference's whole scan)",
        "src/neodesk/indexer/walker.py",
        '    return not name.startswith(".") and storable(name)',
        '    return not name.startswith(".")',
        _pytest("tests/unit/test_indexer_walker.py", "tests/integration/test_indexer_service.py", "-k", "utf8"),
        r"FAILED .*test_a_name_that_is_not_utf8_does_not_stop_the_scan\[python\]",
    ),
    Drill(
        "index-root-marker",
        "a build marker in the indexed folder itself hides nothing (it emptied the reference's index)",
        "src/neodesk/indexer/service.py",
        "        if name in walker.SKIP_MARKERS and not self.rules.is_root(parent):",
        "        if name in walker.SKIP_MARKERS:",
        _pytest("tests/integration/test_indexer_live.py", "-k", "python and marker"),
        r"FAILED .*test_a_build_marker_in_the_indexed_folder_itself_hides_nothing\[python\]",
    ),
    Drill(
        "index-marker-not-listed",
        "a late build marker leaves the index as a scan would: the marker itself is not listed",
        "src/neodesk/indexer/service.py",
        "            self.removed_below(parent)\n            return\n",
        "            self.removed_below(parent)\n",
        _pytest("tests/integration/test_indexer_live.py", "-k", "python and late_build_marker"),
        r"the marker is inside build output too",
    ),
    Drill(
        "indexer-command-refusal",
        "`neodesk indexer rebuild` reports a refusal (an invalid config) as a message, not a traceback",
        "src/neodesk/cli.py",
        "    except (ipc.RemoteError, ipc.ProtocolError) as err:  # it refused (an invalid config) or broke off its "
        'answer\n        print(f"neodesk: {err}", file=sys.stderr)\n        return EXIT_FAILED\n',
        "",
        _pytest("tests/integration/test_indexer_service.py", "-k", "settings_rebuild and python"),
        r"the command reports the refusal, not a traceback",
    ),
    Drill(
        "native-theme-colour",
        "the native theme conformance rejects a rendered colour the reference does not write",
        "crates/neodesk-core/src/theme/render/kitty.rs",
        "const SELECTION_TOWARDS_BG: f64 = 0.45;",
        "const SELECTION_TOWARDS_BG: f64 = 0.46;",
        _core_test("theme_conformance", "every_renderer_writes"),
        r"kitty-theme\.conf for rose-gold",
    ),
    Drill(
        "native-theme-rounding",
        "the native colour maths conformance rejects rounding a half up (Python rounds it to even)",
        "crates/neodesk-core/src/theme/model.rs",
        "channel_of((a + (b - a) * amount).round_ties_even())",
        "channel_of((a + (b - a) * amount).round())",
        _core_test("theme_conformance", "colour_maths"),
        r'assertion `left == right` failed: "#[0-9a-f]{6} #[0-9a-f]{6} 0\.5 #',
    ),
    Drill(
        "native-theme-restore",
        "the native apply tests reject a restore that is not byte-identical",
        "crates/neodesk-core/src/theme/apply.rs",
        "            fs::rename(&backup, &target).map_err(|err| os_error(&err, &backup))?;",
        "            fs::copy(&backup, &target).map(drop).map_err(|err| os_error(&err, &backup))?;",
        _core_test("theme_apply", "restore_returns_byte_identical"),
        r"every byte and mode is back, nothing else is left",
    ),
    Drill(
        "native-theme-state",
        "the native apply conformance rejects a state file the Python implementation would not write",
        "crates/neodesk-core/src/theme/apply.rs",
        "    let style = pyjson::Style { indent: Some(2), sort_keys: true };",
        "    let style = pyjson::Style { indent: Some(4), sort_keys: true };",
        _core_test("theme_conformance", "whole_apply_and_restore"),
        r"home/\.local/state/neodesk/theme-state\.json: every-surface step 0",
    ),
    Drill(
        "native-windows-order",
        "the native compositor conformance rejects windows not in most-recently-focused order",
        "crates/neodesk-core/src/compositor/hyprland.rs",
        "    listed.sort_by_key(|(history, _)| *history); // stable, as Python's sorted",
        "    listed.sort_by_key(|(history, _)| -*history);",
        _core_test("compositor_conformance", "windows_are_read"),
        r"assertion `left == right` failed: \[\s*\{",
    ),
    Drill(
        "native-lua-strings",
        "the native compositor conformance rejects Lua strings escaped differently from the reference",
        "crates/neodesk-core/src/compositor/hyprland_settings.rs",
        "        Value::String(s) => pyjson::string(s), // JSON string escapes are valid Lua escapes",
        '        Value::String(s) => format!("{s:?}"),',
        _core_test("compositor_conformance", "lua_literals"),
        r'assertion `left == right` failed: "tab\\tnew',
    ),
    Drill(
        "native-desktop-entries-shown",
        "the native desktop-entry conformance rejects listing entries menus do not show",
        "crates/neodesk-core/src/desktop_entries.rs",
        "    if !info.should_show() {",
        "    if false && !info.should_show() {",
        _core_test("desktop_entries_conformance"),
        r"installed apps in hyprland",
    ),
    Drill(
        "native-spawn-reaps",
        "the native launching tests reject a started program left as a zombie",
        "crates/neodesk-core/src/launching.rs",
        "        let _ = child.wait(); // holds the process until it ends, then collects it",
        "        drop(child);",
        _core_test("launching", "spawn_wraps_in_a_user_scope"),
        r"assertion failed: spin\(",
    ),
    Drill(
        "native-reveal-fallback",
        "the native launching tests reject a reveal that opens nothing when the file manager is not there",
        "crates/neodesk-core/src/launching.rs",
        "        Err(_) => open_target(&python_parent(path), run),",
        "        Err(_) => Ok(()),",
        _core_test("launching", "reveal_"),
        r'\["gio", "open", "/home/u/Documents"\]',
    ),
    Drill(
        "theme-invalid-template-isolated",
        "AC-THEME-1: an invalid user-edited template fails only its own surface",
        "src/neodesk/theme/apply.py",
        "        except (SurfaceError, OSError, ThemeError) as err:  # ThemeError: a user-edited template is invalid",
        "        except (SurfaceError, OSError) as err:",
        _pytest("tests/integration/test_theme_apply.py", "-k", "invalid_edited_template"),
        r"ThemeError: unknown placeholder \{\{acent\}\}",
    ),
    Drill(
        "theme-failed-adoption-undone",
        "AC-THEME-3: a failed adoption is undone, so the file is adopted afresh once fixed",
        "src/neodesk/theme/apply.py",
        "                _undo_adoption(ctx, name, surface)",
        "                pass",
        _pytest("tests/integration/test_theme_apply.py", "-k", "not_utf8"),
        r"the failed adoption is undone",
    ),
]


def _sha(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def _copy_repo(dest: Path) -> None:
    files = subprocess.run(  # noqa: S603
        [GIT, "ls-files", "--cached", "--others", "--exclude-standard", "-z"],
        cwd=ROOT,
        check=True,
        capture_output=True,
    ).stdout.split(b"\0")
    for raw in filter(None, files):
        rel = Path(os.fsdecode(raw))
        src = ROOT / rel
        if src.is_file():
            (dest / rel).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(src, dest / rel)
    (dest / ".venv").symlink_to(ROOT / ".venv")
    subprocess.run([GIT, "init", "-q", "-b", "main"], cwd=dest, check=True)  # noqa: S603
    _commit_all(dest)


def _run(command: tuple[str, ...], cwd: Path) -> tuple[int, str]:
    env = dict(os.environ) | {"PYTHONPATH": f"{cwd / 'src'}:{cwd}", "NO_COLOR": "1"}
    proc = subprocess.run(  # noqa: S603
        command, cwd=cwd, env=env, capture_output=True, text=True, timeout=COMMAND_TIMEOUT_S, check=False
    )
    return proc.returncode, ANSI.sub("", proc.stdout + proc.stderr)


def _restore_git(copy: Path) -> None:
    subprocess.run([GIT, "reset", "-q", "--soft", "HEAD~1"], cwd=copy, check=False, capture_output=True)  # noqa: S603


def _revision() -> str | None:
    """The commit the working tree is at, marked "+uncommitted" when it has changes on top."""
    head = subprocess.run([GIT, "rev-parse", "HEAD"], cwd=ROOT, capture_output=True, text=True, check=False)  # noqa: S603
    dirty = subprocess.run([GIT, "status", "--porcelain"], cwd=ROOT, capture_output=True, text=True, check=False)  # noqa: S603
    commit = head.stdout.strip()
    return (commit + "+uncommitted" if dirty.stdout.strip() else commit) or None


def run_drill(drill: Drill, copy: Path) -> dict[str, object]:
    """Execute one drill in ``copy``; the returned record has ok=True only for a correct red and restored green."""
    target = copy / drill.path
    original = target.read_bytes()
    before = _sha(target)
    record: dict[str, object] = {
        "name": drill.name,
        "claim": drill.claim,
        "path": drill.path,
        "command": list(drill.command),
        "expected": drill.diagnostic,
    }
    base_exit, base_out = _run(drill.command, copy)
    record["baseline_exit"] = base_exit
    if base_exit != 0:
        record |= {"ok": False, "error": "baseline not green", "output": base_out[-3000:]}
        return record
    text = original.decode()
    if text.count(drill.old) != 1:
        record |= {"ok": False, "error": f"mutation anchor found {text.count(drill.old)} times, expected 1"}
        return record
    lock = copy / "uv.lock"
    lock_bytes = lock.read_bytes()
    committed = False
    try:
        target.write_text(text.replace(drill.old, drill.new), encoding="utf-8")
        record["mutated_sha256"] = _sha(target)
        if drill.prepare is not None:
            drill.prepare(copy)
            committed = drill.prepare is _commit_all
        mutated_exit, mutated_out = _run(drill.command, copy)
    finally:
        if committed:
            _restore_git(copy)
        target.write_bytes(original)
        lock.write_bytes(lock_bytes)
        (copy / ".r.txt").unlink(missing_ok=True)
    record["mutated_exit"] = mutated_exit
    match = re.search(drill.diagnostic, mutated_out)
    record["observed"] = match.group(0) if match else None
    restored = _sha(target) == before
    after_exit, after_out = _run(drill.command, copy)
    record |= {"restored_exit": after_exit, "restored_identical": restored}
    record["ok"] = mutated_exit > 0 and match is not None and restored and after_exit == 0
    if not record["ok"]:
        record["output"] = (mutated_out if match is None else after_out)[-3000:]
    return record


def main() -> int:
    """Run the selected drills (default: all) and write the report."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("names", nargs="*", help="drills to run (default: all)")
    args = parser.parse_args()
    selected = [d for d in DRILLS if not args.names or d.name in args.names]
    unknown = set(args.names) - {d.name for d in DRILLS}
    if unknown or not selected:
        print(f"unknown drills: {sorted(unknown)}" if unknown else "no drills selected", file=sys.stderr)
        return 2
    results = []
    with tempfile.TemporaryDirectory(prefix="neodesk-drills-") as tmp:
        copy = Path(tmp)
        revision = _revision()  # of the tree copied now, which is what the drills run against
        _copy_repo(copy)
        for drill in selected:
            started = time.monotonic()
            record = run_drill(drill, copy)
            record["seconds"] = round(time.monotonic() - started, 1)
            record["source_revision"] = revision
            results.append(record)
            status = "caught" if record["ok"] else "FAILED"
            print(f"{status:7} {drill.name:24} {record.get('observed') or record.get('error', '')}", flush=True)
    REPORT.parent.mkdir(exist_ok=True)
    existing = json.loads(REPORT.read_text()) if REPORT.exists() and args.names else {"drills": {}}
    existing.pop("source_revision", None)  # each result names the revision it ran against (partial runs mix them)
    known = {d.name for d in DRILLS}  # a drill that was removed takes its old result with it
    existing["drills"] = {name: r for name, r in existing["drills"].items() if name in known}
    existing["drills"] |= {r["name"]: r for r in results}
    REPORT.write_text(json.dumps(existing, indent=2) + "\n", encoding="utf-8")
    failed = [r["name"] for r in results if not r["ok"]]
    print(
        f"{len(results) - len(failed)}/{len(results)} drills caught their defect"
        + (f"; failed: {failed}" if failed else "")
    )
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
