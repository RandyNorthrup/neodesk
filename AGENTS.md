# NeoDesk — project rules

Canonical rules for anyone (human or agent) changing this repository. Tool-specific files (`CLAUDE.md`, editor
rule files) point here; do not copy these rules into them.

Revision: 3 (2026-12-12). Amendments record old/new revision, reason, authority and affected work here.

- 2 → 3 (2026-12-12): "Progress lives in the repository" added under Workflow, after a session's uncommitted work
  (155 files) and its batch records reached neither a commit nor the ledger before VS Code was OOM-killed; authority:
  the owner ("fix the docs and plan so we can't lose progress anymore"); affects every session and `PLAN.md`.
- 1 → 2 (2026-11-22): "Tests never touch the owner's session" added under Tests and red drills, after tests broke the
  owner's accessibility bus and leaked processes; authority: the owner's lead session; affects every test, harness,
  drill and the `just` test recipes.

## Sources of truth

- `PROJECT_BRIEF.md` — the product contract. Change it (and get the owner's confirmation) before building anything
  that changes users, scope, platforms, privacy, distribution or release decisions.
- `PLAN.md` — architecture, milestones and the single `quality-ledger` of requirements, acceptance criteria, tasks
  and evidence. Do not keep task status anywhere else.
- `reports/` — command output and other evidence referenced from the ledger.

## Scan → reuse or extend → create only when needed

Before every change, search by path, symbol, behaviour and responsibility; read the closest matches and their
callers, tests and configuration. Extend the canonical implementation. Create a new module, helper, type, config,
asset or document only when nothing existing can satisfy the acceptance criterion, and record why in the plan.
Never leave two active implementations of one responsibility. Repeat the scan after scope or source changes and
search again for overlap before finishing.

## Code standards

- Python 3.14, fully typed; `mypy` strict and `ruff` (`ALL`) must pass with no blanket suppressions. A suppression
  names its rule, sits on one line, carries a reason and is listed in `PLAN.md`.
- Pages talk only to their backend; only `compositor/` knows Hyprland; theme renderers are pure; only `theme.apply`
  writes theme files.
- Parse external data (D-Bus, JSON, desktop entries, config) at the boundary. Missing, invalid and successful results
  are distinct; never return an empty result that reads like success, never swallow errors.
- No magic numbers, strings or timeouts: named constants or validated config. Idiomatic 0/1/-1/empty are fine.
- No dead code, commented-out code, placeholder implementations or mock data outside tests.
- No `assert` for validation in production code.
- Untrusted text is rendered as plain text. Never build a shell command from user input; privileged work goes only
  through `neodesk-helper` with validated arguments.
- No literal home paths; everything derives from XDG variables via `neodesk.paths`.

## Tests and red drills

- Tests come from the acceptance criteria and assert observable behaviour with independently specified expected
  results. Include rejected inputs, failures and boundaries. No tautological or constant assertions.
- Every gate and every acceptance test must be seen failing: baseline green → inject the defect → the intended
  assertion/diagnostic fails with non-zero exit → restore exactly → green. Record drills in `reports/` and the
  ledger. Zero collected tests, skips, timeouts or unrelated errors never count as passing.
- Run affected drills when behaviour, tests, configuration or tools change, and the full set at each milestone.

### Tests never touch the owner's session, and nothing they start outlives them

Tests once broke the owner's desktop: a reference script started a standard `dbus-daemon --session` with the real
environment, Waybar asked it for the accessibility bus, and the launcher it activated replaced
`/run/user/$UID/at-spi/bus_1` with a dead socket (every app lost accessibility for two days); hundreds of bus daemons,
mocked services and indexers outlived killed runs. So, for every test, fixture, harness, drill, measurement and
scratch script:

- Everything runs in the private test session of `tests/sandbox.py`: `HOME`, every `XDG_*` folder and
  `XDG_RUNTIME_DIR` private; a private session bus without service directories; no system bus; no display, X server,
  compositor socket or clipboard (`WAYLAND_DISPLAY`, `DISPLAY`, `HYPRLAND_INSTANCE_SIGNATURE` removed); no
  accessibility bridge (`NO_AT_BRIDGE=1`, `GTK_A11Y=none`) unless the test starts its own private accessibility bus
  (`tests/ui/shell_driver.py`). `tests/conftest.py` enters it before any test module loads; `tests/ui/harness.py`
  enters it when a compositor starts; a standalone tool or scratch script calls `sandbox.enter()` first (or uses the
  harness). Never build a child's environment from anything but `os.environ` inside the session.
- A process whose environment names the real runtime folder, the real `HOME` or a `DISPLAY`, and any `dbus-daemon`
  or `dbus-run-session` without `--config-file` (use `sandbox.bus_daemon()` / `sandbox.bus_config()`), is refused
  when it is started. Every child started from the test process dies with it (`PR_SET_PDEATHSIG`); orphans are
  adopted by it.
- After every test, anything it left running fails the test (and is killed), and so does any change to the owner's
  accessibility bus sockets, NeoDesk sockets or NeoDesk folders; the run as a whole is checked the same way.
- `just` runs every test command (pytest, `cargo test`, mutmut, the drills) through `packaging/test-scope.sh`: one
  session in its own PID namespace, so the kernel kills whatever is left when the command ends, however it ends.
  Run tests through `just`, or prefix a direct command with `packaging/test-scope.sh`.
- Image files are read in the test process with `tests/images.py` (GdkPixbuf starts a sandboxed loader process per
  image and leaves it running).
- A timing (a frame rate, a latency budget, a tooltip before GTK's hover wait, a motion caught half way) is judged
  only on an idle machine: the test calls `tests.idle.require_idle` first and fails with "machine busy (load X)",
  never with a false behaviour failure; `tests/ui/shell_measure.py` waits for an idle machine before each part and
  records the load. A functional wait is a ceiling against a hang (`shell_driver.WAIT_S`), not a measurement. The
  owner's machine has two cores and other sessions work on it: build with `CARGO_BUILD_JOBS=1` and run one suite at
  a time.

## Gates

`just quality` runs format, lint (ruff, shellcheck, actionlint, zizmor), typecheck, unit/integration/UI tests with
the coverage floor, dead code (vulture, deptry), security (bandit, pip-audit, semgrep, gitleaks, osv-scanner) and the
sdist/wheel build, and fails on any finding. `just quality-ci` adds the red drills, mutation testing over the
unit-tested modules (score floor 0.80) and the Arch package check in a container. A gate that was not run is
reported as not run, never as passing.

## Security

Secrets never enter the repository (gitleaks in pre-commit and CI). Sockets are 0600 in `$XDG_RUNTIME_DIR`.
CI actions are pinned by SHA with read-only permissions. Dependencies are added only with a purpose, a compatibility
check and a security review, and are locked.

## Documentation and changelog

README and docs describe only what exists, and every documented command has been run. CHANGELOG (Keep a Changelog,
SemVer) records what actually changed after each meaningful change. Screenshots contain no personal data.

## Workflow

Work on a branch; merge to `main` only with all gates green. Commit messages explain why. Do not modify global user
or machine configuration from repository tooling; NeoDesk changes the desktop only when the user runs its commands.

### Progress lives in the repository

A session can end at any moment (a crash, an out-of-memory kill, a closed editor). Nothing it learned or built may
exist only in its working tree or its conversation:

- Commit to the working branch by batch at every verification boundary and before a session ends; the message says
  what was verified and what was not. Never leave finished work uncommitted.
- Every batch has a task in the `PLAN.md` ledger (purpose, changes, status, evidence). When it owes checks or produces
  evidence, a record in `reports/` says so and its task names that record. The task and the ledger `checkpoint`
  (branch, the commit it describes, verified tasks, blockers, next safe action) change in the same commit as the work.
- A session starts from the ledger `checkpoint` and the records it names (`PLAN.md`, "Resume here") and re-runs a
  task's checks before building on it.
- Keep the machine alive: look at free memory before a build or test run, build with `CARGO_BUILD_JOBS=1` and run one
  suite at a time. An out-of-memory kill takes the editor, the session and its unsaved state with it.
