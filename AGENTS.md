# NeoDesk — project guidelines

Lightweight guidelines for working on this repository. Tool-specific files (`CLAUDE.md`, editor rule files) point here.

Revision: 8 (2027-01-01).
- 7 → 8 (2027-01-01): Added "Work in other projects" per owner ("I want credit for every upstream contribute", "make sure that it never happens again").
- 6 → 7 (2026-12-28): Added mandatory QA/QC & truthfulness rules per owner: (1) only claim `done`/`verified`/`fixed` for behavior actually run and observed working with linked proof; (2) independent two-agent QA/QC sign-off before ticking `[x]` in `TRACKER.md` or closing an issue; (3) an error message (`unknown flag`, D-Bus error, usage exit) is never a pass; (4) one app = one entry (deduplicate language/locale variants); (5) scope every check honestly (`opens a window` != `works`); (6) replacing a runtime immediately expires results from the replaced runtime; (7) never write sweeping absolutes (`100%`, `zero`, `all`, `every`) without the exact enumerated list/scope; (8) derive public counts in `README.md`/wiki/site from data files via CI-enforced scripts and never inflate public numbers.
- 5 → 6 (2026-12-28): Added permanent standing owner rule: zero fakes, zero fake/hardcoded stand-in data, zero trick workarounds, zero TODOs/FIXMEs, and zero partially completed features anywhere in the OS (UI input placeholder text like search hints is fine; everything else must be genuinely implemented, certified, and fully finished with no exceptions).
- 4 → 5 (2026-12-12): Added mandatory owner rules: immediately log every user request into `TRACKER.md` with zero exceptions, build every feature completely into NeoDesk OS (including packaging/ISO/installers/runtime provisioning — never half-built stubs or "go install X yourself"), and never mark any item done without real end-to-end verification.
- 3 → 4 (2026-12-12): Removed restrictive repository/workflow locks and stale Python-era bureaucracy per owner ("the repository should not be restricting you except for overloading the resources"), keeping resource limits, clean test teardown, regular commits, security hygiene, and accurate docs/wiki/screenshots.

## Mandatory tracking & zero-shortcut delivery

- **Log every request immediately (no exceptions):** Every single thing the owner asks for must be added to `TRACKER.md` immediately before work begins.
- **Zero fakes, zero trick workarounds, zero TODOs (no exceptions):** Input placeholder text (e.g., search box hints) is fine, but never ship fake or hardcoded data standing in for live functionality (ratings, reviews, counts, statuses), fake code that tricks things into looking like they work, `TODO`/`FIXME` markers, or partially finished features. Every feature in the OS must be genuinely implemented, certified, and completely finished end-to-end.
- **Built into the OS — no shortcuts or semi-completed work:** NeoDesk is an operating system. Every feature must be fully built into the OS end-to-end — code, runtime dependencies/bootstrapping, `packaging/arch/PKGBUILD`, `install.sh`, `packaging/iso/`, PAM/Polkit/MIME/binfmt/systemd wiring, and UI — never left as half-wired metadata or "missing dependency" stubs.
- **Real end-to-end proof & independent QA/QC sign-off (8 truthfulness rules):**
  1. **Run and observe with linked proof:** Only report `done`, `verified`, or `fixed` for behavior you actually ran and observed working, with concrete linked proof (test output, screenshot, commit, or command log).
  2. **Author does not sign off their own work:** Mark author-verified items `[~]` (*Ready for QA*) in `TRACKER.md` with proof; only tick `[x]` or close a GitHub issue after an independent QA/QC agent retests and confirms it (never rely on unit tests alone or ask the owner to visually check what you can screenshot and verify yourself).
  3. **An error message is not a pass:** Exiting with an error message (e.g., `unknown flag: --version`, usage text, D-Bus/display failure) proves at most that a binary started — never classify it as a passing test or verified app.
  4. **One app is one entry:** Deduplicate language packs, locale builds, and repackaged variants so every compatibility entry represents one distinct application.
  5. **State exact check scope:** Describe precisely what the test checked; opening a window is *"opens a window"*, never *"works"*.
  6. **Runtime replacement expires old results:** When a runtime is replaced (e.g., Waydroid → Android Translation Layer), all compatibility entries recorded under the replaced runtime expire and must be retired until re-tested on the new runtime.
  7. **No unbacked absolutes:** Never write `"100%"`, `"zero"`, `"all"`, or `"every"` in docs, tracker entries, or reports without stating the exact enumerated list or scope measured.
  8. **Script-derived public numbers:** Counts in `README.md`, `docs/wiki/`, and the compatibility site must match the underlying data files via a CI-checked script; never manually raise or inflate any public number.

## Work in other projects

NeoDesk gives fixes to the projects it is built on, and the owner gets the credit for each of them.

- **Never invent an address.** NeoDesk has no domain: `neodesk.dev` and `neodesk.org` belong to strangers. `From:`, `Signed-off-by:` and `Co-authored-by:` lines use the address in `git config user.email`, which GitHub connects to the owner's account; no other one counts as theirs. Make patch files with `git format-patch`, don't type their header. `tests/unit/test_upstreams.py` checks the patches.
- **A fix goes out as a pull request** with the owner as the author of its commit, not as a diff in an issue: GitHub's contributor list counts commit authors and `Co-authored-by:` lines, and nothing else. Follow the project's own rules.
- **Read what a project says about AI before the first post there, every time.** What the rules said on 2027-01-01:

  | Project | Code written with AI | Text written by AI (issues, pull requests, comments, commit messages) |
  |---|---|---|
  | Neutron, LinDobe | allowed, tested in the real app | allowed; say so |
  | zbus | nothing said | nothing said |
  | GTK, gtk-rs | allowed: small, understood, disclosed, no trailer that names a tool | no answers to reviewers |
  | Darling | allowed, the author can explain it | no answers to a maintainer's question |
  | Smithay | advised against, marked in the commit message | none |
  | Mesa | allowed: `Generated-by: LLM` or `Assisted-by: LLM`, no model names | none, code comments included |
  | DXVK, vkd3d-proton | disclosed in the description | none: an agent may not open issues or pull requests |
  | WineHQ | not accepted | not accepted |

  Where AI text isn't wanted, an agent prepares and tests the code and explains it to the owner. The owner writes the text and submits it. An agent does not write it in the owner's name.
- **When a project takes a fix into a commit of its own,** ask for `Co-authored-by: Randy Northrup <122551425+RandyNorthrup@users.noreply.github.com>` in the same conversation, before it is merged. Look afterwards whether the owner is in the project's contributor list.
- **Answer whoever answers us.** The issue "Upstream projects: versions, changes and answers" (`.github/workflows/upstreams.yml`) shows every day who waits, which versions are new and which changes are worth taking early.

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
