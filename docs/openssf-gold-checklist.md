# OpenSSF Best Practices (Passing · Silver · Gold) & Scorecard Evidence Ledger

This checklist maps **NeoDesk OS** transparently against the [OpenSSF Best Practices Badge](https://www.bestpractices.dev/) criteria (Passing, Silver, Gold) and the [OpenSSF Scorecard](https://securityscorecards.dev/) automated checks.

## OpenSSF Scorecard (18 Automated Checks)

Published continuously via [`.github/workflows/scorecard.yml`](../.github/workflows/scorecard.yml) to GitHub Code Scanning SARIF and `securityscorecards.dev`:

| Scorecard Check | Status | Evidence |
| :--- | :---: | :--- |
| `Binary-Artifacts` | Pass | `0` compiled binary artifacts tracked in git (`packaging/compat/windows-shims/build.sh` compiles shims from source) |
| `Branch-Protection` | 8/10 | `main` branch ruleset (`deletion`, `non_fast_forward`, `required_approving_review_count=1`, `require_code_owner_review=true`, `require_last_push_approval=true`, `strict_required_status_checks` across 12 CI jobs) |
| `CI-Tests` | Pass | Full multi-shard [`.github/workflows/ci.yml`](../.github/workflows/ci.yml) (`checks`, `rust`, `tests`, `coverage`, `red`, `package`, `arm64-check`, `sanitizers`) |
| `CII-Best-Practices` | **Silver (`100%`) · Gold `87%` (`287%` tiered)** | Live OpenSSF Best Practices **Silver** badge ([project #18433](https://www.bestpractices.dev/en/projects/18433): Passing `100%`, Silver `100%`, Gold `87%` — 20/23 Gold criteria satisfied) |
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
| `Signed-Releases` | Pass | Mandatory Ed25519 PGP + NIST FIPS 204 ML-DSA-87 `[neodesk]` repo signing (`neodesk-keyring`, `SigLevel = Required DatabaseRequired`, isolated CI signing job, fail-closed R2 immutability) + keyless Sigstore `cosign sign-blob --bundle *.sigstore.json` + SLSA v1.0 `actions/attest-build-provenance` + CycloneDX 1.6 `actions/attest` SBOM + `SHA256SUMS` in [`.github/workflows/release.yml`](../.github/workflows/release.yml) |
| `Token-Permissions` | Pass | Top-level `permissions: contents: read` (or `read-all`) with minimal job-scoped write tokens |
| `Vulnerabilities` | Pass | `osv-scanner`, `pip-audit --require-hashes`, and workspace `cargo-deny check` (`advisories ok`) |
| `Webhooks` / `Contributors` | Pass | Transparent governance & onboarding in [`CONTRIBUTING.md`](../CONTRIBUTING.md), [`CODE_OF_CONDUCT.md`](../CODE_OF_CONDUCT.md), [`GOVERNANCE.md`](../GOVERNANCE.md) |

---

## OpenSSF Best Practices Badge Criteria (Passing → Silver → Gold)

### Passing & Silver Levels (100% Passing + 100% Silver Earned Live — [Project #18433](https://www.bestpractices.dev/en/projects/18433))
[![OpenSSF Best Practices](https://www.bestpractices.dev/projects/18433/badge)](https://www.bestpractices.dev/en/projects/18433)
- **Live Status (`bestpractices.dev/projects/18433.json`):** **`badge_level: "silver"`** · Passing **`100%`** · Silver **`100%`** · Gold **`87%`** (`287%` tiered).
- **Basics, Governance & Continuity:** Public GitHub repo, MIT `LICENSE`, public issue tracker & PR workflow, SemVer versioning, human-readable `CHANGELOG.md`, [`GOVERNANCE.md`](../GOVERNANCE.md) (including designated emergency continuity custodian), [`MAINTAINERS.md`](../MAINTAINERS.md), [`CODE_OF_CONDUCT.md`](../CODE_OF_CONDUCT.md), [`CONTRIBUTING.md`](../CONTRIBUTING.md) (DCO 1.1 `Signed-off-by:` + test policy + code review standards), and 12–18 month [`ROADMAP.md`](../ROADMAP.md) (planned milestones & explicit non-goals).
- **Reporting & Security:** Private vulnerability reporting (`SECURITY.md` → GitHub Security Advisories, `<= 48h` ack / `7d` triage / `30–90d` disclosure SLAs, explicit user security expectations), formal 7-boundary threat model & 2026 security review record ([`docs/security/assurance-case.md`](security/assurance-case.md)), zero custom crypto, TLS 1.3 + CNSA 2.0 via system libraries, `0` known unpatched CVEs (`osv-scanner`, `cargo-deny`, `pip-audit`), `0` leaked credentials (`gitleaks`), and keyless Sigstore `cosign` + SLSA v1.0 provenance + CycloneDX 1.6 SBOMs (`.github/workflows/release.yml`).
- **Quality & Coverage:** Reproducible builds (`cargo build --frozen`, `SOURCE_DATE_EPOCH`, `--remap-path-prefix`, `-ffile-prefix-map`), comprehensive automated test suite (`1,500+` Rust tests + `330+` Python/UI tests + `362` red drills), strict compiler & linter warnings as errors (`-D warnings`), **`90.66%`** core Rust line coverage (`28,586 / 31,532` lines in [`reports/rust-coverage.json`](../reports/rust-coverage.json), enforced at `--fail-under-lines 90`), high-contrast WCAG-verified themes + 5-layout Wayland OSK accessibility + 6 localized UI string bundles, and ICU4X Unicode collation.
- **Analysis:** Static code analysis (`CodeQL`, `clippy`, `semgrep`, `mypy --strict`, `ruff`, `shellcheck`, `zizmor`) + dynamic analysis (`ASan` + `UBSan` + `-D_FORTIFY_SOURCE=2 -fstack-protector-strong` in `just sanitizers` & CI, plus 6 `libFuzzer` targets).

### Gold Level Status (`87%` Live — `20 / 23` Criteria Satisfied)
| Gold Criterion | Status | Evidence / Remaining Action |
| :--- | :---: | :--- |
| `achieve_silver` | **Met** | Live OpenSSF Best Practices Silver badge (`100%`) earned on [project #18433](https://www.bestpractices.dev/en/projects/18433) |
| `copyright_per_file` | **Met** | Per-file copyright statement across all `828 / 828` tracked source files (preserving all third-party notices) |
| `license_per_file` | **Met** | Explicit `SPDX-License-Identifier` header across all `828 / 828` tracked source files |
| `repo_distributed` | **Met** | Distributed Git repository on GitHub |
| `small_tasks` | **Met** | Curated [`good first issue`](https://github.com/RandyNorthrup/neodesk/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22) starter tasks (`#94`–`#96` open after closing `#91`–`#93`) linked from [`CONTRIBUTING.md`](../CONTRIBUTING.md) |
| `require_2FA` | **Met** | GitHub enforces 2FA for all maintainers |
| `code_review_standards` | **Met** | Documented workflow, mandatory review checklist & acceptance rules in [`CONTRIBUTING.md`](../CONTRIBUTING.md#pull-request--code-review-standards) |
| `build_reproducible` | **Met** | `SOURCE_DATE_EPOCH`, `CARGO_INCREMENTAL=0`, `--remap-path-prefix`, `-ffile-prefix-map`, `-Wl,--build-id=none` in [`packaging/arch/PKGBUILD`](../packaging/arch/PKGBUILD) & [`.github/workflows/release.yml`](../.github/workflows/release.yml) (verified bit-for-bit identical SHA-256 across distinct build directories) |
| `test_invocation` | **Met** | Standard invocations (`cargo test --workspace --locked`, `pytest`, `just quality`) documented in [`CONTRIBUTING.md`](../CONTRIBUTING.md) |
| `test_continuous_integration` | **Met** | Multi-shard GitHub Actions CI ([`.github/workflows/ci.yml`](../.github/workflows/ci.yml)) on every push & PR |
| `test_branch_coverage80` | **N/A** | Stable `rustc` lacks stable branch-coverage instrumentation (`-Z coverage-options=branch` is nightly-only); core crates achieve `90.33%` LLVM region coverage (`56,261 / 62,281`) in [`reports/rust-coverage.json`](../reports/rust-coverage.json) |
| `crypto_used_network` / `crypto_tls12` | **Met** | HTTPS/TLS 1.3 + CNSA 2.0 ML-KEM across all update/catalog/cloud endpoints; insecure HTTP disabled by default |
| `hardened_site` | **Met** | GitHub HTTPS security headers (HSTS, CSP, X-Content-Type-Options, X-Frame-Options) verified |
| `security_review` | **Met** | December 2026 7-boundary security review recorded in [`docs/security/assurance-case.md`](security/assurance-case.md#4-2026-security-review-record) |
| `hardening` | **Met** | `unsafe_code = "deny"` (25/29 crates), `-fstack-protector-strong`, `-D_FORTIFY_SOURCE=2`, PIE/RELRO, `bwrap+seccomp` sandbox, `0600` sockets |
| `dynamic_analysis` / `dynamic_analysis_enable_assertions` | **Met** | `ASan` + `UBSan` (`just sanitizers` & CI), 6 `libFuzzer` targets ([`fuzz/`](../fuzz/)), Rust debug/overflow assertions checked during CI & fuzzing |
| `test_statement_coverage90` | **Met (`90.66%`)** | **`28,586 / 31,532` lines (`90.66%`)** across `neodesk-core`, `neodesk-explorer-core`, and `neodesk-compat-core` in [`reports/rust-coverage.json`](../reports/rust-coverage.json), enforced by `--fail-under-lines 90` in `just coverage-rust` |
| `bus_factor` (`>= 2` independent maintainers) | Unmet (Org Action) | Onboarding & emergency continuity policy ready in [`GOVERNANCE.md`](../GOVERNANCE.md) & [`MAINTAINERS.md`](../MAINTAINERS.md); requires onboarding a second independent human maintainer |
| `contributors_unassociated` (`>= 2`) | Unmet (Org Action) | Open contributor onboarding & starter issues ready; requires a second unassociated significant human contributor |
| `two_person_review` (`>= 50%` non-author PRs) | Unmet (Org Action) | Policy defined in [`GOVERNANCE.md`](../GOVERNANCE.md); activates automatically once a second independent maintainer joins |
| `secure_2FA` (`SHOULD`) | Unmet (`SHOULD`) | Cryptographic-only (WebAuthn/passkey/TOTP, non-SMS) enforcement planned alongside organization multi-maintainer onboarding |
