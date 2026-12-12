# Per-theme apply/restore verification — batch record

Date: 2026-12-11. Branch: `fix/dock-shell-perf-freezes`. Status (2026-12-12): verified; the test passes and
both of its halves were seen failing in red drills (see "Results").

## The gap

- `crates/neodesk-core/tests/theme_conformance.rs` renders every renderer for every theme and
  runs fixture apply scenarios, but **rose-gold is never applied** in any apply scenario (it only
  ever appears as the previous/adopt theme), and the hand-written tests in `theme_apply.rs`
  asserted concrete surface contents only for slate (accent `#8a9db6` hardcoded).

## The addition

`every_theme_applies_its_own_colours_to_every_surface_and_restores` in
`crates/neodesk-core/tests/theme_apply.rs`:

- Iterates `model::all_builtin()` and first asserts the keys are exactly the five documented
  themes in order: rose-gold, slate, powder-blue, forest-green, sand.
- For each theme, on a fresh fixture desktop: applies every themed surface with the theme and
  asserts no surface fails and every surface reports done.
- Asserts the theme's own colours land in each surface's format, with expected values derived
  from the parsed theme itself (`accent.hex()`, `accent.bare()`, `bg.hex()`):
  waybar generated colours, mako border, hyprlock outer colour, hyprland generated colours,
  kitty background, the GTK css (accent present, no unrendered `{{`), and the recoloured
  folder icon.
- Asserts the reload commands run (waybar USR2, hyprctl reload, makoctl reload, kitty USR1),
  the privileged hand-off is `sddm-theme rose-gold <key>`, and gsettings point at `NeoDesk`.
- Restores and asserts the config home is byte-identical to the pre-apply snapshot (bytes and
  permissions), the generated GTK theme and icon directories are gone, the saved state is
  empty, gsettings are back to `RoseGold`, and `sddm-restore` ran.

External commands are recorded, not executed, as in the rest of this test file (pkexec/SDDM
cannot run in a test sandbox); every file write, byte and permission is real.

## Results (2026-12-12)

Run in the private test session (`packaging/test-scope.sh`, `CARGO_BUILD_JOBS=1`):

- Green: `cargo test -p neodesk-core --locked --test theme_apply
  every_theme_applies_its_own_colours_to_every_surface_and_restores` exits 0 (1 passed, 2.64 s). All 11 tests of
  `theme_apply` and every `neodesk-core` target pass (116 tests, exit 0).
- Red drill 1 (apply half), in a disposable worktree: `literals.rs` hard-coded to Slate's accent `#8a9db6`. The
  test fails at `theme_apply.rs:365` with `rose-gold waybar colours` (exit 101); restored exactly, it passes
  (exit 0).
- Red drill 2 (restore half), in a disposable worktree: `restore_files` stops deleting files the theme created.
  The test fails at `theme_apply.rs:419` with `rose-gold restore is not byte-identical` (exit 101); restored
  exactly, it passes (exit 0).

## Gates run here (2026-12-11 session)

`cargo test -p neodesk-core --test theme_apply --no-run`,
`cargo clippy -p neodesk-core --all-targets -- -D warnings`, `cargo fmt -p neodesk-core`, and
editor diagnostics: all clean. Host still owes the execution:
`packaging/test-scope.sh cargo test -p neodesk-core --test theme_apply every_theme_applies_its_own_colours_to_every_surface_and_restores`.
