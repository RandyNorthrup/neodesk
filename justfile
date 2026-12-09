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

# Build a bootable UEFI + Legacy BIOS NeoDesk OS ISO (requires root & built [neodesk] repo).
iso:
    sudo packaging/iso/build-iso.sh

# Run the OS-wide performance benchmark suite against release binaries and enforce budgets.
bench-os: _tmpdir
    {{scope}} {{venv}}/python benchmarks/bench_os.py --write-report --check

# Create the development environment (system site packages give access to the distribution's PyGObject/GTK).
setup:
    test -d .venv || uv venv --system-site-packages .venv
    {{sync}}
    {{venv}}/pre-commit install

format:
    {{venv}}/ruff format src tests benchmarks packaging vulture_allowlist.py

format-check:
    {{venv}}/ruff format --check src tests benchmarks packaging vulture_allowlist.py

lint:
    {{venv}}/ruff check src tests benchmarks packaging vulture_allowlist.py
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

# All tests with branch coverage; fails below the floor in pyproject.toml, and on any skipped test.
test: _tmpdir
    {{scope}} {{venv}}/pytest --forbid-skips --cov --cov-report=term-missing --cov-fail-under=$({{venv}}/python -c "import tomllib;print(tomllib.load(open('pyproject.toml','rb'))['tool']['coverage']['report']['fail_under'])")

# One of CI's parallel test jobs, `just test-shard 2/6` (tests/shards.py): `test` split by whole files. A shard's
# coverage is only part of the suite's, so its floor is not judged here (0) but by `coverage-report` over every shard's
# data, left in coverage-data/. Extra pytest args (e.g. `-m "not gpu"` on GPU-less CI runners) can follow the shard.
[positional-arguments]
test-shard shard *extra: _tmpdir
    {{scope}} {{venv}}/pytest --shard "$1" --forbid-skips --cov --cov-report= --cov-fail-under=0 "${@:2}"
    mkdir -p coverage-data
    mv .coverage "coverage-data/shard-$(tr / - <<< "$1")"

# The coverage of every shard's data in coverage-data/ together; fails below the floor in pyproject.toml.
coverage-report:
    {{venv}}/coverage combine coverage-data/*
    {{venv}}/coverage report

# Mutation testing on the unit-tested modules; any surviving mutant fails.
mutation: _tmpdir
    rm -rf mutants
    {{scope}} {{venv}}/mutmut run
    {{venv}}/python tests/red/check_mutants.py

deadcode:
    {{venv}}/vulture
    {{venv}}/deptry src

security-audit: _tmpdir
    {{venv}}/bandit -q -c pyproject.toml -r src
    uv export --locked --format requirements-txt --no-emit-project -q -o .audit-requirements.txt
    {{venv}}/pip-audit -r .audit-requirements.txt --require-hashes --disable-pip --progress-spinner off; status=$?; rm -f .audit-requirements.txt; exit $status
    # Semgrep runs from its own isolated, pinned tool environment: its bundled telemetry/MCP dependencies are not
    # part of NeoDesk's lock (PLAN.md, Resolved technical decisions).
    uvx --from semgrep==1.185.0 semgrep scan --error --quiet --metrics=off --config semgrep/rules.yml src
    gitleaks git --redact --no-banner .
    osv-scanner scan source --config osv-scanner.toml --lockfile uv.lock --lockfile Cargo.lock

build:
    uv build --out-dir dist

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

# File Explorer's licences and sources (crates/neodesk-explorer/deny.toml; needs cargo-deny installed).
deny-explorer:
    cargo deny --manifest-path crates/neodesk-explorer/Cargo.toml check

# File Explorer's mutation testing (.cargo/mutants.toml; needs cargo-mutants installed), one job at a time.
mutants-explorer:
    {{scope}} cargo mutants --jobs 1

quality: format-check lint typecheck rust test deadcode security-audit build

# The gates that run no test (CI's "checks" job; `quality` runs them too).
static: format-check lint typecheck deadcode security-audit build

quality-ci: quality test-red mutation package
