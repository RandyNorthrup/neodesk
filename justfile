# NeoDesk quality gates. `just quality` runs every gate and fails on the first finding.
# Recipes use hyphens (just does not allow ':' in names): format-check = format:check, test-unit = test:unit, …

set shell := ["bash", "-euo", "pipefail", "-c"]

venv := ".venv/bin"
# PyGObject, pycairo and dbus-python come from the distribution (as at runtime), not from PyPI builds pulled in by
# pygobject-stubs and python-dbusmock.
sync := "uv sync --locked --no-install-package pygobject --no-install-package pycairo --no-install-package dbus-python"
export PYGOBJECT_STUB_CONFIG := "Gtk4,Gdk4"
# Test trees (one benchmark builds 200 000 files) go to disk, not a size-limited /tmp.
export TMPDIR := env_var_or_default("NEODESK_TEST_TMP", env_var("HOME") + "/.cache/neodesk-tests")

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
    shellcheck packaging/*.sh packaging/arch/*.sh
    shfmt --diff packaging/*.sh packaging/arch/*.sh
    actionlint
    zizmor --offline --min-severity=low .github/workflows

typecheck:
    {{venv}}/mypy

_tmpdir:
    mkdir -p "$TMPDIR"

test-unit: _tmpdir
    {{venv}}/pytest tests/unit

test-integration: _tmpdir
    {{venv}}/pytest tests/integration

test-ui: _tmpdir
    {{venv}}/pytest tests/ui

# All tests with branch coverage; fails below the floor in pyproject.toml.
test: _tmpdir
    {{venv}}/pytest --cov --cov-report=term-missing --cov-fail-under=$({{venv}}/python -c "import tomllib;print(tomllib.load(open('pyproject.toml','rb'))['tool']['coverage']['report']['fail_under'])")

# Mutation testing on the unit-tested modules; any surviving mutant fails.
mutation: _tmpdir
    rm -rf mutants
    {{venv}}/mutmut run
    {{venv}}/python tests/red/check_mutants.py

deadcode:
    {{venv}}/vulture
    {{venv}}/deptry src

security-audit:
    {{venv}}/bandit -q -c pyproject.toml -r src
    uv export --locked --format requirements-txt --no-emit-project -q -o .audit-requirements.txt
    {{venv}}/pip-audit -r .audit-requirements.txt --require-hashes --disable-pip --progress-spinner off; status=$?; rm -f .audit-requirements.txt; exit $status
    # Semgrep runs from its own isolated, pinned tool environment: its bundled telemetry/MCP dependencies are not
    # part of NeoDesk's lock (PLAN.md, Resolved technical decisions).
    uvx --from semgrep==1.185.0 semgrep scan --error --quiet --metrics=off --config semgrep/rules.yml src
    gitleaks git --redact --no-banner .
    osv-scanner scan source --lockfile uv.lock

build:
    uv build --out-dir dist

# Build and install-check the Arch package in a clean container (namcap must report no errors).
package:
    packaging/arch/check-in-container.sh

# CI's quality job on the current commit, run in CI's own container by its own steps (optionally stopping after the
# step named, e.g. just ci-local "Quality gates").
ci-local stop="":
    packaging/ci-in-container.sh {{ quote(stop) }}

# Red drills: every gate and the maintained behaviour drills must fail on an injected defect, then pass again.
test-red: _tmpdir
    {{venv}}/python tests/red/drills.py

# The native code: formatted, clippy (pedantic, warnings as errors) and its tests.
rust:
    cargo fmt --all --check
    cargo clippy --workspace --all-targets --locked -- -D warnings
    cargo test --workspace --locked

quality: format-check lint typecheck rust test deadcode security-audit build

quality-ci: quality test-red mutation package
