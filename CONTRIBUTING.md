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

## Pull Request & Code Review Process

1. Fork the repository and create a focused feature or bugfix branch from `main`.
2. Keep commits logical, atomic, and free of secrets (`gitleaks protect --staged --no-banner`) or personal data.
3. Update relevant documentation (`README.md`, `docs/`, `docs/wiki/`, `CHANGELOG.md`) whenever behavior, configuration, or CLI surfaces change.
4. Open a pull request against `main`. All CI checks (`checks`, `rust`, `tests`, `coverage`, `red`, `package`, `arm64-check`, `sanitizers`, `CodeQL`, `OpenSSF Scorecard`) must pass green.
5. Maintainers review every pull request for correctness, security boundaries, and test coverage before merging (see [GOVERNANCE.md](GOVERNANCE.md)).

## Reporting Security Issues

Never open a public issue or PR for security vulnerabilities. Follow [SECURITY.md](SECURITY.md) to submit a private GitHub Security Advisory.
