# Contributing to NeoDesk

Thank you for contributing to **NeoDesk OS**! NeoDesk is a 100% pure native Rust + GTK 4 Wayland desktop environment and standalone Arch-based operating system.

## Code of Conduct

All contributors and maintainers agree to abide by our [Code of Conduct](CODE_OF_CONDUCT.md).

## Getting Started

```bash
git clone https://github.com/RandyNorthrup/neodesk.git
cd neodesk
just setup
```

### Resource-Aware Local Development

To avoid exhausting RAM on compact laptops (`<= 8 GiB`), build and test with `CARGO_BUILD_JOBS=1` and run tests inside `packaging/test-scope.sh` (handled automatically by `just` recipes) so spawned daemons never leak into your live desktop session.

## Quality & Testing Requirements

Every contribution MUST satisfy the following standards before merge:

1. **Tests for All New Features & Bug Fixes:**
   - Every new user-facing feature must include automated unit and/or integration tests verifying its behavior.
   - Every bug fix must include a regression test that fails without the fix and passes with it.
2. **Pure Safe Rust & Zero Warnings:**
   - All application and core crates enforce `unsafe_code = "deny"` and pedantic Clippy `-D warnings`.
   - Never construct shell commands from untrusted user input; privileged OS mutations belong exclusively in `neodesk-helper` with strict argument validation.
3. **Run Local Gates Before Opening a PR:**
   ```bash
   just format-check
   just lint
   just typecheck
   just rust
   just coverage-rust
   just sanitizers
   just fuzz-smoke
   just security-audit
   ```

## Developer Certificate of Origin (DCO) & Signed Commits

All commits must certify the [Developer Certificate of Origin (DCO 1.1)](https://developercertificate.org/) by including a `Signed-off-by` trailer:

```bash
git commit -s -m "feat(shell): describe your change"
```

Contributors are strongly encouraged to cryptographically sign commits and tags with GPG or SSH (`git config commit.gpgsign true`).

## Finding Small Starter Tasks

New and casual contributors can browse self-contained starter issues labeled [`good first issue`](https://github.com/RandyNorthrup/neodesk/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22) in the GitHub issue tracker. Each starter issue describes the exact crate/file scope, expected behavior, and verification command so you can contribute without deep compositor knowledge.

## Pull Request & Code Review Standards

### How Code Review Is Conducted

1. Fork the repository and create a focused feature or bugfix branch from `main`.
2. Keep commits logical, atomic, signed off with DCO 1.1 (`git commit -s`), and free of secrets (`gitleaks protect --staged --no-banner`) or personal data.
3. Update relevant documentation (`README.md`, `ROADMAP.md`, `docs/`, `docs/wiki/`, `CHANGELOG.md`) whenever behavior, configuration, or CLI surfaces change.
4. Open a pull request against `main` using the repository PR template. All automated CI checks (`checks`, `rust`, `tests`, `coverage`, `red`, `package`, `arm64-check`, `sanitizers`, `CodeQL`, `OpenSSF Scorecard`) must pass green before review sign-off.
5. A maintainer reviews the diff line by line on GitHub, leaves actionable comments or change requests, and re-reviews after updates.

### Mandatory Review Checklist (What Must Be Checked)

Every pull request must satisfy all of the following before approval and merge:

- **Correctness & Scope:** Changes solve the stated problem cleanly without dead code, stub placeholders, regressions, or unrelated churn.
- **Security & Trust Boundaries:** Zero new `unsafe` outside isolated FFI crates (`unsafe_code = "deny"`), strict input allowlisting on IPC/parsers/Polkit `neodesk-helper`, zero shell construction from untrusted input, plain-text rendering of untrusted strings, and `0600` permissions on runtime sockets/ledgers.
- **Tests & Coverage:** New features include automated functional tests; bug fixes include regression tests; workspace coverage (`just coverage-rust`) and fault-injection red drills (`just test-red`) remain green.
- **Style, Warnings & Licensing:** `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `ruff`, `mypy --strict`, `shellcheck`, and per-file `SPDX-License-Identifier` / copyright headers are clean.
- **Legal & Documentation:** Every commit carries a valid `Signed-off-by:` DCO 1.1 trailer, third-party notices are preserved, and user-facing docs/changelog accurately reflect the change.

### Acceptance & Merge Criteria

- All required GitHub status checks pass with zero warnings or security alerts.
- All review comments are resolved and at least one maintainer approves the final commit (`CODEOWNERS` / branch protection ruleset; see [GOVERNANCE.md](GOVERNANCE.md)).

## Reporting Security Issues

Never open a public issue or PR for security vulnerabilities. Follow [SECURITY.md](SECURITY.md) to submit a private GitHub Security Advisory.
