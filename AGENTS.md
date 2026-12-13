# NeoDesk — project guidelines

Lightweight guidelines for working on this repository. Tool-specific files (`CLAUDE.md`, editor rule files) point here.

Revision: 4 (2026-12-12).
- 3 → 4 (2026-12-12): Removed restrictive repository/workflow locks and stale Python-era bureaucracy per owner ("the repository should not be restricting you except for overloading the resources"), keeping resource limits, clean test teardown, regular commits, security hygiene, and accurate docs/wiki/screenshots.

## Resource limits (keep the machine alive)

This machine has 2 cores and ~7.6 GiB RAM:
- Check available memory (`free -h`) before heavy builds or test runs.
- Always build with `CARGO_BUILD_JOBS=1` and run one heavy compile/test suite at a time so the system never OOM-kills the editor or desktop session.
- Run tests through `packaging/test-scope.sh` (with `TMPDIR="$HOME/.cache/neodesk-tests"`) so any child process a test spawns is cleaned up automatically and never leaks background daemons or breaks the live desktop accessibility bus.

## Engineering & quality hygiene

- Pure Rust + GTK 4 workspace: keep `cargo fmt --all --check` and `cargo clippy --locked --all-targets -- -D warnings` clean; avoid dead code, placeholder stubs, or swallowing errors.
- Scan existing modules before creating new ones so each responsibility has one clean implementation.
- Untrusted text is rendered as plain text; never construct shell commands from user input; privileged OS changes go through `neodesk-helper` with validated arguments (or direct owner-requested system setup).
- Never commit secrets (`gitleaks`). Keep runtime sockets `0600` in `$XDG_RUNTIME_DIR`.
- Commit finished work to the working branch by logical batch so progress is never lost if a session ends unexpectedly.
- Keep `README.md`, `docs/`, `docs/wiki/`, `CHANGELOG.md`, and `docs/media/` screenshots accurate and free of personal data whenever behavior, UI, or wallpapers change.
