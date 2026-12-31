# Native rewrite: the brief every component follows

> **Archived Historical Brief (Rewrite Completed):** The pure native Rust rewrite is **100% complete** across **30** workspace crates (`21` packaged binaries) using `gtk4-layer-shell 0.9` with zero Python runtime dependencies (`src/neodesk/` has been completely removed and `neodesk migrate` is pure Rust). The rules below are preserved solely as historical context for the November–December 2026 rewrite; current contributor guidelines live in [`AGENTS.md`](../../AGENTS.md) and [`CONTRIBUTING.md`](../../CONTRIBUTING.md).

NeoDesk was rewritten as native Rust binaries (owner decision, 2026-11-21: "fully native: full rewrite").
The Python implementation in `src/neodesk/` served as the **specification**: the native code does exactly what it does:
the same look pixel for pixel, the same behaviour, the same files, messages and exit codes. Read `PLAN.md`
("Definition of done: the certification standard" and "Native rewrite") and `AGENTS.md` first.

## Rules

- **Recreate, never redesign.** Port behaviour exactly. If the Python code has a defect, fix it in both (with a
  test that catches it) and say so; never change a look or a behaviour silently.
- **Root causes only.** No workarounds, no sleeps to paper over races, no copying of values that should be read.
- **The Python implementation keeps running** until the native component is certified. Never break it; the shared
  files (config, state, sockets, caches) must stay compatible both ways.
- **Never touch the owner's real home, screen or services.** Tests use temporary homes, the headless Sway harness
  (`tests/ui/harness.py`), private D-Bus buses and dbusmock. This applies to your own scratch scripts too: anything
  you run that starts a GUI toolkit, a D-Bus bus, a compositor or a program under test calls `tests/sandbox.py`'s
  `sandbox.enter()` first (see AGENTS.md, "Tests and red drills"). On 2026-11-20 an agent's scratch script started
  a session bus with the real runtime folder and broke the owner's accessibility bus for two days.

## Workspace

- Crates live in `crates/`; the workspace lints are strict (clippy pedantic, `unsafe_code = "deny"`, no
  `unwrap`/`expect`/`panic` outside tests). `rustfmt.toml` is at the root (120 columns).
- Shared code goes in `crates/neodesk-core`; don't duplicate it in a binary crate.
- GTK: `gtk4` 0.11 with feature `v4_24`, `gtk4-layer-shell` 0.8; D-Bus: `zbus`; pin versions in the workspace
  `Cargo.toml` and commit `Cargo.lock`.

## Proving it identical (conformance)

- **Process-level behaviour** (a command's output, a socket's replies, a service's effects): run the native and
  the Python implementation on the same inputs and require identical results (see
  `tests/integration/test_native_cli.py`).
- **Logic with many cases** (parsing, ranking, layout maths): generate cases from the Python implementation into
  `tests/conformance/*.json` with a script there, and make a Rust test reproduce every case exactly (see
  `tests/conformance/make_config_cases.py` and `crates/neodesk-core/tests/conformance.rs`); a Python test keeps
  the cases current while both exist (`tests/unit/test_conformance_cases.py`).
- **Looks**: the pixel goldens in `tests/golden/` must match the native rendering (same harness, same scale).
- **Behaviour scenarios** that reach into Python objects are re-expressed outside-in: drive the binary through its
  requests, the AT-SPI tree and simulated input; read the screen, the tree and the services.
- Add red drills (`tests/red/drills.py`) for the native code's key behaviours.

## Gates

`just rust` (rustfmt, clippy `-D warnings`, `cargo test`) and the Python suites you touched must pass. Don't run
`just quality` (another session runs the full gate). Commit on your branch with messages ending
`Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Do not edit `PLAN.md` or `CHANGELOG.md`: put proposed
text in your report.

## Report

Branch and commit; what was ported and how it was proven identical (cases, goldens, side-by-side tests); every
difference found between the two implementations and what was done about it; gates run and their results;
anything not done.
