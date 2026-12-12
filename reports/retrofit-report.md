# Quality retrofit — report

Branch `fix/dock-shell-perf-freezes`. Pre-retrofit HEAD `bfceaf0`; the owner's tested work was
committed as `f67cc3d` to reach a clean tree, and the retrofit is measured from there.
Raw Phase 0 measurements: [retrofit-phase0-baseline.md](retrofit-phase0-baseline.md).

## Baseline vs now

| Gate | Baseline (`f67cc3d`) | Now |
| --- | --- | --- |
| Tests | NOT RUN (sandbox blocks the test scope's PID namespace; host: `just test`, `just rust`) | NOT RUN — same block |
| Build (`uv build`) | NOT RUN here (sandbox character devices break the sdist; host: `just build`) | NOT RUN — same block |
| Python format / lint / types | PASS / PASS / PASS (261 files) | PASS / PASS / PASS |
| Shell, workflow, dead-code, security gates | PASS | PASS |
| Rust format | FAIL — 1 file | PASS |
| Rust clippy (pedantic, `-D warnings`) | FAIL — 15 lints in 1 example file | PASS — workspace clean |

## Phase log

PHASE 1 format — 1 file (`crates/neodesk-services/examples/capture_probe.rs`), committed alone as
`5a4a200` and added to `.git-blame-ignore-revs` (`fa21306`). Token-stream diff shows only trailing
commas and match-arm block braces; `cargo check` passes and `cargo fmt --check` is now clean.

PHASE 2 config and gates — no change needed, and no product source touched. The existing setup
already meets the strict standard: Ruff `ALL` with per-rule justifications (`ruff.toml`), mypy
`strict` plus extra checks (`mypy.ini`), clippy pedantic with `unwrap`/`expect`/`panic` warnings
(`Cargo.toml` workspace lints, `-D warnings` in `just rust`), coverage floor 93
(`pyproject.toml`), vulture and deptry, bandit, semgrep, gitleaks and osv-scanner in
`just security-audit`, pre-commit hooks, and CI with SHA-pinned actions, read-only default
permissions, `persist-credentials: false`, job timeouts and a digest-pinned container image.
`.gitignore` already covers every tool cache this toolchain writes.

Kept project divergences from the strict templates, each documented where it lives:
`disallow_any_explicit = false` in `mypy.ini` (banning explicit `Any` forces worse code around
JSON plumbing), the per-file test allowances in `ruff.toml`, `allow-*-in-tests` in `clippy.toml`,
and the 120-column line length in `ruff.toml` and `rustfmt.toml`.

Red drills: the maintained set exists (`just test-red`, `tests/red/drills.py`, wired into
`just quality-ci`) but could not be executed in this environment for the namespace reason above.
No gate was added or changed in this phase, so no new drill is owed; running the existing drills
on the host remains open (see Debt).

PHASE 3 autofixable lint — all 17 lints were in `crates/neodesk-services/examples/capture_probe.rs`.
`cargo clippy --fix` applied 4 (doc backticks, redundant `self` import, two block-arm semicolons);
the diff was read and deletes no call. The other 13 were fixed by hand in the same file: `main` now
delegates to `run() -> Result<(), Box<dyn Error>>`, so the six `expect`/`unwrap` failure paths print
`capture_probe: <error>` and exit 1 instead of panicking (verified with no argument and with no
Wayland display; the success path makes the same protocol calls in the same order), the `u32` casts
use `cast_signed()` and the pool size uses `i32::try_from`, and the five protocol event flags stay
booleans under one reasoned `#[expect(clippy::struct_excessive_bools)]` (a session can report done
and later stopped, so an enum would change behaviour). With no `unwrap` or `expect` left, the file's
`clippy::unwrap_used` allowance was removed. `cargo clippy --workspace --all-targets -- -D warnings`
now passes.

PHASE 4 strict types — no change needed. `mypy` (strict plus the extra checks in `mypy.ini`)
passes on all 261 files. There is no `# type: ignore` anywhere in `src/`; all 55 are in `tests/`,
every one names its error code, and `warn_unused_ignores` proves none is stale. Explicit `Any` in
product code is three uses, all at boundaries with no typed alternative: the parsed-TOML cast in
`config.py` (validated by `Config` immediately after) and the dynamically imported WirePlumber
GObject module in `osd/audio.py`. Rust types are compiler-enforced and clippy pedantic passes;
the `unsafe` blocks live in generated bindings (`crates/wp/src/auto/`) and FFI-facing crates, and
their audit belongs to Phase 7. The `disallow_any_explicit = false` divergence recorded in Phase 2
stands: banning explicit `Any` outright would force worse code at exactly these boundaries.

PHASE 5 dead code — nothing deleted, because nothing verified-dead was found. `vulture` and
`deptry` pass, and vulture was proved live first: injecting `def _never_called()` into
`src/neodesk/paths.py` made it fail with `unused function '_never_called'` (exit 3), and restoring
the file byte-for-byte made it pass again — the same drill `tests/red/drills.py` maintains as
`just test-red`. The names vulture skips are listed with reasons in `pyproject.toml`
(framework hooks, pytest fixtures, GObject properties), which is the kept-because-dynamic list.
Rust dead code is covered by the compiler and clippy under `-D warnings`; no commented-out code
was found in either language (Ruff `ERA001`; the Rust comment hits are prose). Two checks could
not run here and are recorded, not claimed: unused Cargo dependencies (`cargo-machete` is not
installed; host: `cargo install cargo-machete && cargo machete`) and Python import cycles (no
cycle tool is configured; the host suite imports every module).

PHASE 6 magic numbers and literals — Python needed nothing: Ruff `PLR2004` already forbids magic
comparisons, and the only two `GLib.timeout_add*` calls in `src/` already pass named constants.
Rust had 28 unexplained duration literals in product code; each is now a named constant with the
same value, in twelve per-crate commits (`FRAME_INTERVAL` in the compositor, `ARCHIVE_POLL` and
`SCREENSHOT_POLL` in the explorer, `COMMAND_WAIT` and `PROGRESS_POLL` in the installer,
`RESULT_POLL` and `LIST_UNITS_TIMEOUT` in the shell, `CALLBACK_READ_TIMEOUT` and a reused
`CALL_TIMEOUT` in services, `STATUS_POLL` in setup, `TOAST_HIDE_DELAY` in view and camera,
`FLASH_DURATION`, `DEMO_FRAME_INTERVAL`, `CHILD_STOP_TIMEOUT` and `CHILD_STOP_POLL` in camera,
`SETTINGS_CALL_TIMEOUT` and `FOCUS_SETTLE` in the bar, `SESSION_WAIT` and `FRAME_WAIT` in the
capture probe). Left alone on purpose: literals inside tests (including expected values in
assertions, which must stay literal), the camera's one-second countdown tick, values already
bound to named locals (`flush_timeout`, `step_delay`), and the task manager's 80 ms service-action
wait, which is a different wait from its 60 ms `RESULT_POLL`. `cargo fmt --check` and workspace
clippy pass. The test suites that would re-measure these timings cannot run here (see Debt), so
each value was copied byte-exactly and the diffs show number-for-number equivalence.

PHASE 7 security and sanitizers — every scan that can run here passes on the final tree:
`gitleaks` over the full history including the retrofit commits (no leaks), `osv-scanner` over
`uv.lock` and `Cargo.lock` (no issues), `bandit` (clean), `pip-audit` over the locked requirements
with hashes (no known vulnerabilities), `semgrep` 1.185.0 with the project rules (no findings),
and `zizmor` from Phase 0 (workflows unchanged since). `cargo-audit` is not installed; the
Cargo.lock half of its job is already covered by `osv-scanner`, and installing it is left to the
host. The 386 `unsafe` blocks split into 252 in generated bindings (`crates/wp/src/auto/`) and 134
handwritten FFI (shell 87, pam 18, explorer-core 12, session-lock 6, compositor 4, core 3); the
workspace denies `unsafe_code` and every allowance is scoped to a module or item with a reason
naming the FFI surface, so nothing changed. Sanitizers are not wired: Rust ASan/TSan need a
nightly toolchain with `-Zsanitizer`, this repo pins stable, and adding a nightly CI job is an
owner decision — recorded under Not done, not silently skipped.

PHASE 8 documentation — every `just` command the README documents exists with the documented
meaning (`bench-os`, `iso`, `package`, `quality`, `repo`, `rust`, `setup`, `test-red`), the
install commands name files that exist, and nothing the retrofit changed is documented
differently. Install commands themselves were not executed here (they change the desktop).
`CHANGELOG.md` gained a retrofit entry under Unreleased. `PLAN.md`'s JSON ledger was left
untouched (it is machine-managed evidence, and no new requirement was created). `AGENTS.md`
already carries the scan-and-reuse and red-drill rules. Final gate run: Ruff format and check,
mypy strict, vulture, `cargo fmt --check`, workspace clippy `-D warnings` and `cargo check` all
pass.

## Compliance checklist

- PASS — Formatter clean, whole tree (Ruff 261 files; `cargo fmt --check`)
- PASS — Linter clean at max strictness, warnings as errors (Ruff `ALL`; clippy pedantic `-D warnings`)
- PASS — Type checker clean at strict (mypy strict plus extras, 261 files; Rust compiler)
- PASS — No dead code, verified (vulture proved live by drill; deptry; compiler dead-code)
- DEFERRED — No unused Cargo dependencies: `cargo-machete` not installed. Host: `cargo machete`
- PASS — No magic numbers outside the idiomatic allowlist (Phase 6; kept literals listed there)
- PASS — No commented-out legacy code (Ruff `ERA001`; manual Rust scan)
- PASS — No silent fallbacks or placeholder production code (no TODO/FIXME/todo! found; hits are UI placeholder text and the theme-template feature)
- PASS — No unjustified Any / ignore / suppression (Phase 4 inventory; every suppression coded and reasoned)
- PASS — Secret scan clean over reachable history (gitleaks, all commits including the retrofit's)
- PASS — Dependency audit clean (osv-scanner both lockfiles; pip-audit with hashes; documented osv filters stand)
- PASS — Lockfiles committed; CI installs in locked mode (`uv.lock`, `Cargo.lock`, `--locked` throughout)
- PASS — CI actions pinned to SHAs, least-privilege permissions, zizmor clean
- DEFERRED — Sanitizers wired and passing: needs a nightly `-Zsanitizer` CI job; owner decision
- NOT RUN — Tests pass with coverage floor: floor 93 is configured, but the suite cannot execute in this environment (see Debt)
- PARTIAL — Red drills: the vulture drill was executed here with exact restoration; the maintained set (`just test-red`) cannot execute here
- PASS — Canonical code enhanced; no parallel implementation (constants reused or added in place; no new modules)
- PARTIAL — Build succeeds: `cargo check` passes; `uv build` cannot run here (see Not done)
- DEFERRED — Pre-commit installed: config exists and is correct; hook not installed in this clone. Host: `just setup`
- PASS — CI runs the same gates as local (same `just` recipes in containers)
- PASS — README commands verified (existence and meaning; install commands not executed in the sandbox)
- PASS — CHANGELOG updated

## Debt

- Test execution (`just test`, `just rust`, `just test-red`, `just build`) is unverified in this
  environment and must be run on the host before the retrofit can be called verified. Owner: whoever
  lands this branch. Next action: run `just quality-ci` on the host.

## Not done

- Full test suite, red-drill set and package build — blocked here because `packaging/test-scope.sh`
  cannot create its PID namespace inside the agent sandbox and the sdist trips over sandbox device
  files. Host: `just quality-ci` and `just build`.
- Unused Cargo dependency check — `cargo-machete` is not installed. Host: `cargo machete`.
- Sanitizer CI job (nightly `-Zsanitizer`) — owner decision; the repo pins stable Rust.
- Pre-commit hook installation in this clone. Host: `just setup`.
