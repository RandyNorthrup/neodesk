# NeoDesk Project Governance

This document describes how NeoDesk OS is governed, how technical decisions are made, how contributors become maintainers, and how continuity (bus factor) is protected.

## Project Roles

### Contributors
Anyone who submits issues, bug reports, documentation improvements, translations, security reports, or pull requests under the project's MIT license and [DCO 1.1](CONTRIBUTING.md#developer-certificate-of-origin-dco--signed-commits).

### Reviewers
Trusted contributors with demonstrated expertise in one or more workspace crates (e.g., `neodesk-comp`, `neodesk-explorer`, `neodesk-compat`, `neodesk-shell`, `neodesk-pam`) who triage issues and perform technical & security code reviews on pull requests.

### Maintainers
Maintainers hold write access to the repository, review and merge pull requests, manage releases, and respond to private security advisories. Current maintainers are listed in [MAINTAINERS.md](MAINTAINERS.md).

## Decision-Making Process

- **Day-to-day changes** (bug fixes, tests, documentation, incremental features) proceed via pull request review and passing CI gates.
- **Architectural, security-boundary, or breaking changes** require an issue or RFC describing motivation, threat-model impact, migration path, and test strategy, with lazy consensus among maintainers (minimum 72 hours for non-urgent breaking changes).
- **Security fixes** are coordinated privately via [GitHub Security Advisories](SECURITY.md) before public release.

## Code Review & Branch Protection Policy

- The `main` branch enforces status checks across all CI pipelines (`checks`, `rust`, `tests`, `coverage`, `red`, `package`, `arm64-check`, `sanitizers`, `CodeQL`, `OpenSSF Scorecard`).
- Every external pull request requires at least one maintainer review before merge.
- Once two or more independent active maintainers are onboarded, two-person review (non-author approval) is enforced on all non-emergency PRs into `main` to satisfy OpenSSF Best Practices Gold `two_person_review`.

## Maintainer Onboarding & Bus Factor Policy

To maximize long-term sustainability and ensure uninterrupted project continuity (`bus_factor`):
1. **Designated Emergency Continuity Custodian:** The lead maintainer maintains an off-host emergency continuity plan with a designated trusted backup custodian who holds recovery credentials to the project's GitHub repository, release infrastructure, and update servers so security response, administration, and releases can continue seamlessly if the lead maintainer becomes unavailable.
2. **Co-Maintainer Onboarding (`bus_factor >= 2`):** Any contributor with sustained, high-quality contributions (multiple merged PRs, constructive reviews, and adherence to [SECURITY.md](SECURITY.md) & [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md)) may be nominated by an existing maintainer.
3. Maintainer onboarding grants repository triage/write access, security advisory triage access, and release-signing documentation so no single individual is a single point of failure.
4. Inactive maintainers (no activity for 12+ months) may be moved to emeritus status cleanly while retaining recognition.

## Release & Versioning Policy

- NeoDesk follows [Semantic Versioning 2.0.0](https://semver.org/).
- Every release updates `Cargo.toml` workspace version, `CHANGELOG.md`, signed SLSA v1.0 provenance, CycloneDX 1.6 SBOM, and `SHA256SUMS` via [`.github/workflows/release.yml`](.github/workflows/release.yml).
- Breaking configuration or CLI changes are documented in `CHANGELOG.md` and supported with automatic migration wherever feasible.
