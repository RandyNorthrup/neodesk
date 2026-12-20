# OpenSSF Best Practices (Passing · Silver · Gold) & Scorecard Evidence Ledger

This checklist maps **NeoDesk OS** transparently against the [OpenSSF Best Practices Badge](https://www.bestpractices.dev/) criteria (Passing, Silver, Gold) and the [OpenSSF Scorecard](https://securityscorecards.dev/) automated checks.

## OpenSSF Scorecard (18 Automated Checks)

Published continuously via [`.github/workflows/scorecard.yml`](../.github/workflows/scorecard.yml) to GitHub Code Scanning SARIF and `securityscorecards.dev`:

| Scorecard Check | Status | Evidence |
| :--- | :---: | :--- |
| `Binary-Artifacts` | Pass | `0` compiled binary artifacts tracked in git (`packaging/compat/windows-shims/build.sh` compiles shims from source) |
| `Branch-Protection` | 8/10 | `main` branch ruleset (`deletion`, `non_fast_forward`, `required_approving_review_count=1`, `require_code_owner_review=true`, `require_last_push_approval=true`, `strict_required_status_checks` across 12 CI jobs) |
| `CI-Tests` | Pass | Full multi-shard [`.github/workflows/ci.yml`](../.github/workflows/ci.yml) (`checks`, `rust`, `tests`, `coverage`, `red`, `package`, `arm64-check`, `sanitizers`) |
| `CII-Best-Practices` | Passing (`100%`) | Live OpenSSF Best Practices Passing badge ([project #18433](https://www.bestpractices.dev/en/projects/18433)); Silver/Gold criteria documented below |
| `Code-Review` | Enforced | PR review workflow & [`CODEOWNERS`](../.github/CODEOWNERS) + PR/Issue templates documented in [`CONTRIBUTING.md`](../CONTRIBUTING.md) & [`GOVERNANCE.md`](../GOVERNANCE.md) |
| `Dangerous-Workflow` | Pass | Verified `0` findings by `zizmor --offline --min-severity=low` |
| `Dependency-Update-Tool` | Pass | [`.github/dependabot.yml`](../.github/dependabot.yml) covering `cargo`, `uv`, and `github-actions` (7-day cooldown) |
| `Fuzzing` | Pass | Dedicated [`fuzz/`](../fuzz/) libFuzzer targets + [`.github/workflows/fuzz.yml`](../.github/workflows/fuzz.yml) + deterministic mutation harness [`fuzz_parsers.rs`](../crates/neodesk-compat-core/tests/fuzz_parsers.rs) |
| `License` | Pass | Standard MIT [`LICENSE`](../LICENSE) |
| `Maintained` | Pass | Active development & regular releases |
| `Packaging` | Pass | Automated Arch Linux `.pkg.tar.zst` & source release pipeline ([`.github/workflows/release.yml`](../.github/workflows/release.yml)) |
| `Pinned-Dependencies` | Pass | 40-char commit SHAs on all GitHub Actions, `@sha256:` pinned containers, `Cargo.lock`, `uv.lock` |
| `SAST` | 10/10 | Explicit pinned [`.github/workflows/codeql.yml`](../.github/workflows/codeql.yml) (`actions`, `python`, `rust`, `c-cpp`, `javascript-typescript`, `security-extended`, `0` open alerts) + `semgrep` + `clippy -D warnings` + `zizmor` + `shellcheck` |
| `Security-Policy` | Pass | [`SECURITY.md`](../SECURITY.md) with active GitHub Private Vulnerability Reporting & 48h/7d/90d SLAs |
| `Signed-Releases` | Ready | Keyless Sigstore `cosign sign-blob --bundle *.sigstore.json` + SLSA v1.0 `actions/attest-build-provenance` + CycloneDX 1.6 `actions/attest` SBOM + `SHA256SUMS` in [`.github/workflows/release.yml`](../.github/workflows/release.yml) |
| `Token-Permissions` | Pass | Top-level `permissions: contents: read` (or `read-all`) with minimal job-scoped write tokens |
| `Vulnerabilities` | Pass | `osv-scanner`, `pip-audit --require-hashes`, and workspace `cargo-deny check` (`advisories ok`) |
| `Webhooks` / `Contributors` | Pass | Transparent governance & onboarding in [`CONTRIBUTING.md`](../CONTRIBUTING.md), [`CODE_OF_CONDUCT.md`](../CODE_OF_CONDUCT.md), [`GOVERNANCE.md`](../GOVERNANCE.md) |

---

## OpenSSF Best Practices Badge Criteria (Passing → Silver → Gold)

### Passing Level (100% Earned Live — [Project #18433](https://www.bestpractices.dev/en/projects/18433))
[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/18433/badge)](https://www.bestpractices.dev/en/projects/18433)
- **Basics & Change Control:** Public GitHub repo, clear description (`README.md`), MIT `LICENSE`, public issue tracker & PR workflow, SemVer versioning, human-readable `CHANGELOG.md`.
- **Reporting:** Bug reporting + private vulnerability reporting (`SECURITY.md` → GitHub Security Advisories) with `<= 48h` acknowledgment SLA.
- **Quality:** Automated reproducible build (`cargo build --locked`, `just`), comprehensive automated test suite (`1,150+` Rust tests + `330+` Python/UI tests + `361` red drills), strict compiler & linter warnings as errors (`-D warnings`).
- **Security:** Secure design principles, zero custom crypto, TLS 1.3 + CNSA 2.0 via system libraries, `0` known unpatched CVEs (`osv-scanner`, `cargo-deny`, `pip-audit`), `0` leaked credentials (`gitleaks`).
- **Analysis:** Static code analysis (`CodeQL`, `clippy`, `semgrep`, `mypy --strict`, `ruff`, `shellcheck`, `zizmor`) + dynamic analysis (`ASan` + `UBSan` in `just sanitizers` & CI).

### Silver Level (100% Technical & Governance Met)
- **Governance & Roles:** [`GOVERNANCE.md`](../GOVERNANCE.md), [`MAINTAINERS.md`](../MAINTAINERS.md), [`CODE_OF_CONDUCT.md`](../CODE_OF_CONDUCT.md), [`CONTRIBUTING.md`](../CONTRIBUTING.md).
- **DCO (`dco`):** Developer Certificate of Origin 1.1 (`Signed-off-by:`) mandated in [`CONTRIBUTING.md`](../CONTRIBUTING.md).
- **Test Policy (`test_policy_mandated_*`):** Automated functional tests for new features & regression tests for bug fixes mandated in [`CONTRIBUTING.md`](../CONTRIBUTING.md).
- **Assurance Case (`assurance_case`):** Formal threat model and trust-boundary assurance case in [`docs/security/assurance-case.md`](security/assurance-case.md).
- **Signed Releases (`signed_releases`):** SLSA v1.0 provenance + CycloneDX 1.6 SBOM attestations + `SHA256SUMS` in [`.github/workflows/release.yml`](../.github/workflows/release.yml).
- **Memory-Safe Implementation & Dynamic Assertions:** 25/29 Rust crates enforce `unsafe_code = "deny"`; C/FFI harnesses compiled & tested with `-fsanitize=address,undefined -D_FORTIFY_SOURCE=2 -fstack-protector-strong`.
- **Statement Coverage (`test_statement_coverage >= 80%`):** **`80.37%`** line coverage (`21,475 / 26,721` lines across `neodesk-core` `78.80%`, `neodesk-explorer-core` `84.25%`, `neodesk-compat-core` `78.26%`) enforced via `just coverage-rust` (`--fail-under-lines 78`) & recorded in [`reports/rust-coverage.json`](../reports/rust-coverage.json).
- **Accessibility & Internationalization:** High-contrast dark-glass WCAG-verified themes (`tests/conformance/theme_cases.json`), keyboard navigation, responsive On-Screen Keyboard (`neodesk-shell`), ICU4X Unicode collation (`neodesk-explorer-core`).

### Gold Level Status
| Gold Criterion | Status | Evidence / Remaining Action |
| :--- | :---: | :--- |
| `static_analysis_common_vulnerabilities` | Met | `CodeQL` + `semgrep` + `clippy -D warnings` + `zizmor` + `shellcheck` |
| `dynamic_analysis_unsafe` | Met | `ASan` + `UBSan` C sanitizer harness (`just sanitizers` + CI `sanitizers` job) + `cargo-fuzz` ASan targets |
| `fuzzing` | Met | [`fuzz/`](../fuzz/) 6 libFuzzer targets + [`.github/workflows/fuzz.yml`](../.github/workflows/fuzz.yml) + [`fuzz_parsers.rs`](../crates/neodesk-compat-core/tests/fuzz_parsers.rs) |
| `hardening` | Met | `-fstack-protector-strong`, `-D_FORTIFY_SOURCE=2`, PIE/RELRO Arch defaults, `unsafe_code = "deny"`, `bwrap+seccomp` sandbox |
| `crypto_used_network` / `crypto_tls12` | Met | HTTPS/TLS 1.3 + CNSA 2.0 ML-KEM across all update/catalog/cloud endpoints; `SHA-256`/`SHA-512` payload verification |
| `reproducible_builds` | Met | `SOURCE_DATE_EPOCH` pinned from git commit in [`.github/workflows/release.yml`](../.github/workflows/release.yml) + `--locked` `Cargo.lock` & `uv.lock` |
| `signed_commits` | Documented | GPG/SSH signed commit policy documented in [`CONTRIBUTING.md`](../CONTRIBUTING.md) |
| `test_statement_coverage` (`>= 90%` Gold / `>= 80%` Silver) | **Silver Met (`80.37%`)** | `21,475 / 26,721` lines (`80.37%`) across core pure-Rust logic crates (`just coverage-rust`, `--fail-under-lines 78`, [`reports/rust-coverage.json`](../reports/rust-coverage.json)) |
| `bus_factor` (`>= 2` independent maintainers) | Org Action | Maintainer onboarding & succession policy ready in [`GOVERNANCE.md`](../GOVERNANCE.md) & [`MAINTAINERS.md`](../MAINTAINERS.md); requires onboarding a second independent human maintainer |
| `two_person_review` (non-author review >= 50% PRs) | Org Action | Policy defined in [`GOVERNANCE.md`](../GOVERNANCE.md); activates automatically once a second independent maintainer joins |
