# NeoDesk — project guidelines

Lightweight guidelines for working on this repository. Tool-specific files (`CLAUDE.md`, editor rule files) point here.

Revision: 6 (2026-12-28).
- 5 → 6 (2026-12-28): Added permanent standing owner rule: zero fakes, zero fake/hardcoded stand-in data, zero trick workarounds, zero TODOs/FIXMEs, and zero partially completed features anywhere in the OS (UI input placeholder text like search hints is fine; everything else must be genuinely implemented, certified, and fully finished with no exceptions).
- 4 → 5 (2026-12-12): Added mandatory owner rules: immediately log every user request into `TRACKER.md` with zero exceptions, build every feature completely into NeoDesk OS (including packaging/ISO/installers/runtime provisioning — never half-built stubs or "go install X yourself"), and never mark any item done without real end-to-end verification.
- 3 → 4 (2026-12-12): Removed restrictive repository/workflow locks and stale Python-era bureaucracy per owner ("the repository should not be restricting you except for overloading the resources"), keeping resource limits, clean test teardown, regular commits, security hygiene, and accurate docs/wiki/screenshots.

## Mandatory tracking & zero-shortcut delivery

- **Log every request immediately (no exceptions):** Every single thing the owner asks for must be added to `TRACKER.md` immediately before work begins.
- **Zero fakes, zero trick workarounds, zero TODOs (no exceptions):** Input placeholder text (e.g., search box hints) is fine, but never ship fake or hardcoded data standing in for live functionality (ratings, reviews, counts, statuses), fake code that tricks things into looking like they work, `TODO`/`FIXME` markers, or partially finished features. Every feature in the OS must be genuinely implemented, certified, and completely finished end-to-end.
- **Built into the OS — no shortcuts or semi-completed work:** NeoDesk is an operating system. Every feature must be fully built into the OS end-to-end — code, runtime dependencies/bootstrapping, `packaging/arch/PKGBUILD`, `install.sh`, `packaging/iso/`, PAM/Polkit/MIME/binfmt/systemd wiring, and UI — never left as half-wired metadata or "missing dependency" stubs.
- **Real end-to-end proof before marking done:** Only mark an item `[x]` in `TRACKER.md` after verifying it end-to-end with real binaries, real files/apps/ROMs/drives, and direct visual (`grim` + `read_file`) or automated verification — never rely on unit tests alone or ask the owner to visually check what you can screenshot and verify yourself.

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
