# NeoDesk — project rules

Canonical rules for anyone (human or agent) changing this repository. Tool-specific files (`CLAUDE.md`, editor
rule files) point here; do not copy these rules into them.

Revision: 1 (2026-11-19, initial). Amendments record old/new revision, reason, authority and affected work here.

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
