# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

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
import importlib
import json
import os
import re
import shutil
import statistics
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
COMMAND_TIMEOUT_S = 1200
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


SCREENSHOT_UNIT = (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "screenshot")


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


DRILLS = [
    Drill(
        "format",
        "ruff format --check rejects unformatted code",
        "tests/shards.py",
        "UNMEASURED_S = 1.0",
        "UNMEASURED_S   =   1.0",
        _just("format-check"),
        r"would be reformatted\s+--> tests/shards\.py",
    ),
    Drill(
        "lint",
        "ruff rejects an unused import",
        "tests/shards.py",
        "import json\n",
        "import json\nimport os\n",
        _just("lint"),
        r"F401 .*os",
    ),
    Drill(
        "typecheck",
        "mypy rejects a wrong return type",
        "tests/shards.py",
        "    return int(match[1]), int(match[2])",
        "    return str(match[1]), int(match[2]) + 0",
        _just("typecheck"),
        r'Incompatible return value type \(got\s+"tuple\[str, int\]",\s+expected "tuple\[int, int\]"\)',
    ),
    Drill(
        "vulture",
        "vulture rejects an unused function",
        "tests/shards.py",
        "UNMEASURED_S = 1.0  # a file's weight when nothing at all is measured\n",
        (
            "UNMEASURED_S = 1.0  # a file's weight when nothing at all is measured\n\n\n"
            'def _never_called() -> None:\n    """Unused."""\n'
        ),
        _just("deadcode"),
        r"unused function '_never_called'",
    ),
    Drill(
        "semgrep",
        "the project semgrep rules reject eval",
        "tests/shards.py",
        "    match = SHARD.fullmatch(text)\n",
        "    match = SHARD.fullmatch(eval(text))  # noqa: S307\n",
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
            "tests/shards.py",
        ),
        r"no-eval-exec",
    ),
    Drill(
        "gitleaks",
        "gitleaks rejects a committed AWS key",
        "tests/shards.py",
        "UNMEASURED_S = 1.0  # a file's weight when nothing at all is measured\n",
        f'UNMEASURED_S = 1.0\nAWS_KEY = "{FAKE_KEY}"\n',
        ("gitleaks", "git", "--redact", "--no-banner", "."),
        r"leaks found: [1-9]",
        prepare=_commit_all,
    ),
    Drill(
        "test-warm-dispatch",
        "The warm host (the native desktop process) rejects unknown commands by name",
        "crates/neodesk-core/src/ipc.rs",
        '        return reply_error(&format!("unknown command {}", pyrepr::string(&request.cmd)));',
        "        return reply_ok(&Value::Null).unwrap_or_default();",
        _pytest("tests/integration/test_warm.py"),
        r"DID NOT RAISE",
    ),
    Drill(
        "pip-audit",
        "pip-audit rejects a locked dependency with a known vulnerability",
        "pyproject.toml",
        "[dependency-groups]\ndev = [\n",
        '[dependency-groups]\ndev = [\n    "jinja2==2.11.2",\n',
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
        "[dependency-groups]\ndev = [\n",
        '[dependency-groups]\ndev = [\n    "jinja2==2.11.2",\n',
        ("osv-scanner", "scan", "source", "--lockfile", "uv.lock"),
        r"jinja2\s*\|\s*2\.11\.2",
        prepare=_relock,
    ),
    Drill(
        "shellcheck",
        "shellcheck rejects an unchecked cd in the PKGBUILD",
        "packaging/arch/PKGBUILD",
        '\tcd "$pkgname-$pkgver" || exit 1\n\tlocal target_dir="${NEODESK_CARGO_TARGET_DIR:-target}"',
        '\tcd "$pkgname-$pkgver"\n\tlocal target_dir="${NEODESK_CARGO_TARGET_DIR:-target}"',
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
        "      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1\n"
        "        with:\n"
        "          persist-credentials: false\n"
        "          fetch-depth: 0\n"
        "      - name: Prepare the container\n"
        "        run: packaging/ci-prepare.sh\n"
        "      - name: Format",
        "      - uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1\n"
        "        with:\n"
        "          fetch-depth: 0\n"
        "      - name: Prepare the container\n"
        "        run: packaging/ci-prepare.sh\n"
        "      - name: Format",
        ("zizmor", "--offline", "--min-severity=low", ".github/workflows"),
        r"artipacked",
    ),
    Drill(
        "viewer-packaged",
        "the viewer test rejects a package without the viewer's desktop entry",
        "packaging/arch/PKGBUILD",
        "\tinstall -Dm644 data/applications/org.neodesk.ImageViewer.desktop \\\n"
        '\t\t"$pkgdir/usr/share/applications/org.neodesk.ImageViewer.desktop"\n',
        "",
        _pytest("tests/unit/test_explorer_packaging.py", "-k", "viewer_desktop_entry"),
        r"FAILED .*test_the_package_installs_the_viewer_desktop_entry",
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
        "native-index-replaced-folder",
        "AC-INDEX-1 (native): nothing of a folder stays in the index when another one takes its name at once",
        "crates/neodesk-indexer/src/service.rs",
        "            self.removals_below.insert(path.to_owned());\n        }\n",
        "        }\n",
        _pytest("tests/integration/test_indexer_follow.py", "-k", "replaced_at_once"),
        r"plan\.txt went with the old folder",
    ),
    Drill(
        "native-index-removal-cost",
        "AC-INDEX-4 (native): removing a file does not read the whole index",
        "crates/neodesk-indexer/src/store.rs",
        'const REMOVE_BELOW: &str = "DELETE FROM entries WHERE path > ? AND path < ?";',
        'const REMOVE_BELOW: &str = "DELETE FROM entries WHERE substr(path, 1) > ? AND substr(path, 1) < ?";',
        ("cargo", "test", "-p", "neodesk-indexer", "--lib"),
        r"a_change_does_not_read_the_whole_index",
    ),
    Drill(
        "native-index-scan-writes",
        "AC-INDEX-4 (native): a scan writes only what is different",
        "crates/neodesk-indexer/src/store.rs",
        "     WHERE lname <> excluded.lname OR is_dir",
        "     WHERE lname = excluded.lname OR is_dir",
        ("cargo", "test", "-p", "neodesk-indexer", "--lib"),
        r"nothing changed",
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
        "the native index builds a clean user_version 0 schema",
        "crates/neodesk-indexer/src/store.rs",
        "CREATE TABLE IF NOT EXISTS entries (\n    path   TEXT PRIMARY KEY,",
        "PRAGMA user_version = 9;\nCREATE TABLE IF NOT EXISTS entries (\n    path   TEXT PRIMARY KEY,",
        _pytest("tests/integration/test_indexer_native.py", "-k", "clean_schema"),
        r"FAILED .*test_native_indexer_builds_clean_schema_and_answers_unicode_queries",
    ),
    Drill(
        "native-index-replies",
        "the native indexer's socket answers status with its watched count",
        "crates/neodesk-indexer/src/service.rs",
        '            "watched": self.watches.followed(),',
        '            "watching": self.watches.followed(),',
        _pytest("tests/integration/test_indexer_native.py", "-k", "socket"),
        r"FAILED .*test_the_socket_handles_valid_and_malformed_requests",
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
        "`neodesk indexer serve` (the unit's command) runs the native indexer, not the Python command",
        "crates/neodesk/src/main.rs",
        "        Native::Indexer(words) => return beside(INDEXER, words),",
        "        Native::Indexer(_) => return hand_over(args),",
        _pytest("tests/integration/test_indexer_service.py", "-k", "missing and native"),
        r"neodesk: unrecognized command or arguments: indexer serve",
    ),
    Drill(
        "index-low-priority",
        "the file index runs at low CPU and idle I/O priority",
        "data/systemd/neodesk-indexer.service",
        "Nice=10\n",
        "Nice=0\n",
        ("cargo", "test", "--locked", "-p", "neodesk-core", "--test", "systemd_units", "indexer_runs_at_low_priority"),
        r"indexer_runs_at_low_priority.*FAILED",
    ),
    Drill(
        "systemd-session-units-stay-in-neodesk-session",
        "NeoDesk user units bind to neodesk-session.target and stay out of other desktops (#518)",
        "data/systemd/neodesk-warm.service",
        "WantedBy=neodesk-session.target",
        "WantedBy=graphical-session.target",
        (
            "cargo",
            "test",
            "--locked",
            "-p",
            "neodesk-core",
            "--test",
            "systemd_units",
            "user_units_define_exact_commands_and_session_lifetimes",
        ),
        r"user_units_define_exact_commands_and_session_lifetimes.*FAILED",
    ),
    Drill(
        "autostart-setup-stays-in-neodesk-session",
        "neodesk-setup autostart restricts itself to OnlyShowIn=neodesk so other desktops never launch it (#518)",
        "data/autostart/neodesk-setup.desktop",
        "OnlyShowIn=neodesk;\n",
        "",
        (
            "cargo",
            "test",
            "--locked",
            "-p",
            "neodesk-core",
            "--test",
            "systemd_units",
            "session_desktop_and_autostart_scope_neodesk_entries",
        ),
        r"session_desktop_and_autostart_scope_neodesk_entries.*FAILED",
    ),
    Drill(
        "rust-tests-read-their-own-tree",
        "a Rust test reads the files of the tree it runs in, not of the tree it was compiled in",
        "crates/neodesk-core/tests/conformance.rs",
        'Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap())',
        'Path::new(env!("CARGO_MANIFEST_DIR"))',
        _pytest("tests/unit/test_rust_tests.py"),
        r"FAILED tests/unit/test_rust_tests.py::test_no_test_has_the_path_of_its_tree_built_in",
    ),
    Drill(
        "indexer-command-refusal",
        "`neodesk indexer rebuild` reports a refusal (an invalid config) as a message, not a traceback",
        "crates/neodesk-indexer/src/main.rs",
        '        Err(err) => {\n            complain("neodesk", &err.to_string());\n            EXIT_FAILED\n        }',
        '        Err(err) => {\n            complain("error", &err.to_string());\n            EXIT_FAILED\n        }',
        _pytest("tests/integration/test_indexer_service.py", "-k", "settings_rebuild and native"),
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
        "native-theme-skips-absent-hyprland",
        "theme apply skips Hyprland cleanly when hyprland.lua does not exist, even over SSH (#369)",
        "crates/neodesk-core/src/theme/apply.rs",
        "        if !surface.present(ctx) {\n            continue;\n        }\n",
        "        let _ = surface.present(ctx);\n",
        _core_test("theme_apply", "hyprland_is_skipped_when_hyprland_lua_is_absent"),
        r"hyprland_is_skipped_when_hyprland_lua_is_absent.*FAILED",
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
        "        if self.filename.is_empty() || !self.shown {",
        "        if self.filename.is_empty() || (false && !self.shown) {",
        _core_test("desktop_entries_conformance"),
        r"installed apps in hyprland",
    ),
    Drill(
        "native-spawn-reaps",
        "the native launching tests reject a started program left as a zombie",
        "crates/neodesk-core/src/launching.rs",
        "    let mut child = command.spawn()?;\n"
        '    std::thread::Builder::new().name("neodesk-reaper".to_owned()).spawn(move || {\n'
        "        let _ = child.wait(); // holds the process until it ends, then collects it",
        "    let child = command.spawn()?;\n"
        '    std::thread::Builder::new().name("neodesk-reaper".to_owned()).spawn(move || {\n'
        "        drop(child);",
        _core_test("launching", "spawn_wraps_in_a_user_scope"),
        r"assertion failed: spin\(",
    ),
    Drill(
        "native-reveal-fallback",
        "the native launching tests reject a reveal that opens nothing when the file manager is not there",
        "crates/neodesk-core/src/launching.rs",
        "    if shown.is_ok() {",
        "    if shown.is_ok() || shown.is_err() {",
        _core_test("launching", "reveal_"),
        r'\["gio", "open", "/home/u/Documents"\]',
    ),
    Drill(
        "native-command-runs-shell",
        "`neodesk warm` (the unit's command) runs the native desktop process, not the Python command",
        "crates/neodesk/src/main.rs",
        "        Native::Warm => return beside(SHELL, &[]),",
        "        Native::Warm => return hand_over(args),",
        _pytest("tests/integration/test_warm.py", "-k", "native_desktop"),
        r"neodesk: unrecognized command or arguments: warm",
    ),
    Drill(
        "shell-removes-its-socket",
        "the desktop process removes its socket when it stops",
        "crates/neodesk-shell/src/main.rs",
        "    serving_source.remove(); // the socket goes with the last reference to it, which this watch held\n",
        "",
        _pytest("tests/integration/test_warm.py", "-k", "ping_answers"),
        r"the host must remove its socket on exit",
    ),
    Drill(
        "shell-answers-the-osd",
        "the desktop process answers the key OSD itself (it is no longer handed to the Python part)",
        "crates/neodesk-shell/src/shell.rs",
        '                "osd".to_owned(),\n',
        '                "osd-native".to_owned(),\n',
        _pytest("tests/integration/test_warm.py", "-k", "key_osd"),
        r"unknown command 'osd'",
    ),
    Drill(
        "shell-answers-the-power-menu",
        "the desktop process answers the power key itself (it is no longer handed to the Python part)",
        "crates/neodesk-shell/src/shell.rs",
        '            "power-menu".to_owned(),\n',
        '            "power-menu-native".to_owned(),\n',
        _pytest("tests/integration/test_warm.py", "-k", "power_menu"),
        r"unknown command 'power-menu'",
    ),
    Drill(
        "power-menu-as-fuzzel",
        "the native power menu draws fuzzel's pixels in fuzzel's place",
        "crates/neodesk-shell/src/power_menu/render.rs",
        "const SELECTION_RADIUS: i32 = 8;",
        "const SELECTION_RADIUS: i32 = 7;",
        _pytest("tests/ui/test_shell_power_menu.py", "-k", "pixel_for_pixel"),
        r"pictures in .*shots",
    ),
    Drill(
        "power-menu-conformance",
        "the native power menu's search orders the matches as the reference's does, key by key",
        "crates/neodesk-shell/src/power_menu/model.rs",
        "(std::cmp::Reverse(m.score()), !m.at_word(), m.spans.len(), m.spans[0].0, m.entry.title.chars().count())",
        "(std::cmp::Reverse(m.score()), false, m.spans.len(), m.spans[0].0, m.entry.title.chars().count())",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--test", "power_menu_conformance"),
        r"the_search_finds_and_orders_lines_as_the_reference_does",
    ),
    Drill(
        "session-end-skips-helper-windows",
        "the desktop hears which windows only help their app, so that the end of the session doesn't wait for them",
        "crates/neodesk-comp/src/state.rs",
        "        wire.auxiliary = m.is_auxiliary_tiny();\n",
        "",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "fixed_size_dialogs"),
        r"fixed_size_dialogs_and_tiny_helper_windows_preserve_geometry",
    ),
    Drill(
        "session-end-asks-once",
        "an app that refuses to close is asked once, not with every look at the windows",
        "crates/neodesk-shell/src/session_end.rs",
        "filter(|w| self.to_ask.remove(&w.address))",
        "filter(|w| self.to_ask.contains(&w.address))",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "session_end::tests"),
        r"every_window_is_asked_once_and_the_question_of_an_app_never",
    ),
    Drill(
        "session-end-keeps-the-keyboard-off-anyway",
        "Enter on the panel never shuts the PC down in the middle of an installation, however often it opens",
        "crates/neodesk-shell/src/session_end.rs",
        "        if !self.inner.window.is_visible() {\n"
        "            layer::place_on_active_target(&self.inner.window, &mut self.inner.place.borrow_mut());\n"
        "            self.inner.window.present();\n"
        "        }\n"
        "        // Enter is no way to lose work by accident. A window that is not shown yet would forget this.\n"
        "        cancel.grab_focus();\n",
        "        cancel.grab_focus();\n"
        "        if !self.inner.window.is_visible() {\n"
        "            layer::place_on_active_target(&self.inner.window, &mut self.inner.place.borrow_mut());\n"
        "            self.inner.window.present();\n"
        "        }\n",
        _pytest("tests/integration/test_session_end.py", "-k", "installation"),
        r"when the panel opened for the",
    ),
    Drill(
        "power-menu-locks-this-session",
        "Lock locks logind's `auto` session (the user's display session), as `loginctl lock-session` did",
        "crates/neodesk-services/src/power_actions.rs",
        'const CURRENT_SESSION: &str = "auto";',
        'const CURRENT_SESSION: &str = "self";',
        _pytest("tests/ui/test_shell_power_menu.py", "-k", "choices"),
        r"Enter on Lock locks the session",
    ),
    Drill(
        "shell-answers-the-switcher",
        "the desktop process answers the window switcher itself (it is no longer handed to the Python part)",
        "crates/neodesk-shell/src/shell.rs",
        '            "switcher".to_owned(),\n',
        '            "switcher-native".to_owned(),\n',
        _pytest("tests/integration/test_warm.py", "-k", "switcher"),
        r"unknown command 'switcher'",
    ),
    Drill(
        "switcher-starts-on-the-previous-window",
        "the switcher starts on the window you were on before, so the key then Enter switches back",
        "crates/neodesk-shell/src/switcher/model.rs",
        "        _ => Some(1),",
        "        _ => Some(0),",
        _pytest("tests/ui/test_shell_switcher.py"),
        r"and switches to the window you were on before",
    ),
    Drill(
        "switcher-conformance",
        "the grid's arrows move to the card drawn above or below, as the reference's do",
        "crates/neodesk-shell/src/switcher/model.rs",
        "    let shifted = round_even(col as f64 + offset(row) - offset(target));",
        "    let shifted = (col as f64 + offset(row) - offset(target)).round() as i64;",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--test", "switcher_conformance"),
        r"the_arrows_move_as_the_reference_moved",
    ),
    Drill(
        "osd-screen-never-dark",
        "the brightness key stops at the screen's floor: the screen never goes fully dark",
        "crates/neodesk-shell/src/osd/actions.rs",
        "const SCREEN_LOWEST: i64 = 2;",
        "const SCREEN_LOWEST: i64 = 0;",
        _pytest("tests/ui/test_shell_osd.py", "-k", "keys_change"),
        r"the screen stops at its floor, never dark",
    ),
    Drill(
        "osd-keys-work-without-the-desktop",
        "without the desktop process, `neodesk osd` makes the key's change natively",
        "crates/neodesk-shell/src/main.rs",
        "    match neodesk_shell::osd::without_host(action) {",
        "    match Ok::<(), String>(()) {",
        _pytest("tests/ui/test_shell_osd.py", "-k", "keys_change"),
        r"without the desktop process the command lowers the volume itself",
    ),
    Drill(
        "osd-card-as-the-reference",
        "the native OSD's cards are the reference's, pixel for pixel",
        "crates/neodesk-shell/src/osd/card.rs",
        "border-radius: 20px; padding: 14px 18px; }",
        "border-radius: 20px; padding: 13px 18px; }",
        _pytest("tests/ui/test_shell_osd.py", "-k", "reference"),
        r"cards that differ from the reference",
    ),
    Drill(
        "osd-cards-conformance",
        "the native OSD's cards show what the Python reference's showed, case by case",
        "crates/neodesk-shell/src/osd/cards.rs",
        "const LOW_VOLUME: i64 = 34;",
        "const LOW_VOLUME: i64 = 33;",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--test", "osd_conformance"),
        r"every_card_shows_what_the_reference_showed",
    ),
    Drill(
        "shell-follows-the-config-file",
        "AC-THEME-2: the desktop process applies a config file written by Settings or by hand without a restart",
        "crates/neodesk-shell/src/shell.rs",
        "                surfaces.file_changed(changed);\n",
        "                drop((surfaces, changed));\n",
        _pytest("tests/ui/test_shell_theme.py"),
        r"a theme written into the file reaches every surface too",
    ),
    Drill(
        "shell-animations-reach-the-dock",
        "the Animations setting reaches the running native dock",
        "crates/neodesk-shell/src/shell.rs",
        "        self.dock.set_reduced_motion(!full_anim); // All applications",
        "        // All applications",
        _pytest("tests/ui/test_shell_dock.py", "-k", "animations_setting"),
        r"the Animations setting reaches the running dock: False",
    ),
    Drill(
        "sheet-reduced-motion-at-once",
        "with reduced motion All applications appears at once, without the transition",
        "crates/neodesk-shell/src/dock/window.rs",
        "        if reduced {\n            self.inner.state.borrow_mut().sheet_p = 1.0;\n",
        "        if reduced && false {\n            self.inner.state.borrow_mut().sheet_p = 1.0;\n",
        _pytest("tests/ui/test_shell_apps.py", "-k", "reduced_motion"),
        r"the first frame is the sheet",
    ),
    Drill(
        "sheet-escape-beats-the-search",
        "Esc closes All applications while its search has the keyboard",
        "crates/neodesk-shell/src/dock/window.rs",
        "propagation_phase(gtk::PropagationPhase::Capture).build();",
        "propagation_phase(gtk::PropagationPhase::Bubble).build();",
        _pytest("tests/ui/test_shell_apps.py", "-k", "searches_filters"),
        r"Esc closes it",
    ),
    Drill(
        "shell-orb-every-frame",
        "the awake native orb draws every frame of a 60 Hz display",
        "crates/neodesk-shell/src/ui/orb.rs",
        "pub const FRAME_SLACK_US: f64 = 1000.0;",
        "pub const FRAME_SLACK_US: f64 = 0.0;",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "orb"),
        r"the_awake_orb_draws_every_frame_of_a_60_hz_display \.\.\. FAILED",
    ),
    Drill(
        "shell-launcher-latency",
        "the desktop process times a surface request's key to screen (`neodesk stats`)",
        "crates/neodesk-shell/src/shell.rs",
        "                surfaces.latency.watch(kind, &window(&surfaces), latency::started_of(args));\n",
        "                drop(window(&surfaces));\n",
        _pytest("tests/integration/test_warm.py", "-k", "latency"),
        r"KeyError: 'launcher'",
    ),
    Drill(
        "shell-looks-like-the-reference",
        "the native surfaces match the Python reference's pixels (the goldens)",
        "crates/neodesk-shell/src/launcher/window.rs",
        "const ICON_PX: i32 = 32;",
        "const ICON_PX: i32 = 30;",
        _pytest("tests/ui/test_shell_goldens.py"),
        r"'launcher-results': Difference",
    ),
    Drill(
        "cluster-a-refused-chunk-says-why",
        "the sender of a media chunk hears why a peer refused it before it had all of it (#470)",
        "crates/neodesk-core/src/cluster.rs",
        "        (Ok(line), _) => Ok((line, reader)),\n        (Err(_), Err(err)) =>",
        "        (Ok(line), Ok(())) => Ok((line, reader)),\n        (_, Err(err)) =>",
        (CARGO, "test", "-p", "neodesk-core", "--locked", "--lib", "cluster::tests::the_answer_of_a_peer"),
        r"the_answer_of_a_peer_that_reads_nothing_is_heard .*FAILED",
    ),
    Drill(
        "cluster-worker-says-it-listens-when-it-does",
        "a cluster worker that says it listens can be reached, also through its control socket (#483)",
        "crates/neodesk-core/src/cluster.rs",
        "    let unix_listener = control_sock_path.as_deref().and_then(bind_local_control_socket);\n"
        "    // Only now: who hears this may use either socket at once (#483).\n"
        "    if let Some(tx) = on_bound {\n"
        "        let _ = tx.send(Ok(local_addr));\n"
        "    }\n",
        "    if let Some(tx) = on_bound {\n"
        "        let _ = tx.send(Ok(local_addr));\n"
        "    }\n"
        "    std::thread::sleep(Duration::from_millis(50));\n"
        "    let unix_listener = control_sock_path.as_deref().and_then(bind_local_control_socket);\n",
        (CARGO, "test", "-p", "neodesk-core", "--locked", "--lib", "cluster::tests::local_control_socket"),
        r"local_control_socket_revokes_peer_rotates_secret_and_blocks_rejoin .*FAILED",
    ),
    Drill(
        "shell-the-resting-orb-has-no-ring",
        "the dock gives the ring of the keyboard's focus back together with the keyboard (#460)",
        "crates/neodesk-shell/src/dock/window.rs",
        "        self.inner.window.set_focus_visible(false);\n",
        "",
        _pytest("tests/ui/test_shell_goldens.py"),
        r"'launcher-empty': Difference",
    ),
    Drill(
        "shell-prompt-escape-cancels",
        "AC-NETWORK-1: Escape cancels the native agent prompt's question",
        "crates/neodesk-shell/src/ui/prompt.rs",
        "            if keyval == gtk::gdk::Key::Escape {\n",
        "            if keyval == gtk::gdk::Key::Escape && keyval == gtk::gdk::Key::Return {\n",
        _pytest("tests/ui/test_shell_prompt.py", "-k", "one_thing"),
        r"Escape cancels",
    ),
    Drill(
        "native-bar-flyout-focus-settles",
        "AC-BAR-6 (native): a flyout closes on focus loss only once the focus has really moved",
        "crates/neodesk-bar/src/flyouts/frame.rs",
        "                        if !inner.windows.borrow().is_empty() && !popup.is_active() && !pointer_on_ours {",
        "                        if !inner.windows.borrow().is_empty() {",
        _pytest("tests/ui/test_bar_outside_in.py", "-k", "sound and native"),
        r"leaves it open: False|test_the_sound_flyout\[native\] - StopI",
    ),
    Drill(
        "native-bar-tray-menu-read",
        "AC-BAR-3 (native): a tray item's menu is read from its GetLayout reply as it comes",
        "crates/neodesk-bar/src/tray.rs",
        "body.deserialize::<Structure<'_>>().ok()",
        "body.deserialize::<(u32, OwnedVariant)>().ok().and(None::<Structure<'_>>)",
        _pytest("tests/ui/test_bar_outside_in.py", "-k", "monitors and native"),
        r"the tray item's menu could not be read",
    ),
    Drill(
        "bar-test-apps-answer",
        "AC-BAR-3 (tests): fake apps answer the bar while a test looks at the screen, however long that takes",
        "tests/ui/bar_drive.py",
        "threading.Thread(target=loop.run, daemon=True)",
        "threading.Thread(target=time.sleep, args=(0,), daemon=True)",
        _pytest("tests/ui/test_harness.py", "-k", "fake_apps"),
        r"a fake app does not answer while the test is busy",
    ),
    Drill(
        "native-bar-tray-submenu-closes-safely",
        "AC-BAR-3 (native): moving off a tray submenu's item closes the submenu without crashing the bar",
        "crates/neodesk-bar/src/traymenu.rs",
        "                other.hide_submenu();",
        "                other.close_submenu();",
        _pytest("tests/ui/test_bar_outside_in.py", "-k", "tray_menu and native"),
        r"assert False|AssertionError",
    ),
    Drill(
        "native-bar-network-new-profile",
        "AC-BAR-6 (native): joining a new network waits for its new profile, as libnm does",
        "crates/neodesk-services/src/nm.rs",
        "        self.profile_read(profile.as_str()).await;",
        "        let _ = profile;",
        _pytest("tests/ui/test_bar_flyouts_outside_in.py", "-k", "network and native"),
        r"confirming adds a profile for it and connects: False",
    ),
    Drill(
        "native-bar-conformance",
        "the native bar's conformance cases reject a clock without Waybar's two spaces before the time",
        "crates/neodesk-bar/src/text.rs",
        'CLOCK_FORMAT: &str = "%a %b %d  %I:%M %p";',
        'CLOCK_FORMAT: &str = "%a %b %d %I:%M %p";',
        (CARGO, "test", "-p", "neodesk-bar", "--test", "bar_conformance"),
        r"panicked at",
    ),
    Drill(
        "native-bar-flyouts-swap",
        "the native bar swaps the open flyout for another item's with one click (the owner's decision, 2026-11-22)",
        "crates/neodesk-bar/src/bars.rs",
        "        if was_open.as_deref() == Some(item) {",
        "        if was_open.is_some() {",
        _pytest("tests/ui/test_bar_flyouts_outside_in.py", "-k", "swaps and native"),
        r"FAILED tests/ui/test_bar_flyouts_outside_in.py::test_a_click_on_another_item_swaps_the_flyouts\[native\]",
    ),
    Drill(
        "native-bar-icons-low-battery",
        "AC-BAR-ICONS: the status icon goldens reject a low battery drawn without its red fill",
        "crates/neodesk-bar/src/icons.rs",
        "        let low = percent <= LOW_PERCENT && !charging && !plugged;",
        "        let low = false;",
        _pytest("tests/ui/test_bar.py", "-k", "native_status_icons"),
        r"FAILED tests/ui/test_bar.py::test_the_native_status_icons_look_as_reviewed\[1\]",
    ),
    Drill(
        "native-bar-icons-spoken",
        "AC-BAR-ICONS: a status item is named by its state in words for screen readers",
        "crates/neodesk-bar/src/icons.rs",
        '            spoken: format!("Volume {} %{}", state.percent, if state.muted { ", muted" } else { "" }),',
        "            spoken: String::new(),",
        _pytest("tests/ui/test_bar_outside_in.py", "-k", "behaves and native"),
        r"drive\.item\(\"Vol(?: 100%)?\"\) is not None|the items say what Waybar said",
    ),
    Drill(
        "native-bar-text-hinted",
        "AC-BAR-1 (native): the native bar matches the reviewed picture to the pixel (GTK 3's antialiased text)",
        "crates/neodesk-bar/src/label.rs",
        "    options.set_antialias(antialias);",
        "    options.set_antialias(cairo::Antialias::None);",
        _pytest("tests/ui/test_bar.py", "-k", "native_bar_looks"),
        r"assert [1-9][0-9]* == 0",
    ),
    Drill(
        "native-bar-flyouts-look",
        "AC-BAR-6 (native): every native flyout matches desktop-menus' reviewed picture to the pixel",
        "crates/neodesk-services/src/theming.rs",
        "         padding: 16px 18px 14px 18px; color: #e0bfb8; backdrop-filter: blur(22px);",
        "         padding: 16px 18px 14px 19px; color: #e0bfb8; backdrop-filter: blur(22px);",
        _pytest("tests/ui/test_flyouts.py", "-k", "native"),
        r"flyouts that differ from desktop-menus' \(pixels\)",
    ),
    Drill(
        "native-bar-sound-default",
        "AC-BAR-6 (native): choosing an output in the sound flyout makes it the default",
        "crates/neodesk-services/src/audio.rs",
        '            plugin.emit_by_name("set-default-configured-node-name", &[&chosen.media_class, &chosen.name]);',
        "            !chosen.name.is_empty();",
        _pytest("tests/ui/test_bar_outside_in.py", "-k", "sound and native"),
        r"and makes that output the default: False",
    ),
    Drill(
        "native-bar-bluetooth-told",
        "AC-BAR-6 (native): connecting a Bluetooth device is told as Blueman's menu told it",
        "crates/neodesk-bar/src/bluez.rs",
        'format!("Connected to {name}")',
        'format!("Connected {name}")',
        _pytest("tests/ui/test_bar_flyouts_outside_in.py", "-k", "bluetooth and native"),
        r"choosing a paired device connects it, and says so: False",
    ),
    Drill(
        "shell-launcher-rows-named",
        "a screen reader hears each launcher result by what it says (the rows are named list items)",
        "crates/neodesk-shell/src/launcher/window.rs",
        "            .accessible_role(gtk::AccessibleRole::ListItem)\n",
        "",
        _pytest("tests/ui/test_shell_launcher.py", "-k", "named_and_reachable"),
        r"Calculator, Application",
    ),
    Drill(
        "shell-warmup-follow-ups-first",
        "a start-up step's own follow-ups run before the rest of the start-up work (one step per turn)",
        "crates/neodesk-shell/src/ui/warmup.rs",
        "            queue.insert(index, step);",
        "            let _ = index;\n            queue.push_back(step);",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "warmup"),
        r"steps_run_one_per_turn_in_order_and_a_steps_follow_ups_come_before_the_rest",
    ),
    Drill(
        "services-capture-whole-picture",
        "native Wayland window capture converts full XRGB8888 rows to RGB PPM cleanly",
        "crates/neodesk-services/src/capture.rs",
        "            ShmPixelFormat::Xrgb8888 | ShmPixelFormat::Argb8888 => {\n"
        "                for px in row.as_chunks::<4>().0 {\n"
        "                    out.extend_from_slice(&[px[2], px[1], px[0]]);",
        "            ShmPixelFormat::Xrgb8888 | ShmPixelFormat::Argb8888 => {\n"
        "                for px in row.as_chunks::<4>().0 {\n"
        "                    out.extend_from_slice(&[px[0], px[1], px[2]]);",
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "capture"),
        r"shm_to_ppm_converts_xrgb_xbgr_and_flips_y_cleanly",
    ),
    Drill(
        "shell-rehearse-parts-only",
        "the drawings made ahead are parts of a surface, never all of it at once (each a short step)",
        "crates/neodesk-shell/src/ui/rehearse.rs",
        "        Some(gtk::graphene::Rect::new(x, y, half_w, half_h)),",
        "        None,",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "rehearse"),
        r"every view is a part, never the whole drawing",
    ),
    Drill(
        "session-guard-leak",
        "a test that leaves a process running fails, and the process is killed (tests/sandbox.py, tests/conftest.py)",
        "tests/unit/test_sandbox.py",
        "    finally:\n        sandbox.stop(daemon)\n",
        "    finally:\n        pass\n",
        _pytest("tests/unit/test_sandbox.py", "-k", "finished_daemon"),
        r"the test left processes running \(killed now\):\n\s+\d+ \S*dbus-daemon --config-file=",
    ),
    Drill(
        "session-guard-real-runtime",
        "a test that starts a process with the owner's real runtime folder is refused before the process starts",
        "tests/unit/test_sandbox.py",
        "CHILD_ENV: dict[str, str] = {}",
        'CHILD_ENV: dict[str, str] = {"XDG_RUNTIME_DIR": str(sandbox.REAL_RUNTIME)}',
        _pytest("tests/unit/test_sandbox.py", "-k", "private_child_starts"),
        r"SandboxError: a test tried to start /usr/bin/env with the owner's real session: XDG_RUNTIME_DIR=/run/user/\d",
    ),
    Drill(
        "session-guard-dies-with-parent",
        "a daemon a test process starts dies when that process is killed outright (a mutation worker's CPU limit)",
        "tests/sandbox.py",
        'DIE_WITH_PARENT = (SETPRIV, "--pdeathsig", "KILL", "--")',
        'DIE_WITH_PARENT = (SETPRIV, "--pdeathsig", "clear", "--")',
        _pytest("tests/unit/test_sandbox.py", "-k", "dies_with_the_process"),
        r"the daemon outlived the killed worker",
    ),
    Drill(
        "session-guard-finds-orphans",
        "a process orphaned by a test (out of its tree) is found by the run's marker, so the guard sees it",
        "tests/sandbox.py",
        "    if marker:\n",
        "    if not marker:\n",
        _pytest("tests/unit/test_sandbox.py", "-k", "leftovers_are_found"),
        r"Right contains one more item: '/usr/bin/sleep 62'",
    ),
    Drill(
        "settings-native-unwritable-config",
        "the native Settings explains a change it cannot save and tells the running surfaces nothing",
        "crates/neodesk-shell/src/settings/context.rs",
        "        })?;\n        self.out.send(Effect::ConfigSaved",
        "        });\n        self.out.send(Effect::ConfigSaved",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "settings::context"),
        r"a_config_that_cannot_be_written_is_a_setting_error_and_nothing_is_told",
    ),
    Drill(
        "settings-unknown-page",
        "`neodesk settings PAGE` with a page that does not exist opens nothing (native and Python)",
        "crates/neodesk-shell/src/settings/window.rs",
        "            return Err(unknown_page(page_id));\n",
        "            self.inner.surface.open();\n            return Err(unknown_page(page_id));\n",
        _pytest("tests/ui/test_shell_settings.py", "-k", "opening and native"),
        r"an unknown page opens nothing",
    ),
    Drill(
        "settings-looks-as-the-reference",
        "every Settings page is the reference's, pixel for pixel",
        "crates/neodesk-shell/src/settings/page.rs",
        "pub const ROW_SPACING: i32 = 12;",
        "pub const ROW_SPACING: i32 = 11;",
        _pytest("tests/ui/test_settings_goldens.py"),
        r"pictures in|the same scenes, each page as long as the reference's",
    ),
    Drill(
        "settings-writes-as-the-reference",
        "the same changes in Settings write the same files and reach the same tools and services as the reference",
        "crates/neodesk-shell/src/settings/page.rs",
        "                        page.set(id, Input::Bool(switch.is_active()));",
        "                        page.set(id, Input::Bool(!switch.is_active()));",
        _pytest("tests/ui/test_shell_settings.py", "-k", "same_files"),
        r"the same files, byte for byte",
    ),
    Drill(
        "settings-arrangement-snaps",
        "a screen dropped in the arrangement lands touching another, as the reference's maths places it",
        "crates/neodesk-shell/src/settings/arrangement.rs",
        "pub const ALIGN_PX: i64 = 64;",
        "pub const ALIGN_PX: i64 = 32;",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "settings::arrangement"),
        r"a_screen_dropped_on_another_lands_beside_it",
    ),
    Drill(
        "settings-meter-ends-with-the-process",
        "the input meter's recorder ends with the desktop process instead of listening on (native)",
        "crates/neodesk-shell/src/settings/connected/backends/sound.rs",
        '        command.args(["--pdeathsig", "TERM", "--"]).arg(tool);',
        '        command.args(["--"]).arg(tool);',
        _pytest("tests/ui/test_shell_settings.py", "-k", "stops_with and native"),
        r"the recorder went with it",
    ),
    Drill(
        "settings-one-sheet-size",
        "every page keeps the sheet at its one fixed width instead of shrinking or growing per page",
        "crates/neodesk-shell/src/settings/window.rs",
        "        sheet_ref.set_size_request(sw, sh);\n",
        "        sheet_ref.set_size_request(-1, sh);\n",
        _pytest("tests/ui/test_settings_goldens.py", "-k", "one_size"),
        r"assert \{",
    ),
    Drill(
        "settings-keyboard-follows-the-page",
        "the keyboard leaves a page that goes away instead of typing into it unseen (native)",
        "crates/neodesk-shell/src/settings/window.rs",
        "            // so stray keystrokes never filter the sidebar unexpectedly (click Search or press Ctrl+F"
        " to search).\n"
        "            row.grab_focus();\n",
        "            // so stray keystrokes never filter the sidebar unexpectedly (click Search or press Ctrl+F"
        " to search).\n"
        "            drop(row);\n",
        _pytest("tests/ui/test_shell_settings.py", "-k", "keyboard_follows and native"),
        r"AssertionError",
    ),
    Drill(
        "settings-writes-the-reference-files",
        "a change saved by Settings is the reference's, byte for byte (the idle settings' header)",
        "crates/neodesk-services/src/idle.rs",
        '"# Written by NeoDesk Settings (Power and Lock & login). Change it there."',
        '"# Written by NeoDesk Settings (Power and Lock and login). Change it there."',
        _pytest("tests/ui/test_shell_settings.py", "-k", "same_files"),
        r"the same files, byte for byte",
    ),
    Drill(
        "settings-first-opening-shows-the-page-asked-for",
        "the first opening shows the page asked for, not the sidebar's first row's page once that is read (native)",
        "crates/neodesk-shell/src/settings/window.rs",
        "        let page = page_id.map_or_else(|| self.asked().1, str::to_owned);\n",
        "        let page = PAGES[0].id.to_owned();\n",
        _pytest("tests/ui/test_shell_settings.py", "-k", "opening_switching and native"),
        r"is on the privacy page",
    ),
    Drill(
        "settings-a-page-shows-with-its-values",
        "a page asked for before it has been read is shown once its first reading is in (native)",
        "crates/neodesk-shell/src/settings/page.rs",
        "        if self.inner.built.get() {\n            self.inner.ready.set(true);",
        "        if self.inner.built.get() {\n            self.inner.ready.set(false);",
        _pytest("tests/ui/test_shell_settings.py", "-k", "opening_switching and native"),
        r"is on the privacy page",
    ),
    Drill(
        "settings-requests-in-a-row",
        "a request after an opening still being read answers as the Python window did (another page stays open)",
        "crates/neodesk-shell/src/settings/window.rs",
        "        Some((present, page)) => (is_open || present, page.to_owned()),",
        "        Some((_, page)) => (is_open, page.to_owned()),",
        (
            CARGO,
            "test",
            "-p",
            "neodesk-shell",
            "--locked",
            "--lib",
            "pending_open_counts_as_open_for_follow_up_requests",
        ),
        r"pending_open_counts_as_open_for_follow_up_requests \.\.\. FAILED",
    ),
    Drill(
        "settings-password-agent-only-with-root",
        "the password agent registers only with a NetworkManager run by root, as libnm's (no message on a page)",
        "crates/neodesk-shell/src/settings/connected/backends/password_agent.rs",
        "if uid != Some(network_manager_uid) || appeared",
        "if uid.is_none() || appeared",
        _pytest("tests/ui/test_shell_settings.py", "-k", "agents_register and native"),
        r"no password agent registered with a NetworkManager that is not root's",
    ),
    Drill(
        "settings-password-agent-only-with-root-dbus",
        "the password agent neither registers with, reports on nor answers a NetworkManager of another account",
        "crates/neodesk-shell/src/settings/connected/backends/password_agent.rs",
        "if uid != Some(network_manager_uid) || appeared",
        "if uid.is_none() || appeared",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--test", "settings_connected_dbus", "run_by_its_account"),
        r"the_password_agent_registers_only_with_a_networkmanager_run_by_its_account",
    ),
    Drill(
        "settings-goldens-end-of-page",
        "a page ends where a scroll changed only what the pictures leave out (the fading scrollbar)",
        "tests/ui/settings_goldens.py",
        "    return masked(before, scene, found).pixels == masked(after, scene, found).pixels",
        "    return before.pixels == after.pixels",
        _pytest("tests/ui/test_settings_goldens.py", "-k", "ends_where"),
        r"assert False",
    ),
    Drill(
        "settings-keep-awake-is-the-units-native",
        "Settings' Keep awake shows the one state, the user unit's, as the bar's flyout does (14 days apart live)",
        "crates/neodesk-shell/src/settings/system/backends/power.rs",
        "        self.awake.state.get().is_some()\n",
        "        false\n",
        _pytest("tests/ui/test_keep_awake.py", "-k", "native"),
        r"an open page follows the unit",
    ),
    Drill(
        "settings-agents-at-start",
        "Settings' agents register as the process starts, not when the start-up queue reaches its overlay",
        "crates/neodesk-shell/src/settings/service.rs",
        "            run(dirs, Outbox::new(effects), pages, received);",
        "            std::thread::sleep(std::time::Duration::from_secs(3)); // as late as the start-up queue\n"
        "            run(dirs, Outbox::new(effects), pages, received);",
        _pytest("tests/ui/test_shell_settings.py", "-k", "from_the_start"),
        r"the pairing agent registered [\d.]+ s after start",
    ),
    Drill(
        "settings-one-hyprland-store",
        "the dock key is bound in the Hyprland settings Settings changes, so a Settings change keeps it",
        "crates/neodesk-shell/src/settings/mod.rs",
        "            crate::shell::bind_own_keys(&mut shared.hypr.borrow_mut(), &wake_key);",
        "            crate::shell::bind_own_keys(&mut Shared::new(desktop).hypr.borrow_mut(), &wake_key);",
        _pytest("tests/ui/test_shell_settings.py", "-k", "same_files"),
        r"the native process's own keys|the same files, byte for byte",
    ),
    Drill(
        "settings-list-refresh-keeps-focus-and-password",
        "live Settings refreshes keep half-typed row passwords, focus, and scroll position (#362)",
        "crates/neodesk-shell/src/settings/page.rs",
        (
            "    if let Some((old_idx, focused_widget)) = leaving_focus\n"
            "        && let Some(target) = focus_on_leave(old_idx, &focused_widget)\n"
            "    {\n"
            "        target.grab_focus();\n"
            "    }\n"
        ),
        "    let _ = (&leaving_focus, &focus_on_leave);\n",
        _pytest("tests/ui/test_shell_settings.py", "-k", "list_refresh_keeps_password_focus_and_scroll_position"),
        r"FAILED tests/ui/test_shell_settings.py::test_list_refresh_keeps_password_focus_and_scroll_position",
    ),
    Drill(
        "settings-held-enter-never-confirms-uninstall",
        "holding Enter on Uninstall switches to Really uninstall without confirming by key repeat (#362)",
        "crates/neodesk-shell/src/settings/page.rs",
        (
            "            if activates && weak.upgrade().is_some_and(|inner| inner.last_key_was_repeat.get()) {\n"
            "                return glib::Propagation::Stop;\n"
            "            }\n"
        ),
        "            let _ = (activates, &weak);\n",
        _pytest("tests/ui/test_shell_settings.py", "-k", "held_enter_on_uninstall_does_not_confirm_really_uninstall"),
        r"held Return auto-confirmed uninstall|first press armed Really uninstall",
    ),
    Drill(
        "settings-messages-dismiss-and-clear",
        "Settings error banners clear when closing or switching pages and notices auto-dismiss (#363)",
        "crates/neodesk-shell/src/settings/page.rs",
        (
            "            self.clear_highlight();\n"
            "            self.show_message(None);\n"
            "            self.inner.keys_held.borrow_mut().clear();\n"
        ),
        ("            self.clear_highlight();\n            self.inner.keys_held.borrow_mut().clear();\n"),
        _pytest("tests/ui/test_shell_settings.py", "-k", "messages_clear_and_saved_text_field_updates_while_focused"),
        r"error survived switching|error came back after closing",
    ),
    Drill(
        "settings-saved-field-updates-while-focused",
        "saving a Settings text field re-reads its value while the field still has keyboard focus (#364)",
        "crates/neodesk-shell/src/settings/service.rs",
        "                    editing.retain(|id| *id != control);\n",
        "                    let _ = &control;\n",
        (
            CARGO,
            "test",
            "--locked",
            "-p",
            "neodesk-shell",
            "--lib",
            "settings::service::tests::set_rereads_focused_text_field_when_saved_and_preserves_when_refused",
        ),
        r"set_rereads_focused_text_field_when_saved_and_preserves_when_refused.*FAILED",
    ),
    Drill(
        "settings-empty-group-shows-its-text",
        "a Settings group without content says so from the start (No app is playing sound)",
        "crates/neodesk-shell/src/settings/service.rs",
        "            let mut structure_changed = prev.is_none();\n",
        "            let mut structure_changed = false;\n",
        (
            CARGO,
            "test",
            "--locked",
            "-p",
            "neodesk-shell",
            "--lib",
            "settings::service::tests::an_empty_group_is_told_with_its_first_reading",
        ),
        r"an_empty_group_is_told_with_its_first_reading",
    ),
    Drill(
        "settings-group-refreshes-stream-closures",
        "dynamic Settings groups refresh underlying closures under kept ControlIds when labels match (#362)",
        "crates/neodesk-shell/src/settings/service.rs",
        "                    built.controls.insert(existing.id, control);\n",
        "                    let _ = control;\n",
        (
            CARGO,
            "test",
            "--locked",
            "-p",
            "neodesk-shell",
            "--lib",
            "settings::service::tests::group_keeps_control_ids_and_replaces_stale_stream_closures",
        ),
        r"group_keeps_control_ids_and_replaces_stale_stream_closures.*FAILED",
    ),
    Drill(
        "settings-duplicate-title-retires-action-ids",
        "rows with duplicate titles retire old ActionIds so a queued press cannot delete a surviving sibling (#362)",
        "crates/neodesk-shell/src/settings/service.rs",
        (
            "                let unique_stable = prev_title_counts.get(&row.title).copied() == Some(1)\n"
            "                    && new_title_counts.get(&row.title).copied() == Some(1);\n"
        ),
        "                let unique_stable = true;\n",
        (
            CARGO,
            "test",
            "--locked",
            "-p",
            "neodesk-shell",
            "--lib",
            "settings::service::tests::duplicate_title_rows_retire_old_action_ids_on_removal_and_reorder",
        ),
        r"duplicate_title_rows_retire_old_action_ids_on_removal_and_reorder.*FAILED",
    ),
    Drill(
        "settings-double-click-never-confirms-uninstall",
        "double-clicking Uninstall does not confirm Really uninstall within gtk-double-click-time (#362)",
        "crates/neodesk-shell/src/settings/page.rs",
        (
            "            if quiet_since.get().elapsed() < Duration::from_millis(double_click_ms) {\n"
            "                quiet_since.set(Instant::now());\n"
            "                blocked_ptr.set(true);\n"
            "                gesture.set_state(gtk::EventSequenceState::Claimed);\n"
            "            } else {\n"
        ),
        (
            "            if quiet_since.get().elapsed() < Duration::from_millis(0) {\n"
            "                let _ = (gesture, double_click_ms);\n"
            "                quiet_since.set(Instant::now());\n"
            "                blocked_ptr.set(true);\n"
            "            } else {\n"
        ),
        _pytest("tests/ui/test_shell_settings.py", "-k", "held_enter_on_uninstall_does_not_confirm_really_uninstall"),
        r"double-click auto-confirmed uninstall",
    ),
    Drill(
        "settings-search-follows-typing",
        "the app list follows the search while typing, without Enter (#443)",
        "crates/neodesk-shell/src/settings/page.rs",
        "        entry.connect_search_changed(look_up.clone());\n",
        "",
        _pytest("tests/ui/test_shell_settings.py", "-k", "the_app_list_follows_the_search_while_typing"),
        r"still lists the others",
    ),
    Drill(
        "settings-quick-clicks-never-confirm-uninstall",
        "a third quick click on Uninstall does not confirm it either (#391)",
        "crates/neodesk-shell/src/settings/page.rs",
        "                quiet_since.set(Instant::now());\n",
        "",
        _pytest("tests/ui/test_shell_settings.py", "-k", "really_uninstall_disarms_and_keeps_modify_aligned"),
        r"three rapid clicks 350 ms apart must leave Really uninstall armed|is not None",
    ),
    Drill(
        "settings-uninstall-question-ends",
        "Really uninstall goes back to Uninstall when nobody answers (#391)",
        "crates/neodesk-shell/src/settings/page.rs",
        ("            cancel_inner_message_timer(&self.inner);\n            self.schedule_confirm_disarm();\n"),
        "            cancel_inner_message_timer(&self.inner);\n",
        _pytest("tests/ui/test_shell_settings.py", "-k", "really_uninstall_disarms_and_keeps_modify_aligned"),
        r"Really uninstall did not disarm automatically after confirmation expiry",
    ),
    # Glass over a light wallpaper (the owner's report of 2026-11-23): tests/ui/test_glass.py on a nested Hyprland.
    Drill(
        "glass-power-menu-frost",
        "the power menu is frosted: a light wallpaper's detail is not readable through it",
        "crates/neodesk-shell/src/power_menu/window.rs",
        '.{FROST_CLASS} {{ backdrop-filter: blur({FROST_BLUR_PX}px); border-radius: {}px; }}",',
        '.{FROST_CLASS} {{ border-radius: {}px; }}",',
        _pytest("tests/ui/test_glass.py", "-k", "every_panel and desktop"),
        r"'power-menu': \['detail readable through the glass",
    ),
    Drill(
        "glass-power-menu-corners",
        "the power menu's frost keeps to its rounded window: no blur past its corners",
        "crates/neodesk-shell/src/power_menu/window.rs",
        "        render::BORDER_RADIUS\n",
        "        render::BORDER_RADIUS * 0\n",
        _pytest("tests/ui/test_glass.py", "-k", "every_panel and desktop"),
        r"'power-menu': \[[^\]]*frost outside every panel",
    ),
    Drill(
        "glass-theme-frost",
        "the theme's glass panels (launcher, All applications, Settings) are frosted",
        "crates/neodesk-core/src/theme/render/neodesk_css.rs",
        'else { format!("\\n  backdrop-filter: blur({blur_px}px);") };',
        "else { String::new() };",
        _pytest("tests/ui/test_glass.py", "-k", "every_panel and desktop"),
        r"'all-applications': \['detail readable through the glass",
    ),
    Drill(
        "glass-flyout-frost",
        "the bar's flyouts are frosted",
        "crates/neodesk-services/src/theming.rs",
        "         padding: 16px 18px 14px 18px; color: #e0bfb8; backdrop-filter: blur(22px);",
        "         padding: 16px 18px 14px 18px; color: #e0bfb8;",
        _pytest("tests/ui/test_glass.py", "-k", "every_panel and bar"),
        r"'flyout-audio-menu': \['detail readable through the glass",
    ),
    Drill(
        "glass-catcher-visible",
        "the open dock's click catcher draws nothing that shows",
        "crates/neodesk-shell/src/ui/layer.rs",
        'pub const CATCHER_BACKGROUND: &str = "rgba(0, 0, 0, 0.004)";',
        'pub const CATCHER_BACKGROUND: &str = "rgba(0, 0, 0, 0.08)";',
        _pytest("tests/ui/test_glass.py", "-k", "every_panel and desktop"),
        r"'dock-open': \['drawn outside every panel",
    ),
    Drill(
        "bar-no-tooltip-under-flyout",
        "no bar tooltip shows while a flyout is open (the swap's crossing re-armed it under the new flyout)",
        "crates/neodesk-bar/src/tooltip.rs",
        "            && !frame::any_open() // none while a flyout is on screen\n",
        "",
        _pytest("tests/ui/test_glass.py", "-k", "no_tooltip and native"),
        r"a tooltip under an open flyout",
    ),
    Drill(
        "all-apps-whole-rows",
        "All applications shows whole rows: every tile in view shows its name (native)",
        "crates/neodesk-shell/src/all_apps/sheet.rs",
        "        let height = GRID_ROWS * row - i32::try_from(spacing).unwrap_or(0); // no spacing under the last row",
        "        let height = GRID_ROWS * row - row / 3 - i32::try_from(spacing).unwrap_or(0);",
        _pytest("tests/ui/test_shell_apps.py", "-k", "whole_name and native"),
        r"tiles cut off by the grid's end",
    ),
    Drill(
        "launcher-keeps-clear-of-the-dock",
        "with many results the whole launcher keeps 120 px above the screen's bottom (native)",
        "crates/neodesk-shell/src/launcher/window.rs",
        "        inner.scroller.set_max_content_height(MIN_RESULTS_PX.max(inner.room.get() - chrome));",
        "        inner.scroller.set_max_content_height(MIN_RESULTS_PX.max(inner.room.get()));",
        _pytest("tests/ui/test_shell_launcher.py", "-k", "clear_of_the_dock and native"),
        r"inside the bottom 120 px",
    ),
    Drill(
        "launcher-hint-apart",
        "a line sets the launcher's hint apart from its results",
        "crates/neodesk-shell/src/launcher/window.rs",
        "padding-top: 6px; border-top: 1px solid rgba(255, 255, 255, 0.12); }",
        "padding-top: 6px; }",
        _pytest("tests/ui/test_shell_launcher.py", "-k", "clear_of_the_dock and native"),
        r"a line sets the hint apart",
    ),
    # File Explorer look spec (AC-FILES-0-1): the committed spec is what a fresh run of the extractor writes, and the
    # resolver keeps WinUI's lookup order.
    Drill(
        "files-look-spec-current",
        "the look-spec test rejects a committed spec that is not what the extractor writes from the pinned sources",
        "tests/conformance/files_look_spec.json",
        '"MultiplePaneWidthThreshold": "750"',
        '"MultiplePaneWidthThreshold": "751"',
        _pytest("tests/integration/test_files_look_spec.py", "-k", "committed_spec"),
        r"run python -m tests\.conformance\.make_files_look_spec and commit",
    ),
    Drill(
        "files-look-merge-order",
        "the resolver's tests reject a lookup where an earlier merged dictionary beats a later one (WinUI: last wins)",
        "tests/conformance/files_look.py",
        "        for merged in reversed(self.merged):",
        "        for merged in self.merged:",
        _pytest("tests/unit/test_files_look_spec.py", "-k", "overrides"),
        r"assert '14' == '15'",
    ),
    # File Explorer's stylesheet (THEME-01): XAML Thickness order is converted, and the committed tokens are the
    # generator's output.
    Drill(
        "files-style-thickness-order",
        "the style generator's tests reject a Thickness left in XAML's left,top,right,bottom order",
        "tests/conformance/make_files_style.py",
        '    return " ".join(px(v) for v in (top, right, bottom, left))',
        '    return " ".join(px(v) for v in (left, top, right, bottom))',
        _pytest("tests/unit/test_files_style.py", "-k", "thickness"),
        r"assert '4px 0 4px 0' == '0 4px 0 4px'",
    ),
    Drill(
        "files-style-current",
        "the stylesheet test rejects a committed token that is not what the generator writes from the look spec",
        "crates/neodesk-explorer/src/style/fluent.css",
        "  --App-Theme-AddressBar-BackgroundBrush: rgba(58, 58, 58, 0.451);",
        "  --App-Theme-AddressBar-BackgroundBrush: rgba(58, 58, 58, 0.5);",
        _pytest("tests/integration/test_files_style.py", "-k", "committed"),
        r"run python -m tests\.conformance\.make_files_style and commit fluent\.css",
    ),
    # File Explorer's icons (THEME-05): XAML path data fills even-odd unless it says F1, and the committed icons are
    # the converter's output.
    Drill(
        "files-icons-fill-rule",
        "the icon converter's tests reject XAML path data drawn with SVG's nonzero rule instead of XAML's even-odd",
        "tests/conformance/make_files_icons.py",
        '    return "nonzero" if NONZERO_PREFIX.match(data) else "evenodd"',
        '    return "nonzero"',
        _pytest("tests/unit/test_files_icons.py", "-k", "fill_rule"),
        r"""assert 'fill-rule="evenodd"' in""",
    ),
    Drill(
        "files-icons-current",
        "the icon test rejects a committed icon that is not what the converter writes from Files' ThemedIcon data",
        "crates/neodesk-explorer/icons/hicolor/scalable/actions/explorer-navback-symbolic.svg",
        'fill-rule="evenodd"',
        'fill-rule="nonzero"',
        _pytest("tests/integration/test_files_icons.py", "-k", "committed"),
        r"run python -m tests\.conformance\.make_files_icons and commit: \['explorer-navback-symbolic\.svg'\]",
    ),
    # File Explorer's branding rule (AC-FILES-6-5's scan): a label naming Files is caught.
    Drill(
        "explorer-branding-about-files",
        "the branding scan rejects a File Explorer string that names the product Files",
        "crates/neodesk-explorer/src/lib.rs",
        "// SPDX-License-Identifier: MIT",
        '// SPDX-License-Identifier: MIT\npub const ABOUT: &str = "About Files";',
        (".venv/bin/python", "-m", "tests.explorer_branding"),
        r"crates/neodesk-explorer/src/lib\.rs: names the product Files: 'About Files'",
    ),
    # File Explorer provenance (AC-FILES-0-2): a translation of an MPL-2.0 Files file marked MIT is named, and a
    # header naming the wrong licence for its source is caught against Files itself.
    Drill(
        "explorer-provenance-mpl-marked-mit",
        "the provenance check rejects a translation of an MPL-2.0 Files file marked MIT, naming the file",
        "crates/neodesk-explorer-core/src/options.rs",
        "// SPDX-License-Identifier: MPL-2.0",
        "// SPDX-License-Identifier: MIT",
        (".venv/bin/python", "tests/explorer_provenance.py"),
        r"crates/neodesk-explorer-core/src/options\.rs: translates the MPL-2\.0 file"
        r" src/Files\.App/Data/Enums/SortOption\.cs but is marked MIT",
    ),
    Drill(
        "explorer-provenance-source-licence",
        "the upstream check rejects a header that names an MPL-2.0 Files source as MIT",
        "crates/neodesk-explorer-core/src/grouping.rs",
        "src/Files.App/Data/Enums/GroupByDateUnit.cs (MIT)",
        "src/Files.App/Data/Enums/GroupOption.cs (MIT)",
        _pytest("tests/integration/test_explorer_provenance.py", "-k", "every_source"),
        r"grouping\.rs: src/Files\.App/Data/Enums/GroupOption\.cs is MPL-2\.0, not MIT",
    ),
    # File Explorer conformance (AC-FILES-0-3): the Rust core is held to Files run under .NET, and the committed
    # cases to a fresh run.
    Drill(
        "files-natural-leading-zeros",
        "the natural-sort conformance rejects equal numbers ordered without Files' leading-zeros rule",
        "crates/neodesk-explorer-core/src/natural.rs",
        "if second.len() < first.len() { Ordering::Less } else { Ordering::Greater }",
        "if second.len() < first.len() { Ordering::Greater } else { Ordering::Less }",
        (CARGO, "test", "-p", "neodesk-explorer-core", "--locked", "--test", "conformance", "every_pair"),
        r"\d+ of 8281 pairs differ",
    ),
    Drill(
        "files-natural-dotnet-tailoring",
        "the natural-sort conformance rejects ICU's order without .NET's kana and width rules",
        "crates/neodesk-explorer-core/src/culture.rs",
        "text.iter().any(|unit| self.places.contains_key(unit) || is_surrogate(*unit))",
        "text.is_empty() && text.iter().any(|unit| self.places.contains_key(unit) || is_surrogate(*unit))",
        (CARGO, "test", "-p", "neodesk-explorer-core", "--locked", "--test", "conformance", "every_pair"),
        r"\"あいう\" vs \"アイウ\": Files -1, native 0",
    ),
    Drill(
        "files-sort-untagged-last",
        "the sort conformance rejects untagged items moved first when tags are sorted in descending order",
        "crates/neodesk-explorer-core/src/sorting.rs",
        "            ordering = ordering.then_with(|| untagged(a).cmp(&untagged(b)));",
        "            ordering = ordering.then_with(|| directed(untagged(a).cmp(&untagged(b))));",
        (CARGO, "test", "-p", "neodesk-explorer-core", "--locked", "--test", "conformance", "items_are_ordered"),
        r"\d+ of 360 orders differ",
    ),
    Drill(
        "files-sort-name-tie-direction",
        "the sort conformance rejects ties broken by name in ascending order under a descending sort",
        "crates/neodesk-explorer-core/src/sorting.rs",
        "            ordering = ordering.then_with(|| directed(names.compare(a, b)));",
        "            ordering = ordering.then_with(|| names.compare(a, b));",
        (CARGO, "test", "-p", "neodesk-explorer-core", "--locked", "--test", "conformance", "items_are_ordered"),
        r"\d+ of 360 orders differ",
    ),
    Drill(
        "files-cases-current",
        "the Files conformance test rejects committed cases that a fresh run of Files under .NET does not write",
        "tests/conformance/files_size_cases.json",
        '"binary": "1.5 KiB"',
        '"binary": "1.50 KiB"',
        _pytest("tests/integration/test_files_conformance_cases.py", "-k", "fresh_run"),
        r"run python -m tests\.conformance\.make_files_cases and commit: \['files_size_cases\.json'\] changed",
    ),
    # File Explorer drive letters (NAV-13, crates/neodesk-explorer-core/src/drive_letters.rs). The copy builds the
    # crate from scratch: run with CARGO_BUILD_JOBS=1 on the owner's machine.
    Drill(
        "explorer-drive-letter-kept-on-replug",
        "a drive plugged in again keeps the letter it was given (Windows' mount manager remembers it)",
        "crates/neodesk-explorer-core/src/drive_letters.rs",
        "            if let Some(letter) = self.letter_of(&drive.id).filter(|letter| *letter != SYSTEM_LETTER) {",
        "            if let Some(letter) = None::<char> {",
        (CARGO, "test", "-p", "neodesk-explorer-core", "--locked", "--lib", "drive_letters"),
        r"drive_letters::tests::a_replugged_drive_keeps_its_letter \.\.\. FAILED",
    ),
    Drill(
        "explorer-drive-letter-state-rejects-duplicates",
        "a state file giving one drive two letters is rejected, naming the line",
        "crates/neodesk-explorer-core/src/drive_letters.rs",
        "            if letters.held.values().any(|held| held.id == id) {",
        "            if letters.held.values().any(|held| held.id == id && held.seen == u64::MAX) {",
        (CARGO, "test", "-p", "neodesk-explorer-core", "--locked", "--lib", "drive_letters"),
        r"drive_letters::tests::garbled_state_files_are_rejected_with_the_line \.\.\. FAILED",
    ),
    # neodesk migrate --explorer (AC-FILES-1-8).
    # File Explorer's operations engine (OPS-02, crates/neodesk-explorer-core/src/{copy,operations}.rs). The copy builds
    # the crate from scratch: run with CARGO_BUILD_JOBS=1 on the owner's machine.
    Drill(
        "explorer-copy-cancel-leaves-no-part",
        "a cancelled or failed file copy removes its temporary part, so no half file is ever left",
        "crates/neodesk-explorer-core/src/copy.rs",
        "        let _ = fs::remove_file(&temporary); // it is ours; it may already be gone with a pulled drive",
        "        let _ = &temporary;",
        (CARGO, "test", "-p", "neodesk-explorer-core", "--locked", "--lib", "copy"),
        r"copy::tests::a_cancelled_copy_leaves_nothing_and_keeps_the_replaced_file \.\.\. FAILED",
    ),
    Drill(
        "explorer-keep-both-uses-files-names",
        "Keep both gives a pasted copy Files' free name (\"report (1).txt\"), not another rule's",
        "crates/neodesk-explorer-core/src/operations.rs",
        "    let (made, _tries) = names::unique_copy_name(name, |candidate|",
        '    let (made, _tries) = names::unique_copy_name(&format!("Copy of {name}"), |candidate|',
        (CARGO, "test", "-p", "neodesk-explorer-core", "--locked", "--test", "operations"),
        r"clashes_are_answered_replace_skip_or_keep_both \.\.\. FAILED",
    ),
    Drill(
        "explorer-full-drive-message",
        'a full destination stops the job with Windows\' "There is not enough space" message',
        "crates/neodesk-explorer-core/src/operations.rs",
        "            io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => {",
        "            io::ErrorKind::QuotaExceeded => {",
        (CARGO, "test", "-p", "neodesk-explorer-core", "--locked", "--lib", "operations"),
        r"operations::tests::errors_say_what_windows_says \.\.\. FAILED",
    ),
    # File Explorer's program (AC-FILES-1-4, 1-5, 1-6, 1-7, 1-9, 1-10). The UI scenarios build File Explorer in the
    # copy: run with CARGO_TARGET_DIR pointing at the working tree's target/ so the copy reuses its dependencies.
    Drill(
        "explorer-pin-goes-to-bookmarks",
        "Pin to Sidebar writes GTK's bookmarks (other apps' dialogs read them), not File Explorer's own list",
        "crates/neodesk-explorer-core/src/pins.rs",
        "        lines.push(uri.to_owned());\n        write_lines(&self.bookmarks, &lines)",
        "        lines.push(uri.to_owned());\n        write_lines(&self.favorites, &lines)",
        (CARGO, "test", "-p", "neodesk-explorer-core", "--locked", "--lib", "pins"),
        r"pins::tests::pins_keep_other_apps_bookmarks_and_labels \.\.\. FAILED",
    ),
    Drill(
        "explorer-type-name-fallback",
        'a file of no known type is typed as Files types it ("xyz File")',
        "crates/neodesk-explorer-core/src/item.rs",
        '        return format!("{} {FILE_TYPE}", &name[dot + 1..]);',
        '        return format!("{} {FILE_TYPE}", &name[dot..]);',
        (CARGO, "test", "-p", "neodesk-explorer-core", "--locked", "--lib", "item"),
        r"item::tests::folders_and_links_are_marked \.\.\. FAILED",
    ),
    Drill(
        "explorer-strings-are-files-own",
        "every word File Explorer shows is Files' own string (or says why not)",
        "crates/neodesk-explorer/src/strings.rs",
        'pub const RECYCLE_BIN: &str = "Recycle Bin"; // resw: RecycleBin',
        'pub const RECYCLE_BIN: &str = "Trash"; // resw: RecycleBin',
        _pytest("tests/integration/test_explorer_strings.py"),
        r"FAILED .*test_every_string_is_files_own_or_says_why_not",
    ),
    Drill(
        "explorer-show-items-selects",
        "FileManager1's ShowItems opens the folder with the item selected (show in folder)",
        "crates/neodesk-explorer/src/tab.rs",
        "        self.show(place, uris);",
        "        self.show(place, Vec::new());",
        _pytest("tests/ui/test_explorer.py", "-k", "file_manager1"),
        r"ShowItems selects the item",
    ),
    Drill(
        "explorer-delete-recycles",
        "Delete moves items to the shared Recycle Bin, where other apps see them",
        "crates/neodesk-explorer/src/window.rs",
        "let operation = if permanently { Operation::DeletePermanently } else { Operation::Trash };",
        "let operation = Operation::DeletePermanently;",
        _pytest("tests/ui/test_explorer.py", "-k", "shared_trash"),
        r"gio trash --list \(other apps\) sees it",
    ),
    Drill(
        "explorer-search-asks-the-index",
        "an indexed folder's search is answered by NeoDesk's file index, not only the walk",
        "crates/neodesk-explorer-core/src/search.rs",
        "        if let Some(db) = &self.index",
        "        if let Some(db) = self.index.as_ref().filter(|_| false)",
        _pytest("tests/ui/test_explorer_search.py", "-k", "answer_from_the_index"),
        r"a file only the index knows was found",
    ),
    Drill(
        "explorer-look-nav-button-width",
        "the navigation buttons take Files' width from the look spec",
        "crates/neodesk-explorer/src/style/explorer.css",
        "  min-width: var(--nav-button-width);",
        "  min-width: var(--nav-button-height);",
        _pytest("tests/ui/test_explorer_look.py", "-k", "1-dark"),
        r"nav button 0 width \(nav-button-width\): 32, spec 36",
    ),
    Drill(
        "explorer-look-dialog-padding",
        "a dialog's content has WinUI's padding (the dialogs had none, and nothing measured them)",
        "crates/neodesk-explorer/src/style/explorer.css",
        ".explorer-dialog-top {\n  padding: var(--ContentDialogPadding);",
        ".explorer-dialog-top {\n  padding: 0;",
        _pytest("tests/ui/test_explorer_look.py", "-k", "1-dark"),
        r"dialog padding: 0, spec 24",
    ),
    Drill(
        "explorer-look-selected-text",
        "a selected row's text keeps Files' colour (the desktop theme made it white on light)",
        "crates/neodesk-explorer/src/style/explorer.css",
        "window.explorer row:selected,\n",
        "",
        _pytest("tests/ui/test_explorer_look.py", "-k", "1-light"),
        r"selected row text \(TextFillColorPrimaryBrush\)",
    ),
    Drill(
        "explorer-buttons-are-named",
        "every icon button has a name a screen reader says (its label, also shown as its tooltip)",
        "crates/neodesk-explorer/src/chrome.rs",
        "    button.set_tooltip_text(Some(label));\n"
        "    button.update_property(&[gtk::accessible::Property::Label(label)]);\n"
        "    if let Some(action) = action {",
        "    if let Some(action) = action {",  # GTK names an icon button from its tooltip, so both go
        _pytest("tests/ui/test_explorer.py", "-k", "named"),
        r"Back is not offered",
    ),
    Drill(
        "explorer-focus-rescued",
        "a key pressed right after the focused item's row went is not lost to the window's shortcuts",
        "crates/neodesk-explorer/src/tab.rs",
        "                tab.rescue_focus();\n                tab.record_orphaned_focus();",
        "                tab.record_orphaned_focus();",
        _pytest("tests/ui/test_explorer.py", "-k", "key_right_after"),
        r"Ctrl\+L reached the window every time|focus was left on a removed row",
    ),
    Drill(
        "explorer-menu-arrow-keys",
        "arrow keys go through a menu",
        "crates/neodesk-explorer/src/menu.rs",
        "    list.add_controller(controller);\n",
        "    let _ = &controller;\n",
        _pytest("tests/ui/test_explorer.py", "-k", "menus_work"),
        r"Right goes along the row|Down goes through every item",
    ),
    Drill(
        "explorer-submenu-left-goes-back",
        "Left closes a submenu and gives the keyboard back to its item",
        "crates/neodesk-explorer/src/menu.rs",
        "                    inner.popdown();\n                    return glib::Propagation::Stop;",
        "                    let _ = inner;\n                    return glib::Propagation::Stop;",
        _pytest("tests/ui/test_explorer.py", "-k", "menus_work"),
        r"Left goes back",
    ),
    Drill(
        "explorer-grid-renames",
        "an item is renamed in place in Grid too",
        "crates/neodesk-explorer/src/views.rs",
        "        rename_in_place(&label, list_item, &weak, &item);\n    });\n    factory.connect_unbind",
        "        let _ = &weak;\n    });\n    factory.connect_unbind",
        _pytest("tests/ui/test_explorer.py", "-k", "renaming_in_place"),
        r"F2 renames in place",
    ),
    Drill(
        "explorer-renamed-selected",
        "a renamed item stays selected",
        "crates/neodesk-explorer/src/window.rs",
        (
            "                    if let Some(tab) = tab_weak.upgrade() {\n"
            "                        tab.renamed(&item.uri, renamed.uri());"
        ),
        (
            "                    if let Some(tab) = tab_weak.upgrade() {\n"
            "                        tab.select_uris(&[renamed.uri().to_owned()]);"
        ),
        _pytest("tests/ui/test_explorer.py", "-k", "renaming_in_place"),
        r"it stays selected",
    ),
    Drill(
        "explorer-empty-folder-first-item",
        "the first item made in an empty folder is shown and renamed",
        "crates/neodesk-explorer/src/tab.rs",
        '        self.page.set_visible_child_name("folder"); // the first item of an empty folder\n',
        "",
        _pytest("tests/ui/test_explorer.py", "-k", "first_item_of_an_empty"),
        r"renamed in place",
    ),
    Drill(
        "explorer-choices-remembered",
        "the palette and the hidden items shown are remembered",
        "crates/neodesk-explorer/src/services.rs",
        "            config::write(&cfg, &path).map_err(|err| err.to_string())",
        "            let _ = (&cfg, &path);\n            Ok(())",
        _pytest("tests/ui/test_explorer.py", "-k", "are_remembered"),
        r"\{'theme': 'dark'\} != \{'theme': 'light'\}",
    ),
    Drill(
        "explorer-lost-fuse-is-gone",
        "a FUSE drive whose program ended is a drive that has gone",
        "crates/neodesk-explorer-core/src/operations.rs",
        "    Errno::CONNABORTED,\n",
        "    Errno::IO,\n",
        (CARGO, "test", "-p", "neodesk-explorer-core", "--locked", "--lib", "operations"),
        r"operations::tests::errors_say_what_windows_says \.\.\. FAILED",
    ),
    Drill(
        "explorer-ring-ends",
        "the status center button's ring goes when opened with nothing running or failed",
        "crates/neodesk-explorer/src/jobs.rs",
        "        self.show_ring.set(!running.is_empty() || failed);\n",
        "        self.show_ring.set(true);\n",
        _pytest("tests/ui/test_explorer_operations.py", "-k", "gvfs_killed"),
        r"opened with nothing running or failed: the icon",
    ),
    Drill(
        "explorer-message-floats",
        "the can't-find message is a small floating box on a tiling compositor",
        "crates/neodesk-explorer/src/dialogs.rs",
        "    window.set_resizable(false);",
        "    window.set_default_width(DIALOG_WIDTH);",
        _pytest("tests/ui/test_explorer_hyprland.py", "-k", "cant_find"),
        r"it is a tile",
    ),
    Drill(
        "explorer-one-message",
        "a second missing path is said in the message on screen, not in another window",
        "crates/neodesk-explorer/src/app.rs",
        "if !self.told.borrow().as_ref().is_some_and(|told| told.say(&message)) {",
        "if self.told.borrow().as_ref().is_none_or(|_| true) {",
        _pytest("tests/ui/test_explorer_hyprland.py", "-k", "cant_find"),
        r"one message",
    ),
    Drill(
        "explorer-narrow-sidebar",
        "in a narrow tile the sidebar is not beside the content",
        "crates/neodesk-explorer/src/window.rs",
        "window.set_minimal(sidebar_mode::mode(width, true) == DisplayMode::Minimal);",
        "window.set_minimal(false);",
        _pytest("tests/ui/test_explorer_hyprland.py", "-k", "every_tile"),
        r"624x780: the content is",
    ),
    Drill(
        "explorer-narrow-navigation",
        "in a narrower one Forward, Up and Refresh are under See more",
        "crates/neodesk-explorer/src/window.rs",
        "window.nav.set_narrow(width < BUTTONS_FROM);",
        "window.nav.set_narrow(width < 0);",
        _pytest("tests/ui/test_explorer_hyprland.py", "-k", "every_tile"),
        r"navigation buttons, not 2",
    ),
    Drill(
        "explorer-toolbar-overflows",
        "a toolbar shows what fits and keeps the rest under See more",
        "crates/neodesk-explorer/src/overflow.rs",
        "                Keep::Start => 0,",
        "                Keep::Start => all().map(natural).sum(),",
        _pytest("tests/ui/test_explorer_hyprland.py", "-k", "every_tile"),
        r"is cut off|the content is",
    ),
    Drill(
        "explorer-list-has-keyboard",
        "the file list has the keyboard after going somewhere",
        "crates/neodesk-explorer/src/tab.rs",
        "        view.grab_focus();\n    }\n",
        "        let _ = &view;\n    }\n",
        _pytest("tests/ui/test_explorer.py", "-k", "keyboard_after and command"),
        r"the file list has no keyboard",
    ),
    Drill(
        "explorer-sidebar-marks-the-place",
        "the sidebar marks where the window is and nothing else",
        "crates/neodesk-explorer/src/sidebar.rs",
        "let is_current = current == Some(index);",
        "let is_current = current.is_some() && index > 0;",
        _pytest("tests/ui/test_explorer.py", "-k", "keyboard_after and command"),
        r"the sidebar marks the place",
    ),
    Drill(
        "explorer-sidebar-over-content",
        "a click beside the sidebar of a narrow window closes it",
        "crates/neodesk-explorer/src/window.rs",
        "        self.dismiss.set_visible(shown);\n",
        "",
        _pytest("tests/ui/test_explorer.py", "-k", "narrow_window"),
        r"a click beside it closes it",
    ),
    Drill(
        "explorer-no-layout-warnings",
        "nothing is measured smaller than nothing",
        "crates/neodesk-explorer/src/style/explorer.css",
        ".explorer-status-ring {\n",
        ".explorer-status-ring {\n  margin: -48px;\n",
        _pytest("tests/ui/test_explorer_operations.py", "-k", "asks_about_clashes"),
        r"GTK complained",
    ),
    Drill(
        "explorer-properties-dates",
        "Properties shows Files' short dates",
        "crates/neodesk-explorer/src/general_page.rs",
        "let text = display::date(now, moment);",
        "let text = display::now().dates.long_label(now, moment);",
        _pytest("tests/ui/test_explorer_hyprland.py", "-k", "properties_fit"),
        r"ToShortLabel",
    ),
    Drill(
        "explorer-keys-said",
        "a menu says keys as Files and Windows do",
        "crates/neodesk-explorer/src/window.rs",
        '    parts.join("+")',
        '    parts.reverse();\n    parts.join("+")',
        (CARGO, "test", "-p", "neodesk-explorer", "--locked", "keys_are_said"),
        r"keys_are_said_as_files_says_them \.\.\. FAILED",
    ),
    Drill(
        "explorer-menu-padding",
        "a menu has WinUI's padding above its first item",
        "crates/neodesk-explorer/src/style/explorer.css",
        ".explorer-menu {\n  padding: 2px 0;\n",
        ".explorer-menu {\n  padding: 0;\n",
        _pytest("tests/ui/test_explorer_look.py", "-k", "1-dark"),
        r"menu padding above the primary row",
    ),
    Drill(
        "explorer-click-not-ringed",
        "a menu opened with the mouse has no keyboard ring",
        "crates/neodesk-explorer/src/window.rs",
        "window.set_focus_visible(false);",
        "window.set_focus_visible(true);",
        _pytest("tests/ui/test_explorer_look.py", "-k", "1-dark"),
        r"no keyboard ring",
    ),
    Drill(
        "explorer-label-centred",
        "a toolbar label is in the middle of its icon's height",
        "crates/neodesk-explorer/src/style/explorer.css",
        "  margin-top: 0;\n  margin-bottom: 0;\n}\n\n.explorer-appbar-separator",
        "}\n\n.explorer-appbar-separator",
        _pytest("tests/ui/test_explorer_look.py", "-k", "1-dark"),
        r"toolbar label in the middle of its icon",
    ),
    Drill(
        "explorer-conflict-gap",
        "a clash's words end before its choice",
        "crates/neodesk-explorer/src/style/explorer.css",
        ".explorer-conflict-all,\n.explorer-conflict {\n  border-spacing: 12px;\n",
        ".explorer-conflict-all,\n.explorer-conflict {\n  border-spacing: 0;\n",
        _pytest("tests/ui/test_explorer_look.py", "-k", "1-dark"),
        r"end before the choice",
    ),
    Drill(
        "explorer-selection-pill",
        "a selected row has WinUI's short rounded mark, not a full-height edge",
        "crates/neodesk-explorer/src/style/explorer.css",
        "  background-position: 4px calc(50% - 6.5px), 4px center, 4px calc(50% + 6.5px);\n",
        "  box-shadow: inset 8px 0 0 0 var(--sidebar-item-indicator-colour);\n",
        _pytest("tests/ui/test_explorer_look.py", "-k", "1-dark"),
        r"details, below its selection indicator",
    ),
    Drill(
        "explorer-grid-border",
        "a selected tile has the accent drawn round it",
        "crates/neodesk-explorer/src/style/explorer.css",
        ".explorer-grid > child:selected {\n"
        "  background: var(--CardBackgroundFillColorDefaultBrush);\n"
        "  box-shadow: inset 0 0 0 2px var(--AccentFillColorDefaultBrush);\n}",
        ".explorer-grid > child:selected {\n  background: var(--CardBackgroundFillColorDefaultBrush);\n}",
        _pytest("tests/ui/test_explorer_look.py", "-k", "1-dark"),
        r"selected tile's border",
    ),
    Drill(
        "explorer-combobox-edge",
        "a drop-down's edge can be seen on light",
        "crates/neodesk-explorer/src/style/explorer.css",
        "  border-bottom-color: alpha(var(--TextFillColorPrimaryBrush), 0.18);\n",
        "  border-bottom-color: transparent;\n",
        _pytest("tests/ui/test_explorer_look.py", "-k", "1-light"),
        r"a ComboBox's edge can be seen",
    ),
    Drill(
        "explorer-no-bin-asks",
        "what the Recycle Bin cannot take is offered to be deleted permanently",
        "crates/neodesk-explorer/src/jobs.rs",
        "    if !outcome.not_trashable.is_empty()\n",
        "    if outcome.not_trashable.len() > 99\n",
        _pytest("tests/ui/test_explorer_operations.py", "-k", "bin_refuses"),
        r"it is offered to be deleted permanently",
    ),
    Drill(
        "explorer-no-bin-found",
        "an item on a filesystem with no Recycle Bin is told apart from a failure",
        "crates/neodesk-explorer-core/src/operations.rs",
        (
            "        Err(err) if err.matches(gio::IOErrorEnum::NotSupported)"
            " || err.matches(gio::IOErrorEnum::NoSpace) => {\n"
            "            not_trashable.push"
        ),
        "        Err(err) if err.matches(gio::IOErrorEnum::Busy) => {\n            not_trashable.push",
        _pytest("tests/ui/test_explorer_operations.py", "-k", "bin_refuses"),
        r"it is offered to be deleted permanently",
    ),
    Drill(
        "explorer-windows-like-icons",
        "files and folders have the Windows 11-style theme's icons (Q6)",
        "crates/neodesk-explorer/src/icons.rs",
        "        Some(name) => settings.set_gtk_icon_theme_name(Some(&name)),",
        "        Some(_) => {}",
        _pytest("tests/ui/test_explorer_look.py", "-k", "windows_like"),
        r"icon is \(0, 0, 255\)",
    ),
    Drill(
        "explorer-file-icons-follow-palette",
        "in the variant for the palette",
        "crates/neodesk-explorer/src/icons.rs",
        "    let name = if light { FILE_ICONS",
        "    let name = if light || true { FILE_ICONS",
        _pytest("tests/ui/test_explorer_look.py", "-k", "windows_like"),
        r"a drive's icon is \(0, 255, 0\) \(dark\)",
    ),
    Drill(
        "explorer-missing-icons-told",
        "without the theme the log says so",
        "crates/neodesk-explorer/src/icons.rs",
        "        None => glib::g_message!(",
        "        None => glib::g_debug!(",
        _pytest("tests/ui/test_explorer_look.py", "-k", "windows_like"),
        r"the log says when it is not",
    ),
    Drill(
        "explorer-special-folders",
        "a user's own folders have their own icons",
        "crates/neodesk-explorer/src/icons.rs",
        '(glib::UserDirectory::Documents, "folder-documents", "Documents"),',
        '(glib::UserDirectory::Documents, "folder", "Documents"),',
        _pytest("tests/ui/test_explorer_look.py", "-k", "windows_like"),
        r"Documents' icon is",
    ),
    Drill(
        "explorer-menu-icons",
        "a menu's commands have Files' icons",
        "crates/neodesk-explorer/src/menu.rs",
        '        "open" => "OpenFile",\n',
        "",
        _pytest("tests/ui/test_explorer_look.py", "-k", "spec and 1-dark"),
        r"items with no icon: \['Open'\]",
    ),
    Drill(
        "explorer-app-icons",
        "an app's icon is the desktop's, whatever the file icons have",
        "crates/neodesk-explorer/src/icons.rs",
        "    file.map_or_else(|| icon.clone(), |file| gio::FileIcon::new(&file).upcast())",
        "    file.map_or_else(|| icon.clone(), |_| icon.clone())",
        _pytest("tests/ui/test_explorer_look.py", "-k", "windows_like"),
        r"the icon of an app to open with is the desktop",
    ),
    Drill(
        "explorer-menu-gives-keys-back",
        "a menu that closes gives the keyboard back to the item",
        "crates/neodesk-explorer/src/menu.rs",
        "                if let Some(before) = "
        "before.as_ref().and_then(glib::WeakRef::upgrade).filter(WidgetExt::is_mapped) {\n"
        "                    before.grab_focus();\n"
        "                }",
        "                if let Some(before) = "
        "before.as_ref().and_then(glib::WeakRef::upgrade).filter(WidgetExt::is_mapped) {\n"
        "                    let _ = &before;\n"
        "                }",
        _pytest("tests/ui/test_explorer.py", "-k", "back_in_the_list and Menu and Details"),
        r"an arrow after Menu and Escape",
    ),
    Drill(
        "explorer-dates-true-when-shown",
        "a row made beforehand says what is true when it is shown",
        "crates/neodesk-explorer/src/clock.rs",
        "                (dated.say)(label, Moment::now());\n            }\n            clock.wake();\n",
        "                let _ = dated;\n            }\n",
        _pytest("tests/ui/test_explorer.py", "-k", "comes_on_screen"),
        r"rows say",
    ),
    Drill(
        "explorer-disabled-box",
        "a ticked box that cannot be changed is not the accent",
        "crates/neodesk-explorer/src/style/explorer.css",
        "window.explorer checkbutton > check:checked:disabled {\n"
        "  background: var(--CheckBoxCheckBackgroundFillCheckedDisabled);",
        "window.explorer checkbutton > check:checked:disabled {\n"
        "  background: var(--CheckBoxCheckBackgroundFillChecked);",
        _pytest("tests/ui/test_explorer_look.py", "-k", "cannot_be_changed and dark"),
        r"a disabled, ticked box fill",
    ),
    Drill(
        "explorer-box-focus",
        "a check box with the keyboard has Fluent's focus visual",
        "crates/neodesk-explorer/src/style/explorer.css",
        "window.explorer checkbutton:focus:focus-visible {\n  outline: 2px solid var(--TextFillColorPrimaryBrush);",
        "window.explorer checkbutton:focus:focus-visible {\n  outline: 2px solid blue;",
        _pytest("tests/ui/test_explorer_look.py", "-k", "focus_visual and not Shift"),
        r"Permanently delete'\) has a blue ring",
    ),
    Drill(
        "explorer-card-height",
        "a card of Home is 72 high, whatever the page's height",
        "crates/neodesk-explorer/src/home.rs",
        "    button.set_vexpand(false);\n",
        "",
        _pytest("tests/ui/test_explorer_look.py", "-k", "as_high and 1-"),
        r"high, not 72",
    ),
    Drill(
        "explorer-key-characters",
        "a key of a character is said as it",
        "crates/neodesk-explorer/src/window.rs",
        "            .or_else(|| key.to_upper().to_unicode().map(String::from))\n",
        "",
        (CARGO, "test", "-p", "neodesk-explorer", "--locked", "keys_are_said"),
        r"keys_are_said_as_files_says_them \.\.\. FAILED",
    ),
    Drill(
        "explorer-chevrons",
        "a section's chevron is Fluent's, not the icon theme's",
        "crates/neodesk-explorer/src/style/explorer.css",
        ".explorer-home-widget > box > title > expander:checked,\n"
        ".explorer-home-widget > title > expander:checked {\n"
        '  -gtk-icon-source: -gtk-icontheme("explorer-glyph-chevrondown-symbolic");\n'
        "}",
        ".explorer-home-widget > box > title > expander:checked,\n"
        ".explorer-home-widget > title > expander:checked {\n"
        '  -gtk-icon-source: -gtk-icontheme("folder");\n'
        "}",
        _pytest("tests/ui/test_explorer_look.py", "-k", "windows_like"),
        r"the icon theme's own arrows",
    ),
    Drill(
        "explorer-section-pictures",
        "a section's picture is Files' own, byte for byte, at each scale",
        "tests/conformance/make_files_icons.py",
        "PICTURE_SCALES = {100: 16, 125: 20, 150: 24, 200: 32, 400: 64}",
        "PICTURE_SCALES = {100: 16, 125: 20, 150: 24, 400: 64}",
        _pytest("tests/integration/test_files_icons.py", "-k", "committed"),
        r"run python -m tests\.conformance\.make_files_icons and commit",
    ),
    Drill(
        "explorer-copy-path-quoted",
        "OPS-09/KEY-06: Ctrl+Alt+C copies each path in quotes",
        "crates/neodesk-explorer/src/window.rs",
        'format!("\\"{}\\"", i.location)',
        "i.location.clone()",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "copy_path"),
        r"AssertionError: /\S+/notes\.md",  # the paths, unquoted
    ),
    Drill(
        "explorer-paste-to-selection",
        "OPS-01: Ctrl+Shift+V pastes into the selected folder",
        "crates/neodesk-explorer/src/window.rs",
        "[folder] if to_selection && folder.is_dir =>",
        "[folder] if false && folder.is_dir =>",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "selected_folder"),
        r"pasted into Projects",
    ),
    Drill(
        "explorer-close-all-tabs",
        "KEY-20: Ctrl+Shift+W closes every tab",
        "crates/neodesk-explorer/src/window.rs",
        '    ("<Control><Shift>w", "close-all-tabs"),\n',
        "",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "every_tab"),
        r"assert False",
    ),
    Drill(
        "explorer-default-terminal",
        "OPS-22: Open in Terminal starts the desktop's terminal",
        "crates/neodesk-core/src/launching.rs",
        "    if let Some(info) = gio_unix::DesktopAppInfo::new(&chosen).filter(shown) {",
        "    if let Some(info) = gio_unix::DesktopAppInfo::new(&chosen).filter(|_| false) {",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "terminal"),
        r"started:",
    ),
    Drill(
        "explorer-type-ahead-anchor",
        "VIEW-17: Shift with an arrow goes on from an item selected by typing",
        "crates/neodesk-explorer/src/tab.rs",
        "                gtk::ListScrollFlags::FOCUS | gtk::ListScrollFlags::SELECT\n",
        "                gtk::ListScrollFlags::FOCUS\n",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "copy_path"),
        r"Projects",
    ),
    Drill(
        "explorer-windows-names-only-on-windows-drives",
        "OPS-12: Windows' name rules only on FAT, exFAT and NTFS",
        "crates/neodesk-explorer-core/src/operations.rs",
        "    if !folder.is_some_and(crate::filesystems::windows_names) {",
        "    if folder.is_some_and(crate::filesystems::windows_names) {",
        _pytest("tests/ui/test_explorer_operations.py", "-k", "windows_names"),
        r"FAILED .*test_windows_names_only_on_windows_drives",
    ),
    Drill(
        "explorer-file-too-large-for-fat",
        "OPS-14: a file over FAT's 4 GiB is listed in FileTooLargeDialog",
        "crates/neodesk-explorer/src/jobs.rs",
        "    if !outcome.too_large.is_empty()\n",
        "    if false && !outcome.too_large.is_empty()\n",
        _pytest("tests/ui/test_explorer_operations.py", "-k", "too_large"),
        r"FAILED .*test_a_file_too_large_for_a_fat_drive_is_listed",
    ),
    Drill(
        "explorer-menu-primary-row",
        "CTX-02: Cut, Copy, Paste, Rename, Delete and Properties are Files' primary row of icons",
        "crates/neodesk-explorer/src/menu.rs",
        "            if hint.as_deref() == Some(HORIZONTAL) {",
        "            if false && hint.as_deref() == Some(HORIZONTAL) {",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "primary_row"),
        r"FAILED .*test_the_menus_have_files_primary_row",
    ),
    Drill(
        "explorer-paste-needs-files",
        "CTX-02/IsPasteEnabled: Paste waits for files on the clipboard",
        "crates/neodesk-explorer/src/window.rs",
        "        let pastable = self.pastable.get(); // App.AppModel.IsPasteEnabled",
        "        let pastable = true;",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "primary_row"),
        r"nothing to paste",
    ),
    Drill(
        "explorer-new-menu-kinds",
        "TB-01: New offers the kinds of new file, ~/Templates' too",
        "crates/neodesk-explorer/src/window.rs",
        "    for entry in new_items::entries(templates().as_deref()) {",
        "    for entry in Vec::<new_items::NewEntry>::new() {",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "new_menu"),
        r"FAILED .*test_the_new_menu_and_create_a_new_item",
    ),
    Drill(
        "explorer-add-item-key",
        "KEY-10: Ctrl+Shift+I opens Create a new item",
        "crates/neodesk-explorer/src/window.rs",
        '    ("<Control><Shift>i", "add-item"),\n',
        "",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "new_menu"),
        r">\s+assert explorer.wait\(lambda: \"Create a new item\" in",
    ),
    Drill(
        "explorer-create-needs-a-name",
        "TB-01: Create can be pressed only for a valid name",
        "crates/neodesk-explorer/src/dialogs.rs",
        "                create.set_sensitive(ok);",
        "                create.set_sensitive(true);",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "new_menu"),
        r"not a name",
    ),
    Drill(
        "explorer-rectangle-selection",
        "VIEW-17: a rectangle drawn from empty space selects what it crosses",
        "crates/neodesk-explorer/src/selection_rectangle.rs",
        "        rectangles.take_presses();\n",
        "",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "rectangle and Details"),
        r"FAILED .*test_a_rectangle_and_ctrl_space_select\[Details\]",
    ),
    Drill(
        "explorer-sidebar-bin-unpins",
        "SB-05: the Recycle Bin can be unpinned from the sidebar",
        "crates/neodesk-explorer/src/sidebar.rs",
        "            if services.pins.recycle_bin_pinned() {",
        "            if true {",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "sidebar_menus"),
        r"unpinned",
    ),
    Drill(
        "explorer-no-eject-on-a-fixed-disk",
        "DRV-01: Eject only on a removable drive (DriveItem.IsRemovable)",
        "crates/neodesk-explorer/src/window.rs",
        "                let is_loop = drive.device.as_deref().is_some_and(neodesk_core::drives::is_loop_device);\n"
        "                if (drive.kind == DriveKind::Removable || is_loop) && drive.can_eject {\n"
        '                    menu.append_item(&target(strings::EJECT, "win.entry-eject", &index.to_string()));',
        "                let is_loop = drive.device.as_deref().is_some_and(neodesk_core::drives::is_loop_device);\n"
        "                if drive.can_eject || drive.kind == DriveKind::Fixed || is_loop {\n"
        '                    menu.append_item(&target(strings::EJECT, "win.entry-eject", &index.to_string()));',
        _pytest("tests/ui/test_explorer_commands.py", "-k", "sidebar_menus"),
        r"a fixed disk's Eject would do nothing",
    ),
    Drill(
        "explorer-sidebar-menus",
        "SB-13: the sidebar's menus are Files'",
        "crates/neodesk-explorer/src/window.rs",
        '                menu.append_item(&target(strings::OPEN_IN_NEW_WINDOW, "win.entry-new-window", TRASH_URI));\n',
        "",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "sidebar_menus"),
        r"FAILED .*test_the_sidebar_menus_are_files",
    ),
    Drill(
        "explorer-sidebar-section-gap",
        "The sidebar: 12 px more above a section that follows an open one",
        "crates/neodesk-explorer/src/sidebar.rs",
        '        row.add_css_class("explorer-sidebar-gap");',
        '        row.remove_css_class("explorer-sidebar-gap");',
        _pytest("tests/ui/test_explorer_commands.py", "-k", "sections_fold"),
        r"Drives follows open Pinned",
    ),
    Drill(
        "explorer-sidebar-chevron-left",
        "The sidebar: a section's chevron is on the left",
        "crates/neodesk-explorer/src/sidebar.rs",
        "    content.append(&chevron);\n    let picture",
        "    let picture",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "sections_fold"),
        r"FAILED .*test_the_sidebars_sections_fold",
    ),
    Drill(
        "explorer-sidebar-fold-remembered",
        "SB-12: a section's fold is remembered",
        "crates/neodesk-explorer/src/services.rs",
        "        self.remember(&[(key, config::Value::Bool(!folded))]);\n",
        "",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "sections_fold"),
        r"and remembered",
    ),
    Drill(
        "explorer-sidebar-hide-section",
        "SB-12: a section can be hidden from its header's menu",
        "crates/neodesk-explorer/src/window.rs",
        "                w.services.hide_section(name);\n",
        "",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "sections_fold"),
        r"hidden",
    ),
    Drill(
        "explorer-home-cards-fill",
        "Home: Quick access cards stretch, seven to a line (ItemsStretch=Fill)",
        "crates/neodesk-explorer/src/home.rs",
        "const QUICK_PER_LINE: u32 = 7;",
        "const QUICK_PER_LINE: u32 = 12;",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "six_to_a_line"),
        r"FAILED .*test_home_quick_access_fills_six_to_a_line",
    ),
    Drill(
        "explorer-first-run-pins",
        "FIRST-01: the first run pins the default folders",
        "crates/neodesk-explorer-core/src/pins.rs",
        "        if self.first_run_done.exists() {",
        "        if true {",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "first_run"),
        r"FAILED .*test_the_first_run_pins_the_default_folders",
    ),
    Drill(
        "explorer-status-files-and-folders",
        "STAT-01: the status bar counts files and folders apart when asked",
        "crates/neodesk-explorer/src/window.rs",
        "            self.services.count_files_and_folders().then(",
        "            false.then(",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "counts_files"),
        r"files and folders apart",
    ),
    Drill(
        "explorer-open-adds-a-tab",
        "WIN-03: a folder opened from elsewhere is a new tab of the window",
        "crates/neodesk-explorer/src/app.rs",
        (
            "        if let Some(window) = existing.filter("
            "|_| !places.is_empty() || !images.is_empty() || !archives.is_empty()) {"
        ),
        "        if let Some(window) = existing.filter(|_| false) {",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "opened_from_elsewhere and tab"),
        r"FAILED .*test_a_folder_opened_from_elsewhere_is_a_new_tab",
    ),
    Drill(
        "explorer-programs-run",
        "OPS-18: a program runs; a launcher starts its app",
        "crates/neodesk-explorer/src/window.rs",
        '    let runs = gio::content_type_can_be_executable(&kind) && !gio::content_type_equals(&kind, "text/plain");',
        "    let runs = false && gio::content_type_can_be_executable(&kind);",
        _pytest("tests/ui/test_explorer_commands.py", "-k", "program_runs"),
        r"it ran",
    ),
    Drill(
        "explorer-dates-stay-true",
        "a date that says how long ago is said again when it changes",
        "crates/neodesk-explorer/src/clock.rs",
        "let Some(wait) = soonest else { return };",
        "let Some(wait) = soonest.filter(|_| false) else { return };",
        _pytest("tests/ui/test_explorer.py", "-k", "dates_stay"),
        r"the rows say",
    ),
    Drill(
        "explorer-properties-dates-stay-true",
        "Properties' dates too",
        "crates/neodesk-explorer/src/general_page.rs",
        "    window.connect_map(move |_| clock.wake()); // it is kept with the window\n",
        "    drop(clock);\n",
        _pytest("tests/ui/test_explorer.py", "-k", "dates_stay"),
        r"Properties said",
    ),
    Drill(
        "explorer-keyboard-menu-at-item",
        "the menu from the keyboard is at the selected item",
        "crates/neodesk-explorer/src/tab.rs",
        "        let Some(bounds) = self.selected_row().and_then(",
        "        let Some(bounds) = self.selected_row().filter(|_| false).and_then(",
        _pytest("tests/ui/test_explorer_look.py", "-k", "from_the_keyboard and Menu-Details"),
        r"the menu is (not at|over) the item",
    ),
    Drill(
        "explorer-keyboard-menu-scrolls",
        "a selected item that was scrolled away is shown for its menu",
        "crates/neodesk-explorer/src/tab.rs",
        "            self.scroll_to(position, gtk::ListScrollFlags::NONE);\n            let weak",
        "            let _ = position;\n            let weak",
        _pytest("tests/ui/test_explorer_look.py", "-k", "from_the_keyboard and Menu-Details"),
        r"item-60 is not in view, scrolled True",
    ),
    Drill(
        "explorer-no-hyphens",
        "a name is shown with no character it does not have",
        "crates/neodesk-explorer/src/views.rs",
        "new_insert_hyphens(false)",
        "new_insert_hyphens(true)",
        _pytest("tests/ui/test_explorer_look.py", "-k", "hyphen"),
        r"a hyphen",
    ),
    Drill(
        "explorer-conflict-edges",
        "the clashes' choices line up with the choice for all",
        "crates/neodesk-explorer/src/style/explorer.css",
        "window.explorer-dialog list > row {\n  padding: 0;\n",
        "window.explorer-dialog list > row {\n  padding: 2px;\n",
        _pytest("tests/ui/test_explorer_look.py", "-k", "spec and 1-dark"),
        r"the choices' right edges line up",
    ),
    Drill(
        "explorer-undo-recycles",
        "undoing a copy recycles when Permanently delete is unticked",
        "crates/neodesk-explorer/src/jobs.rs",
        "if permanently { Operation::DeletePermanently } else { Operation::Trash };\n                run(",
        "if permanently { Operation::Trash } else { Operation::DeletePermanently };\n                run(",
        _pytest("tests/ui/test_explorer_operations.py", "-k", "can_recycle"),
        r"it is in the Recycle Bin",
    ),
    Drill(
        "explorer-no-bin-unticked",
        "where there is no Recycle Bin, Permanently delete cannot be unticked",
        "crates/neodesk-explorer/src/dialogs.rs",
        "                check.set_sensitive(false);\n",
        "",
        _pytest("tests/ui/test_explorer_operations.py", "-k", "no_bin_the_prompt"),
        r"cannot be unticked",
    ),
    Drill(
        "explorer-home-has-keyboard",
        "a window opened on Home has the keyboard on its first card",
        "crates/neodesk-explorer/src/tab.rs",
        "                self.emit(Event::Home);\n",
        "",
        _pytest("tests/ui/test_explorer.py", "-k", "opened_on_home"),
        r"the first card has the keyboard",
    ),
    Drill(
        "explorer-header-place",
        "a column's title starts 2 before its cells' text",
        "crates/neodesk-explorer/src/style/explorer.css",
        "  padding-left: 8px;\n  padding-right: 12px;\n  color: var(--TextFillColorTertiaryBrush);",
        "  padding-left: 18px;\n  padding-right: 12px;\n  color: var(--TextFillColorTertiaryBrush);",
        _pytest("tests/ui/test_explorer_look.py", "-k", "spec and 1-dark"),
        r"header over Date modified",
    ),
    Drill(
        "explorer-header-not-active",
        "a column's title keeps its colour in a window that is not active",
        "crates/neodesk-explorer/src/style/explorer.css",
        ".explorer-details > header > button:backdrop {\n  color: var(--TextFillColorTertiaryBrush);\n}\n",
        "",
        _pytest("tests/ui/test_explorer_look.py", "-k", "spec and 1-dark"),
        r"header of a window that is not active text",
    ),
    Drill(
        "explorer-sizes-place",
        "sizes start where their column does",
        "crates/neodesk-explorer/src/views.rs",
        "label.set_xalign(0.0); // Files' columns",
        "label.set_xalign(1.0); // Files' columns",
        _pytest("tests/ui/test_explorer_look.py", "-k", "spec and 1-dark"),
        r"sizes start where their column does",
    ),
    Drill(
        "explorer-tooltip-opaque",
        "nothing is read through a tooltip",
        "crates/neodesk-explorer/src/style/explorer.css",
        "tooltip {\n"
        "  color: var(--TextFillColorPrimaryBrush);\n"
        "  background-color: var(--AcrylicInAppFillColorDefaultBrush);\n",
        "tooltip {\n  color: var(--TextFillColorPrimaryBrush);\n  background-color: alpha(black, 0.7);\n",
        _pytest("tests/ui/test_explorer_look.py", "-k", "spec and 1-dark"),
        r"tooltip fill",
    ),
    Drill(
        "explorer-memory-handed-back",
        "what a large folder took goes back to the system",
        "crates/neodesk-core/src/memory.rs",
        "        let any = return_freed();\n",
        "        let any = false;\n",
        _pytest("tests/ui/test_explorer.py", "-k", "no_memory"),
        r"kept after each closing",
    ),
    Drill(
        "explorer-missing-path-told",
        "a path that is not there is told, never shown as its parent folder",
        "crates/neodesk-explorer/src/app.rs",
        "                Target::Missing(_) => missing.push(file),",
        "                Target::Missing(folder) => places.extend(folder.map(|place| (place, Vec::new()))),",
        _pytest("tests/ui/test_explorer.py", "-k", "not_there"),
        r"assert 0 != 0",
    ),
    Drill(
        "explorer-grid-columns-bounded",
        "the Grid's most columns is what its page holds (GTK keeps 30 rows of that many tiles made)",
        "crates/neodesk-explorer/src/views.rs",
        "    u32::try_from(width / tile.max(1)).unwrap_or(1).max(1)",
        "    u32::try_from(width).map_or(1, |_| u32::MAX >> 16)",
        _pytest("tests/ui/test_explorer.py", "-k", "large_folder_in_grid"),
        r"tiles made for 2000 items",
    ),
    Drill(
        "explorer-row-objects-kept",
        "a listed item's row object is kept, so GTK moves its row instead of making it again",
        "crates/neodesk-explorer/src/model.rs",
        "            let mut objects = self.objects.borrow_mut();\n"
        "            let object =\n"
        "                objects.entry(Rc::as_ptr(item))"
        ".or_insert_with(|| glib::BoxedAnyObject::new(Rc::clone(item)).upcast());\n"
        "            Some(object.clone())",
        "            Some(glib::BoxedAnyObject::new(Rc::clone(item)).upcast())",
        (CARGO, "test", "-p", "neodesk-explorer", "--locked", "--bin", "neodesk-explorer", "model::"),
        r"model::tests::a_batch_announces_only_what_changed_and_keeps_items_reported_again_unchanged \.\.\. FAILED",
    ),
    # Screenshots and screen recording (AC-ENV-SCREENSHOT, docs/native/screenshots.md)
    Drill(
        "screenshot-region-pixel-exact",
        "a region is exactly its device pixels at every scale (each output pixel the source pixel under its centre)",
        "crates/neodesk-shell/src/screenshot/pixels.rs",
        "let pixel = ((centre - screen_start) * screen_scale).floor();",
        "let pixel = ((centre - screen_start) * screen_scale).round();",
        SCREENSHOT_UNIT,
        r"a_region_is_exactly_its_pixels_at_any_scale",
    ),
    Drill(
        "screenshot-lasso-transparent-outside",
        "a lasso keeps only the pixels inside its outline: everything outside is transparent",
        "crates/neodesk-shell/src/screenshot/pixels.rs",
        "            if winding == 0 {",
        "            if winding < 0 {",
        SCREENSHOT_UNIT,
        r"a_lasso_keeps_the_pixels_whose_centres_are_inside_and_clears_the_rest",
    ),
    Drill(
        "screenshot-turned-output",
        "a turned output's picture is turned back as the output shows it",
        "crates/neodesk-shell/src/screenshot/pixels.rs",
        "            1 => (y, height - 1 - x),",
        "            1 => (width - 1 - y, x),",
        SCREENSHOT_UNIT,
        r"a_turned_outputs_buffer_is_shown_upright",
    ),
    Drill(
        "screenshot-snaps-to-device-pixels",
        "a selection's edges snap to the device pixels of the output they are on (fractional scales too)",
        "crates/neodesk-shell/src/screenshot/pixels.rs",
        "origin + ((value - origin) * self.scale).round() / self.scale",
        "value",
        SCREENSHOT_UNIT,
        r"on_a_fractional_output_points_snap_to_its_own_pixels",
    ),
    Drill(
        "screenshot-keys-bound-once",
        "the screenshot keys are bound once: a restart does not rebind them or reload Hyprland",
        "crates/neodesk-shell/src/screenshot/keys.rs",
        "    a.len() == b.len() && a.iter().all(|bind| b.contains(bind)) && b.iter().all(|bind| a.contains(bind))",
        "    a == b",
        SCREENSHOT_UNIT,
        r"the_keys_are_bound_once_beside_the_dock_key_and_survive_a_restart",
    ),
    Drill(
        "screenshot-macos-name",
        "a capture is named as macOS names it, for the moment of the key",
        "crates/neodesk-shell/src/screenshot/save.rs",
        'when.format("%Y-%m-%d at %H.%M.%S")',
        'when.format("%Y-%m-%d %H.%M.%S")',
        SCREENSHOT_UNIT,
        r"names_are_macos_names_for_the_moment_of_the_key",
    ),
    Drill(
        "screenshot-microphone",
        "a recording with the microphone records the default input",
        "crates/neodesk-shell/src/screenshot/record.rs",
        '        Sound::Microphone => args.push(format!("--audio={MICROPHONE}")),',
        '        Sound::Microphone => args.push(format!("--audio={SYSTEM_SOUND}")),',
        SCREENSHOT_UNIT,
        r"the_recorder_records_the_target_with_the_chosen_sound",
    ),
    Drill(
        "screenshot-command-toolbar",
        "the toolbar key's command is the native command's own (it reaches the desktop process in a millisecond)",
        "crates/neodesk/src/main.rs",
        'const SCREENSHOT_ACTIONS: &[&str] = &["screen", "selection", "toolbar", "window", "stop"];',
        'const SCREENSHOT_ACTIONS: &[&str] = &["screen", "selection", "window", "stop"];',
        (CARGO, "test", "-p", "neodesk", "--locked"),
        r"the_keys_requests_are_built_natively",
    ),
    Drill(
        "screenshot-nothing-without-a-key",
        "nothing is captured without the owner's key (not even ahead of the first key)",
        "crates/neodesk-shell/src/screenshot/mod.rs",
        "            this.client();",
        "            this.client();\n            this.freeze(Then::Screen, None);",
        _pytest("tests/ui/test_shell_screenshot.py", "-k", "nothing_is_captured_until_a_key"),
        r"the screen was copied without a key",
    ),
    Drill(
        "screenshot-on-the-clipboard",
        "the picture is put on the clipboard as a PNG",
        "crates/neodesk-shell/src/screenshot/mod.rs",
        "client.offer(id, save::PNG_MIME, png)",
        'client.offer(id, "text/plain", png)',
        _pytest("tests/ui/test_shell_screenshot.py", "-k", "nothing_is_captured_until_a_key"),
        r"assert \['text/plain'\] == \['image/png'\]",
    ),
    Drill(
        "screenshot-thumbnail-not-captured",
        "the floating thumbnail goes before the next capture copies the screen: it is never in a picture",
        "crates/neodesk-shell/src/screenshot/mod.rs",
        "                self.0.thumbnail.hide();",
        "",
        _pytest("tests/ui/test_shell_screenshot.py", "-k", "thumbnail_opens"),
        r"the floating thumbnail is in the next capture",
    ),
    Drill(
        "screenshot-swipe-deletes",
        "a swipe to the right discards the capture: its file is deleted",
        "crates/neodesk-shell/src/screenshot/mod.rs",
        "if let Err(err) = std::fs::remove_file(path) {",
        "if let Err(err) = std::fs::metadata(path) {",
        _pytest("tests/ui/test_shell_screenshot.py", "-k", "swipe"),
        r"the swiped capture was not deleted",
    ),
    Drill(
        "screenshot-across-scales",
        "across outputs of different scales the picture is made at the highest, so no output loses pixels",
        "crates/neodesk-shell/src/screenshot/pixels.rs",
        ".map(|s| s.scale).reduce(f64::max)",
        ".map(|s| s.scale).reduce(f64::min)",
        _pytest("tests/ui/test_shell_screenshot.py", "-k", "different_scales"),
        r"the picture is made at the higher scale",
    ),
    Drill(
        "screenshot-toolbar-golden",
        "the toolbar keeps its approved look (pixel goldens per theme and scale)",
        "crates/neodesk-shell/src/screenshot/toolbar.rs",
        "border-radius: 16px; padding: 6px 8px; }",
        "border-radius: 12px; padding: 6px 8px; }",
        _pytest("tests/ui/test_shell_screenshot_goldens.py", "-k", "rose-gold and 1"),
        r"'toolbar': 'Difference\(pixels=[1-9]",
    ),
    Drill(
        "screenshot-frozen-exact-at-scale-two",
        "at scale 2 the frozen screen is shown one texel to a device pixel (a scaled-texture node halved it)",
        "crates/neodesk-shell/src/screenshot/overlay.rs",
        "        snapshot.append_texture(texture, &rect(0.0, 0.0, width, height));",
        "        snapshot.append_scaled_texture(texture, gsk::ScalingFilter::Nearest, &rect(0.0, 0.0, width, height));",
        _pytest("tests/ui/test_shell_screenshot.py", "-k", "scale_two"),
        r"at scale 2 the frozen screen is not the screen, pixel for pixel",
    ),
    Drill(
        "screenshot-connection-survives-would-block",
        "a read woken with nothing whole to read does not end the capture connection",
        "crates/neodesk-shell/src/screenshot/wayland.rs",
        "    !matches!(problem, WaylandError::Io(err) if err.kind() == std::io::ErrorKind::WouldBlock)",
        "    true",
        SCREENSHOT_UNIT,
        r"only_a_real_failure_ends_the_connection",
    ),
    Drill(
        "screenshot-window-alone",
        "on Hyprland a window's picture is that window alone (toplevel export): what overlaps it is not in it",
        "crates/neodesk-shell/src/screenshot/wayland.rs",
        '                "hyprland_toplevel_export_manager_v1" => {',
        '                "hyprland_toplevel_export_manager_v1-unbound" => {',
        _pytest("tests/ui/test_shell_screenshot.py", "-k", "captured_alone"),
        r"B is in A's picture",
    ),
    Drill(
        "screenshot-each-screen-its-own-file",
        "all screens saves one picture per screen, each at its own scale",
        "crates/neodesk-shell/src/screenshot/mod.rs",
        "        if taken != Taken::AllScreens {",
        "        if taken == taken {",
        _pytest("tests/ui/test_shell_screenshot.py", "-k", "all_screens and memory"),
        r"every screen is saved as a picture of its own",
    ),
    Drill(
        "screenshot-kept-on-the-gpu",
        "where the compositor takes GPU buffers the screen is copied into one, not into shared memory",
        "crates/neodesk-shell/src/screenshot/wayland.rs",
        "        let on_gpu = matches!(copying.frame, Source::Output(_)) && copying.transform == Transform::default();",
        "        let on_gpu = false;",
        _pytest("tests/ui/test_shell_screenshot.py", "-k", "nothing_is_captured and gpu"),
        r"the screen was not copied where this compositor can take it",
    ),
    Drill(
        "screenshot-gpu-read-back-exact",
        "a picture kept on the GPU is read back pixel for pixel when it is saved",
        "crates/neodesk-shell/src/screenshot/wayland.rs",
        "    read_gpu(buffer, layout, false)",
        "    read_gpu(buffer, Layout::Rgbx, false)",
        _pytest("tests/ui/test_shell_screenshot.py", "-k", "nothing_is_captured and gpu"),
        r"the picture is not the screen at the key, pixel for pixel",
    ),
    Drill(
        "screenshot-memory-fallback",
        "without GPU buffers (a compositor rendering in software) the screen is copied into shared memory",
        "crates/neodesk-shell/src/screenshot/wayland.rs",
        "let Some((code, width, height)) = offered else { return self.allocate_shared(key, handle) };",
        'let Some((code, width, height)) = offered else { return self.finish(key, Err("no GPU buffer".to_owned())) };',
        _pytest("tests/ui/test_shell_screenshot.py", "-k", "nothing_is_captured and memory"),
        r"no GPU buffer",
    ),
    Drill(
        "screenshot-gpu-urged-on",
        "on i915 the GPU's clock is raised for every copy the compositor makes into a GPU buffer",
        "crates/neodesk-shell/src/screenshot/wayland.rs",
        "                self.booster = Booster::open(&node);\n",
        "",
        _pytest("tests/ui/test_shell_screenshot.py", "-k", "urged_on"),
        r"a copy was not urged on as its driver allows",
    ),
    Drill(
        "screenshot-urging-ends",
        "a compositor that never answers does not keep the capture thread awake",
        "crates/neodesk-shell/src/screenshot/wayland.rs",
        "            if over || now >= urging.until {",
        "            if over {",
        _pytest("tests/ui/test_shell_screenshot.py", "-k", "urged_on"),
        r"the capture thread keeps waking for a compositor that does not answer",
    ),
    Drill(
        "screenshot-only-i915-is-asked",
        "the wait's ioctl number is i915's: no other driver is sent it",
        "crates/neodesk-shell/src/screenshot/boost.rs",
        "    driver == DRIVER\n",
        "    driver.starts_with(DRIVER) || !driver.is_empty()\n",
        SCREENSHOT_UNIT,
        r"the number means something else to",
    ),
    Drill(
        "screenshot-copy-begun-is-traced",
        "the trace says when the compositor began a copy, from the time its ready event carries",
        "crates/neodesk-shell/src/screenshot/wayland.rs",
        "    asked.checked_sub(now.checked_sub(stamp)?)\n",
        "    now.checked_sub(stamp).and(asked.checked_sub(now))\n",
        SCREENSHOT_UNIT,
        r"the_time_a_copy_began_is_counted_from_its_asking",
    ),
    Drill(
        "screenshot-ready-time-cannot-overflow",
        "no time a compositor sends with a ready event ends the capture thread",
        "crates/neodesk-shell/src/screenshot/wayland.rs",
        "    seconds.saturating_add(Duration::from_nanos(u64::from(nsec))) // whatever the compositor sends\n",
        "    seconds + Duration::from_nanos(u64::from(nsec))\n",
        SCREENSHOT_UNIT,
        r"overflow when adding durations|adding durations should not exceed",
    ),
    Drill(
        "nest-waits-out-hyprlands-crash-at-exit",
        "a nested Hyprland is stopped only once no share is running, and its crash fails the test",
        "tests/ui/hyprland_nest.py",
        "                time.sleep(SHARES_ENDED_S)\n",
        "",
        _pytest("tests/ui/test_shell_screenshot.py", "-k", "right_after_a_copy"),
        r"the nested Hyprland crashed \(signal 11\)",
    ),
    Drill(
        "screenshot-gpu-caches-kept",
        "GTK keeps what the drawings made ahead made: a key long after start compiles no GL program in its frame",
        "crates/neodesk-shell/src/main.rs",
        "    neodesk_shell::memory::keep_gpu_caches(); // and while it still is\n",
        "",
        _pytest("tests/ui/test_shell_screenshot.py", "-k", "long_after_start"),
        r"the first frames after a pause compiled \[",
    ),
    Drill(
        "orb-draws-nothing-unseen",
        "the orb draws no frame while it cannot be seen (screen off, locked, under a fullscreen window)",
        "crates/neodesk-shell/src/ui/orb.rs",
        "    if state.reduced_motion.get() || !state.seen.get() || !widget.is_mapped() {",
        "    if state.reduced_motion.get() || !widget.is_mapped() {",
        _pytest("tests/ui/test_shell_orb_unseen.py", "-k", "fullscreen_window"),
        r"the screen off: the orb drew frames no one could see",
    ),
    Drill(
        "orb-follows-the-lock",
        "the session lock is followed from Hyprland's lock notifier",
        "crates/neodesk-services/src/compositor/sight.rs",
        "            hyprland_lock_notification_v1::Event::Locked => state.locked = true,",
        "            hyprland_lock_notification_v1::Event::Locked => state.locked = false,",
        _pytest("tests/ui/test_shell_orb_unseen.py", "-k", "fullscreen_window"),
        r"the session locked: the orb still counts as seen",
    ),
    Drill(
        "orb-open-dock-over-fullscreen",
        "the open dock is over a fullscreen window: there its orb is seen and drawn",
        "crates/neodesk-shell/src/dock/wake.rs",
        "    !(locked || output_off || (fullscreen_on_output && layer == DockLayer::Top))",
        "    !(locked || output_off || fullscreen_on_output)",
        _pytest("tests/ui/test_shell_orb_unseen.py", "-k", "fullscreen_window"),
        r"the dock opened over the fullscreen window: the orb does not count as seen again",
    ),
    Drill(
        "orb-own-screen-only",
        "only the dock's own screen going off stops the orb, not another one's",
        "crates/neodesk-services/src/compositor/sight.rs",
        "        self.0.state.borrow().outputs.iter().any(|o| o.name == name && o.off)",
        "        self.0.state.borrow().outputs.iter().any(|o| o.off)",
        _pytest("tests/ui/test_shell_orb_unseen.py", "-k", "own_screen"),
        r"off, the dock's .* on: the orb does not count as seen again",
    ),
    Drill(
        "orb-no-frame-for-a-look-change-unseen",
        "a change of the orb's look while it cannot be seen draws no frame (the dock folding under fullscreen)",
        "crates/neodesk-shell/src/ui/orb.rs",
        "        if self.state.seen.get() {",
        "        if self.state.seen.get() || !self.state.seen.get() {",
        _pytest("tests/ui/test_shell_orb_unseen.py", "-k", "fullscreen_window"),
        r"resting under the fullscreen window again: the orb drew frames no one could see",
    ),
    Drill(
        "idle-times-start-again-after-an-inhibitor",
        "the lock and the screen count from the end of a film that kept the PC awake, when nobody came back",
        "crates/neodesk-services/src/idle.rs",
        "                actions.extend(free.into_iter().map(IdleAction::RestartTimer));",
        "                drop(free);",
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "idle::tests"),
        r"only_a_time_that_came_while_held_starts_again",
    ),
    Drill(
        "comp-vblank-watchdog-keeps-dispatch-timer-free",
        "steady vblank rendering keeps dispatch(None) and recovers a genuinely lost flip (#520)",
        "crates/neodesk-comp/src/drm.rs",
        "    if elapsed >= limit {",
        "    if false && elapsed >= limit {",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--lib", "vblank_watchdog_ignores_healthy"),
        r"vblank_watchdog_ignores_healthy_flips_and_recovers_a_lost_flip",
    ),
    Drill(
        "comp-held-pictures-leave-a-program-a-buffer",
        "a program without VSync has a buffer to draw in while a frame is on its way (#521)",
        "crates/neodesk-comp/src/held_pictures.rs",
        " && self.plain && self.taken != Some(frame)\n",
        " && self.plain\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--lib", "held_pictures"),
        r"no_picture_is_held_next_to_one_that_was_taken",
    ),
    Drill(
        "comp-held-pictures-only-without-vsync",
        "the pictures of a program that waits for the screen are never held (#521)",
        "crates/neodesk-comp/src/held_pictures.rs",
        "        self.pictures = 0;\n        self.steady = false;\n",
        "",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--lib", "held_pictures"),
        r"a_program_that_rested_starts_anew",
    ),
    Drill(
        "comp-chosen-picture-is-kept-apart",
        "the picture for the next frame is taken before the ones that came after it (#521)",
        "crates/neodesk-comp/src/held_pictures.rs",
        "            buffer: attributes.buffer.take(),\n",
        "            buffer: None,\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--lib", "held_pictures"),
        r"the_chosen_picture_is_taken_before_the_ones_that_came_after_it",
    ),
    Drill(
        "comp-replaced-picture-leaves-its-damage",
        "where a picture changed that is never shown, the next one is drawn as well (#521)",
        "crates/neodesk-comp/src/held_pictures.rs",
        "        newest.damage.append(&mut self.damage);\n",
        "        self.damage.clear();\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--lib", "held_pictures"),
        r"what_the_chosen_picture_changed_is_drawn_with_the_one_that_replaces_it",
    ),
    Drill(
        "backdrop-no-larger-than-it-is-shown",
        "a wallpaper takes no more graphics memory than the screen needs (#523)",
        "crates/neodesk-core/src/backdrop.rs",
        "    Ok(Image::Pixels(smaller(&pixels, shown).unwrap_or(pixels)))\n",
        "    Ok(Image::Pixels(smaller(&pixels, shown).filter(|_| false).unwrap_or(pixels)))\n",
        (CARGO, "test", "-p", "neodesk-core", "--locked", "--features", "gtk", "--lib", "backdrop"),
        r"an_image_file_is_loaded_no_larger_than_it_is_shown",
    ),
    Drill(
        "backdrop-counts-pixels-by-their-part",
        "a smaller wallpaper is the mean of what each pixel covers, so that fine lines stay (#523)",
        "crates/neodesk-core/src/backdrop.rs",
        "(end.min((at + 1) * to) - start.max(at * to)) as f32 / from as f32;",
        "(end.min((at + 1) * to) - start.max(at * to)).min(1) as f32 * to as f32 / from as f32;",
        (CARGO, "test", "-p", "neodesk-core", "--locked", "--features", "gtk", "--lib", "backdrop"),
        r"a_smaller_image_has_the_means_of_what_it_covers",
    ),
    Drill(
        "comp-fullscreen-enables-primary-plane-scanout",
        "unobstructed fullscreen windows enable ALLOW_PRIMARY_PLANE_SCANOUT_ANY for direct scanout (#521)",
        "crates/neodesk-comp/src/drm.rs",
        "        FrameFlags::DEFAULT.union(FrameFlags::ALLOW_PRIMARY_PLANE_SCANOUT_ANY)",
        "        FrameFlags::DEFAULT",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--lib", "drm_frame_flags_allow_any_scanout"),
        r"drm_frame_flags_allow_any_scanout_for_fullscreen_but_never_display_only_or_sw_gamma",
    ),
    Drill(
        "comp-night-light-has-the-colors-of-a-table",
        "without a color table Night Light multiplies the picture, so that black stays black (#542)",
        "crates/neodesk-comp/src/night_light.rs",
        "gl.BlendFunc(ffi::DST_COLOR, ffi::ZERO)",
        "gl.BlendFunc(ffi::ONE, ffi::ONE_MINUS_SRC_COLOR)",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--lib", "night_light::tests"),
        r"every_color_is_as_with_a_color_table",
    ),
    Drill(
        "comp-night-light-draws-only-what-changed",
        "Night Light without a color table doesn't draw the whole screen again for every frame (#542)",
        "crates/neodesk-comp/src/night_light.rs",
        "TintElement { id: self.id.clone(), ",
        "TintElement { id: Id::new(), ",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--lib", "night_light::tests"),
        r"only_what_changed_is_drawn_again",
    ),
    Drill(
        "comp-a-press-only-lights-the-screens",
        "the press that lights the screens reaches no app",
        "crates/neodesk-comp/src/screens_off.rs",
        "                if woke && !for_the_pc {",
        "                if woke && !for_the_pc && self.screens_asleep {",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "a_press_lights"),
        r"a_press_lights_the_screens_and_no_app_gets_it",
    ),
    Drill(
        "comp-a-screen-in-use-is-never-switched-off",
        "a screen that is on and that NeoDesk uses stays on while NeoDesk takes it over",
        "crates/neodesk-comp/src/takeover.rs",
        "if self.crtcs.contains(&(crtc, true)) && wanted(screen, crtc) {",
        "if self.crtcs.contains(&(crtc, false)) && wanted(screen, crtc) {",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--lib", "takeover"),
        r"screens_that_neodesk_uses_are_never_switched_off",
    ),
    Drill(
        "comp-a-still-pointer-is-looked-after",
        "an app hears that its window opened under a pointer that lies still",
        "crates/neodesk-comp/src/hover.rs",
        "    if focus != Some(surface) {\n        return true;",
        "    if focus != Some(surface) {\n        return false;",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "a_window_under_a_still"),
        r"a_window_under_a_still_pointer_is_told_of_it",
    ),
    Drill(
        "comp-a-fullscreen-window-covers-the-bar",
        "nothing of the desktop stands in front of a fullscreen video or game",
        "crates/neodesk-comp/src/backend.rs",
        "    if state.panels_are_covered(output) {",
        "    if state.panels_are_covered(output) && state.windows.is_empty() {",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "a_fullscreen_window"),
        r"a_fullscreen_window_covers_the_bar_but_not_what_is_on_the_overlay_layer",
    ),
    Drill(
        "comp-a-nested-desktop-is-upright",
        "a desktop in a window of another desktop is not upside down",
        "crates/neodesk-comp/src/backend.rs",
        "OutputDamageTracker::new(size, scale, Transform::Flipped180)",
        "OutputDamageTracker::new(size, scale, Transform::Normal)",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "a_nested_desktop"),
        r"a_nested_desktop_is_drawn_upright_and_a_fullscreen_window_covers_its_bar",
    ),
    Drill(
        "comp-an-opened-dock-gets-the-keyboard",
        "the dock opened with a key answers to Esc, the arrows and Enter",
        "crates/neodesk-comp/src/handlers.rs",
        "let opened = asking && !was_asking && (was_shown || layer.layer() == Layer::Overlay);",
        "let opened = asking && !was_shown && layer.layer() == Layer::Overlay;",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "a_panel_on_the_screen"),
        r"a_panel_on_the_screen_that_opens_gets_the_keyboard_until_it_closes_or_the_user_goes_on",
    ),
    Drill(
        "comp-tells-when-the-panels-are-covered",
        "the dock's orb stops behind a game that opens fullscreen",
        "crates/neodesk-comp/src/backend.rs",
        "            state.flush_expired_pending_tile_locations();\n        }\n        state.tell_covered_panels();\n",
        "            state.flush_expired_pending_tile_locations();\n        }\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "the_desktop_hears"),
        r"the_desktop_hears_when_a_window_that_opens_fullscreen_covers_the_bar",
    ),
    Drill(
        "comp-the-panel-opened-last-is-in-front",
        "the dock opens in front of Settings, which was created after it",
        "crates/neodesk-comp/src/backend.rs",
        "    ordered.sort_by_cached_key(|layer| layer_order(target, layer));",
        "    ordered.sort_by_key(|layer| layer_rank(target, layer));",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "the_panel_that_opens_last"),
        r"the_panel_that_opens_last_is_in_front_and_has_the_keyboard",
    ),
    Drill(
        "comp-a-panel-behind-does-not-take-the-keyboard",
        "Settings draws itself behind the open dock, and the keyboard stays with the dock",
        "crates/neodesk-comp/src/backend.rs",
        "    let chosen = opened.or(focused.as_deref());",
        "    let chosen = opened.filter(|_| focused.is_none() || opened.is_some());",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "the_panel_that_opens_last"),
        r"a picture of Settings doesn't take the keyboard back",
    ),
    Drill(
        "comp-a-panel-gets-the-keyboard-after-the-prompt",
        "the dock opened behind the password prompt listens to the keyboard when the prompt is gone",
        "crates/neodesk-comp/src/handlers.rs",
        "                self.waiting_panel = opened;",
        "                self.waiting_panel = None;",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "the_panel_that_opens_last"),
        r"the dock waited for it behind the prompt",
    ),
    Drill(
        "comp-a-covered-panel-does-not-take-the-keyboard",
        "what is typed goes to the fullscreen window, not to the dock under it",
        "crates/neodesk-comp/src/backend.rs",
        "layers_around_windows_on(state, output).0.contains(&target);",
        "!layers_around_windows_on(state, output).0.is_empty();",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "a_panel_under_a"),
        r"nobody sees the dock",
    ),
    Drill(
        "comp-a-covered-panel-does-not-wait-for-the-keyboard",
        "the dock that asked for the keyboard under a fullscreen window does not get it later on",
        "crates/neodesk-comp/src/handlers.rs",
        "            if front.is_some() && opened.is_some() && front != opened {",
        "            if opened.is_some() && front != opened {",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "a_panel_under_a"),
        r"the dock has not waited",
    ),
    Drill(
        "comp-tells-of-a-window-that-goes-fullscreen",
        "the desktop hears at once that a window covers the bar and the dock",
        "crates/neodesk-comp/src/state.rs",
        "            self.emit_event(&Event::WindowFullscreenChanged { address, fullscreen });\n",
        "",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "a_fullscreen_window"),
        r"a_fullscreen_window_covers_the_bar_but_not_what_is_on_the_overlay_layer",
    ),
    Drill(
        "services-the-press-that-wakes-the-pc",
        "the press of the power button that wakes the PC does not put it back to sleep",
        "crates/neodesk-services/src/idle.rs",
        "now.saturating_duration_since(at) < WAKING_PRESS)",
        "now.saturating_duration_since(at) > WAKING_PRESS)",
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "idle::tests"),
        r"the_press_that_wakes_the_pc_does_nothing_else",
    ),
    Drill(
        "comp-lists-of-protocols-are-given-back",
        "a program's lists of protocols leave no memory behind in the compositor",
        "crates/neodesk-comp/src/state.rs",
        "            fixes_state: FixesState::new::<Self>(&display_handle),",
        "            fixes_state: {\n                let fixes = FixesState::new::<Self>(&display_handle);\n"
        "                display_handle.disable_global::<Self>(fixes.global());\n                fixes\n            },",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "lists_of_protocols"),
        r"lists_of_protocols_that_are_given_back_leave_no_memory_behind",
    ),
    Drill(
        "comp-a-program-with-vsync-goes-on",
        "a picture that waited for the one before is taken when that was shown",
        "crates/neodesk-comp/src/frames.rs",
        "                if barrier.is_some() || due {",
        "                if due {",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "every_picture_that_waits"),
        r"the window stopped after 1 of 6 pictures",
    ),
    Drill(
        "comp-a-program-that-nobody-sees-goes-on",
        "a minimized program with VSync gets its frames, although no screen shows it",
        "crates/neodesk-comp/src/backend.rs",
        "                state.look_under_pointer();\n                state.watch_unseen_windows();\n",
        "                state.look_under_pointer();\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "every_picture_that_waits"),
        r"the window that is minimized stopped after \d of 6 pictures",
    ),
    Drill(
        "comp-a-picture-for-a-certain-time-comes-by-itself",
        "a picture that is for a certain time is shown then, also when nothing else happens",
        "crates/neodesk-comp/src/handlers.rs",
        "            state.wake_for_timed_picture(surface);\n",
        "",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "a_picture_for_a_certain"),
        r"the picture for a certain time was never shown",
    ),
    Drill(
        "comp-a-screen-without-a-new-picture-keeps-its-rhythm",
        "a screen with nothing new to show tells its programs at its next refresh, not at once",
        "crates/neodesk-comp/src/frames.rs",
        "    refresh.saturating_sub(Duration::from_nanos(u64::try_from(into).unwrap_or(0)))",
        "    Duration::from_nanos(u64::try_from(into).unwrap_or(0))",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--lib", "frames::tests"),
        r"the_next_refresh_follows_the_rhythm_of_the_screen",
    ),
    Drill(
        "comp-a-picture-for-a-certain-time-makes-its-refresh",
        "a picture for a certain time is taken before the refresh that shows it, not at that time",
        "crates/neodesk-comp/src/frames.rs",
        ".as_nanos().checked_sub(1) else { return told };",
        ".as_nanos().checked_sub(0) else { return told };",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--lib", "frames::tests"),
        r"a_picture_for_a_certain_time_is_taken_after_the_refresh_before_it",
    ),
    Drill(
        "comp-a-key-reaches-a-panel-while-no-window-is-open",
        "what waits for a program is sent before the compositor sleeps, also without any window",
        "crates/neodesk-comp/src/backend.rs",
        "        // next thing that happens.\n        let _ = display.borrow_mut().flush_clients();\n",
        "        // next thing that happens.\n        if !state.windows.is_empty() {\n"
        "            let _ = display.borrow_mut().flush_clients();\n        }\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "a_key_reaches_a_panel"),
        r"Enter reached the panel within a second",
    ),
    Drill(
        "comp-a-window-over-a-fullscreen-one-keeps-the-pc-awake",
        "an app in front of a fullscreen window is seen, so its wish to keep the screen on counts",
        "crates/neodesk-comp/src/state.rs",
        "            if *elem == managed.window {\n                return false;",
        "            if *elem == managed.window && managed.fullscreen {\n                return false;",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "idle_inhibit_stacking"),
        r"idle_inhibit_stacking_above_fullscreen_and_sync_subsurface_commit",
    ),
    Drill(
        "comp-tiling-keeps-the-order-of-windows",
        "a window that was brought to the front stays there when the tiles are placed again",
        "crates/neodesk-comp/src/state.rs",
        "                        self.space.relocate_element(&managed.window, place_loc);",
        "                        self.space.map_element(managed.window.clone(), place_loc, false);",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "idle_inhibit_stacking"),
        r"idle_inhibit_stacking_above_fullscreen_and_sync_subsurface_commit",
    ),
    Drill(
        "comp-a-part-of-a-window-that-appears-with-its-parent-keeps-the-pc-awake",
        "a picture inside a window that appears with the window's next commit counts at once",
        "crates/neodesk-comp/src/handlers.rs",
        "layer_mapping_changed || self.has_idle_inhibitor_in_subtree(surface)",
        "layer_mapping_changed || self.idle_inhibitors.iter().any(|(s, _)| s.id() == surface.id())",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "idle_inhibit_stacking"),
        r"idle_inhibit_stacking_above_fullscreen_and_sync_subsurface_commit",
    ),
    Drill(
        "shell-a-resting-pointer-does-not-point",
        "a notification that comes up under a mouse that lies still goes away by itself",
        "crates/neodesk-shell/src/ui/pointing.rs",
        "            Some(came) if came != (x, y) => self.moved.set(true),",
        "            Some(came) if came != (-x, y) => self.moved.set(true),",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "pointing::tests"),
        r"a_pointer_that_lies_still_does_not_point",
    ),
    Drill(
        "idle-inhibit-blocks-timeout",
        "an active logind idle block inhibitor prevents idle lock, screen-off and sleep actions",
        "crates/neodesk-services/src/idle.rs",
        "        self.idle || (self.sleep && matches!(stage, IdleStage::Sleep))",
        "        self.sleep && (self.idle || matches!(stage, IdleStage::Sleep))",
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "idle::tests"),
        r"idle_inhibitor_blocks_all_idle_timeouts",
    ),
    Drill(
        "idle-suspend-locks-before-release",
        "PrepareForSleep(true) requests session lock before releasing the sleep delay inhibitor",
        "crates/neodesk-services/src/idle.rs",
        (
            "                    actions.push(IdleAction::RequestLockSession);\n"
            "                    actions.push(IdleAction::ArmSleepLockTimeout);"
        ),
        "                    actions.push(IdleAction::ReleaseSleepInhibitor);",
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "idle::tests"),
        r"prepare_for_sleep_locks_before_releasing_inhibitor_and_wakes_dpms",
    ),
    Drill(
        "warm-up-steps-named",
        "each start-up step names itself in its trace line",
        "crates/neodesk-shell/src/ui/warmup.rs",
        "    if taken.is_empty() { UNNAMED.to_owned() } else { taken }",
        "    UNNAMED.to_owned()",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "warmup"),
        r"a_step_names_itself_and_the_next_starts_unnamed",
    ),
    Drill(
        "rehearsal-survives-a-gone-surface",
        "nothing is drawn ahead through a renderer whose surface is gone (an output unplugged as the desktop starts)",
        "crates/neodesk-shell/src/ui/rehearse.rs",
        "    renderer.is_realized() && bounds.width() > 0.0 && bounds.height() > 0.0",
        "    bounds.width() > 0.0 && bounds.height() > 0.0",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "rehearse"),
        r"nothing_is_drawn_through_a_renderer_whose_surface_is_gone",
    ),
    Drill(
        "screenshot-spare-made-again",
        "the spare buffers used by a capture are made again",
        "crates/neodesk-shell/src/screenshot/wayland.rs",
        "            state.respare_at = None;\n            state.make_spares(&handle);",
        "            state.respare_at = None;",
        _pytest("tests/ui/test_shell_screenshot.py", "-k", "spare_gpu"),
        r"the spares used are not made again",
    ),
    Drill(
        "warm-up-parts-cover-pixels",
        "a drawing's parts drawn ahead each cover a pixel (GTK renders no texture for an empty one)",
        "crates/neodesk-shell/src/ui/rehearse.rs",
        "        bounds.width() > 0.0 && bounds.height() > 0.0\n",
        "        bounds.width() >= 0.0\n",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "rehearse"),
        r"a_drawing_is_drawn_first_in_parts_each_under_its_scale",
    ),
    Drill(
        "shell-start-icon-theme-once",
        "GTK's start-up does not index the icon theme again on the main thread (the resource base path is unset)",
        "crates/neodesk-shell/src/main.rs",
        "    app.set_resource_base_path(None);\n",
        "",
        _pytest("tests/ui/test_shell_start.py"),
        r"GTK's start-up took \d+ ms: it indexed the icon theme again",
    ),
    Drill(
        "bar-recording-indicator",
        "while a recording runs the bar shows the time recorded",
        "crates/neodesk-bar/src/recording.rs",
        "        item.set_visible(true);",
        "        item.set_visible(false);",
        _pytest("tests/ui/test_bar_recording.py"),
        r"the recording is not shown",
    ),
    Drill(
        "glass-blur-minimum",
        "glass_blur's minimum is the lowest blur that frosts (10), in the native schema as in the reference's",
        "crates/neodesk-core/src/config.rs",
        "pub const GLASS_BLUR_MIN: i64 = 10;",
        "pub const GLASS_BLUR_MIN: i64 = 0;",
        _core_test("conformance"),
        r"failed: rendering",
    ),
    Drill(
        "glass-blur-read-as-minimum",
        "a file with glass_blur below the minimum starts the bar and the desktop, every glass panel frosted",
        "crates/neodesk-core/src/config.rs",
        "            let low = if strict { None } else { settled(section, key, field.kind, value) };",
        "            let low = if strict { None } else { None::<i64> };",
        _pytest("tests/ui/test_glass.py", "-k", "lowest"),
        r"FAILED tests/ui/test_glass\.py::test_glass_below_the_lowest_blur_is_read_as_it_and_frosts",
    ),
    Drill(
        "brightness-only-its-screen",
        "Display's Brightness row is not shown under an external screen (it read as the Acer's, lit the laptop)",
        "crates/neodesk-shell/src/settings/system/pages/display.rs",
        "        Control::Slider(slider) => slider.shown_when(shown),",
        "        Control::Slider(slider) => Control::Slider(slider),",
        _pytest("tests/ui/test_shell_settings.py", "-k", "brightness"),
        r"no Brightness row for the Acer",
    ),
    Drill(
        "checks-take-the-accent-native",
        "the native stylesheet keeps the reference's accent on checked checks and radios",
        "crates/neodesk-core/src/theme/render/neodesk_css.rs",
        "  background-image: none;  /* GTK paints its checked boxes with a gradient image over the colour */\n",
        "",
        _core_test("theme_conformance", "every_renderer_writes"),
        r"neodesk\.css for rose-gold",
    ),
    # Milestone A: bar flyout controls, Wi-Fi connect/password overlays, monitor mode and session power actions.
    Drill(
        "bar-sound-mute-snap",
        "muting an output or microphone snaps the bar flyout slider to 0 while keeping the prior restore level",
        "crates/neodesk-bar/src/flyouts/sound.rs",
        "    let shown = if muted { 0 } else { percent };",
        "    let shown = percent;",
        (CARGO, "test", "-p", "neodesk-bar", "--locked", "--lib", "flyouts::sound::tests"),
        r"muted_slider_snaps_to_zero_and_keeps_prior_level",
    ),
    Drill(
        "bar-battery-of-a-silent-device",
        "the battery stays in the bar while one of UPower's devices doesn't answer (#550)",
        "crates/neodesk-bar/src/power.rs",
        "        if !self.every_device_answered()\n",
        "        if !self.upower_scanned.get()\n",
        (CARGO, "test", "-p", "neodesk-bar", "--locked", "--lib", "power::tests"),
        r"until_every_device_has_answered_the_kernel_says_how_full_the_battery_is",
    ),
    Drill(
        "bar-battery-session-actions",
        "the Power flyout includes Lock, Log out, Restart and Shut down Fluent UI icon footer actions",
        "crates/neodesk-bar/src/flyouts/battery.rs",
        '        ("Shut down", "Power off the computer", FooterIcon::ShutDown, SessionAction::ShutDown),',
        '        ("Sleep", "Power off the computer", FooterIcon::ShutDown, SessionAction::ShutDown),',
        (CARGO, "test", "-p", "neodesk-bar", "--locked", "--lib", "flyouts::battery::tests"),
        r"session_footer_lists_all_four_power_actions",
    ),
    Drill(
        "bar-wifi-monitor-detection",
        "monitor mode capability detection checks * monitor under Supported interface modes",
        "crates/neodesk-services/src/nm.rs",
        '                if mode.trim() == "monitor" {',
        '                if mode.trim() == "managed" {',
        (CARGO, "test", "-p", "neodesk-bar", "--locked", "--lib", "flyouts::network::tests"),
        r"monitor_mode_detection_parses_iw_and_sysfs",
    ),
    Drill(
        "bar-wifi-autoconnect-option",
        "new Wi-Fi connection profiles preserve the Connect automatically checkbox state",
        "crates/neodesk-bar/src/flyouts/network.rs",
        '            ("autoconnect".to_owned(), owned(&Variant::from(autoconnect))),',
        '            ("autoconnect".to_owned(), owned(&Variant::from(true))),',
        (CARGO, "test", "-p", "neodesk-bar", "--locked", "--lib", "flyouts::network::tests"),
        r"new_profile_with_options_sets_autoconnect_password_and_interface",
    ),
    # Milestone B: Settings Bar & Screenshots pages and Network Wi-Fi adapter settings.
    Drill(
        "settings-bar-page-validation",
        "Settings > Bar rejects invalid preview background hex colours",
        "crates/neodesk-shell/src/settings/personal/pages/bar.rs",
        "        if !valid_hex_colour(trimmed) {",
        "        if false && !valid_hex_colour(trimmed) {",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "settings::personal::pages::bar::tests"),
        r"bar_settings_round_trip_and_reject_bad_colours",
    ),
    Drill(
        "settings-screenshots-page-sound",
        "Settings > Screenshots persists recording sound choices in [screenshots] sound",
        "crates/neodesk-shell/src/settings/personal/pages/screenshots.rs",
        '                        set(move |v: String| p_set.desktop.set_config("screenshots", '
        '"sound", &ConfigValue::Str(v))),',
        "                        set(move |_v: String| Ok(())),",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "settings::personal::pages::screenshots::tests"),
        r"recording_sound_round_trips_through_config",
    ),
    Drill(
        "settings-network-wifi-adapters",
        "Settings > Network lists only monitor-capable Wi-Fi adapters under Monitor mode",
        "crates/neodesk-shell/src/settings/connected/pages/network.rs",
        "            if !adapter.supports_monitor {",
        "            if false && !adapter.supports_monitor {",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "settings::connected::pages::network::tests"),
        r"wifi_adapters_default_interface_monitor_mode_and_password_copy",
    ),
    # Milestone C: Calendar & Reminders cloud sync (Apple iCloud, Google, Microsoft).
    Drill(
        "calendar-endpoint-https-only",
        "calendar account endpoints reject plain HTTP outside loopback test servers",
        "crates/neodesk-services/src/calendar/sync.rs",
        '    if trimmed.starts_with("https://")',
        '    if trimmed.starts_with("http")',
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "calendar::sync::tests"),
        r"endpoint_validation_rejects_plain_http_except_loopback",
    ),
    Drill(
        "calendar-ics-parser",
        "Apple iCloud CalDAV XML and RFC 5545 iCalendar parser extracts VEVENTs and VTODO reminders",
        "crates/neodesk-services/src/calendar/parsers.rs",
        '            "SUMMARY" => summary = unescape_ics_text(value),',
        '            "SUMMARY" => summary = value.trim().to_owned(),',
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "calendar::parsers::tests"),
        r"apple_caldav_xml_and_ics_parse_events_and_reminders",
    ),
    Drill(
        "calendar-google-microsoft-parsers",
        "Google Calendar and Microsoft Graph parsers skip cancelled events",
        "crates/neodesk-services/src/calendar/parsers.rs",
        '        if item.get("status").and_then(Value::as_str) == Some("cancelled") {',
        "        if false {",
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "calendar::parsers::tests"),
        r"google_events_and_tasks_parse_and_skip_cancelled",
    ),
    Drill(
        "calendar-sqlite-cascade",
        "removing a linked calendar account cascades deletion of its cached events and reminders",
        "crates/neodesk-services/src/calendar/mod.rs",
        '"PRAGMA foreign_keys = ON;',
        '"PRAGMA foreign_keys = OFF;',
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "calendar::tests"),
        r"sqlite_store_round_trips_accounts_events_reminders_and_cascades",
    ),
    # Milestone D: Built-in Task Manager overlay and privileged systemd service control.
    Drill(
        "task-manager-pid-guard",
        "Task Manager refuses sending signals to PID <= 1 or the warm shell's own PID",
        "crates/neodesk-shell/src/task_manager/system.rs",
        "    pid <= 1 || pid == self_pid",
        "    pid <= 1",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "task_manager::system::tests"),
        r"systemctl_parser_and_unit_validator_and_pid_guards_work",
    ),
    Drill(
        "task-manager-cpu-delta",
        "Task Manager CPU delta computes active percentage from busy/total jiffy deltas",
        "crates/neodesk-shell/src/task_manager/system.rs",
        "        let db = self.busy.saturating_sub(prev.busy);",
        "        let db = 0;",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "task_manager::system::tests"),
        r"proc_stat_and_cpu_deltas_compute_exact_percentages",
    ),
    Drill(
        "task-manager-startup-override",
        "disabling an XDG autostart app writes Hidden=true in the user override without editing system files",
        "crates/neodesk-shell/src/task_manager/system.rs",
        '    if in_entry {\n        out.push(format!("Hidden={}", if enabled { "false" } else { "true" }));',
        '    if in_entry {\n        out.push("Hidden=false".to_owned());',
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "task_manager::system::tests"),
        r"startup_apps_override_user_dir_without_modifying_system_dir",
    ),
    Drill(
        "task-manager-overlay-tabs",
        "Task Manager IPC tab parser accepts all six Windows Task Manager tabs",
        "crates/neodesk-shell/src/task_manager/window.rs",
        '            "services" => Some(Self::Services),',
        '            "services" => None,',
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "task_manager::window::tests"),
        r"tab_parser_recognises_all_six_windows_task_manager_tabs",
    ),
    Drill(
        "notifications-strip-markup",
        "untrusted notification markup is stripped into plain text",
        "crates/neodesk-services/src/notifications.rs",
        "pub fn strip_markup(input: &str) -> String {\n    let mut no_tags = String::with_capacity(input.len());",
        (
            "pub fn strip_markup(input: &str) -> String {\n"
            "    return input.to_owned();\n"
            "    let mut no_tags = String::with_capacity(input.len());"
        ),
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "notifications::tests"),
        r"strip_markup_removes_tags_and_unescapes_entities_safely",
    ),
    Drill(
        "notifications-dnd-suppresses-toast",
        "Do Not Disturb suppresses notification popups while keeping unread history",
        "crates/neodesk-services/src/notifications.rs",
        "        let suppressed = self.dnd || self.is_muted(&incoming.app_name);",
        "        let suppressed = self.is_muted(&incoming.app_name);",
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "notifications::tests"),
        r"dnd_and_muted_apps_suppress_toasts_and_keep_unread_history",
    ),
    Drill(
        "polkit-cookie-newline-rejected",
        "Polkit BeginAuthentication rejects cookies containing newlines",
        "crates/neodesk-services/src/polkit.rs",
        "    if cookie.is_empty() || cookie.contains('\\n') || cookie.contains('\\r') {",
        "    if cookie.is_empty() {",
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "polkit::tests"),
        r"parse_begin_authentication_parses_identities_and_rejects_bad_cookies",
    ),
    Drill(
        "polkit-broken-check-is-started-once",
        "a password check that fails before it asks is not started again until the person asks for it",
        "crates/neodesk-shell/src/polkit/mod.rs",
        "                if talk.was_asked() {\n",
        "                if talk.was_asked() || true {\n",
        _pytest("tests/ui/test_polkit.py", "-k", "refused"),
        r"a check that fails at once is started once",
    ),
    Drill(
        "polkit-helper-protocol",
        "Polkit helper parser distinguishes SUCCESS and FAILURE responses",
        "crates/neodesk-services/src/polkit.rs",
        '    if trimmed == "FAILURE" {\n        return Some(HelperEvent::Failure);\n    }',
        '    if trimmed == "FAILURE" {\n        return Some(HelperEvent::Success);\n    }',
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "polkit::tests"),
        r"helper_session_drives_mock_helper_to_success_and_failure",
    ),
    Drill(
        "night-light-schedule-overnight",
        "night light overnight schedule (20:00..07:00) stays active past midnight until end time",
        "crates/neodesk-services/src/night_light.rs",
        "        std::cmp::Ordering::Greater => now_minute >= start || now_minute < end,",
        "        std::cmp::Ordering::Greater => now_minute >= start && now_minute < end,",
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "night_light::tests"),
        r"overnight_and_same_day_schedules_evaluate_correctly",
    ),
    Drill(
        "night-light-warm-reduces-blue",
        "warm Kelvin gamma ramps reduce blue more than green while keeping 6500 K identity",
        "crates/neodesk-services/src/night_light.rs",
        "    let b = (b_raw / b_ref).clamp(0.0, 1.0);",
        "    let b = 1.0_f64;",
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "night_light::tests"),
        r"warm_kelvin_reduces_blue_more_than_green_and_6500_is_identity",
    ),
    Drill(
        "lock-wrong-password-never-unlocks",
        "neodesk-lock keeps the session locked and sets Failed ring on PAM failure",
        "crates/neodesk-lock/src/state.rs",
        "            LockEvent::PamFinished(Err(msg)) => {\n                self.phase = AuthPhase::Failed;",
        "            LockEvent::PamFinished(Err(msg)) => {\n                self.phase = AuthPhase::Unlocked;",
        (CARGO, "test", "-p", "neodesk-lock", "--locked", "--lib", "state::tests"),
        r"failed_pam_shows_error_and_typing_resets_ring",
    ),
    Drill(
        "lock-hears-of-the-lockout",
        "PAM is not asked to be silent: pam_faillock then says that the account is locked, and for how long",
        "crates/neodesk-pam/src/lib.rs",
        "pam_authenticate(handle, 0)",
        "pam_authenticate(handle, PAM_SILENT)",
        (CARGO, "test", "-p", "neodesk-pam", "--locked", "--lib", "tests::"),
        r"a_locked_account_is_called_locked_and_a_wrong_password_wrong",
    ),
    Drill(
        "greeter-keeps-what-the-modules-say",
        "the sign-in screen says that the account is locked and doesn't call the right password wrong",
        "crates/neodesk-greeter/src/protocol.rs",
        "                        talk.said(&auth_message);\n",
        "                        let _ = auth_message;\n",
        (CARGO, "test", "-p", "neodesk-greeter", "--locked", "--bin", "neodesk-greeter", "protocol::tests"),
        r"a_refused_sign_in_says_why",
    ),
    Drill(
        "error-messages-are-readable-on-glass",
        "the red of error messages gets as much of the theme's text color as its panels need",
        "crates/neodesk-core/src/theme/render/neodesk_css.rs",
        "        .find(|red| panel.iter().all(|surface| contrast(*red, *surface) >= AA_TEXT))\n",
        "        .next()\n",
        (CARGO, "test", "-p", "neodesk-core", "--locked", "--lib", "neodesk_css::tests"),
        r"error_messages_are_red_and_readable_on_the_glass_of_every_theme",
    ),
    Drill(
        "lock-t2-sep-locked-detected",
        "neodesk-lock detects Apple T2 SEP Touch ID lockout from t2-touchid journal output",
        "crates/neodesk-lock/src/fprint.rs",
        '        if line.contains("SEP is still locked") {\n            return true;\n        }',
        '        if line.contains("SEP is still locked") {\n            return false;\n        }',
        (CARGO, "test", "-p", "neodesk-lock", "--locked", "--lib", "fprint::tests"),
        r"t2_sep_locked_parser_reads_latest_status_first",
    ),
    # Phase 4A: Native Loopback PKCE OAuth 2.0 (Google & Microsoft Calendar/Reminders)
    Drill(
        "oauth-pkce-s256-challenge-valid",
        "OAuth PKCE S256 challenge hashes verifier with SHA-256 and encodes URL-safe base64 without padding",
        "crates/neodesk-services/src/calendar/oauth.rs",
        "    base64url_encode(&sha256_bytes(verifier.as_bytes()))",
        "    verifier.to_owned()",
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "calendar::oauth::tests"),
        r"pkce_s256_matches_rfc7636_appendix_b_vector",
    ),
    Drill(
        "oauth-rejects-csrf-state-mismatch",
        "OAuth loopback callback rejects requests with a mismatched CSRF state token",
        "crates/neodesk-services/src/calendar/oauth.rs",
        (
            "    if !constant_time_eq(received_state.as_bytes(), expected_state.as_bytes()) {\n"
            '        return Err(CalendarError::new("OAuth callback CSRF state mismatch"));\n'
            "    }"
        ),
        (
            "    if false && !constant_time_eq(received_state.as_bytes(), expected_state.as_bytes()) {\n"
            '        return Err(CalendarError::new("OAuth callback CSRF state mismatch"));\n'
            "    }"
        ),
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "calendar::oauth::tests"),
        r"callback_parser_verifies_csrf_state_and_rejects_mismatch",
    ),
    # Phase 4B: UDisks2 Removable Media & Disk UX
    Drill(
        "udisks-skips-internal-system-disks",
        "UDisks2 removable volume filter skips internal system disks and ignored partitions",
        "crates/neodesk-services/src/udisks.rs",
        "        if !blk.has_filesystem || blk.hint_system || blk.hint_ignore {\n            continue;\n        }",
        "        if !blk.has_filesystem {\n            continue;\n        }",
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "udisks::tests"),
        r"parser_finds_removable_usb_and_skips_internal_system_disks",
    ),
    Drill(
        "udisks-decodes-nul-terminated-mount-points",
        "UDisks2 NUL-terminated byte array decoder strips trailing NUL bytes cleanly",
        "crates/neodesk-services/src/udisks.rs",
        "    let trimmed = raw.strip_suffix(&[0]).unwrap_or(raw);",
        "    let trimmed = raw;",
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "udisks::tests"),
        r"nul_bytes_and_sizes_format_cleanly",
    ),
    # Phase 4D: Clock flyout Timers & Alarms
    Drill(
        "timers-countdown-rings-at-zero",
        "Clock flyout countdown timer stops running and enters ringing state at zero",
        "crates/neodesk-services/src/timers.rs",
        (
            "            if timer.remaining_secs == 0 {\n"
            "                timer.running = false;\n"
            "                timer.ringing = true;"
        ),
        (
            "            if timer.remaining_secs == 0 {\n"
            "                timer.running = false;\n"
            "                timer.ringing = false;"
        ),
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "timers::tests"),
        r"timer_counts_down_rings_and_resets",
    ),
    Drill(
        "alarms-deduplicate-same-minute",
        "Clock flyout alarms fire at most once per minute instead of repeating every second",
        "crates/neodesk-services/src/timers.rs",
        (
            "            if self.last_fired_minute.get(&alarm.id) == Some(&epoch_minute) {\n"
            "                continue;\n"
            "            }"
        ),
        (
            "            if false && self.last_fired_minute.get(&alarm.id) == Some(&epoch_minute) {\n"
            "                continue;\n"
            "            }"
        ),
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "timers::tests"),
        r"alarm_schedule_matches_weekdays_snoozes_and_deduplicates_minute",
    ),
    # Phase 3B: Native Workspace Overview
    Drill(
        "overview-natural-workspace-sort",
        "Workspace Overview sorts numeric workspaces naturally (2 before 10)",
        "crates/neodesk-shell/src/overview/model.rs",
        "        (Ok(na), Ok(nb)) => na.cmp(&nb),",
        "        (Ok(na), Ok(nb)) => na.to_string().cmp(&nb.to_string()),",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "overview::model::tests"),
        r"groups_order_workspaces_naturally_and_skip_hidden",
    ),
    Drill(
        "overview-skips-hidden-special-windows",
        "Workspace Overview excludes hidden special workspaces and minimised windows",
        "crates/neodesk-shell/src/overview/model.rs",
        (
            "        if is_hidden_away(win) || is_minimised(win) || win.workspace.is_empty() {\n"
            "            continue;\n"
            "        }"
        ),
        "        if win.workspace.is_empty() {\n            continue;\n        }",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "overview::model::tests"),
        r"groups_order_workspaces_naturally_and_skip_hidden",
    ),
    # Phase 3E: Native On-Screen Keyboard (zwp_virtual_keyboard_v1)
    Drill(
        "keyboard-shift-one-shot-clears",
        "On-screen keyboard clears one-shot Shift after emitting a single uppercase character",
        "crates/neodesk-shell/src/keyboard/layout.rs",
        "        if self.shift == ShiftMode::Once {\n            self.shift = ShiftMode::Off;\n        }",
        "        if false && self.shift == ShiftMode::Once {\n            self.shift = ShiftMode::Off;\n        }",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "keyboard::layout::tests"),
        r"shift_one_shot_and_caps_lock_behave_cleanly",
    ),
    Drill(
        "keyboard-sticky-ctrl-latches-and-clears",
        "On-screen keyboard emits MOD_CTRL when Ctrl is latched and releases it after the key",
        "crates/neodesk-shell/src/keyboard/layout.rs",
        "        if self.ctrl {\n            mods |= MOD_CTRL;\n        }",
        "        if false && self.ctrl {\n            mods |= MOD_CTRL;\n        }",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "keyboard::layout::tests"),
        r"sticky_modifiers_latch_and_release_after_key",
    ),
    # Phase 2A: Native xdg-desktop-portal FileChooser backend hosted by neodesk-explorer
    Drill(
        "portal-file-chooser-tuple-signature",
        "FileChooser D-Bus reply encodes (ua{sv}) without boxing the dictionary as a variant",
        "crates/neodesk-explorer/src/portal.rs",
        "    glib::Variant::tuple_from_iter([code.to_variant(), dict.end()])",
        "    (code, dict.end()).to_variant()",
        (CARGO, "test", "-p", "neodesk-explorer", "--locked", "--bin", "neodesk-explorer", "portal::tests"),
        r"encode_response_produces_exact_dbus_tuple_without_variant_boxing",
    ),
    Drill(
        "portal-save-files-sanitizes-traversal",
        "SaveFiles sanitizes ../ path traversal and avoids clobbering existing files",
        "crates/neodesk-explorer/src/portal.rs",
        "        let safe_name =\n"
        '            Path::new(raw).file_name().map_or_else(|| "untitled".to_owned(),'
        " |n| n.to_string_lossy().into_owned());",
        "        let safe_name = raw.clone();",
        (CARGO, "test", "-p", "neodesk-explorer", "--locked", "--bin", "neodesk-explorer", "portal::tests"),
        r"resolve_save_files_sanitizes_paths_and_avoids_overwriting_existing",
    ),
    # Phase 2B: Native Rust Image Viewer (crates/neodesk-view)
    Drill(
        "viewer-natural-order-numbers",
        "neodesk-view sorts numbered image names naturally (img2 before img10)",
        "crates/neodesk-view/src/folder.rs",
        "            (Self::Number(a), Self::Number(b)) => a.cmp(b),",
        "            (Self::Number(a), Self::Number(b)) => a.to_string().cmp(&b.to_string()),",
        (CARGO, "test", "-p", "neodesk-view", "--locked", "--bin", "neodesk-view", "folder::tests"),
        r"natural_order_counts_numbers_and_ignores_case",
    ),
    Drill(
        "viewer-zoom-clamped-bounds",
        "neodesk-view clamps zoom within [ZOOM_MIN, ZOOM_MAX]",
        "crates/neodesk-view/src/zoom.rs",
        "    zoom.clamp(ZOOM_MIN, ZOOM_MAX)",
        "    zoom",
        (CARGO, "test", "-p", "neodesk-view", "--locked", "--bin", "neodesk-view", "zoom::tests"),
        r"clamp_and_fitted_follow_bounds",
    ),
    # Phase 2C: Native Rust neodesk-helper
    Drill(
        "helper-rust-refuses-protected-package",
        "Rust neodesk-helper refuses removing protected packages such as systemd",
        "crates/neodesk-helper/src/main.rs",
        "    if PROTECTED_PACKAGES.contains(&name) || is_protected_package(name) {",
        "    if false && (PROTECTED_PACKAGES.contains(&name) || is_protected_package(name)) {",
        (CARGO, "test", "-p", "neodesk-helper", "--locked", "--bin", "neodesk-helper", "tests::remove_package"),
        r"remove_package_refuses_hostile_and_protected_names",
    ),
    Drill(
        "helper-rust-refuses-protected-service-stop",
        "Rust neodesk-helper refuses stopping protected system services such as dbus and polkit",
        "crates/neodesk-helper/src/main.rs",
        '    if action == "stop" && PROTECTED_STOP_SERVICES.contains(&unit) {',
        '    if false && action == "stop" && PROTECTED_STOP_SERVICES.contains(&unit) {',
        (CARGO, "test", "-p", "neodesk-helper", "--locked", "--bin", "neodesk-helper", "tests::service"),
        r"service_refuses_protected_stops_and_invalid_units",
    ),
    # Phase 4C: OS Settings pages (Printers, Users, Accessibility, System updates)
    Drill(
        "printers-rejects-uri-injection",
        "Printers backend rejects non-printer URI schemes like file://",
        "crates/neodesk-shell/src/settings/system/backends/printers.rs",
        '    ["ipp://", "ipps://", "dnssd://", "socket://", "usb://", "lpd://"].iter().any(|p| trimmed.starts_with(p))',
        "    true",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "settings::system::backends::printers::tests"),
        r"printer_name_and_uri_validators_reject_injection",
    ),
    Drill(
        "users-skips-system-accounts",
        "Users backend filters out system and nologin accounts from local human users",
        "crates/neodesk-shell/src/settings/system/backends/users.rs",
        "        if uid < MIN_HUMAN_UID || uid == NOBODY_UID {",
        "        if false {",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "settings::system::backends::users::tests"),
        r"passwd_and_group_parsers_identify_human_users_and_admins",
    ),
    Drill(
        "updates-parses-pacman-arrows",
        "Updates service parses checkupdates old -> new lines and categorizes packages",
        "crates/neodesk-services/src/updates.rs",
        '        if parts.len() >= 4 && parts[2] == "->" {',
        "        if false {",
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "updates::tests"),
        r"parses_pacman_flatpak_and_fwupd_updates_and_builds_summary",
    ),
    # Phase 4D: Native NeoDesk Notes & NeoDesk Calculator
    Drill(
        "notes-db-enforces-0600",
        "NeoDesk Notes SQLite database enforces owner-only 0600 permissions on disk",
        "crates/neodesk-notes/src/store.rs",
        "pub const DB_FILE_MODE: u32 = 0o600;",
        "pub const DB_FILE_MODE: u32 = 0o644;",
        (CARGO, "test", "-p", "neodesk-notes", "--locked", "--bin", "neodesk-notes", "store::tests"),
        r"store_enforces_0600_and_supports_folders_pin_search_and_trash",
    ),
    Drill(
        "notes-checklist-toggle-and-markdown",
        "NeoDesk Notes toggles unchecked/checked checklist prefixes and exports GFM Markdown",
        "crates/neodesk-notes/src/store.rs",
        (
            "    if let Some(after) = rest.strip_prefix(CHECKBOX_UNCHECKED) {\n"
            '        format!("{indent}{CHECKBOX_CHECKED}{after}")'
        ),
        (
            "    if let Some(after) = rest.strip_prefix(CHECKBOX_UNCHECKED) {\n"
            '        format!("{indent}{CHECKBOX_UNCHECKED}{after}")'
        ),
        (CARGO, "test", "-p", "neodesk-notes", "--locked", "--bin", "neodesk-notes", "store::tests"),
        r"checklist_toggle_and_markdown_export_round_trip",
    ),
    Drill(
        "calculator-precedence-and-trig",
        "NeoDesk Calculator enforces operator precedence and degree trigonometry",
        "crates/neodesk-calculator/src/engine.rs",
        "        let to_rad = |v: f64| match self.angle {\n            AngleMode::Deg => v.to_radians(),",
        "        let to_rad = |v: f64| match self.angle {\n            AngleMode::Deg => v,",
        (CARGO, "test", "-p", "neodesk-calculator", "--locked", "--bin", "neodesk-calculator", "engine::tests"),
        r"scientific_expression_respects_precedence_trig_and_errors",
    ),
    Drill(
        "calculator-programmer-word-mask",
        "NeoDesk Calculator Programmer mode wraps arithmetic to the active word-size mask",
        "crates/neodesk-calculator/src/engine.rs",
        "            Self::Byte => 0xFF,",
        "            Self::Byte => u64::MAX,",
        (CARGO, "test", "-p", "neodesk-calculator", "--locked", "--bin", "neodesk-calculator", "engine::tests"),
        r"programmer_mode_masks_word_sizes_and_bitwise_ops",
    ),
    Drill(
        "explorer-home-drive-usage-metrics",
        "File Explorer Home drive usage computes used-space ratio accurately for live refreshes",
        "crates/neodesk-explorer/src/home.rs",
        "        (usage.total.saturating_sub(usage.free) as f64 / usage.total as f64).clamp(0.0, 1.0)",
        "        (usage.free as f64 / usage.total as f64).clamp(0.0, 1.0)",
        (CARGO, "test", "-p", "neodesk-explorer", "--locked", "--bin", "neodesk-explorer", "home::tests"),
        r"usage_metrics_computes_ratio_and_warning_state_accurately",
    ),
    # Phase 3A: Native Wayland Clipboard History (ext-data-control-v1 + 0600 SQLite)
    Drill(
        "clipboard-ignores-password-manager-hint",
        "Clipboard watcher ignores sensitive offers marked with x-kde-passwordManagerHint",
        "crates/neodesk-services/src/clipboard.rs",
        "    if is_sensitive_offer(mimes) {\n        return None;\n    }",
        "    if is_sensitive_offer(mimes) {\n        let _ = mimes;\n    }",
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "clipboard::tests"),
        r"sensitive_password_manager_offers_are_ignored",
    ),
    Drill(
        "clipboard-db-enforces-0600",
        "Clipboard SQLite store enforces owner-only 0600 permissions on disk",
        "crates/neodesk-services/src/clipboard.rs",
        "const DB_FILE_MODE: u32 = 0o600;",
        "const DB_FILE_MODE: u32 = 0o644;",
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--lib", "clipboard::tests"),
        r"store_records_images_and_enforces_0600_permissions",
    ),
    # Phase 3C: Native Emoji & Symbol Picker
    Drill(
        "emoji-search-finds-symbols-and-keywords",
        "Emoji picker multi-token search matches symbols and keywords across categories",
        "crates/neodesk-shell/src/emoji/catalog.rs",
        "                    || entry.keywords.contains(tok.as_str())",
        "                    || false",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "emoji::catalog::tests"),
        r"search_matches_keywords_and_symbols",
    ),
    Drill(
        "emoji-skin-tone-preserves-non-toneable",
        "Emoji skin-tone rendering only appends Fitzpatrick modifiers to tone-capable emoji",
        "crates/neodesk-shell/src/emoji/catalog.rs",
        "    if !entry.toneable {\n        return entry.glyph.to_owned();\n    }",
        "    if false && !entry.toneable {\n        return entry.glyph.to_owned();\n    }",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "emoji::catalog::tests"),
        r"skin_tone_applies_only_to_toneable_emoji",
    ),
    # Phase 3D: Native Screen Colour Picker
    Drill(
        "colour-picker-hsl-conversion-accurate",
        "Screen colour picker computes accurate sRGB-to-HSL hue/saturation/lightness values",
        "crates/neodesk-shell/src/colour_picker/model.rs",
        "        let light = f64::midpoint(max, min);",
        "        let light = max;",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "colour_picker::model::tests"),
        r"hex_rgb_hsl_formatting_matches_known_colours",
    ),
    Drill(
        "colour-picker-sample-pixel-bgra-order",
        "Screen colour picker decodes Wayland BGRA pixels without swapping red and blue channels",
        "crates/neodesk-shell/src/colour_picker/model.rs",
        "        Self { r: pixel[2], g: pixel[1], b: pixel[0] }",
        "        Self { r: pixel[0], g: pixel[1], b: pixel[2] }",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "colour_picker::model::tests"),
        r"sample_pixel_decodes_bgra_scales_and_clamps",
    ),
    # Phase 5: Native Wayland greetd Login Greeter (neodesk-greeter)
    Drill(
        "greeter-ipc-rejects-oversized-frame",
        "neodesk-greeter rejects greetd IPC frames larger than MAX_FRAME_BYTES",
        "crates/neodesk-greeter/src/protocol.rs",
        "    if len == 0 || len > MAX_FRAME_BYTES {",
        "    if false {",
        (CARGO, "test", "-p", "neodesk-greeter", "--locked", "--bin", "neodesk-greeter", "protocol::tests"),
        r"greetd_ipc_rejects_oversized_frame",
    ),
    Drill(
        "greeter-sessions-skip-hidden-prioritize-neodesk",
        "neodesk-greeter skips Hidden=true desktop sessions and puts NeoDesk first",
        "crates/neodesk-greeter/src/sessions.rs",
        "    if hidden {\n        return None;\n    }",
        "    if false && hidden {\n        return None;\n    }",
        (CARGO, "test", "-p", "neodesk-greeter", "--locked", "--bin", "neodesk-greeter", "sessions::tests"),
        r"sessions_skip_hidden_and_prioritize_neodesk",
    ),
    Drill(
        "greeter-passwd-skips-system-accounts",
        "neodesk-greeter filters out system/nologin accounts from the user picker",
        "crates/neodesk-greeter/src/sessions.rs",
        "        if uid < MIN_HUMAN_UID || uid == NOBODY_UID {",
        "        if false {",
        (CARGO, "test", "-p", "neodesk-greeter", "--locked", "--bin", "neodesk-greeter", "sessions::tests"),
        r"passwd_skips_system_and_nologin_accounts",
    ),
    # Phase 6A: First-Run Setup Wizard (neodesk setup)
    Drill(
        "setup-rejects-unknown-theme",
        "NeoDesk Setup rejects unknown theme names before modifying configs or writing setup-complete",
        "crates/neodesk-setup/src/model.rs",
        "    if theme_model::builtin(&choices.theme).is_err() {",
        "    if false {",
        (CARGO, "test", "-p", "neodesk-setup", "--locked", "--bin", "neodesk-setup", "model::tests"),
        r"apply_choices_rejects_unknown_theme_without_writing_marker",
    ),
    Drill(
        "setup-writes-config-and-marker",
        "NeoDesk Setup writes native config.toml, lock.toml, idle.toml, night-light.toml, and setup-complete marker",
        "crates/neodesk-setup/src/model.rs",
        '    fs::write(state_dir.join(MARKER_FILE), "done\\n").map_err(|err| format!("write setup marker: {err}"))?;',
        "    let _ = state_dir;",
        (CARGO, "test", "-p", "neodesk-setup", "--locked", "--bin", "neodesk-setup", "model::tests"),
        r"apply_choices_writes_all_native_configs_and_completion_marker",
    ),
    # Native App Store (neodesk-store + neodesk-helper install-package).
    Drill(
        "helper-install-package-validation",
        "neodesk-helper install-package refuses hostile package names and packages absent from configured repos",
        "crates/neodesk-helper/src/main.rs",
        "    if !valid_package_name(name) {\n"
        "        return Err(HelperError::Refused(format!(\"'{name}' is not a valid package name\")));\n"
        "    }\n"
        '    if (env.run)(&[PACMAN, "-Si", "--", name]) != 0 {',
        "    if false && !valid_package_name(name) {\n"
        "        return Err(HelperError::Refused(format!(\"'{name}' is not a valid package name\")));\n"
        "    }\n"
        '    if (env.run)(&[PACMAN, "-Si", "--", name]) != 0 {',
        (CARGO, "test", "-p", "neodesk-helper", "--locked", "--bin", "neodesk-helper"),
        r"install_package_validates_names_and_checks_repo_before_installing",
    ),
    Drill(
        "store-search-parser",
        "App Store pacman -Ss parser extracts repository, package, version, installed flag, and description",
        "crates/neodesk-store/src/catalog.rs",
        '            let installed = installed_set.contains(pkg) || rest.contains("[installed");',
        "            let installed = false;",
        (CARGO, "test", "-p", "neodesk-store", "--locked", "--bin", "neodesk-store", "catalog::tests"),
        r"pacman_search_parser_extracts_repo_version_installed_and_description",
    ),
    Drill(
        "store-protected-guard",
        "App Store refuses to uninstall protected system packages before invoking pkexec",
        "crates/neodesk-store/src/catalog.rs",
        "    if entry.system || is_protected_package(&entry.package) {",
        "    if false && (entry.system || is_protected_package(&entry.package)) {",
        (CARGO, "test", "-p", "neodesk-store", "--locked", "--bin", "neodesk-store", "catalog::tests"),
        r"install_and_remove_enforce_validation_and_protected_guards",
    ),
    # Milestone 1: Uniform 420 px bar flyouts, Now Playing, Per-App Volume Mixer, Brightness & Night Light.
    Drill(
        "bar-sound-app-mixer",
        "the Sound flyout per-app volume mixer collects only Stream/Output/Audio playback streams",
        "crates/neodesk-bar/src/flyouts/sound.rs",
        "    let mut streams: Vec<&Device> = "
        "devices.iter().filter(|d| d.media_class == audio::STREAM_OUTPUT).collect();",
        "    let mut streams: Vec<&Device> = devices.iter().filter(|d| d.media_class == audio::SINK).collect();",
        (CARGO, "test", "-p", "neodesk-bar", "--locked", "--lib", "flyouts::sound::tests"),
        r"app_volume_controls_collect_only_playback_streams_sorted_by_name",
    ),
    Drill(
        "bar-sound-now-playing",
        "the Sound flyout Now Playing card marks playback active only when MPRIS2 status is Playing",
        "crates/neodesk-bar/src/flyouts/sound.rs",
        "    (badge, title, state.artist.clone(), state.status == PLAYING)",
        "    (badge, title, state.artist.clone(), false)",
        (CARGO, "test", "-p", "neodesk-bar", "--locked", "--lib", "flyouts::sound::tests"),
        r"now_playing_formats_badge_title_artist_and_playing_flag",
    ),
    Drill(
        "bar-power-brightness-sliders",
        "the Power flyout display brightness slider enforces a 1% minimum so the screen cannot go black",
        "crates/neodesk-bar/src/flyouts/battery.rs",
        "            .with_min(1),",
        "            .with_min(0),",
        (CARGO, "test", "-p", "neodesk-bar", "--locked", "--lib", "flyouts::battery::tests"),
        r"brightness_controls_read_screen_and_keyboard_sysfs_and_skip_missing",
    ),
    Drill(
        "bar-power-night-light-toggle",
        "toggling Night Light in the Power flyout flips and persists night-light.toml",
        "crates/neodesk-bar/src/flyouts/battery.rs",
        "    cfg.enabled = !cfg.enabled;",
        "    cfg.enabled = false;",
        (CARGO, "test", "-p", "neodesk-bar", "--locked", "--lib", "flyouts::battery::tests"),
        r"night_light_toggle_persists_enabled_state_and_updates_section",
    ),
    Drill(
        "bar-drawer-chevron",
        "the button for hidden tray icons shows the bar's own chevron, not the icon theme's arrow (#480)",
        "crates/neodesk-bar/src/tray.rs",
        "            .child(&overflow_chevron)",
        '            .child(&gtk4::Image::from_icon_name("go-previous-symbolic"))',
        _pytest("tests/ui/test_bar_outside_in.py", "-k", "every_icon_theme"),
        r"test_the_button_for_hidden_tray_icons_is_a_chevron_with_every_icon_theme",
    ),
    Drill(
        "explorer-archive-zip-slip",
        "File Explorer archive extraction rejects zip-slip path traversal entries before extracting",
        "crates/neodesk-explorer/src/archive.rs",
        "            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {\n"
        '                return Err(format!("refused unsafe path-traversal archive entry: {trimmed}"));\n'
        "            }",
        "            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {}",
        (CARGO, "test", "-p", "neodesk-explorer", "--locked", "--bin", "neodesk-explorer", "archive::tests"),
        r"zip_slip_validator_rejects_traversal_and_absolute_paths",
    ),
    Drill(
        "explorer-archive-roundtrip",
        "File Explorer archive compress & extract round-trip preserves nested files for ZIP and TAR.ZST",
        "crates/neodesk-explorer/src/archive.rs",
        '            cmd.args(["--zstd", "-cf"]);',
        '            cmd.args(["-cf"]);',
        (CARGO, "test", "-p", "neodesk-explorer", "--locked", "--bin", "neodesk-explorer", "archive::tests"),
        r"compress_and_extract_round_trip_for_zip_and_tar_zst",
    ),
    Drill(
        "explorer-quicklook-classify",
        "File Explorer Quick Look distinguishes images, text files, directories, and binary files",
        "crates/neodesk-explorer/src/quicklook.rs",
        "        if IMAGE_EXTS.contains(&ext.as_str()) {\n            return PreviewKind::Image;\n        }",
        "        if IMAGE_EXTS.contains(&ext.as_str()) {\n            return PreviewKind::Binary;\n        }",
        (CARGO, "test", "-p", "neodesk-explorer", "--locked", "--bin", "neodesk-explorer", "quicklook::tests"),
        r"classify_preview_distinguishes_images_text_dirs_and_binary",
    ),
    Drill(
        "explorer-quicklook-text-cap",
        "File Explorer Quick Look caps large text previews safely on a UTF-8 boundary and reports truncation",
        "crates/neodesk-explorer/src/quicklook.rs",
        "    let truncated = buf.len() > max_bytes;",
        "    let truncated = false;",
        (CARGO, "test", "-p", "neodesk-explorer", "--locked", "--bin", "neodesk-explorer", "quicklook::tests"),
        r"read_text_preview_caps_size_cleanly_on_utf8_boundary",
    ),
    Drill(
        "osd-smart-event-cards",
        "smart event OSD cards format mic mute, Caps Lock, AC power, and Bluetooth audio battery states",
        "crates/neodesk-shell/src/osd/cards.rs",
        "    let clamped = if connected { battery.map(|p| p.clamp(0, 100)) } else { None };",
        "    let clamped = battery.map(|p| p.clamp(0, 100));",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "osd::cards::tests"),
        r"smart_event_cards_cover_mic_caps_power_and_bluetooth",
    ),
    Drill(
        "launcher-unit-converter",
        "launcher unit converter rejects incompatible dimensions and converts temperatures accurately",
        "crates/neodesk-shell/src/launcher/convert.rs",
        "        Temp::Fahrenheit => (val - 32.0) * 5.0 / 9.0,",
        "        Temp::Fahrenheit => (val + 32.0) * 5.0 / 9.0,",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "launcher::convert::tests"),
        r"converts_temperatures_accurately",
    ),
    Drill(
        "launcher-enriched-hidden-scratchpad",
        "launcher open-window search excludes hidden special-workspace scratchpad windows",
        "crates/neodesk-shell/src/launcher/ranking.rs",
        "        if compositor::is_hidden_away(win) {\n            continue;\n        }",
        "        if false && compositor::is_hidden_away(win) {\n            continue;\n        }",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "launcher::ranking::tests"),
        r"enriched_results_surface_converter_open_windows_and_quick_actions",
    ),
    Drill(
        "snap-zone-geometry",
        "Window Snap Zones layout geometry computes exact halves, quarters, and maximize respecting gaps",
        "crates/neodesk-shell/src/snap/layout.rs",
        "    let half_w = ((inner_w - g) / 2).max(MIN_WINDOW_PX);",
        "    let half_w = (inner_w / 2).max(MIN_WINDOW_PX);",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "snap::layout::tests"),
        r"halves_quarters_center_and_maximize_respect_gaps_and_origin",
    ),
    # Phase 6B: native CLI --help & pure-Rust Arch package.
    Drill(
        "cli-native-help",
        "neodesk --help and subcommand --help render natively in Rust without Python",
        "crates/neodesk/src/help.rs",
        "        None => Some(TOP_LEVEL),",
        "        None => None,",
        (CARGO, "test", "-p", "neodesk", "--locked", "--bin", "neodesk", "help::tests"),
        r"top_level_and_key_subcommands_render_cleanly",
    ),
    Drill(
        "pkgbuild-pure-rust",
        "the shipped Arch PKGBUILD carries zero Python runtime or wheel build dependencies",
        "packaging/arch/PKGBUILD",
        "makedepends=('rust')",
        "makedepends=('python-build' 'rust')",
        _pytest("tests/unit/test_explorer_packaging.py", "-k", "pure_native_rust"),
        r"FAILED .*test_the_package_is_pure_native_rust_with_no_python_dependencies",
    ),
    # Production-grade resizable On-Screen Keyboard with 3D Emoji flip card & Super+Ctrl+K.
    Drill(
        "keyboard-row-weights",
        "every On-Screen Keyboard row across Letters, Symbols, and Fn layers sums to ROW_UNITS",
        "crates/neodesk-shell/src/keyboard/layout.rs",
        '    sp(57, "Space", "Space", 34, true),',
        '    sp(57, "Space", "Space", 30, true),',
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "keyboard::layout::tests"),
        r"all_rows_across_every_layer_sum_to_row_units",
    ),
    Drill(
        "keyboard-unicode-emoji-keymap",
        "virtual keyboard encodes multi-codepoint emojis as NUL-terminated XKB Uxxxx keysyms",
        "crates/neodesk-shell/src/keyboard/virtual_kb.rs",
        "    let mut bytes = map.into_bytes();\n    bytes.push(0);",
        "    let bytes = map.into_bytes();",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "keyboard::virtual_kb::tests"),
        r"unicode_keymap_encodes_skin_toned_emoji_and_deduplicates",
    ),
    Drill(
        "keyboard-bottom-span-and-resize",
        "On-Screen Keyboard default geometry spans the full monitor bottom edge",
        "crates/neodesk-shell/src/keyboard/window.rs",
        "    let y = mon_y + (mon_h - height).max(0);",
        "    let y = mon_y;",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "keyboard::window::tests"),
        r"default_bottom_rect_spans_full_monitor_width_at_bottom_edge",
    ),
    Drill(
        "keyboard-eight-edge-resize-clamp",
        "On-Screen Keyboard 8-edge resize clamps to minimum dimensions while anchoring the opposite edge",
        "crates/neodesk-shell/src/keyboard/window.rs",
        "        h = (start_h - dy).max(min_h);\n        y = bottom - h;",
        "        h = start_h - dy;\n        y = start_y + dy;",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "keyboard::window::tests"),
        r"drag_and_eight_edge_resize_clamp_to_minimum_size_and_anchor_opposite_edge",
    ),
    Drill(
        "keyboard-physical-key-highlight",
        "Hyprland physical key highlight parser decodes evdev scancode and pressed state cleanly",
        "crates/neodesk-core/src/compositor/hyprland.rs",
        (
            "    let pressed = match state_str {\n"
            '        "1" => true,\n'
            '        "0" => false,\n'
            "        _ => return None,\n"
            "    };"
        ),
        "    let _ = state_str;\n    let pressed = false;",
        (CARGO, "test", "-p", "neodesk-core", "--locked", "--lib", "compositor::hyprland::tests"),
        r"osk_physical_key_highlight_hook_and_socket2_parser_work",
    ),
    Drill(
        "keyboard-tiled-bottom-split-ratio",
        "tiled On-Screen Keyboard computes positive Hyprland dwindle splitratio delta to size itself below 50%",
        "crates/neodesk-core/src/compositor/hyprland.rs",
        "    let desired_ratio = 2.0 * (1.0 - desired_bottom_frac);\n"
        "    let current_ratio = 2.0 * (1.0 - current_bottom_frac);",
        "    let _ = (desired_bottom_frac, current_bottom_frac);\n"
        "    let desired_ratio = 1.0_f64;\n"
        "    let current_ratio = 1.0_f64;",
        (CARGO, "test", "-p", "neodesk-core", "--locked", "--lib", "compositor::hyprland::tests"),
        r"tiled_bottom_split_ratio_and_focus_last_non_osk_window_work",
    ),
    Drill(
        "keyboard-direct-start-position",
        "On-Screen Keyboard configures preserve_split and preselect before map so it opens straight to its start edge",
        "crates/neodesk-core/src/compositor/hyprland.rs",
        '        let preselect_cmd = format!("hl.dsp.layout(\\"preselect {dir}\\")");',
        '        let _ = dir;\n        let preselect_cmd = "hl.dsp.layout(\\"preselect r\\")".to_owned();',
        (CARGO, "test", "-p", "neodesk-core", "--locked", "--lib", "compositor::hyprland::tests"),
        r"osk_start_position_pre_map_setup_and_fast_path_avoid_post_open_movement",
    ),
    Drill(
        "window-size-between-styles",
        "apps change their look for a new window size at the start of a frame, never while GTK lays the window out",
        "crates/neodesk-core/src/window_size.rs",
        "            window.add_tick_callback(move |window, _| {\n"
        "                waiting.set(false);\n"
        "                let size = size_of(window);\n"
        "                if told.replace(size) != size {\n"
        "                    adapt(size.0, size.1);\n"
        "                }\n"
        "                glib::ControlFlow::Break\n"
        "            });",
        "            waiting.set(false);\n"
        "            let size = size_of(&window);\n"
        "            if told.replace(size) != size {\n"
        "                adapt(size.0, size.1);\n"
        "            }",
        _pytest("tests/ui/test_responsive_apps.py", "-k", "every_window_size and camera"),
        r"Trying to measure GtkLabel",
    ),
    Drill(
        "keyboard-responsive-form-factor",
        "On-Screen Keyboard adapts layout form factor between Landscape, Portrait, and PortraitTall by live dimensions",
        "crates/neodesk-shell/src/keyboard/layout.rs",
        "        if width >= Self::LANDSCAPE_MIN_WIDTH && width >= height {\n"
        "            Self::Landscape\n"
        "        } else if height >= Self::PORTRAIT_TALL_MIN_HEIGHT {\n"
        "            Self::PortraitTall\n"
        "        } else {\n"
        "            Self::Portrait\n"
        "        }",
        "        Self::Landscape",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "keyboard::layout::tests"),
        r"form_factor_and_density_adapt_to_landscape_and_portrait_dimensions",
    ),
    Drill(
        "device-name-title-case",
        "device name formatter applies Title Case while preserving acronyms and mixed-case model IDs",
        "crates/neodesk-core/src/text.rs",
        "    KNOWN_TOKENS.iter().find(|&&(k, _)| k == lower).map(|&(_, canonical)| canonical)",
        "    let _ = lower;\n    None",
        (CARGO, "test", "-p", "neodesk-core", "--locked", "--lib", "text::tests"),
        r"formats_driver_slugs_and_lowercase_device_names_to_title_case",
    ),
    Drill(
        "bar-menubar-manual-toggle",
        "Slide-Out App Menu Bar Tray never auto-closes on focus switches and stays open until manually toggled",
        "crates/neodesk-bar/src/menubar.rs",
        "        self.focused_app_id = app_id.filter(|s| !s.is_empty()).map(|s| s.to_ascii_lowercase());\n"
        "        self.focused_window_id = window_id;\n"
        "        self.focused_pid = pid.filter(|p| *p > 0);\n"
        "        self.focused_monitor = monitor.filter(|m| !m.is_empty());",
        "        self.focused_app_id = app_id.filter(|s| !s.is_empty()).map(|s| s.to_ascii_lowercase());\n"
        "        self.focused_window_id = window_id;\n"
        "        self.focused_pid = pid.filter(|p| *p > 0);\n"
        "        self.focused_monitor = monitor.filter(|m| !m.is_empty());\n"
        "        self.manual_open = false;",
        (CARGO, "test", "-p", "neodesk-bar", "--locked", "--lib", "menubar::tests"),
        r"manual_toggle_never_auto_closes_and_persists_across_menu_apps",
    ),
    Drill(
        "shortcuts-conflict-detection",
        "canonical NeoDesk shortcuts.toml conflict detector catches duplicate normalized key combinations",
        "crates/neodesk-core/src/shortcuts.rs",
        "grouped.into_iter().filter(|(_, ids)| ids.len() > 1)",
        "grouped.into_iter().filter(|(_, ids)| ids.len() > 999)",
        (CARGO, "test", "-p", "neodesk-core", "--locked", "--lib", "shortcuts::tests"),
        r"detects_duplicate_key_conflicts",
    ),
    Drill(
        "neodesk-comp-atomic-lock",
        "neodesk-comp ext-session-lock-v1 marks session Locked atomically and stays locked if the lock client crashes",
        "crates/neodesk-comp/src/handlers.rs",
        "    fn lock(&mut self, confirmation: SessionLocker) {\n        self.lock_status = SessionLockState::Locked;",
        "    fn lock(&mut self, confirmation: SessionLocker) {\n        self.lock_status = SessionLockState::Unlocked;",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor"),
        r"atomic_session_lock_stays_locked_if_lock_client_crashes_without_unlocking",
    ),
    Drill(
        "neodesk-comp-session-after-a-crash",
        "a session ends what is left of an earlier one, and clears its failed starts, before it starts its services",
        "crates/neodesk-comp/src/drm.rs",
        '    commands.push(vec!["--user", "reset-failed"]);\n',
        "",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--lib", "drm::tests"),
        r"a_session_after_a_crash_starts_from_nothing",
    ),
    Drill(
        "neodesk-comp-x11-pictures-take-no-memory",
        "an X11 window that draws all the time, as games do, takes no more memory with every picture",
        "crates/neodesk-comp/src/xwayland.rs",
        "            states.cached_state.get::<XWaylandShellCachedState>().pending().serial = None;\n",
        "            let _ = states.cached_state.get::<XWaylandShellCachedState>().pending().serial;\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor"),
        r"x11_windows_take_no_more_memory_while_they_draw",
    ),
    Drill(
        "neodesk-comp-xwayland-waits-for-a-program",
        "Xwayland does not run before an X11 program needs it (#514)",
        "crates/neodesk-comp/src/x11_server.rs",
        "    comp.x11.address = Some(address);\n",
        "    comp.x11.address = Some(address);\n    start(comp);\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "x11_server"),
        r"the_server_runs_only_while_a_program_needs_it",
    ),
    Drill(
        "neodesk-comp-unused-xwayland-ends",
        "Xwayland ends after the last X11 program has left (#514)",
        "crates/neodesk-comp/src/x11_server.rs",
        "                Ok(false) => alone += 1,\n",
        "                Ok(false) => alone = 0,\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "x11_server"),
        r"the_server_runs_only_while_a_program_needs_it",
    ),
    Drill(
        "neodesk-comp-x11-after-a-crash",
        "X11 programs start again after Xwayland crashed (#488)",
        "crates/neodesk-comp/src/x11_server.rs",
        "        let _ = comp.loop_handle.enable(token);\n",
        "        let _ = token;\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "x11_server"),
        r"programs_start_again_after_a_crash_of_the_server",
    ),
    Drill(
        "neodesk-comp-every-x-server-has-a-tray",
        "the tray icons of X11 programs have a place in each run of Xwayland (#474, #514)",
        "crates/neodesk-comp/src/x11_server.rs",
        "            comp.x11_tray = Some(tray);\n",
        "            drop(tray);\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "x11_server"),
        r"programs_start_again_after_a_crash_of_the_server",
    ),
    Drill(
        "neodesk-comp-x11-in-a-new-container",
        "X11 programs find the session where no X server has run yet (#514)",
        "crates/neodesk-comp/src/x11_address.rs",
        "    match fs::create_dir(&sockets) {\n",
        "    match fs::metadata(&sockets).map(drop) {\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--lib", "x11_address"),
        r"a_new_container_gets_a_folder_for_everybodys_sockets",
    ),
    Drill(
        "neodesk-comp-x11-sockets-are-safe-from-others",
        "no other user can put an X11 socket of their own in our place (#514)",
        "crates/neodesk-comp/src/x11_address.rs",
        " && only_own_files {\n",
        " && (only_own_files || true) {\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--lib", "x11_address"),
        r"a_folder_where_others_can_replace_the_socket_is_refused",
    ),
    Drill(
        "neodesk-comp-no-x11-program-waits-in-vain",
        "a program hears that Xwayland can't start instead of waiting for it (#488)",
        "crates/neodesk-comp/src/x11_server.rs",
        "        // They would only start it again, and it would fail again.\n        address.refuse_waiting();\n",
        "        let _ = address;\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "x11_server"),
        r"a_server_that_fails_keeps_nobody_waiting",
    ),
    Drill(
        "neodesk-comp-dialogs-beside-each-other",
        "a dialog opens beside the others, so that none hides another one (#407)",
        "crates/neodesk-comp/src/state.rs",
        "                            steps = self.cascade_of(managed, center, size, area, &floating_places);\n",
        "",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor"),
        r"dialogs_open_beside_each_other_and_stay_there",
    ),
    Drill(
        "neodesk-comp-dialogs-stay-in-place",
        "a dialog stays where it is when another one closes (#407)",
        "crates/neodesk-comp/src/state.rs",
        "        if let Some(found) = managed.cascade.filter(|found| found.size == size) {\n"
        "            return found.steps;\n        }\n",
        "",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor"),
        r"dialogs_open_beside_each_other_and_stay_there",
    ),
    Drill(
        "neodesk-comp-modal-dialog-focus",
        "whoever goes to a window that a modal dialog blocks gets the dialog (#409)",
        "crates/neodesk-comp/src/state.rs",
        "        let front = self.with_modal_dialogs(idx);\n        for &idx in &front {\n",
        "        let front = vec![idx];\n        for &idx in &front {\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor"),
        r"a_modal_dialog_gets_the_keyboard_of_the_window_it_blocks",
    ),
    Drill(
        "neodesk-comp-modal-dialog-on-top",
        "a workspace whose last used window is blocked gives the keyboard to its dialog (#409)",
        "crates/neodesk-comp/src/state.rs",
        "            let front = self.with_modal_dialogs(top);\n",
        "            let front = vec![top];\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor"),
        r"a_modal_dialog_gets_the_keyboard_of_the_window_it_blocks",
    ),
    Drill(
        "neodesk-comp-modal-x11-dialog",
        "an X11 dialog that becomes modal while it is open blocks its window (#409)",
        "crates/neodesk-comp/src/xwayland.rs",
        "        let _ = surface.set_modal(true);\n",
        "        let _ = &surface;\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor"),
        r"a_modal_x11_dialog_gets_the_focus_of_the_window_it_blocks",
    ),
    Drill(
        "neodesk-comp-resized-tile-under-dialog",
        "a window that draws itself in its new size stays under its dialog (#411)",
        "crates/neodesk-comp/src/state.rs",
        "            if size_matches && let Some(tr) = self.windows[idx].transition.as_mut() {\n",
        "            self.space.raise_element(&window, false);\n"
        "            if size_matches && let Some(tr) = self.windows[idx].transition.as_mut() {\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor"),
        r"a_dialog_stays_on_its_window_when_the_tiles_change",
    ),
    Drill(
        "neodesk-comp-dragged-window-under-dialog",
        "a window that is dragged stays under its dialog (#411)",
        "crates/neodesk-comp/src/state.rs",
        "        let mut family = self.with_dialogs(idx);\n",
        "        let mut family = vec![idx];\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor"),
        r"a_dialog_stays_on_its_window_when_the_tiles_change",
    ),
    Drill(
        "neodesk-comp-drag-blocked-window",
        "Super+drag moves the window under the pointer, also when a modal dialog blocks it (#411)",
        "crates/neodesk-comp/src/state.rs",
        "self.blocked_window_under_pointer().or_else(|| self.focused_window_address())",
        "self.focused_window_address()",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor"),
        r"a_dialog_stays_on_its_window_when_the_tiles_change",
    ),
    Drill(
        "neodesk-comp-alt-f4-overlay",
        "Alt+F4 closes the overlay that has the keyboard, not the window under it (#418)",
        "crates/neodesk-comp/src/closing.rs",
        "        if self.close_overlay_with_the_keyboard() {\n            return true;\n        }\n",
        "",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "alt_f4_closes"),
        r"alt_f4_closes_what_has_the_keyboard",
    ),
    Drill(
        "neodesk-comp-x11-tray-host",
        "X11 apps dock into the system tray and appear as StatusNotifierItems instead of empty windows (#474)",
        "crates/neodesk-comp/src/x11_tray.rs",
        "        let _ = self.conn.send_event(false, client_win, EventMask::NO_EVENT, embedded_msg);\n",
        "        let _ = embedded_msg;\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "x11_tray"),
        r"client did not receive XEMBED_EMBEDDED_NOTIFY",
    ),
    Drill(
        "bus-gone-takes-no-program-with-it",
        "a name that vanishes because the bus is gone comes without a connection, and nothing aborts over it (#455)",
        "crates/neodesk-core/src/bus_names.rs",
        "        let vanished = glib::Closure::new_local(move |_| {\n",
        "        let vanished = glib::Closure::new_local(move |args| {\n"
        "            args[0].get::<DBusConnection>().unwrap();\n",
        _core_test("bus_names"),
        r"panic in a function that cannot unwind",
    ),
    Drill(
        "bus-connection-listens-from-the-start",
        "a call that arrives in the moment a program gets its name is answered, such as a tray icon's (#477)",
        "crates/neodesk-services/src/dbus.rs",
        '    connection.serve_at("/", listening::Listening).build().await\n',
        "    connection.build().await\n",
        (CARGO, "test", "-p", "neodesk-services", "--locked", "--test", "dbus_serving"),
        r"a_program_that_serves_nothing_yet_answers_too",
    ),
    Drill(
        "shell-overlay-closed-by-compositor",
        "Alt+F4 closes the overlay that has the keyboard: it hides when the compositor closes it (#418)",
        "crates/neodesk-shell/src/ui/layer.rs",
        "    window.set_respect_close(layer == Layer::Overlay && keyboard != KeyboardMode::None);\n",
        "",
        _pytest("tests/integration/test_overlay_alt_f4.py"),
        r"was still open after Alt\+F4",
    ),
    Drill(
        "neodesk-comp-app-that-hangs",
        "an app that does not answer is reported, and one that answers again too (#418)",
        "crates/neodesk-comp/src/closing.rs",
        "            if std::mem::take(&mut window.answer) == Answer::Missing {\n",
        "            if window.answer == Answer::Missing {\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "an_app_that_hangs"),
        r"after [1-3]\.\d+m?s",
    ),
    Drill(
        "neodesk-edit-utf-16-mark",
        "a file in UTF-16 is saved as it was, with the mark at its start (#421)",
        "crates/neodesk-edit/src/document.rs",
        "Encoding::Utf16 { big_endian, bom: true }",
        "Encoding::Utf16 { big_endian, bom: false }",
        (CARGO, "test", "-p", "neodesk-edit", "--locked", "--bin", "neodesk-edit", "document::tests"),
        r"files_from_windows_open_and_are_saved_as_they_were",
    ),
    Drill(
        "neodesk-edit-not-text",
        "a program or a picture is not opened as text (#421)",
        "crates/neodesk-edit/src/document.rs",
        "    if bytes.contains(&0) {\n        return None;\n    }\n",
        "",
        (CARGO, "test", "-p", "neodesk-edit", "--locked", "--bin", "neodesk-edit", "document::tests"),
        r"what_is_not_text_is_not_shown_as_an_empty_file",
    ),
    Drill(
        "neodesk-edit-saves-in-place",
        "saving a text file keeps its permissions, its links, and its other names (#421)",
        "crates/neodesk-edit/src/document.rs",
        "    let mut file = OpenOptions::new()",
        "    let _ = std::fs::remove_file(path);\n    let mut file = OpenOptions::new()",
        (CARGO, "test", "-p", "neodesk-edit", "--locked", "--bin", "neodesk-edit", "document::tests"),
        r"saving_keeps_permissions_links_and_other_names",
    ),
    Drill(
        "neodesk-edit-puts-the-text-back",
        "a text that cannot be written does not cost the one that was saved before (#421)",
        "crates/neodesk-edit/src/document.rs",
        "        return Err(put_back(before, path, &mut file, err));\n",
        "        drop(before);\n        return Err(err);\n",
        (CARGO, "test", "-p", "neodesk-edit", "--locked", "--bin", "neodesk-edit", "document::tests"),
        r"a_text_that_cannot_be_written_does_not_cost_the_one_before",
    ),
    Drill(
        "neodesk-edit-drafts-lock",
        "a second editor does not take the unsaved text of the one that runs (#416)",
        "crates/neodesk-edit/src/drafts.rs",
        "            .ok()\n            .filter(|file| file.try_lock().is_ok());\n",
        "            .ok();\n",
        (CARGO, "test", "-p", "neodesk-edit", "--locked", "--bin", "neodesk-edit", "drafts::tests"),
        r"unsaved_text_comes_back_in_order_until_it_is_forgotten",
    ),
    Drill(
        "neodesk-core-focus-frame",
        "the focus frame is not drawn around the boxes that the control is in (#417)",
        "crates/neodesk-core/src/theme/render/neodesk_css.rs",
        "window.{APP_CHROME_CLASS} button:focus:focus-visible,\n",
        "window.{APP_CHROME_CLASS} button:focus-visible,\n",
        (CARGO, "test", "-p", "neodesk-core", "--locked", "--lib", "theme::render::neodesk_css::tests"),
        r"the_focus_frame_is_only_around_the_control_with_the_keyboard",
    ),
    Drill(
        "neodesk-comp-windows-key-tap",
        "an app is told that the Windows key was let go when that opens Start (#424)",
        "crates/neodesk-comp/src/state.rs",
        '                    || (name.eq_ignore_ascii_case("Super_R")'
        ' && comp.try_shortcut(tap_mods, "Super_L", true));\n',
        '                    || (name.eq_ignore_ascii_case("Super_R")'
        ' && comp.try_shortcut(tap_mods, "Super_L", true));\n'
        "                return FilterResult::Intercept(());\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "windows_key_is_held"),
        r"no_app_thinks_that_the_windows_key_is_held_after_a_tap",
    ),
    Drill(
        "neodesk-comp-key-of-ended-program",
        "a key is let go when the program that pressed it ends (#425)",
        "crates/neodesk-comp/src/state.rs",
        "            self.hold_until_program_ends(key, from);\n",
        "            self.injected_keys.insert(key, from);\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "a_key_is_let_go"),
        r"a_key_is_let_go_when_the_program_that_pressed_it_ends",
    ),
    Drill(
        "neodesk-explorer-portal-light-theme",
        "apps are told that a light theme is light (#412)",
        "crates/neodesk-explorer/src/portal_extras.rs",
        "if theme.is_some_and(theme_model::Theme::is_light) { PREFER_LIGHT }",
        "if theme.is_none() { PREFER_LIGHT }",
        (CARGO, "test", "-p", "neodesk-explorer", "--locked", "apps_are_told"),
        r"apps_are_told_whether_the_theme_is_dark_or_light",
    ),
    Drill(
        "neodesk-core-remove-read-only-tree",
        "folders that an archive made read-only are deleted too (#410)",
        "crates/neodesk-core/src/paths.rs",
        "            unlock_folders(path);\n",
        "",
        (CARGO, "test", "-p", "neodesk-core", "--locked", "--lib", "paths::tests"),
        r"a_tree_with_read_only_folders_is_deleted_and_links_are_not_followed",
    ),
    Drill(
        "neodesk-compat-abandoned-work",
        "what an interrupted installation unpacked is deleted by the next one (#410)",
        "crates/neodesk-compat/src/pkgmgr.rs",
        '        if process.is_some_and(|process| !Path::new("/proc").join(process.to_string()).exists()) {\n',
        "        if process.is_none() {\n",
        (CARGO, "test", "-p", "neodesk-compat", "--locked", "--lib", "work_folder_tests"),
        r"unpacked_installers_are_deleted_also_when_their_folders_are_read_only",
    ),
    Drill(
        "neodesk-core-switch-past-blocked",
        "Alt+Tab goes to the dialog and not to the window it blocks (#409)",
        "crates/neodesk-core/src/compositor/mod.rs",
        "    !is_minimised(window) && !is_hidden_away(window) && !window.blocked\n",
        "    !is_minimised(window) && !is_hidden_away(window)\n",
        (CARGO, "test", "-p", "neodesk-core", "--locked", "--lib", "compositor::tests"),
        r"error_display_monitor_logical_size_and_window_predicates",
    ),
    Drill(
        "neodesk-comp-wheel-in-clicks",
        "a wheel that another program turns in clicks, as VNC servers do, scrolls",
        "crates/neodesk-comp/src/protocols.rs",
        "                axis.px += value;\n                axis.clicks = axis.clicks.saturating_add(discrete);\n",
        "                let _ = (axis, value, discrete);\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor"),
        r"smooth_scroll",
    ),
    Drill(
        "neodesk-comp-eased-wheel-is-a-wheel",
        "smooth scrolling sends what a wheel sends, so the glow at the end of a page fades (#406)",
        "crates/neodesk-comp/src/backend.rs",
        "    let mut frame = AxisFrame::new(time).source(AxisSource::Wheel);\n    if step.v120_x != 0 {\n",
        "    let mut frame = AxisFrame::new(time).source(AxisSource::Continuous);\n    if step.v120_x != 0 {\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor"),
        r"smooth_scroll",
    ),
    Drill(
        "neodesk-comp-wheel-units-of-the-mouse",
        "one click of a mouse with another angle per click stays one click (#406)",
        "crates/neodesk-comp/src/smooth_scroll.rs",
        "        } else if px * units > 0.0 {\n",
        "        } else if px * units > f64::MAX {\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--lib", "smooth_scroll"),
        r"every_step_is_one_of_a_wheel",
    ),
    Drill(
        "neodesk-comp-remote-finger-stops",
        "a finger on a remote touchpad that lifts ends the scrolling (#406)",
        "crates/neodesk-comp/src/protocols.rs",
        "                scroll.axis(axis).stopped = true;\n",
        "                let _ = scroll.axis(axis).stopped;\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor"),
        r"smooth_scroll",
    ),
    Drill(
        "neodesk-comp-menus-close",
        "a menu closes with a click on the bar, on the desktop, or into another app",
        "crates/neodesk-comp/src/handlers.rs",
        "    state.close_menus_for_press(pos);\n",
        "",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor"),
        r"menus_are_in_front_of_every_window_and_close_with_a_click_into_another_app",
    ),
    Drill(
        "neodesk-comp-menus-in-front",
        "a menu that reaches over another window is in front of it",
        "crates/neodesk-comp/src/capture_render.rs",
        "window_popups_front_to_back(state, &render_output) {",
        "window_popups_front_to_back(state, &render_output).into_iter().skip(1) {",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor"),
        r"menus_are_in_front_of_every_window_and_close_with_a_click_into_another_app",
    ),
    Drill(
        "neodesk-comp-tooltips-in-front",
        "a tooltip of the bar is in front of the strip below the bar",
        "crates/neodesk-comp/src/backend.rs",
        "        .chunk_by(|a, b| layer_rank(target, a) == layer_rank(target, b))\n",
        "        .chunk_by(|_, _| false)\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor"),
        r"a_tooltip_of_the_bar_is_in_front_of_the_strip_below_it_and_nothing_covers_the_password_prompt",
    ),
    Drill(
        "neodesk-comp-nothing-over-the-password-prompt",
        "no menu or tooltip of another surface covers the password prompt",
        "crates/neodesk-comp/src/backend.rs",
        "        .chunk_by(|a, b| layer_rank(target, a) == layer_rank(target, b))\n",
        "        .chunk_by(|_, _| true)\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor"),
        r"a_tooltip_of_the_bar_is_in_front_of_the_strip_below_it_and_nothing_covers_the_password_prompt",
    ),
    Drill(
        "neodesk-comp-app-ends-with-keyboard",
        "neodesk-comp goes on when an app ends while the desktop is still telling it about its windows (#345)",
        "third-party/wayland-backend/src/sys/server_impl/mod.rs",
        """                        let (Ok(sender), Ok(object)) =
                            (self.get_client(id.clone()), self.get_client(o.id.clone()))
                        else {
                            unsafe { free_arrays(message_desc.signature, &argument_list) };
                            return Err(InvalidId);
                        };
                        if sender.id.ptr != object.id.ptr {
                            panic!("Attempting to send an event with objects from wrong client.");
                        }
                        if !same_interface(next_interface, o.id.interface) {""",
        """                        let (sender, object) =
                            (self.get_client(id.clone()).unwrap(), self.get_client(o.id.clone()).unwrap());
                        if sender.id.ptr != object.id.ptr {
                            panic!("Attempting to send an event with objects from wrong client.");
                        }
                        if !same_interface(next_interface, o.id.interface) {""",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor", "an_app_that_ends"),
        r"the desktop goes on when an app ends",
    ),
    Drill(
        "neodesk-comp-touch-cancel",
        "neodesk-comp cancels a finger in the app that has it when a long press or a swipe takes that finger",
        "crates/neodesk-comp/src/touch.rs",
        "    for (slot, location) in state.touch_gestures.fingers() {",
        "    for (slot, location) in state.touch_gestures.fingers().into_iter().skip(usize::MAX) {",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--lib", "touch::tests"),
        r"canceled each time, and no finger lifted",
    ),
    Drill(
        "firewall-finds-network-devices",
        "the package lets the answers of printers and computers on the network through the firewall, once",
        "packaging/arch/neodesk.install",
        "	if firewall-offline-cmd --zone=public --add-service=mdns >/dev/null 2>&1 &&",
        "	if firewall-offline-cmd --zone=public --add-service=ssh >/dev/null 2>&1 &&",
        (CARGO, "test", "-p", "neodesk-core", "--locked", "--test", "install_script"),
        r"the_firewall_lets_printers_answer_and_an_administrator_can_close_it_again",
    ),
    Drill(
        "adblock-allowed-names-win",
        "the ad blocker never blocks a name that the user allows (#344)",
        "crates/neodesk-adblock/src/list.rs",
        "        !self.allowed.cover(&name) && (name == FIREFOX_OWN_LOOKUP || self.blocked.cover(&name))",
        "        name == FIREFOX_OWN_LOOKUP || self.blocked.cover(&name)",
        (CARGO, "test", "-p", "neodesk-adblock", "--locked", "--lib", "list::tests"),
        r"an_allowed_name_and_everything_below_it_is_never_blocked",
    ),
    Drill(
        "adblock-watchdog-is-told",
        "a stuck ad blocker is noticed: the service tells systemd's watchdog that it works (#344)",
        "crates/neodesk-adblock/src/service.rs",
        """            manager.tell("WATCHDOG=1");""",
        """            manager.tell("STATUS=");""",
        (CARGO, "test", "-p", "neodesk-adblock", "--locked", "--test", "program", "the_service_answers"),
        r"never told WATCHDOG=1",
    ),
    Drill(
        "adblock-bad-list-is-refused",
        "an update that blocks names people need, or that is far too short, never replaces the block list (#344)",
        "crates/neodesk-adblock/src/update.rs",
        "    let names = check(&list, now)?;",
        "    let names = check(&list, now).unwrap_or(0);",
        (CARGO, "test", "-p", "neodesk-adblock", "--locked", "--test", "program", "an_update_replaces"),
        r"far too short",
    ),
    Drill(
        "helper-dns-auto-keeps-the-ad-blocker",
        "switching encrypted DNS off leaves the lookups that the ad blocker needs in place (#344)",
        "crates/neodesk-helper/src/security_ops.rs",
        "        if !env.adblock_files.status().on {",
        "        if true {",
        (CARGO, "test", "-p", "neodesk-helper", "--locked", "--bin", "neodesk-helper", "adblock_ops::tests"),
        r"encrypted_dns_and_the_ad_blocker_leave_each_other_running",
    ),
    Drill(
        "settings-network-adblock",
        "Settings > Network wires the ad blocker switch, updated date, and allowed sites to the ad blocker (#344)",
        "crates/neodesk-shell/src/settings/connected/pages/network.rs",
        "        adblock::switch(on, self.adblock_run.as_ref()).map_err(|err| SettingError::new(err.0))",
        "        let _ = on;\n        Ok(())",
        (CARGO, "test", "-p", "neodesk-shell", "--locked", "--lib", "settings::connected::pages::network::tests"),
        r"ad_blocker_switch_updated_date_and_allowed_sites_reach_adblock_core",
    ),
    Drill(
        "neodesk-comp-drm-preferred-mode",
        "neodesk-comp bare-metal DRM/KMS selects EDID preferred mode before higher-pixel non-preferred modes",
        "crates/neodesk-comp/src/drm.rs",
        "        .max_by_key(|&(_, m)| (m.preferred, u64::from(m.width) * u64::from(m.height), m.vrefresh_hz))",
        "        .max_by_key(|&(_, m)| (false, u64::from(m.width) * u64::from(m.height), m.vrefresh_hz))",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--lib", "drm::tests"),
        r"prefers_edid_preferred_mode_then_highest_resolution_and_refresh",
    ),
    Drill(
        "neodesk-comp-app-minimises",
        "a window goes away when its app asks for it to be minimised",
        "crates/neodesk-comp/src/handlers.rs",
        "        self.minimise_for_app(|window| window.toplevel() == Some(&surface));\n",
        "        self.minimise_for_app(|_| false);\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor"),
        r"a_window_minimises_when_its_app_asks_and_comes_back_with_its_dialogs",
    ),
    Drill(
        "neodesk-comp-minimised-not-active",
        "a minimised window is not told that it is the active one",
        "crates/neodesk-comp/src/state.rs",
        "            managed.window.set_activated(active == Some(&managed.window));\n",
        "            managed.window.set_activated(managed.minimised || active == Some(&managed.window));\n",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--test", "headless_compositor"),
        r"a_window_minimises_when_its_app_asks_and_comes_back_with_its_dialogs",
    ),
    Drill(
        "neodesk-comp-dragged-window-is-whole",
        "a window is not cut off at the tile it is dragged out of",
        "crates/neodesk-comp/src/layout.rs",
        "    if dragged { Rectangle::new(win_loc, tile.size) } else { tile }",
        "    if dragged && win_loc == tile.loc { Rectangle::new(win_loc, tile.size) } else { tile }",
        (CARGO, "test", "-p", "neodesk-comp", "--locked", "--lib", "layout::tests"),
        r"a_dragged_window_takes_its_tile_along",
    ),
    Drill(
        "compat-pe-icon-extraction",
        "pure-Rust PE inspector extracts the highest-resolution RT_GROUP_ICON / RT_ICON resource cleanly",
        "crates/neodesk-compat-core/src/pe.rs",
        "            let is_png = payload.starts_with(&PNG_MAGIC);",
        "            let is_png = false;",
        (CARGO, "test", "-p", "neodesk-compat-core", "--locked", "--lib", "pe::tests"),
        r"inspects_pe32_and_pe64_and_extracts_embedded_png_icon",
    ),
    Drill(
        "helper-sched-mode-refuses-hostile",
        "neodesk-helper sched-mode only allows lavd or default and refuses hostile mode strings before systemctl",
        "crates/neodesk-helper/src/main.rs",
        "    if !SCHED_MODES.contains(&mode) {",
        "    if false && !SCHED_MODES.contains(&mode) {",
        (CARGO, "test", "-p", "neodesk-helper", "--locked", "sched_mode_toggles_scx_lavd_and_refuses_hostile_modes"),
        r"sched_mode_toggles_scx_lavd_and_refuses_hostile_modes",
    ),
    Drill(
        "compat-atomic-uninstall",
        "neodesk-compat uninstalls isolated Windows app prefixes atomically and removes their .desktop entries",
        "crates/neodesk-compat/src/lib.rs",
        "        uninstall_app(&pfx).map_err(|err| format!(\"uninstall '{app_id}' failed: {err}\"))",
        "        { let _ = (&pfx, app_id); Ok(()) }",
        (CARGO, "test", "-p", "neodesk-compat", "--locked", "--lib", "installs_lists_and_atomically_uninstalls"),
        r"installs_lists_and_atomically_uninstalls_windows_app_prefix",
    ),
    Drill(
        "own-builds-never-downgrade",
        "neodesk-helper takes NeoDesk's build of an Arch package only when it is newer than the installed one",
        "crates/neodesk-helper/src/own_builds.rs",
        'order.trim() == "1")',
        'order.trim() != "0")',
        (CARGO, "test", "-p", "neodesk-helper", "--locked", "a_fixed_build_is_taken_only_when_it_is_newer"),
        r"a_fixed_build_is_taken_only_when_it_is_newer",
    ),
    Drill(
        "own-builds-after-an-upgrade",
        "a system upgrade takes NeoDesk's builds of Arch packages again after Arch's versions came in",
        "crates/neodesk-helper/src/main.rs",
        "        let _ = own_builds::take(env);",
        "        let _ = &env;",
        (CARGO, "test", "-p", "neodesk-helper", "--locked", "an_upgrade_takes_the_fixed_builds_after_it"),
        r"an_upgrade_takes_the_fixed_builds_after_it",
    ),
    Drill(
        "own-builds-behind-arch",
        "the daily check notices that Arch has a new version of a package that NeoDesk builds itself",
        "packaging/repo/own_builds_behind.py",
        "        if arch != ours:",
        "        if not arch:",
        _pytest("tests/unit/test_own_builds.py", "-k", "new_version"),
        r"test_a_new_version_in_arch_is_noticed",
    ),
    Drill(
        "upstreams-news-only-once",
        "the daily report of the upstream projects comments only on what is new since the last one",
        "packaging/repo/upstreams.py",
        "if change.when > since]",
        "if change.when != since]",
        _pytest("tests/unit/test_upstreams.py", "-k", "only_what_is_new"),
        r"test_only_what_is_new_is_news",
    ),
    Drill(
        "upstreams-missed-time-is-asked-again",
        "a project whose server was down is asked for the missed time the next day",
        "packaging/repo/upstreams.py",
        "    if found.problem:\n        return before\n",
        "    if found.problem:\n        before = {}\n",
        _pytest("tests/unit/test_upstreams.py", "-k", "does_not_answer"),
        r"test_a_project_that_does_not_answer_is_asked_again_for_the_time_missed",
    ),
    Drill(
        "upstreams-a-bot-answers-nobody",
        "a question to us stays on the list when a bot comments after it",
        "packaging/repo/upstreams.py",
        """ if author["__typename"] != "Bot"]""",
        " if author]",
        _pytest("tests/unit/test_upstreams.py", "-k", "a_bot"),
        r"test_a_bot_does_not_answer_a_question_to_us",
    ),
    Drill(
        "upstreams-first-test-version",
        "the first test version of a project that had none is news",
        "packaging/repo/upstreams.py",
        "if newest and before and before.get(kind) != newest.name:",
        "if newest and before.get(kind, newest.name) != newest.name:",
        _pytest("tests/unit/test_upstreams.py", "-k", "first_test_version"),
        r"test_the_first_test_version_is_news",
    ),
    Drill(
        "upstreams-patch-authors",
        "our patches name their author with an address that GitHub can connect to the account",
        "packaging/wine/patches/82-winebus-udev-stop-polling-on-hot-unplug.patch",
        "From: Randy Northrup <",
        "From: Randy Northrup <dev@neodesk.local> <",
        _pytest("tests/unit/test_upstreams.py", "-k", "who_wrote"),
        r"test_github_can_tell_who_wrote_our_patches",
    ),
    Drill(
        "own-builds-archs-repositories-first",
        "an ISO takes a package from Arch's repositories before [neodesk], so NeoDesk's build never holds it back",
        "packaging/iso/pacman.conf",
        "[core]\n",
        "[neodesk]\nServer = file:///var/cache/neodesk-repo\n\n[core]\n",
        _pytest("tests/unit/test_own_builds.py", "-k", "repositories"),
        r"test_archs_repositories_come_first",
    ),
    Drill(
        "helper-install-system-components",
        "neodesk-helper install-system-components installs every mandatory full-system Arch package",
        "crates/neodesk-helper/src/main.rs",
        "    argv.extend_from_slice(&MANDATORY_SYSTEM_PACKAGES);",
        "    let _ = MANDATORY_SYSTEM_PACKAGES;",
        (
            CARGO,
            "test",
            "-p",
            "neodesk-helper",
            "--locked",
            "install_system_components_installs_all_mandatory_packages",
        ),
        r"install_system_components_installs_all_mandatory_packages_and_refuses_extra_args",
    ),
    Drill(
        "setup-mandatory-components-check",
        "neodesk-setup detects every absent mandatory system package during first-run setup",
        "crates/neodesk-setup/src/model.rs",
        "    MANDATORY_SYSTEM_PACKAGES.iter().copied().filter(|pkg| !is_installed(pkg)).collect()",
        "    let _ = (MANDATORY_SYSTEM_PACKAGES, is_installed);\n    Vec::new()",
        (CARGO, "test", "-p", "neodesk-setup", "--locked", "--bin", "neodesk-setup", "model::tests"),
        r"missing_mandatory_components_detects_every_absent_package",
    ),
    Drill(
        "installer-live-usb-never-wiped",
        "neodesk-installer always excludes the live installer USB disk from selectable destinations",
        "crates/neodesk-installer/src/disk.rs",
        '        if disk.dev_type != "disk" || is_virtual_block_disk(disk) || is_live_protected(disk) {',
        '        if disk.dev_type != "disk" || is_virtual_block_disk(disk) {',
        (CARGO, "test", "-p", "neodesk-installer", "--locked", "--lib", "disk::tests"),
        r"excludes_live_usb_and_preserves_esp_for_partition_targets",
    ),
    Drill(
        "installer-cnsa2-luks2-recovery-key",
        "neodesk-installer enforces CNSA 2.0 LUKS2 AES-256-XTS (512-bit) + SHA-512 + Argon2id parameters",
        "crates/neodesk-installer/src/crypto.rs",
        'pub const LUKS_KEY_BITS: &str = "512";',
        'pub const LUKS_KEY_BITS: &str = "256";',
        (CARGO, "test", "-p", "neodesk-installer", "--locked", "--lib", "crypto::tests"),
        r"luks2_command_enforces_cnsa2_aes256_xts_sha512_argon2id",
    ),
    Drill(
        "installer-no-nvidia-driver-without-a-card",
        "a PC without an NVIDIA card isn't left with a driver that every app opens at its start (#525)",
        "crates/neodesk-installer/src/live.rs",
        '        None => ("-Rns", installed_driver_packages(installed)),',
        '        None => ("-Rns", Vec::new()),',
        (CARGO, "test", "-p", "neodesk-installer", "--locked", "--lib", "live::tests"),
        r"a_pc_without_an_nvidia_card_keeps_none_of_its_drivers",
    ),
    Drill(
        "installer-live-guard-refuses-host",
        "neodesk-installer refuses bare-metal disk writes outside a live ISO or without root privileges",
        "crates/neodesk-installer/src/live.rs",
        "    if !live_markers.iter().any(|p| p.exists()) {",
        "    if false && !live_markers.iter().any(|p| p.exists()) {",
        (CARGO, "test", "-p", "neodesk-installer", "--locked", "--lib", "live::tests"),
        r"live_iso_guard_refuses_host_machine_and_non_root",
    ),
    Drill(
        "compat-a-new-app-never-starts-another-one",
        "An older shortcut on the desktop is never taken for the app that was just installed",
        "crates/neodesk-compat-core/src/prefix.rs",
        "        if shared && !arrived_since(&lnk_path, since) {",
        "        if false && shared && !arrived_since(&lnk_path, since) {",
        (CARGO, "test", "-p", "neodesk-compat-core", "--locked", "--lib", "shortcuts_of_other_apps"),
        r"shortcuts_of_other_apps_on_the_desktop_are_never_taken_for_the_new_app",
    ),
    Drill(
        "compat-a-store-app-starts-what-its-package-names",
        "An app from the Microsoft Store starts the program that its package names, not one with a fitting name",
        "crates/neodesk-compat/src/pkgmgr.rs",
        "    let primary = named_by_package\n        .or_else(",
        "    let _ = named_by_package;\n    let primary = None\n        .or_else(",
        (CARGO, "test", "-p", "neodesk-compat", "--locked", "--lib", "old_shortcut_tests"),
        r"a_store_app_starts_the_program_that_its_package_names",
    ),
    Drill(
        "bench-os-enforces-budgets",
        "OS-wide benchmark suite catches latency regressions above production budgets",
        "benchmarks/bench_os.py",
        "        if observed[metric] > limit",
        "        if False and observed[metric] > limit",
        _pytest("tests/unit/test_bench_os.py"),
        r"FAILED .*test_os_benchmark_budgets_pass_within_limits_and_flag_regressions",
    ),
    Drill(
        "compat-recipe-auto-detects-ableton-proaudio",
        "neodesk-compat automatically matches Ableton Live, DaVinci Resolve, QuickBooks, Office, and Photoshop recipes",
        "crates/neodesk-compat-core/src/recipes.rs",
        "    BUILTIN_RECIPES.iter().find(|r| r.match_tokens.iter().any(|tok| lower.contains(tok)))",
        "    let _ = lower;\n    None",
        (CARGO, "test", "-p", "neodesk-compat-core", "--locked", "--lib", "recipes::tests"),
        r"auto_detects_ableton_davinci_quickbooks_office_photoshop_and_launchers",
    ),
    Drill(
        "app-chrome-includes-top-level-themed-tooltips",
        "render_app_chrome emits top-level themed tooltip rules meeting AA contrast in every built-in theme (#389)",
        "crates/neodesk-core/src/theme/render/neodesk_css.rs",
        '{tooltip_css}"',
        '"',
        (CARGO, "test", "-p", "neodesk-core", "--locked", "--lib", "theme::render::neodesk_css::tests"),
        r"tooltips_use_top_level_theme_rules_and_meet_aa_contrast_in_every_theme",
    ),
    Drill(
        "rom-disc-content-beats-folder-hint",
        "deep disc-image magic beats parent folder hints when identifying optical ROMs (#524)",
        "crates/neodesk-compat-core/src/rom.rs",
        "        if let Some(sys) = deep_xbox {\n            return Some((sys, None));\n        }\n",
        "        let _ = deep_xbox;\n",
        (
            CARGO,
            "test",
            "-p",
            "neodesk-compat-core",
            "--locked",
            "--lib",
            "rom::tests::path_hints_require_whole_words_prefer_closest_folder_and_yield_to_disc_content",
        ),
        r"path_hints_require_whole_words_prefer_closest_folder_and_yield_to_disc_content",
    ),
    Drill(
        "rom-path-hint-closest-folder-first",
        "ROM folder path hints prefer the closest folder to the file over ancestor folders (#524)",
        "crates/neodesk-compat-core/src/rom.rs",
        "    for component in path.parent()?.components().rev() {",
        "    for component in path.parent()?.components() {",
        (
            CARGO,
            "test",
            "-p",
            "neodesk-compat-core",
            "--locked",
            "--lib",
            "rom::tests::path_hints_require_whole_words_prefer_closest_folder_and_yield_to_disc_content",
        ),
        r"path_hints_require_whole_words_prefer_closest_folder_and_yield_to_disc_content",
    ),
    Drill(
        "rom-path-hint-whole-words-only",
        "ROM folder path hints match whole words instead of substrings inside usernames or temp dirs (#524)",
        "crates/neodesk-compat-core/src/rom.rs",
        "    !phrase.is_empty() && words.windows(phrase.len()).any(|win| win.iter().zip(phrase).all(|(w, p)| w == p))",
        (
            "    !phrase.is_empty() && words.windows(phrase.len())"
            ".any(|win| win.iter().zip(phrase).all(|(w, p)| w.contains(p)))"
        ),
        (
            CARGO,
            "test",
            "-p",
            "neodesk-compat-core",
            "--locked",
            "--lib",
            "rom::tests::path_hints_require_whole_words_prefer_closest_folder_and_yield_to_disc_content",
        ),
        r"path_hints_require_whole_words_prefer_closest_folder_and_yield_to_disc_content",
    ),
    Drill(
        "compat-choco-gui-shortcut-beats-cli-command",
        "a GUI Start Menu shortcut (7zFM, Git GUI, Python IDLE) beats a CLI command binary for the launcher (#515)",
        "crates/neodesk-compat/src/pkgmgr.rs",
        "    let active_pool: Vec<(&DiscoveredCandidate, Option<&pe::PeInfo>)> = if gui_shortcuts.is_empty() {\n"
        "        inspected.iter().map(|(c, i)| (*c, i.as_ref())).collect()\n"
        "    } else {\n"
        "        gui_shortcuts\n"
        "    };",
        "    let _ = &gui_shortcuts;\n"
        "    let active_pool: Vec<(&DiscoveredCandidate, Option<&pe::PeInfo>)> =\n"
        "        inspected.iter().map(|(c, i)| (*c, i.as_ref())).collect();",
        (
            CARGO,
            "test",
            "-p",
            "neodesk-compat",
            "--locked",
            "--lib",
            "pkgmgr::primary_launcher_selection_tests",
        ),
        r"git_selects_gui_shortcut_and_keeps_git_cli_shim",
    ),
    Drill(
        "compat-shortcut-prefers-plain-entry-and-keeps-args",
        "Start Menu shortcut discovery prefers the plain shortcut (VLC) and keeps quoted args (Python IDLE) (#515)",
        "crates/neodesk-compat-core/src/prefix.rs",
        "                if key < occupied.get().0 {\n"
        "                    occupied.insert((key, candidate));\n"
        "                }",
        "                let _ = (&key, candidate);",
        (
            CARGO,
            "test",
            "-p",
            "neodesk-compat-core",
            "--locked",
            "--lib",
            "prefix::tests::shortcut_discovery_prefers_plain_shortcut_and_preserves_quoted_args",
        ),
        r"shortcut_discovery_prefers_plain_shortcut_and_preserves_quoted_args",
    ),
    Drill(
        "compat-windows-args-keep-apostrophes",
        "split_windows_args follows Windows double-quote rules and keeps apostrophes literal (#515)",
        "crates/neodesk-compat-core/src/pkgmgr.rs",
        "            '\"' => {",
        "            '\"' | '\\'' => {",
        (
            CARGO,
            "test",
            "-p",
            "neodesk-compat-core",
            "--locked",
            "--lib",
            "pkgmgr::tests::splits_windows_args_preserving_quotes",
        ),
        r"splits_windows_args_preserving_quotes",
    ),
    Drill(
        "compat-command-alias-uses-console-not-gui",
        "declared CLI command aliases (e.g. python3) fall back to the console binary, not the GUI launcher (#515)",
        "crates/neodesk-compat/src/pkgmgr.rs",
        "                .or_else(|| cli_fallback.clone())\n"
        "                .unwrap_or_else(|| primary_exe.to_path_buf());",
        "                .unwrap_or_else(|| {\n"
        "                    let _ = &cli_fallback;\n"
        "                    primary_exe.to_path_buf()\n"
        "                });",
        (
            CARGO,
            "test",
            "-p",
            "neodesk-compat",
            "--locked",
            "--lib",
            "pkgmgr::primary_launcher_selection_tests",
        ),
        r"declared_command_aliases_resolve_to_console_binary_not_gui_launcher",
    ),
    Drill(
        "public-download-links-match-version",
        "README and install docs ISO download and checksum links stay in sync with Cargo.toml version (#498)",
        "README.md",
        "/neodesk-os-online-",
        "/neodesk-os-online-0.2.0-",
        _pytest("tests/unit/test_public_claims.py", "-k", "test_download_links_and_checksums_match_current_version"),
        r"FAILED .*test_download_links_and_checksums_match_current_version",
    ),
    Drill(
        "msstore-paid-app-refuses-install",
        "install_msstore_product refuses paid and subscription Store-billed (9*) products (#503)",
        "crates/neodesk-compat/src/msstore.rs",
        "ensure_product_is_free_for_install(product_id: &str, pricing: &MsStorePricing) -> Result<(), String> {\n"
        "    if is_publisher_managed_desktop_product(product_id) || pricing.is_free {",
        "ensure_product_is_free_for_install(product_id: &str, pricing: &MsStorePricing) -> Result<(), String> {\n"
        "    let _ = (product_id, pricing);\n"
        "    if true {",
        (
            CARGO,
            "test",
            "-p",
            "neodesk-compat",
            "--locked",
            "--lib",
            "msstore::tests::refuses_recorded_paid_store_products_and_accepts_free_win32_and_msix",
        ),
        r"refuses_recorded_paid_store_products_and_accepts_free_win32_and_msix",
    ),
    Drill(
        "msstore-paid-app-shows-buy-on-website",
        "Microsoft Store window shows Buy on Microsoft's website for Store-billed paid apps (#503)",
        "crates/neodesk-store/src/msstore_app.rs",
        "    if msstore::requires_store_purchase(card) {\n"
        "        let url = msstore::msstore_web_url(&card.product_id);",
        "    if false && msstore::requires_store_purchase(card) {\n"
        "        let url = msstore::msstore_web_url(&card.product_id);",
        (
            CARGO,
            "test",
            "-p",
            "neodesk-store",
            "--locked",
            "--bin",
            "neodesk-store",
            "msstore_app::tests::paid_product_shows_buy_on_microsoft_website_and_ownership_note",
        ),
        r"paid_product_shows_buy_on_microsoft_website_and_ownership_note",
    ),
    Drill(
        "compat-installer-rejects-failed-msiexec-exit-code",
        "failed msiexec / installer exit codes (such as 1603 -> POSIX 67) are rejected instead of swallowed (#539)",
        "crates/neodesk-compat/src/pkgmgr.rs",
        "fn is_valid_installer_exit_code(exit_code: i32, accepted: &[i32]) -> bool {\n"
        "    let valid = if accepted.is_empty() { &[0, 3010, 1641][..] } else { accepted };",
        "fn is_valid_installer_exit_code(exit_code: i32, accepted: &[i32]) -> bool {\n"
        "    let _ = (exit_code, accepted);\n"
        "    if true {\n"
        "        return true;\n"
        "    }\n"
        "    let valid = if accepted.is_empty() { &[0, 3010, 1641][..] } else { accepted };",
        (
            CARGO,
            "test",
            "-p",
            "neodesk-compat",
            "--locked",
            "--lib",
            "pkgmgr::primary_launcher_selection_tests::valid_installer_exit_code_handles_wine_8bit_truncation_and_rejects_msi_failure",
        ),
        r"valid_installer_exit_code_handles_wine_8bit_truncation_and_rejects_msi_failure",
    ),
    Drill(
        "compat-nodejs-sibling-cmd-shims-and-failed-upgrade-keeps-existing",
        "failed upgrades never uninstall existing apps and console packages keep sibling .cmd shims (#539)",
        "crates/neodesk-compat/src/pkgmgr.rs",
        "fn cleanup_failed_install_if_new(dirs: &XdgDirs, app_id: &str, existed_before: bool) {\n"
        "    if !existed_before {",
        "fn cleanup_failed_install_if_new(dirs: &XdgDirs, app_id: &str, existed_before: bool) {\n"
        "    let _ = existed_before;\n"
        "    if true {",
        (
            CARGO,
            "test",
            "-p",
            "neodesk-compat",
            "--locked",
            "--lib",
            "pkgmgr::primary_launcher_selection_tests::failed_install_preserves_previously_installed_package_and_cleans_up_fresh_install",
        ),
        r"failed_install_preserves_previously_installed_package_and_cleans_up_fresh_install",
    ),
    Drill(
        "compat-uninstall-waits-for-who-writes",
        "an app is not removed while something writes into its folder (#545)",
        "crates/neodesk-compat-core/src/prefix.rs",
        ("    folder.lock()?;\n"),
        "",
        (
            CARGO,
            "test",
            "-p",
            "neodesk-compat-core",
            "--locked",
            "--lib",
            "prefix::tests::an_app_is_removed_as_a_whole_also_while_something_writes_to_it",
        ),
        r"an_app_is_removed_as_a_whole_also_while_something_writes_to_it",
    ),
    Drill(
        "compat-removed-app-gets-no-types",
        "the types of an app that is just removed are not written (#545)",
        "crates/neodesk-compat/src/open_files.rs",
        "    let _lock = lock_app(&prefix).map_err(unknown)?;",
        "",
        (
            CARGO,
            "test",
            "-p",
            "neodesk-compat",
            "--locked",
            "--lib",
            "open_files::tests::an_app_that_is_just_removed_gets_no_types",
        ),
        r"an_app_that_is_just_removed_gets_no_types",
    ),
    Drill(
        "compat-installer-has-time-while-it-works",
        "an installer is only stopped when it does nothing, however long it takes (#539)",
        "crates/neodesk-compat/src/pkgmgr.rs",
        ("            if has_worked(&work, &now) {\n"),
        ("            if work.is_empty() && has_worked(&work, &now) {\n"),
        (
            CARGO,
            "test",
            "-p",
            "neodesk-compat",
            "--locked",
            "--lib",
            "pkgmgr::primary_launcher_selection_tests::an_installer_may_take_as_long_as_it_works",
        ),
        r"an_installer_may_take_as_long_as_it_works",
    ),
    Drill(
        "compat-choco-needed-version",
        "a package that another one needs is installed in the version that is asked for (#539)",
        "crates/neodesk-compat/src/pkgmgr.rs",
        ".filter(|lowest| !lowest.is_empty() && !is_open)",
        ".filter(|lowest| !lowest.is_empty() && is_open)",
        (
            CARGO,
            "test",
            "-p",
            "neodesk-compat",
            "--locked",
            "--lib",
            "pkgmgr::primary_launcher_selection_tests::a_needed_package_gets_the_version_that_is_asked_for",
        ),
        r"a_needed_package_gets_the_version_that_is_asked_for",
    ),
    Drill(
        "compat-choco-scripts-see-windows",
        "install scripts of Chocolatey packages find the registry, files and folders as on Windows (#539)",
        "data/os/powershell/neodesk-choco-helpers.psm1",
        ("        @('System.Environment', [NeoDesk.Windows.Environment]),\n"),
        "",
        (
            CARGO,
            "test",
            "-p",
            "neodesk-compat",
            "--locked",
            "--lib",
            "pkgmgr::primary_launcher_selection_tests::scripts_of_chocolatey_packages_find_what_they_find_on_windows",
        ),
        r"scripts_of_chocolatey_packages_find_what_they_find_on_windows",
    ),
    Drill(
        "msstore-get-updates-checks-real-updates",
        "Microsoft Store Get updates button checks for real Store updates instead of only reloading (#504)",
        "crates/neodesk-store/src/msstore_app.rs",
        "        refresh_btn.connect_clicked(move |_| {\n"
        "            if let Some(win) = weak_r.upgrade() {\n"
        "                win.check_updates_async();\n"
        "            }\n"
        "        });",
        "        refresh_btn.connect_clicked(move |_| {\n"
        "            if let Some(win) = weak_r.upgrade() {\n"
        "                win.refresh_async();\n"
        "            }\n"
        "        });",
        _pytest("tests/ui/test_msstore_updates.py", "-k", "test_library_get_updates_invokes_compat"),
        r"FAILED .*test_library_get_updates_invokes_compat",
    ),
    Drill(
        "winget-upgrade-covers-msstore-apps",
        "winget upgrade and --all route msstore-* packages to Microsoft Store update checks instead of failing (#504)",
        "crates/neodesk-compat/src/pkgmgr.rs",
        "fn classify_winget_upgrade_source(pkg_id: &str) -> WingetUpgradeSource {\n"
        "    if let Some(pid) = crate::msstore::extract_msstore_product_id(pkg_id) {\n"
        "        WingetUpgradeSource::MicrosoftStore(pid)\n"
        "    } else {\n"
        "        WingetUpgradeSource::WingetCatalog\n"
        "    }\n"
        "}",
        "fn classify_winget_upgrade_source(pkg_id: &str) -> WingetUpgradeSource {\n"
        "    let _ = pkg_id;\n"
        "    WingetUpgradeSource::WingetCatalog\n"
        "}",
        (
            CARGO,
            "test",
            "-p",
            "neodesk-compat",
            "--locked",
            "--lib",
            "pkgmgr::primary_launcher_selection_tests::winget_upgrade_routes_msstore_packages_and_matches_product_ids",
        ),
        r"winget_upgrade_routes_msstore_packages_and_matches_product_ids",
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
    env = dict(os.environ) | {
        "PYTHONPATH": f"{cwd / 'src'}:{cwd}",
        "NO_COLOR": "1",
        "PYTHONDONTWRITEBYTECODE": "1",
    }
    proc = subprocess.run(  # noqa: S603
        command, cwd=cwd, env=env, capture_output=True, text=True, timeout=COMMAND_TIMEOUT_S, check=False
    )
    # Of a failed run only the end is shown. What a failed test said is on stdout, what cargo built on stderr.
    return proc.returncode, ANSI.sub("", proc.stderr + proc.stdout)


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


GPU_TEST_FILES = frozenset(
    {
        "tests/ui/test_glass.py",
        "tests/ui/test_explorer_hyprland.py",
        "tests/ui/test_explorer_timing.py",
        "tests/ui/test_shell_orb_unseen.py",
    }
)
GPU_DRILLS = frozenset(
    {
        "shell-animations-reach-the-dock",
        "sheet-reduced-motion-at-once",
        "screenshot-gpu-read-back-exact",
        "screenshot-gpu-urged-on",
        "screenshot-window-alone",
        "screenshot-spare-made-again",
        "screenshot-urging-ends",
        "screenshot-kept-on-the-gpu",
        "screenshot-gpu-caches-kept",
        "nest-waits-out-hyprlands-crash-at-exit",
    }
)


def is_gpu_only(drill: Drill) -> bool:
    """Whether ``drill`` needs a hardware DRM GPU render node (/dev/dri/renderD128)."""
    return drill.name in GPU_DRILLS or any(arg in GPU_TEST_FILES for arg in drill.command)


def without_gpu(drill: Drill) -> Drill:
    """A copy of ``drill`` that deselects ``@pytest.mark.gpu`` tests on GPU-less runners."""
    if not (drill.command and drill.command[0].endswith("pytest")):
        return drill
    return Drill(
        drill.name,
        drill.claim,
        drill.path,
        drill.old,
        drill.new,
        (*drill.command, "-m", "not gpu"),
        drill.diagnostic,
        drill.prepare,
    )


def in_shard(shard: str, pool: list[Drill]) -> set[str]:
    """The drills of CI's red job ``K/N`` (tests/shards.py): balanced by the seconds each took in the last report."""
    from tests import shards  # noqa: PLC0415 - importable once main() has put the repository on the path

    index, count = shards.parse(shard)
    recorded = json.loads(REPORT.read_text(encoding="utf-8"))["drills"] if REPORT.exists() else {}
    seconds = {name: float(r["seconds"]) for name, r in recorded.items() if r.get("seconds") is not None}
    unmeasured = statistics.median(seconds.values()) if seconds else None  # a new drill: a typical one
    return shards.assign([d.name for d in pool], count, seconds, unmeasured)[index - 1]


def main() -> int:
    """Run the selected drills (default: all) and write the report."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("names", nargs="*", help="drills to run (default: all)")
    parser.add_argument("--shard", metavar="K/N", help="only shard K of N of the drills (CI's parallel red jobs)")
    parser.add_argument("--no-gpu", action="store_true", help="omit drills requiring /dev/dri/renderD128")
    args = parser.parse_args()
    sys.path.insert(0, str(ROOT))
    importlib.import_module("tests.sandbox").enter()  # every command below runs in the private test session
    pool = [without_gpu(d) for d in DRILLS if not is_gpu_only(d)] if args.no_gpu else list(DRILLS)
    if args.no_gpu:
        print(f"omitted {len(DRILLS) - len(pool)} GPU-only drills (--no-gpu)", flush=True)
    try:
        wanted = set(args.names) | (in_shard(args.shard, pool) if args.shard else set())
    except ValueError as error:
        parser.error(str(error))
    selected = [d for d in pool if not wanted or d.name in wanted]
    unknown = set(args.names) - {d.name for d in pool}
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
            if not record["ok"] and (tail := str(record.get("output") or "").strip()):
                print(f"--- {drill.name} output ---\n{tail[-1500:]}\n--- end {drill.name} ---", flush=True)
    REPORT.parent.mkdir(exist_ok=True)
    existing = json.loads(REPORT.read_text()) if REPORT.exists() and wanted else {"drills": {}}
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
