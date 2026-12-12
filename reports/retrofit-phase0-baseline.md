# Quality retrofit — Phase 0 baseline

Date: 2026-12-11. Branch `fix/dock-shell-perf-freezes`, HEAD `f67cc3dfbbbaefca1cce823b919e1522948cc562`
(pre-retrofit HEAD `bfceaf058a88c15e73a4c806800716eff04f5bdd`). The pre-retrofit commit `f67cc3d`
lands the owner's tested work-in-progress (28 files) so the retrofit starts from a clean tree.
Rollback point for the retrofit itself is `f67cc3d`.

Environment note: this baseline ran inside the agent sandbox. `git status --porcelain` shows three
extra untracked entries (`.envrc`, `.gemini`, `.mcp.json`); they are sandbox character devices, not
real files, and are never committed. Gates that need a PID namespace or the owner's cache directory
could not run here and are recorded as not run, never as passing.

## Results

| Gate | Command | Result |
| --- | --- | --- |
| Python format | `.venv/bin/ruff format --check src tests benchmarks packaging vulture_allowlist.py` | PASS — 261 files already formatted |
| Python lint | `.venv/bin/ruff check src tests benchmarks packaging vulture_allowlist.py` | PASS — all checks passed |
| Python types | `.venv/bin/mypy` | PASS — no issues in 261 source files |
| Shell lint | `shellcheck` over `install.sh`, `packaging/**/*.sh`, PKGBUILD, install hooks | PASS — no findings |
| Shell format | `shfmt --diff` over the same scripts | PASS — no diff |
| Workflow lint | `actionlint` | PASS — no findings |
| Workflow security | `zizmor --offline --min-severity=low .github/workflows` | PASS — no findings (13 suppressed) |
| Python dead code | `.venv/bin/vulture` | PASS — exit 0, no findings |
| Python dependencies | `.venv/bin/deptry src` | PASS — no dependency issues |
| Rust compile | `CARGO_BUILD_JOBS=1 cargo check --workspace` | PASS |
| Rust format | `cargo fmt --all --check` | FAIL — 1 file: `crates/neodesk-services/examples/capture_probe.rs` (14 diff hunks) |
| Rust lint | `cargo clippy --workspace --all-targets --locked -- -D warnings` | FAIL — 15 lints, all in `crates/neodesk-services/examples/capture_probe.rs` (see work list) |
| Secret scan | `gitleaks git --redact --no-banner .` | PASS — 745 commits scanned, no leaks |
| Dependency audit | `osv-scanner scan source --config osv-scanner.toml --lockfile uv.lock --lockfile Cargo.lock` | PASS — no issues (6 informational notices filtered per config) |
| Python SAST | `.venv/bin/bandit -q -c pyproject.toml -r src` | PASS — exit 0 |
| Tests (pytest, cargo test) | `just test-unit` (via `packaging/test-scope.sh`) | NOT RUN — the test scope's PID namespace is refused inside the agent sandbox (`unshare: mount /proc failed: Operation not permitted`); an unsandboxed run was not approved. The suite must be run on the host: `just test`, `just rust`. |
| Red drills | `just test-red` (via `packaging/test-scope.sh`) | NOT RUN — same namespace block. Host: `just test-red`. |
| Package build | `uv build` | NOT RUN here — the sdist build trips over the sandbox character devices listed above (`unsupported member type CharacterDevice`). Host: `just build`. |

## Work list for later phases

1. Phase 1 (format): `crates/neodesk-services/examples/capture_probe.rs` is the only unformatted
   file in the tree. The Python tree and all other Rust files are already formatted.
2. Phase 3 (lint): 15 clippy lints in the same example file — `u32`/`usize` to `i32` casts that may
   wrap or truncate, `expect()` on `Result` and `Option`, one unused `self` import, one struct with
   more than three `bool` fields, and one doc item missing backticks. Examples are held to the same
   pedantic standard as the rest of the workspace (`just rust` includes `--all-targets`).

Everything else measured is already at the strict standard, so Phases 2, 4, 5, 6 and 7 are expected
to be verification-only unless the host test run surfaces failures this environment cannot see.
