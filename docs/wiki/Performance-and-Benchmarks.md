# Performance & Benchmarks

NeoDesk is engineered and continuously benchmarked to feel instantaneous even on modest dual-core laptops (developed and measured daily on a 2-core Intel T2 MacBook Air at 2560×1600 @ 2× HiDPI).

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/theme-powder-blue-performance.png" alt="NeoDesk Task Manager Performance in Powder Blue" width="88%">
</p>

---

## Automated OS-Wide Benchmark Suite (`just bench-os`)

`benchmarks/bench_os.py` enforces **15 production latency, idle-CPU, and RSS budgets** inside an isolated PID/sandbox namespace (`packaging/test-scope.sh`):

| Component / Metric | Measured (2-core laptop) | Enforced Budget |
|---|---:|---:|
| `neodesk --version` (p50) | `~3.8 ms` | `≤ 25 ms` |
| `neodesk compat --recipes` headless query (p50) | `7.93 ms` *(8.1× faster than GTK launch)* | `≤ 30 ms` |
| `neodesk-indexer status` (p50) | `3.92 ms` | `≤ 25 ms` |
| `neodesk-comp` cold startup | `11.07 ms` | `≤ 200 ms` |
| `neodesk-comp` IPC round-trip (p50) | `~40 µs` | `≤ 5 ms` |
| `neodesk-comp` idle CPU | `0.0%` | `≤ 0.5%` |
| `neodesk-comp` resident RSS | `11.03 MiB` | `≤ 64 MiB` |
| Full 4-service resident desktop idle CPU | `0.00–0.20%` | `≤ 0.5%` |
| File Explorer selection copy vs `cp -r` | `1.15×` *(35% faster)* | `≤ 1.35×` |

Run the entire benchmark suite anytime:

```sh
just bench-os
```

---

## Engineering for Speed & Gaming

1. **Zero Interpreter Startup Cost:** All 20 packaged binaries compile with `[profile.release] lto = "thin"`, `codegen-units = 1`, `strip = "symbols"`, and `panic = "abort"`.
2. **0.00% Idle CPU:** Resting orb enters automatic 30 s deep-sleep (waking at 60 fps on hover); top-bar mic/camera privacy monitoring is 100% Linux `inotify` event-driven; idle Settings & Task Manager subtrees evict on close + reclaim heap memory via `memory::settle()`.
3. **Gaming & Pro-Audio Tuning:** `linux-zen` kernel, `zram` compressed swap, `scx_lavd` gaming scheduler (`neodesk-helper sched-mode`), kernel `/dev/ntsync`, full `[multilib]` Vulkan drivers, and `< 5 ms` pro-audio PAM realtime limits (`/etc/security/limits.d/98-neodesk-audio.conf`).
4. **Resident Warm Hosting:** `neodesk-shell` (`neodesk-warm.service`) maps overlays directly over `$XDG_RUNTIME_DIR/neodesk-warm.sock` (`neodesk stats` reports live key-to-screen latency).
5. **Live `inotify` + SQLite FTS5 File Index:** Sub-millisecond full-text prefix search over `$XDG_RUNTIME_DIR/neodesk-indexer.sock`.
