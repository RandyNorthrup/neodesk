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
| Rust clippy (pedantic, `-D warnings`) | FAIL — 15 lints in 1 example file | FAIL — 17 lints, same file (Phase 3 work list) |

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

## Debt

- Test execution (`just test`, `just rust`, `just test-red`, `just build`) is unverified in this
  environment and must be run on the host before the retrofit can be called verified. Owner: whoever
  lands this branch. Next action: run `just quality-ci` on the host at the Phase 8 checkpoint.

## Not done

- Nothing yet. Later phases append below.
