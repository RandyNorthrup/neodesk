# NeoDesk quality gates. `just quality` runs every gate and fails on the first finding.
# Recipes use hyphens (just does not allow ':' in names): format-check = format:check, test-unit = test:unit, …

set shell := ["bash", "-euo", "pipefail", "-c"]

venv := ".venv/bin"
# Every test command runs in one private test session, in a PID namespace of its own (packaging/test-scope.sh): no test
# reaches the owner's home, runtime folder, buses or display, and nothing a test starts outlives the run.
scope := "packaging/test-scope.sh"
# PyGObject, pycairo and dbus-python come from the distribution (as at runtime), not from PyPI builds pulled in by
# pygobject-stubs and python-dbusmock.
sync := "uv sync --locked --no-install-package pygobject --no-install-package pycairo --no-install-package dbus-python"
export PYGOBJECT_STUB_CONFIG := "Gtk4,Gdk4"
# Test trees (one benchmark builds 200 000 files) go to disk, not a size-limited /tmp.
export TMPDIR := env_var_or_default("NEODESK_TEST_TMP", env_var("HOME") + "/.cache/neodesk-tests")

# One-command turnkey install of the complete NeoDesk desktop system from this checkout.
install:
    ./install.sh --from-source

# Build the signed [neodesk] Pacman repository (neodesk + win11-icon-theme-neodesk).
repo:
    packaging/repo/build-repo.sh

# Build the full offline bootable UEFI + Legacy BIOS NeoDesk OS ISO (requires root & built [neodesk] repo).
iso:
    sudo packaging/iso/build-iso.sh

# Build the <2.0 GiB Direct Online Live ISO (requires root & built [neodesk] repo).
iso-online:
    sudo NEODESK_ISO_FLAVOR=online packaging/iso/build-iso.sh

# Run the OS-wide performance benchmark suite against release binaries and enforce budgets.
bench-os: _tmpdir
    {{scope}} {{venv}}/python benchmarks/bench_os.py --write-report --check

# Create the development environment (system site packages give access to the distribution's PyGObject/GTK).
setup:
    test -d .venv || uv venv --system-site-packages .venv
    {{sync}}
    {{venv}}/pre-commit install

format:
    {{venv}}/ruff format tests benchmarks packaging

format-check:
    {{venv}}/ruff format --check tests benchmarks packaging

lint:
    {{venv}}/ruff check tests benchmarks packaging
    shellcheck --shell=bash --exclude=SC2034,SC2154 packaging/arch/PKGBUILD
    shellcheck --shell=bash packaging/arch/neodesk.install
    shellcheck install.sh packaging/*.sh packaging/arch/*.sh packaging/iso/*.sh packaging/repo/*.sh packaging/win11-icons/*.sh
    shfmt --diff install.sh packaging/*.sh packaging/arch/*.sh packaging/arch/neodesk.install packaging/iso/*.sh packaging/repo/*.sh packaging/win11-icons/*.sh
    actionlint
    zizmor --offline --min-severity=low .github/workflows

typecheck:
    {{venv}}/mypy

_tmpdir:
    mkdir -p "$TMPDIR"

test-unit: _tmpdir
    {{scope}} {{venv}}/pytest tests/unit

test-integration: _tmpdir
    {{scope}} {{venv}}/pytest tests/integration

test-ui: _tmpdir
    {{scope}} {{venv}}/pytest tests/ui

# All tests; fails on any skipped test.
test: _tmpdir
    {{scope}} {{venv}}/pytest --forbid-skips

# One of CI's parallel test jobs, `just test-shard 2/6` (tests/shards.py): `test` split by whole files.
# Extra pytest args (e.g. `-m "not gpu"` on GPU-less CI runners) can follow the shard.
[positional-arguments]
test-shard shard *extra: _tmpdir
    {{scope}} {{venv}}/pytest --shard "$1" --forbid-skips "${@:2}"

deadcode:
    {{venv}}/vulture

security-audit: _tmpdir
    uv export --locked --format requirements-txt --no-emit-project -q -o .audit-requirements.txt
    {{venv}}/pip-audit -r .audit-requirements.txt --require-hashes --disable-pip --progress-spinner off; status=$?; rm -f .audit-requirements.txt; exit $status
    # Semgrep runs from its own isolated, pinned tool environment: its bundled telemetry/MCP dependencies are not
    # part of NeoDesk's lock (PLAN.md, Resolved technical decisions).
    uvx --from semgrep==1.185.0 semgrep scan --error --quiet --metrics=off --config semgrep/rules.yml tests benchmarks packaging
    gitleaks git --redact --no-banner .
    osv-scanner scan source --config osv-scanner.toml --lockfile uv.lock --lockfile Cargo.lock

# Build and install-check the Arch package in a clean container (namcap must report no errors).
package:
    packaging/arch/check-in-container.sh

# CI's container jobs on the current commit, each run in CI's own container by its own steps: all of them, or one
# (`just ci-local tests shard=2`, optionally stopping after a step: `just ci-local rust -- "Prepare the container"`).
[positional-arguments]
ci-local *args:
    packaging/ci-in-container.sh "$@"

# Red drills: every gate and the maintained behaviour drills must fail on an injected defect, then pass again.
test-red: _tmpdir
    {{scope}} {{venv}}/python tests/red/drills.py

# One of CI's parallel red-drill jobs, `just test-red-shard 3/24`: the drills balanced by their last recorded times.
[positional-arguments]
test-red-shard shard *extra: _tmpdir
    {{scope}} {{venv}}/python tests/red/drills.py --shard "$1" "${@:2}"

# The native code: formatted, clippy (pedantic, warnings as errors) and its tests.
rust: _tmpdir
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    {{scope}} cargo test --workspace --locked

# Workspace-wide Rust supply-chain audit (advisories, bans, licenses, sources; needs cargo-deny).
deny:
    cargo deny check

# File Explorer's licences and sources (crates/neodesk-explorer/deny.toml; needs cargo-deny installed).
deny-explorer:
    cargo deny --manifest-path crates/neodesk-explorer/Cargo.toml check

# Adversarial parser mutation fuzzing with debug assertions enabled (`neodesk-compat-core`).
fuzz-smoke: _tmpdir
    CARGO_BUILD_JOBS=1 {{scope}} cargo test --locked -p neodesk-compat-core --test fuzz_parsers -- --nocapture

# Dynamic analysis: C AddressSanitizer + UndefinedBehaviorSanitizer + fortified bounds checks & PAM FFI tests.
sanitizers: _tmpdir
    #!/usr/bin/env bash
    set -euo pipefail
    bin="$TMPDIR/test_sanitizers_asan"
    clang -O2 -g -fsanitize=address,undefined -fno-omit-frame-pointer \
        -fstack-protector-strong -D_FORTIFY_SOURCE=2 -Wall -Wextra -Werror \
        packaging/compat/test_sanitizers.c -o "$bin"
    "$bin"
    rm -f "$bin"
    CARGO_BUILD_JOBS=1 {{scope}} cargo test --locked -p neodesk-pam

# File Explorer's mutation testing (.cargo/mutants.toml; needs cargo-mutants installed), one job at a time.
mutants-explorer:
    {{scope}} cargo mutants --jobs 1

# Native Rust line coverage across the core logic crates (enforces >=90% floor for OpenSSF Gold, writes reports/rust-coverage.json).
coverage-rust: _tmpdir
    #!/usr/bin/env bash
    set -euo pipefail
    mkdir -p reports
    if [ -z "${LLVM_COV:-}" ] && llvm_cov="$(command -v llvm-cov 2>/dev/null)"; then
        export LLVM_COV="$llvm_cov"
    fi
    if [ -z "${LLVM_PROFDATA:-}" ] && llvm_profdata="$(command -v llvm-profdata 2>/dev/null)"; then
        export LLVM_PROFDATA="$llvm_profdata"
    fi
    # Build sandbox_probe in the standard target dir so target/llvm-cov-target stays 100% instrumented.
    CARGO_BUILD_JOBS=1 cargo build --locked -p neodesk-explorer-core --example sandbox_probe
    CARGO_BUILD_JOBS=1 cargo llvm-cov clean --workspace
    mkdir -p target/llvm-cov-target/debug/examples
    cp target/debug/examples/sandbox_probe target/llvm-cov-target/debug/examples/sandbox_probe
    rc=0
    CARGO_BUILD_JOBS=1 {{scope}} cargo llvm-cov --no-clean --locked --fail-under-lines 90 -p neodesk-core -p neodesk-explorer-core -p neodesk-compat-core --summary-only --json --output-path reports/rust-coverage.json || rc=$?
    python3 -c 'import json; d=json.load(open("reports/rust-coverage.json"))["data"][0]["totals"]["lines"]; print("Rust core line coverage: %.2f%% (%d/%d)" % (d["percent"], d["covered"], d["count"]))'
    exit "$rc"

quality: format-check lint typecheck rust test deadcode security-audit

# The gates that run no test (CI's "checks" job; `quality` runs them too).
static: format-check lint typecheck deadcode security-audit

quality-ci: quality test-red package
