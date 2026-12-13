# Performance & Benchmarks

NeoDesk is engineered and continuously benchmarked to beat heavier desktop Linux distributions on frame-pacing headroom, memory footprint, and cold-start responsiveness — even on modest hardware (developed and verified daily on an Intel Core i5-8210Y @ 1.60 GHz MacBook Air, 2560×1600 @ 2× HiDPI, Linux `7.2.11-arch1-Watanare-T2-1-t2`).

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/theme-powder-blue-performance.png" alt="NeoDesk Task Manager Performance in Powder Blue" width="88%">
</p>

---

## Automated OS & Gaming Benchmark Suite (`just bench-os`)

`benchmarks/bench_os.py` enforces **19 production latency, idle-CPU, and RSS budgets** inside an isolated PID/sandbox namespace (`packaging/test-scope.sh`) and stamps every report in [`reports/benchmarks-os.json`](https://github.com/RandyNorthrup/neodesk/blob/main/reports/benchmarks-os.json) with full provenance (UTC timestamp, Git commit, OS, kernel, CPU model, core count, load average, and sample counts):

| Component / Metric | Measured (`i5-8210Y`, Linux `7.2.11`) | Enforced Budget |
|---|---:|---:|
| `neodesk --version` (p50) | `7.83 ms` (p95 `7.98 ms`) | `≤ 12 ms` |
| `neodesk config check` (p50) | `7.83 ms` (p95 `7.98 ms`) | `≤ 18 ms` |
| `neodesk compat --recipes` (34 recipes, p50) | `7.80 ms` (p95 `7.88 ms`) | `≤ 15 ms` |
| `neodesk compat --systems` (43 console systems, p50) | `7.82 ms` (p95 `8.08 ms`) | `≤ 15 ms` |
| `neodesk compat --firmware` (p50) | `7.83 ms` (p95 `8.02 ms`) | `≤ 15 ms` |
| `neodesk compat --inspect` (Rich PE32+ Inno binary, p50) | `8.05 ms` (p95 `8.35 ms`) | `≤ 15 ms` |
| `neodesk compat --inspect` (Console N64 `.z64` ROM, p50) | `7.92 ms` (p95 `8.06 ms`) | `≤ 15 ms` |
| `neodesk-indexer status` (p50) | `3.70 ms` (p95 `3.94 ms`) | `≤ 20 ms` |
| `neodesk-explorer` 10,000-file ICU4X natural sort | `15.8 ms` | `≤ 35 ms` |
| `neodesk-comp` cold startup (lazy capture renderer) | `10.91 ms` | `≤ 100 ms` |
| `neodesk-comp` IPC `ping` (p50 / p95) | `38.2 µs` / `77.3 µs` | `≤ 250 µs` (p95) |
| `neodesk-comp` IPC `switch_workspace` (multi-monitor swap/park) | `40.6 µs` / `48.4 µs` | `≤ 250 µs` (p95) |
| `neodesk-comp` IPC `set_game_mode` (p50 / p95) | `56.7 µs` / `86.5 µs` | `≤ 250 µs` (p95) |
| `neodesk-comp` IPC `reload_config` (live zero-logout reload) | `626.6 µs` / `979.6 µs` | `≤ 5000 µs` (p95) |
| `neodesk-comp` idle CPU (headless) | `0.0%` | `≤ 0.5%` |
| `neodesk-comp` peak resident RSS | `11.52 MiB` | `≤ 32 MiB` |
| Kernel 1 ms timer wake-up jitter (400 samples, p50 / p95 / p99) | `94.8 µs` / `128.7 µs` / `176.2 µs` | Verified live |

### Verified Host Gaming Stack Probes (`gaming_stack`)

- **Direct Kernel Windows Sync (`/dev/ntsync`):** Verified active (`true`)
- **BPF Extensible Scheduler (`/sys/kernel/sched_ext` + `scx_lavd.service`):** Verified active on live kernel (`lavd_1.1.4_x86_64_unknown_linux_gnu` via `neodesk-helper sched-mode lavd`)
- **Micro-Compositor & HUD (`gamescope`, `mangohud`):** Installed & wired into Game Mode
- **Memory Map Ceiling (`vm.max_map_count`):** `2,147,483,642` (prevents Steam/AAA/Star Citizen VMA exhaustion)

---

## Head-to-Head Comparator Benchmarks (`benchmarks/bench_compare.py`)

Measured on the exact same machine (`Intel Core i5-8210Y`, `Intel UHD Graphics 617`, `Mesa 26.3.1`, `Linux 7.2.11-arch1-Watanare-T2-1-t2`) with equal thermal cooldown and full provenance stamped in [`reports/benchmarks-compare.json`](https://github.com/RandyNorthrup/neodesk/blob/main/reports/benchmarks-compare.json):

### Real GPU 3D Gaming (`1280×720`, Vulkan `vkmark` + OpenGL `glmark2-wayland` + MangoHud per-frame CSV)

| Session | Vulkan `vkmark` | OpenGL `glmark2` | Vulkan Avg FPS | **1% Low FPS** | **0.1% Low FPS** | **p99 FrameTime** |
|---|---:|---:|---:|---:|---:|---:|
| **NeoDesk** | **3724** | **4668** | **1392.3** | **1112.2** | **995.8** | **0.894 ms** |
| Weston | 3590 | 3875 | 1155.7 | 880.7 | 736.3 | 1.133 ms |
| Sway | 3567 | 3861 | 1192.2 | 910.8 | 772.1 | 1.096 ms |
| Labwc | 3465 | 3684 | 1149.6 | 871.4 | 726.8 | 1.141 ms |
| NeoDesk Live Dual-Monitor DRM (`Game Mode + scx_lavd`) | 3154 | 2615 | 940.2 | 609.7 | 201.7 | 1.623 ms |

### Compositor Efficiency Head-to-Head

| Compositor | Cold Start | Idle PSS | Idle RSS | Idle CPU | Wakeups/s | Native IPC (p50) |
|---|---:|---:|---:|---:|---:|---:|
| **NeoDesk (`neodesk-comp`)** | **11.23 ms** | **7.25 MiB** | **11.86 MiB** | **0.000%** | **0.0** | **62.5 µs** |
| Weston | 26.76 ms | 9.75 MiB | 18.60 MiB | 0.000% | 0.0 | — |
| Sway | 37.69 ms | 22.67 MiB | 22.67 MiB | 0.000% | 0.0 | 103.5 µs |
| Labwc | 83.78 ms | 32.75 MiB | 32.75 MiB | 0.000% | 0.0 | — |

- **Live Dual-Monitor NeoDesk Full Session** (`neodesk-comp` + `neodesk-bar` + `neodesk-shell` running on `2560×1600@2×` + `1920×1080@1×`): `261.3 MiB` combined PSS, `1.6%–2.8%` idle CPU (dropping `neodesk-shell` to `0.00%` CPU during Game Mode blackout after optimizing the OLED screensaver from a full-screen 8 fps Cairo surface to a GPU-solid `#000000` overlay with a 2 fps `320×320` drifting badge).

Run either suite anytime:

```sh
just bench-os
python3 benchmarks/bench_compare.py
```

---

## Engineering for Gaming, Zero Overhead & Rapid Dev

1. **Zero Interpreter Startup Cost & Lean Compositor Footprint:** All 20 packaged binaries compile with `[profile.release] lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`, and `panic = "abort"`. `neodesk-comp` starts in **10.91 ms** with **11.52 MiB** peak RSS and lazy offscreen capture renderer initialization (`HeadlessCaptureRenderer`).
2. **0.00% Idle CPU & Automatic Gaming Yield:**
   - Resting Arc Burst orb enters automatic 30 s deep-sleep (`0.00%` CPU, 60 fps wake).
   - **Live Wallpapers** pause automatically the instant Game Mode or any fullscreen game activates.
   - **Per-Monitor Empty-Screen OLED Screensaver** drops untouched empty monitors automatically to **0% CPU / 0% GPU pure `#000000` blackout** while Game Mode or a fullscreen game is active.
   - Top-bar mic/camera privacy monitoring is 100% Linux `inotify` event-driven.
3. **Gaming & Pro-Audio Tuning:** `linux-zen` kernel, `zram` compressed swap, `scx_lavd` gaming scheduler, `/dev/ntsync`, `vm.max_map_count = 2147483642`, full `[multilib]` Vulkan drivers, and `< 5 ms` pro-audio PAM realtime limits (`/etc/security/limits.d/98-neodesk-audio.conf`).
4. **Resident Warm Hosting & Zero-Logout Dev Live-Reload:** `neodesk-shell` (`neodesk-warm.service`) maps overlays directly over `$XDG_RUNTIME_DIR/neodesk-warm.sock` (`neodesk stats` reports live key-to-screen latency). Prototype UI, bar, compat, explorer, setup, icon, and compositor config changes without logging out via `scripts/dev-live-reload.sh [all|shell|bar|compat|explorer|setup|assets|comp-preview]`.
