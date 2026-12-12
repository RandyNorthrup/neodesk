# Workspace thumbnail capture fix — batch record

Date: 2026-12-11. Branch: `fix/dock-shell-perf-freezes`. Status (2026-12-12): the headless capture is proven
by a passing test and its red drill (see "Results"); nested, DRM and the locked-session path are not yet proven.

## The defect (proven from code)

Workspace thumbnails ask the compositor for window pixels over
`ext-image-copy-capture-v1`. Capture requests land in
`NeoDeskComp.protocols.pending_captures` (`crates/neodesk-comp/src/protocols.rs`), and only one
code path ever drained that queue: `fulfill_pending_captures` in
`crates/neodesk-comp/src/drm.rs`, called from the DRM render loop.

- Headless backend (`run_headless`): the queue was never drained. Every capture frame hung until
  the client's 3 s timeout (`CAPTURE_TIMEOUT` in `crates/neodesk-services/src/capture.rs`), then
  returned `None`, and the bar composed a backdrop-only thumbnail.
- Nested/winit backend (`run_nested`): same hang.
- DRM backend: requests were fulfilled, but only from `render_all`, and captures were also served
  while the session was locked — window pixels leaked to any capture client during lock.

## The fix

- New shared module `crates/neodesk-comp/src/capture_render.rs`: the offscreen capture renderer
  moved out of `drm.rs` and made generic over the renderer (`Offscreen<GlesTexture>` +
  `ExportMem`), so DRM, nested and headless run one implementation — no copies.
  - Captures render the window at request time, never from the on-screen frame, so windows on
    other workspaces (the thumbnail case) capture with their real pixels.
  - While the session is locked, every queued capture is answered `failed` (no pixel leak, no hang).
  - `fail_pending_captures` answers `failed` immediately when a backend has no capture renderer,
    and logs why — a capture never waits for pixels that cannot come.
- `drm.rs`: the two local functions are deleted; the render loop calls the shared module.
- `backend.rs`:
  - `software_renderer()` — a real GLES renderer on the first usable EGL device (GPU render node
    or Mesa software rasteriser). `gpu_test::renderer()` now reuses it instead of duplicating the
    device search.
  - Headless creates the capture renderer at startup (logs loudly when none exists) and drains
    the capture queue every loop iteration.
  - Nested fulfils captures with its bound renderer inside `render_nested_frame`.

## The proof test

`workspace_thumbnail_captures_active_and_away_window_pixels` in
`crates/neodesk-comp/tests/headless_compositor.rs`:

- Spawns the real `neodesk-comp --headless` binary; maps one real `xdg_toplevel` client whose
  buffer is filled with a known opaque colour (B=0x30, G=0x20, R=0x10).
- Captures it over the real capture protocol while it is on the active workspace and asserts the
  returned pixels and size (160x60 frame at scale 1).
- Switches the compositor to workspace 2 (the window stays on workspace 1 — the thumbnail case),
  captures again, and asserts the same real pixels at the first and centre pixels.
- Each capture runs on a worker thread with a 10 s deadline: a compositor that never answers
  fails the test with "the compositor never answered the capture frame within 10 s" instead of
  hanging the suite.

## Red/green drill (host)

The defect predates the test, so the drill is: run the new test against the pre-fix compositor
sources, then against the fixed tree.

```sh
git stash push -- crates/neodesk-comp/src
packaging/test-scope.sh cargo test -p neodesk-comp --test headless_compositor workspace_thumbnail_captures_active_and_away_window_pixels
git stash pop
packaging/test-scope.sh cargo test -p neodesk-comp --test headless_compositor workspace_thumbnail_captures_active_and_away_window_pixels
```

Expected: pre-fix, the test fails after ~10 s with the never-answered message; fixed, it passes
with real pixels for both the active and the away window. Record the two outputs here when run.

## Results (2026-12-12)

Run in the private test session (`packaging/test-scope.sh`, `TMPDIR` as the justfile sets it,
`CARGO_BUILD_JOBS=1`).

- First run of the test as committed in ba62753: it aborted before any capture. Its client never declared
  that the `toplevel` event of `ext_foreign_toplevel_list_v1` creates a handle, so wayland-client panicked
  inside a libwayland callback (`Missing event_created_child specialization for event opcode 0`). Fixed in
  c225695 with `event_created_child!`.
- Green: `cargo test -p neodesk-comp --locked --test headless_compositor
  workspace_thumbnail_captures_active_and_away_window_pixels` exits 0 (1 passed, 0.26 s). The whole crate passes:
  32 unit tests and 6 headless tests, exit 0.
- Red drill in a disposable worktree at ba62753 with that commit's `crates/neodesk-comp/src` changes reverted
  (the pre-fix compositor) and the client fix applied: exit 101, `Error: "the compositor never answered the
  capture frame within 10 s"` after 10.09 s. With the sources restored exactly: exit 0 (1 passed, 0.40 s).
- Not covered yet: captures on the nested and DRM backends, captures while the session is locked (AC-CAPTURE-3),
  and the owner's live check of the bar's thumbnails.

Lesson for drills: a worktree that shares `target/` overwrites the main tree's artifacts of the same crates, and
Cargo then treats them as fresh, with the worktree's paths baked in. After such a drill, run
`cargo clean -p <crate>` before trusting a main-tree run.

## Not run here (2026-12-11 session)

`packaging/test-scope.sh` cannot start in this session's sandbox
(`unshare: mount /proc failed: Operation not permitted`), so no test execution happened here.
Compile-level gates did run and pass: `cargo test -p neodesk-comp --no-run`,
`cargo clippy -p neodesk-comp --all-targets -- -D warnings`, `cargo fmt -p neodesk-comp`,
and editor diagnostics are clean on every changed file. The host still owes the drill above
plus `just rust` and `just quality-ci`.
