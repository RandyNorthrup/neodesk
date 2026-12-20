## Summary

- What changed and why?

## Verification

- [ ] Added or updated automated functional tests for new features (or regression tests for bug fixes) per [`CONTRIBUTING.md`](../CONTRIBUTING.md)
- [ ] `cargo fmt --all --check` and `cargo clippy --workspace --all-targets --locked -- -D warnings` pass cleanly
- [ ] `just static` (format, lint, typecheck, `actionlint`, `zizmor`, `semgrep`, `gitleaks`, `osv-scanner`) passes cleanly
- [ ] Commits include the Developer Certificate of Origin trailer (`git commit -s` / `Signed-off-by:`)
- [ ] Verified end-to-end with real binaries / UI where applicable (no placeholders or unverified stubs)
