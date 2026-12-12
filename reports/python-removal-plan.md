# Python and stale-info removal — exact list for approval

Status: executed 2026-12-11 under the owner's settled scope — Python is fine for tests and
benchmarks, but not for OS components. Batch P1 and the stale-info fixes below are done;
Batch P2's tool replacements are mostly moot now that test and benchmark Python stays, and the
few dropped Python gates (coverage floor, mutmut, bandit, deptry) are recorded as removed, not
passing. Tests compile and lint clean, but the suite itself was not run: the project's test
scope cannot create its namespace in the agent sandbox (host: `just test`, `just rust`).

## What still touches Python today

| Area | Files | Lines | Role today |
| --- | --- | --- | --- |
| `src/neodesk/` | 42 | ~6,437 | Legacy product implementation (CLI, config, theme, surfaces, indexer, settings, OSD) |
| `tests/` | 214 | ~49,000 (with benchmarks and packaging) | pytest suite, sandbox harness, UI harness, red-drill runner, conformance generator |
| `benchmarks/` | 3 | — | `bench_os.py`, `bench_indexer.py` |
| `packaging/` | 1 | — | one Python helper |
| Root tooling | `pyproject.toml`, `uv.lock`, `ruff.toml`, `mypy.ini`, `vulture_allowlist.py`, `.venv/` | — | dev environment and Python quality tools |

## Batch P1 — product Python (delete)

Delete outright:

- `src/neodesk/` — all 42 files. The shipped package does not install it: `packaging/arch/PKGBUILD`
  has `makedepends=('rust')` and no Python package step, and every systemd unit starts a native
  binary (`data/systemd/*.service`).
- The fallback in `crates/neodesk/src/main.rs`: `PYTHON` (line 83), `hand_over` (line ~600) and
  the test `anything_else_goes_to_the_python_command` (line 1009). Replace with the native usage
  error the pure-Rust install already prints today, so dev and installed machines behave the same.
- The Python package definition in `pyproject.toml`: `[project] packages = ["src/neodesk"]` and
  the wheel build. The venv must stop installing the project (`package = false` for uv, or
  `--no-install-project` in `just setup`/`sync`), and `uv.lock` is regenerated.
- `install.sh` lines 100-102 use `python3` only to parse the GitHub release JSON. Replace with
  `jq`, and drop `python` from the pacman line.

Native replacement for every Python command (all 17 already parse natively in
`crates/neodesk/src/main.rs:131-265`): `config check|show|path`, `theme list|status|apply|restore`,
`indexer serve|status|rebuild|search`, `launcher`, `switcher`, `dock`, `power-menu`, `apps`,
`settings`, `task-manager`, `osd`, `screenshot`, `view`, `warm`, `bar`, `ping`, `stats`, `migrate`.
The OSD no-host path is already native (`main.rs:442` runs the shell binary).

Explicit losses, stated not hidden:

- Deep `--help` text: native help covers the top level and one-word subcommand help; the
  fallback shapes `config --help`-style deep help and argparse error messages go away. Malformed
  calls get the native usage error instead.
- Python test hooks with no native equivalent: `launcher --print`, `switcher --print`,
  `switcher --view`, `switcher --preview`. The Python UI tests that used them go in Batch P2.
- Dev machines where `neodesk` is importable stop handing unknown commands to Python. Installed
  machines already behave this way, so this removes a dev/prod difference.

## Batch P2 — test, benchmark and gate wiring (replace, then delete)

Nothing here can be deleted until its replacement runs, or the gates go dark:

| Python piece | Replacement | Until then |
| --- | --- | --- |
| pytest suite (`tests/`, 214 files) | Rust integration tests in each crate plus the existing Rust UI harness | Keep; deleting first leaves no Python-behaviour coverage |
| Red-drill runner (`tests/red/drills.py`, run by `just test-red`) | A Rust drill binary or shell runner calling the same `just` recipes | Keep; it is the project's defect-injection proof |
| Conformance generator (`tests/conformance/make_config_cases.py`) | Freeze `config_cases.json`; new schema keys get hand-written cases | Keep until frozen cases cover `[compositor]` |
| Benchmarks (`benchmarks/*.py`) | Rust benchmark binaries under `benchmarks/` or crate benches | Keep; they are the only OS benchmark harness |
| `ruff format/check` via venv | The same `ruff` as a standalone binary on PATH | Swap invocation, same tool |
| `mypy` strict | No Rust equivalent for Python sources; moot once Python sources are gone | Drop with the sources |
| Coverage floor 93 (`pyproject.toml`) | `cargo llvm-cov` floor for Rust, once measured | Drop Python floor with the suite |
| `vulture`, `deptry` | Clippy and compiler dead-code for Rust | Drop |
| `mutmut` mutation testing | `cargo-mutants` (already configured in `.cargo/mutants.toml`) | Swap runner |
| `bandit` | `semgrep` (already wired) | Drop bandit |
| `pip-audit` | `osv-scanner` (already wired over both lockfiles) | Drop pip-audit |
| `uv build` sdist/wheel (`just build`) | Nothing: there is no Python package to build. The Arch package is the build | Delete the recipe step |
| `vulture_allowlist.py`, `ruff.toml`, `mypy.ini` | Not needed without Python sources | Delete with the sources |

## Stale info (fix or delete, no code behaviour change)

- `README.md:164` — sub-10 ms startup, ~40 µs IPC, ~9.7 MiB RSS. Measured: 11.07 ms,
  46.0/72.2 µs, 11.03 MiB (`reports/benchmarks-os.json:43-63`). Fix the numbers or delete the line.
- `CHANGELOG.md` — the 0.00–0.20% full-desktop idle claim. Contradicted by
  `reports/shell-measurements.json:27` (4.2% at default orb animation). Reword to the orb-still
  condition or delete.
- `docs/wiki/Performance-and-Benchmarks.md:15-25` — budget table disagrees with
  `benchmarks/bench_os.py:42-58` and the measured report. Align or delete the rows with no
  measured field.
- `pyproject.toml:8` — "Glass desktop components for Hyprland" as the project description. Goes
  with Batch P1's packaging edit.
- `PROJECT_BRIEF.md` — the v0.1.0 success measure still says "a clean Arch + Hyprland machine"
  and the brief still describes the Python desktop as the live one in its scope bullets. Rewrite
  to the native desktop (owner confirmation already given for the pivot and never-float).
- `crates/neodesk/src/main.rs:600` — "legacy Python reference CLI" comment and the Python
  fallback test name. Goes with Batch P1.
- `crates/neodesk-shell/src/settings/structure.rs:2` — says the settings goldens were produced
  by the Python pages. The goldens stay as reviewed files; the provenance sentence goes.

## Results (2026-12-12)

- Config conformance (Batch P2, "freeze config_cases.json"): the frozen cases now cover `[compositor]` (c71c5b9).
  Every expected render gained the section, written by hand from the schema; new cases accept the boundaries and
  reject out-of-range, mistyped and unknown values. `cargo test -p neodesk-core --locked --test conformance`: 4
  passed, exit 0. Red drill in a disposable worktree: widening `gaps_in`'s maximum from 16 to 24 fails both
  conformance tests (`conformance.rs:34` and `:77`, exit 101); restored exactly, 4 passed, exit 0.
- Every `neodesk-core` target passes (116 tests, exit 0) and every `neodesk-comp` target passes (38 tests,
  exit 0). The three ignored `neodesk-core` tests are child-process helpers that their parent tests launch.
- Still owed: run the Python suites (`just test`) and the remaining crates on this tree.

## Deleted-test audit (2026-12-12)

Every one of the 34 deleted test files imported the removed Python package, but ten of them also drove native code.
Read from `git show b99938f^:<file>`; coverage was checked against the native tests that exist today.

| Deleted test | What it covered natively | Native coverage today | Verdict |
| --- | --- | --- | --- |
| `tests/ui/test_shell_dock_windows.py` (414 lines) | The native shell dock: running badges, minimise and restore into the dock, multi-window apps, tile size, File Explorer minimise, Super+M | None for these journeys | Lost: port to the `tests/neodesk` helpers (AC-DOCK-11, AC-DOCK-12) |
| `tests/unit/test_units.py` | The packaged systemd units: every unit described, `systemd-analyze verify` accepts each, the indexer at low priority | None | Lost: port (data, not Python behaviour) |
| `tests/integration/test_bar_audio.py` | The native audio source against real PipeWire: volume read, set and follow; the realtime limit children inherit | `neodesk-services/src/audio.rs`: 3 unit tests | Lost: port the native half |
| `tests/unit/test_migrate.py`, `test_migrate_bar.py`, `test_migrate_desktop.py` | The migration the native `neodesk migrate` also implements: byte-identical rollback, refusing to overwrite a backup, stopping on a changed backup, the bar taking over from Waybar, retiring the prototypes | `neodesk-core/src/migrate.rs` (1,705 lines): 4 tests | Mostly lost: port the cases against the native command (AC-MIG-1, AC-MIG-2) |
| `tests/unit/test_launching.py` | Spawning in a user scope, GIO launching | `neodesk-core/tests/launching.rs`: 8 tests | Covered |
| `tests/integration/test_osd_volume.py` | Volume-key stepping and mute (Python OSD) | `neodesk-shell/tests/osd_conformance.rs` | Covered by the native conformance suite |
| `tests/unit/test_viewer.py` | Folder images in natural order (Python viewer) | `neodesk-view/src/folder.rs`: 4 tests | Covered |
| The other 25 files | Only the Python package (CLI, config, theme, helper, OSD and switcher models), its conformance generators (their frozen cases stay) and two helper modules | Native tests per crate | Legitimately removed with the package |

## Order

1. P1 product deletion (one commit; CLI tests updated to assert the native usage error).
2. Stale-info fixes (one docs commit; benchmark numbers only from measured reports).
3. P2 replacements crate by crate, deleting each Python piece only when its replacement runs
   green through `just`.

Remaining audit batches stay open after this: live workspace thumbnails, per-theme proof, and
the distro/gaming/boot benchmark harnesses (`reports/open-work-audit.md`).
