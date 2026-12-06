# Performance & Benchmarks

NeoDesk is designed to feel instantaneous even on modest dual-core laptops (developed and tested daily on a 2-core Intel T2 MacBook Air at 2560×1600 @ 2× HiDPI).

---

## Engineering for Speed

1. **Zero Interpreter Startup Cost:** Every binary (`neodesk`, `neodesk-shell`, `neodesk-bar`, `neodesk-explorer`, `neodesk-indexer`, `neodesk-lock`, `neodesk-greeter`, `neodesk-view`, `neodesk-notes`, `neodesk-calculator`, `neodesk-store`, `neodesk-setup`, `neodesk-helper`) is compiled Rust with `[profile.release] lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`, and `panic = "abort"`.
2. **Resident Warm Hosting:** `neodesk-shell` (`neodesk-warm.service`) keeps GTK 4, theme CSS, font maps, and desktop entry caches warm in memory. Pressing `Super+Space` (Launcher), `Super` (Dock), `Super+.` (Emoji), or `Super+Z` (Snap Zones) sends a tiny framed message over `$XDG_RUNTIME_DIR/neodesk-warm.sock` and maps the surface directly.
3. **Live `inotify` + SQLite FTS5 File Index:** `neodesk-indexer` watches configured folders incrementally with kernel `inotify` events and serves sub-millisecond full-text prefix queries over `$XDG_RUNTIME_DIR/neodesk-indexer.sock`.
4. **Off-Main-Thread Media Decode:** Image Viewer (`neodesk-view`) and File Explorer (`neodesk-explorer`) decode large photos off the GTK main thread so scrolling and zooming never drop frames.
5. **High-Speed Pixel Glass Verification:** `neodesk-test-glass` compiles at `opt-level = 3` even in dev profiles to audit frosted-glass contrast and blur in ~1 second per state.

---

## Measuring Live Latency

NeoDesk tracks real key-to-screen presentation latencies in the resident host. Inspect your system's live numbers at any time:

```sh
neodesk stats
```

Monitor real-time CPU, per-core utilization, memory, disk, and network telemetry inside **Task Manager** (`Ctrl+Shift+Esc` / `neodesk task-manager performance`).

---

## Active Performance Optimization Roadmap

We continuously benchmark NeoDesk against the fastest desktops on Linux, macOS, and Windows. Upcoming performance milestones tracked in our engineering roadmap include:
- Reducing resting orb idle CPU/wakeups below `0.2%` / `< 5 wakeups/s`
- Reclaiming heavy Settings & Task Manager widget subtrees on close to push resident idle RSS under `150 MB`
- Caching parsed icon-theme indexes on disk for `< 50 ms` cold startup
- Sub-30 ms p95 screenshot freeze latency and full 24-hour soak & chaos certification
