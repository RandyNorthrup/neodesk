# Performance & Benchmarks

Every number on this page is measured directly on real hardware and stamped with full provenance (UTC timestamp, Git commit, kernel, CPU, GPU, Mesa version, and starting/ending CPU temperatures) in [`reports/benchmarks-os.json`](https://github.com/RandyNorthrup/neodesk/blob/main/reports/benchmarks-os.json), [`reports/benchmarks-compare.json`](https://github.com/RandyNorthrup/neodesk/blob/main/reports/benchmarks-compare.json), [`reports/benchmarks-vs-windows.json`](https://github.com/RandyNorthrup/neodesk/blob/main/reports/benchmarks-vs-windows.json), and [`reports/thunderbolt-cluster-benchmarks.json`](https://github.com/RandyNorthrup/neodesk/blob/main/reports/thunderbolt-cluster-benchmarks.json). No fabricated comparisons, no hidden thermal bias, and no cherry-picked metrics.

**Reference test hardware:** Intel Core i5-8210Y @ 1.60 GHz (2C/4T, 7W fanless ultrabook), Intel UHD Graphics 617 (`Mesa 26.3.1`), 2560×1600 @ 2× HiDPI Retina + external display, Linux `7.2.11-arch1-Watanare-T2-1-t2`.

<p align="center">
  <img src="https://raw.githubusercontent.com/RandyNorthrup/neodesk/main/docs/media/theme-powder-blue-performance.png" alt="NeoDesk Task Manager Performance in Powder Blue" width="88%">
</p>

---

## Certified Win32 Machine-Code & Translation-Layer Benchmarks (`benchmarks/bench_vs_windows.py`)

Measured with a real compiled Windows x86-64 PE32+ executable (`benchmarks/win32_bench.c`) on the exact same `i5-8210Y` hardware — before (`-O2 x86-64`, `0` AVX2 YMM instructions), with kill-switches OFF (showing pure `-O3 x86-64-v3` compiler vectorization), and with all NeoDesk machine-code & translation-layer optimizations ON (`reports/benchmarks-vs-windows.json`):

| Real Win32 PE32+ / OS Subsystem Benchmark | Before (`-O2 x86-64`) | Kill-Switch OFF (`-O3 x86-64-v3`) | **NeoDesk OS Optimized** | **Measured Speedup** |
|---|---:|---:|---:|---:|
| **Missing DLL Search-Path Probe** (`4,000` misses, `2,500`-file dir) | `1,694.36 µs/op` (`590/s`) | `1,604.66 µs/op` (`623/s`) | **`13.87 µs/op` (`72,104/s`)** | **`122.2× faster`** |
| **Case-Mismatch Positive File Hit** (`4,000` hits, `2,500`-file dir) | `612.40 µs/op` (`1,633/s`) | `609.00 µs/op` (`1,642/s`) | **`17.96 µs/op` (`55,668/s`)** | **`34.1× faster`** |
| **HKLM `RegQueryValueExW`** (`100,000` reads, shared-memory epoch cache) | `16.55 µs/op` (`60,422/s`) | `15.37 µs/op` (`65,080/s`) | **`1.61 µs/op` (`622,345/s`)** | **`10.28× faster`** |
| **`VirtualAlloc` + 64 MiB First-Touch** (zero-privilege 2 MiB THP) | `1.77 GB/s` (`35.38 ms`) | `12.75 GB/s` (`4.90 ms`) | **`15.96 GB/s` (`3.92 ms`)** | **`9.02× faster`** |
| **720p 32-bpp `GdiAlphaBlend`** (`alpha=200`, bit-exact 256-bit AVX2) | `159.0 FPS` (`146.5 MPix/s`) | `534.9 FPS` (`492.9 MPix/s`) | **`782.4 FPS` (`721.1 MPix/s`)** | **`4.92× faster`** |
| **`SRWLock` Acquire/Release** (userspace atomic sync) | `47.0 ns/op` (`21.28M/s`) | `44.0 ns/op` (`22.75M/s`) | **`44.2 ns/op` (`22.62M/s`)** | **`1.06× faster`** |
| **Kernel `/dev/ntsync` Event Round-Trip** (`500,000` Set+Wait) | `2,300.5 ns/op` (`434.7k/s`) | `2,058.9 ns/op` (`485.7k/s`) | **`2,327.1 ns/op` (`429.7k/s`)** | **Direct kernel `/dev/ntsync`** |
| **Per-4 KiB zram Page Fault** (`zstd-3` → `lz4`) | `7.26 µs` (`537.7 MB/s`) | — | **`2.05 µs` (`1,906.1 MB/s`)** | **`3.54× faster decomp / 4.69× comp`** |

**Verified real 256-bit AVX2 (`YMM`) machine code across installed binaries (`objdump -d`, up from `0`):**
- `neodesk-comp`: **`24,955`** · `neodesk-compat`: **`21,627`** · `neodesk-terminal`: **`8,223`** · `win32u.so`: **`5,845`** · `ntdll.so`: **`3,855`** · `wineserver`: **`1,445`** · `winewayland.so`: **`730`** (**`66,680` total YMM instructions**).

Reproduce anytime:

```sh
python3 benchmarks/bench_vs_windows.py --write-report
```

---

## Head-to-Head Comparator Benchmarks (`benchmarks/bench_compare.py`)

Measured on the exact same machine, kernel, and Mesa driver. To guarantee **zero thermal or flag bias**, the GPU benchmark cools the CPU before every run (`64.0–65.0 °C` starting temp), runs **Sway, Labwc, and Weston FIRST and NeoDesk LAST**, and uses **identical flags (`gamemoderun = false`)** across all four compositors:

### 1. Strict Apples-to-Apples GPU 3D Gaming (`1280×720`, Vulkan `vkmark` + OpenGL `glmark2-wayland` + MangoHud per-frame CSV)

| Compositor (Run Order & Start Temp) | Vulkan `vkmark` | OpenGL `glmark2` | Vulkan Avg FPS | **1% Low FPS** | **0.1% Low FPS** | **p99 FrameTime** | End CPU Temp |
|---|---:|---:|---:|---:|---:|---:|---:|
| **NeoDesk (`neodesk-comp`)** *(4th, 65.0 °C)* | **3821** | 5176 | **1510.0** | **1195.2** | **1059.1** | **0.836 ms** | **94.0 °C** |
| Weston *(3rd, 64.0 °C)* | 3785 | **5181** | 1439.2 | 1150.1 | 1018.9 | 0.869 ms | 99.0 °C |
| Labwc *(2nd, 64.0 °C)* | 3744 | 5120 | 1454.4 | 1076.7 | 709.5 | 0.926 ms | 100.0 °C |
| Sway *(1st, 64.0 °C)* | 3549 | 5155 | 1368.9 | 1084.7 | 934.7 | 0.913 ms | 99.0 °C |

**Honest notes on Gaming Stack & Live DRM runs (recorded separately in `reports/benchmarks-compare.json`):**
- **OpenGL `glmark2`:** NeoDesk (`5176`) and Weston (`5181`) are effectively tied within `0.1%` (5 points), ahead of Sway (`5155`) and Labwc (`5120`).
- **Separate `neodesk_gamestack_gpu` (`gamemoderun` + `scx_lavd` BPF scheduler on this 7W 2C/4T CPU):** Scored `3810` `vkmark` / `4912` `glmark2` / `1416.8` avg FPS (`904.5` 1% low) — on a single-threaded 1,500 FPS synthetic micro-benchmark on a thermally constrained 7W chip, `gamemoderun`'s D-Bus daemon + BPF scheduler dispatch hits the 7W power ceiling slightly earlier (`99 °C` vs `94 °C`). `scx_lavd` and Game Mode shine in real multi-threaded games under CPU contention (game + audio + shader threads competing), VRR / tearing control, and pausing live wallpapers & OLED screensavers.
- **Live Bare-Metal DRM NeoDesk (`Game Mode + scx_lavd` with full desktop running at `84 °C` start):** `3434` `vkmark` / `4792` `glmark2` / `1384.1` avg FPS / `1042.6` 1% low / `0.955 ms` p99 frametime.

### 2. Isolated Compositor Efficiency Head-to-Head

| Compositor | Cold Start (p50) | Idle PSS | Idle RSS | Idle CPU | Wakeups/s | Native IPC (p50) | Wayland `wl_display_roundtrip` (p50) |
|---|---:|---:|---:|---:|---:|---:|---:|
| **NeoDesk (`neodesk-comp`)** | **5.82 ms** | **7.18 MiB** | **12.02 MiB** | **0.000%** | **0.0** | **50.8 µs** | 108.2 µs *(39.9 µs cool)* |
| Weston | 26.89 ms | 9.35 MiB | 18.76 MiB | 0.000% | 0.0 | — | **34.2 µs** |
| Sway | 43.60 ms | 23.03 MiB | 23.03 MiB | 0.000% | 0.0 | 71.7 µs | 83.1 µs |
| Labwc | 83.39 ms | 34.84 MiB | 34.84 MiB | 0.000% | 0.0 | — | 87.5 µs |

*Transparency note on `wl_display_roundtrip`:* C `libwayland-server` compositors (Weston/Sway/Labwc) place client sockets directly into a single `wl_event_loop` epoll fd, whereas Smithay (`neodesk-comp`) wraps `wayland-server`'s `poll_fd()` inside memory-safe Rust `calloop` (adding one nested epoll hop). Optimizing `backend.rs` and `drm.rs` to dispatch/flush directly inside the `calloop` callback cut NeoDesk's cool roundtrip **2.36×** (`94.3 µs → 39.9 µs`), while NeoDesk's stack-buffered native IPC (`50.8 µs`) beats Sway (`71.7 µs`) by **1.41×** and NeoDesk wins cold start (**7.5× faster than Sway**) and idle PSS (**3.2× lighter than Sway**).

### 3. Live Desktop Footprint & Real Boot Speed (`systemd-analyze`)

- **Full Live Running NeoDesk Desktop Session** (`neodesk-comp` + `neodesk-bar` + `neodesk-shell` combined): **`128.09 MiB` PSS** (`41.99 MiB` comp + `24.53 MiB` bar + `61.57 MiB` shell), **`0.8%` idle CPU** (down from `261.3 MiB` PSS / `2.8%` CPU; bare-metal DRM idle wakeups have also been switched from 60 Hz polling to true event-driven `epoll` sleep in `drm.rs`).
- **Cold System Boot (`systemd-analyze` on Apple T2 NVMe):** **`11.366 s`** total (`429 ms` kernel + `1.628 s` initrd + `9.307 s` userspace, including `3.48 s` Apple T2 hardware bridge init — down **2.27×** from `25.760 s`).
- **User Session Login → Desktop (`systemd-analyze --user`):** **`169 ms`** (down **446×** from `75.4 s` after eliminating the GTK portal self-deadlock with `gtk::disable_portals()`).

---

## Physical Thunderbolt 4 Networking, Target Drive Share, Supercomputer Cluster & Wi-Fi 6 Hotspot Benchmarks (`reports/thunderbolt-cluster-benchmarks.json`)

Measured directly across a **real physical Thunderbolt 4 cable** connecting two bare-metal NeoDesk OS laptops (`Apple MacBook Air T2`: `i5-8210Y` 2C/4T, `7.4 GiB` RAM, `Intel UHD 617` `5,846 MiB` VRAM ↔ `Lenovo ThinkPad L14 Gen 2`: `i5-1135G7` 4C/8T, `15.5 GiB` RAM, `Intel Iris Xe` `11,730 MiB` VRAM = **`2` nodes, `12` CPU threads, `22.9 GiB` RAM, `17.2 GiB` pooled Vulkan VRAM**).

### 1. Raw Link Throughput & Jumbo-Frame Tuning (`2 GiB` TCP Stream)

| Link & Configuration | Direction | Measured Throughput | Speedup vs Wi-Fi LAN | Notes |
|---|---|---:|---:|---|
| Wi-Fi LAN (`MTU 1500`) | Air → ThinkPad | `40.2 MiB/s` (`0.34 Gbps`) | `1.0×` | 802.11 baseline |
| Physical TB4 `thunderbolt0` (`MTU 1500`) | Air → ThinkPad | `665.5 MiB/s` (`5.58 Gbps`) | **`16.6×`** | Default Ethernet-sized frames |
| **Physical TB4 `nd-cluster0` (`MTU 65520` STP Bridge)** | **Air → ThinkPad** | **`1,472.6 MiB/s` (`12.35 Gbps`)** | **`36.6×`** | **`2.21×` faster than MTU 1500**; unfragmented `ping -M do -s 65000` 5/5 (0% loss, `6.005 ms` avg) |
| Physical TB4 `nd-cluster0` (`MTU 65520` STP Bridge) | ThinkPad → Air | `583.1 MiB/s` (`4.89 Gbps`) | `14.5×` | RX CPU-bound on 7W 2-core i5-8210Y |

*Why `MTU 65520` matters:* `thunderbolt_net` supports up to 64 KiB packets over PCIe DMA rings. Raising `nd-cluster0` and standalone Thunderbolt Target Drive Share links from `1500` to `65520` cuts per-byte kernel packet/interrupt overhead by **`~43×`**, lifting sustained single-stream throughput from **`5.58 Gbps` → `12.35 Gbps`** (`36.6×` Wi-Fi) without fragmenting packets.

### 2. Target Drive Share Over Thunderbolt 4 (Ephemeral SMB3 `fruit:aapl`, `256 MiB` SHA-256 Bit-Exact)

| Transport | Wall READ | Wall WRITE | Wire Peak WRITE | Security & Lifecycle Verification |
|---|---:|---:|---:|---|
| TB4 `thunderbolt0` (`MTU 1500`) | **`258.2 MiB/s` (`2.17 Gbps`)** | **`409.6 MiB/s` (`3.44 Gbps`)** | — | Bit-exact SHA-256, live File Explorer `gio mount`, LAN `Wi-Fi LAN:445` `CONNECTION_REFUSED` |
| TB4 `nd-cluster0` (`MTU 65520`) | `98.1 MiB/s` (`102.8 MB/s`) | **`426.7 MiB/s` (`3.58 Gbps`)** | **`569.9 MB/s`** | `drive-share-stop` kills isolated process group cleanly (`0` lingering `smbd`/`rpcd`/`avahi` daemons) |

### 3. Distributed Supercomputer Video Encode (`neodesk cluster encode`, 30 s 1080p30 73 MB MP4, `ffprobe`-Verified)

| Codec / Workload | MacBook Air T2 Alone (4T) | ThinkPad L14 Gen 2 Alone (8T) | 2-Node TB4 Cluster (8 Chunks Naive) | **2-Node TB4 Cluster (15 Chunks ETA Work-Stealing)** | Speedup vs Air |
|---|---:|---:|---:|---:|---:|
| **H.264** (`libx264 veryfast crf 21`) | `12,901 ms` | `4,400 ms` | **`5,743 ms`** | `5,907 ms` | **`2.25×`** |
| **HEVC** (`libx265 fast crf 24`) | `59,217 ms` | `18,294 ms` | `22,194 ms` | **`17,366 ms`** *(11 chunks PC `15.98 s` + 4 chunks Air `16.20 s` = `98.7%` balance)* | **`3.41×` (and `1.05×` faster than ThinkPad alone)** |

*Why ETA-aware work-stealing beats static splitting:* With coarse 8-chunk static queues, a slow 7W node grabbing the final chunk stalls the entire job (`22.19 s`, slower than the ThinkPad alone!). NeoDesk's scheduler tracks each worker's measured per-chunk throughput and withholds tail chunks whenever a faster peer will finish sooner — achieving **`98.7%` load-balance efficiency** and beating even the faster standalone node (**`17.37 s` vs `18.29 s`**).

### 4. Distributed Pooled-VRAM Local LLM Inference (`llama.cpp --rpc` via `ggml-rpc-neodesk` 1.3.0)

| Model & Placement (`31` prompt / `63` gen tokens, bit-identical output) | Model Load | Prompt Eval | Token Gen | Infer Time | Total Wall | Key Takeaway |
|---|---:|---:|---:|---:|---:|---|
| **Qwen2.5-3B Q4_K_M (`1.95 GiB`)** — MacBook Air T2 UHD 617 local | `3,987 ms` | `8.58 tok/s` | `4.83 tok/s` | `16,699 ms` | `20,686 ms` | Single 7W iGPU baseline |
| Qwen2.5-3B — 2-Node **Wi-Fi** (`0.34 Gbps`) | `32,127 ms` | `16.63 tok/s` | `2.22 tok/s` | `30,404 ms` | `64,493 ms` | **Wi-Fi RPC is slower than local!** |
| Qwen2.5-3B — 2-Node **TB4** (`12.35 Gbps`, auto split) | `3,999 ms` | `24.80 tok/s` | `7.45 tok/s` | `9,821 ms` | `14,973 ms` | **`8.03×` faster load / `3.36×` faster gen vs Wi-Fi** |
| **Qwen2.5-3B — 2-Node TB4 (`--tensor-split 0.85,0.15`)** | **`3,422 ms`** | **`32.97 tok/s`** | **`8.39 tok/s`** | **`8,587 ms`** | **`13,241 ms`** | **`3.84×` prompt / `1.74×` gen vs Air; `4.87×` wall vs Wi-Fi** |
| Qwen2.5-3B — ThinkPad L14 Gen 2 Iris Xe local | `1,321 ms` | `74.33 tok/s` | `10.59 tok/s` | `6,395 ms` | `7,716 ms` | Single Iris Xe local ceiling |
| **Qwen2.5-7B Q4_K_M (`4.36 GiB`, exceeds Air free VRAM!)** — MacBook Air T2 local (spills to CPU) | `6,599 ms` | `5.17 tok/s` | `2.09 tok/s` | `30,830 ms` | `38,318 ms` | Forced CPU spill on 4.4 GiB free VRAM |
| **Qwen2.5-7B — 2-Node TB4 Pooled VRAM (`RPC0` 21L + `Vulkan0` 7L = 28/28 GPU)** | **`6,730 ms`** | **`15.18 tok/s`** | **`3.48 tok/s`** | **`16,379 ms`** | **`23,109 ms`** | **`2.94×` prompt / `1.67×` gen / `1.88×` faster infer; 100% GPU offloaded!** |

- **Cluster control-plane latency:** Caching `llama-server --list-devices` GPU detection via `OnceLock` cut live TB4 cluster status probe RTT **`14.2×`** (`275.3 ms → 19.4 ms`).
- **Live OpenAI API (`neodesk cluster llm`):** Verified `/health` (`{"status":"ok"}`) and `/v1/chat/completions` over `17.2 GiB` pooled VRAM (`12.20 pp / 3.40 tg tok/s` on Qwen2.5-7B).

#### Unified Multi-Node LLM Pool (`neodesk cluster llm-bench`, Queue-Aware Heterogeneous EFT Router)

For models that fit inside at least one linked GPU, `neodesk cluster llm` automatically runs native GPU-direct `llama-server` backends on every capable Thunderbolt peer behind a Thunderbolt-only, HMAC-authenticated OpenAI-compatible router (`ClusterLlmRouter`) with parallel startup calibration and queue-aware heterogeneous Earliest-Finish-Time scheduling — eliminating both serial RPC slowdowns and slow-node stragglers:

| Workload (`neodesk cluster llm-bench`) | MacBook Air T2 Alone (UHD 617) | ThinkPad L14 Gen 2 Alone (Iris Xe) | **2-Node TB4 Unified Cluster Pool** | Speedup vs Strongest Node | Speedup vs Local |
|---|---:|---:|---:|---:|---:|
| **Qwen2.5-0.5B Q4_K_M** (`469 MiB`, `1` stream) | `15.41 tok/s` | `41.75 tok/s` | **`41.58 tok/s`** | **`1.00×` (matches strongest)** | **`2.70×`** |
| **Qwen2.5-0.5B Q4_K_M** (`c=4` burst) | `21.46 tok/s` | `67.51 tok/s` | **`69.50 tok/s`** *(zero straggler slowdown)* | **`1.03×`** | **`3.24×`** |
| **Qwen2.5-0.5B Q4_K_M** (`c=8` pool) | `21.84 tok/s` | `68.09 tok/s` | **`93.13 tok/s`** | **`1.37×`** | **`4.26×`** |
| **Qwen2.5-3B Q4_K_M** (`2.0 GiB`, `c=6` pool) | `3.13 tok/s` | `8.29 tok/s` | **`11.26 tok/s`** | **`1.36×`** | **`3.60×`** |
| **Qwen2.5-3B + 0.5B Speculative** (`c=6` pool) | `3.78 tok/s` | `8.08 tok/s` | **`12.58 tok/s`** | **`1.56×`** | **`3.33×`** |

### 5. Real Hardware Thunderbolt Internet Sharing & Wi-Fi 6 Hotspot Profiles

| Feature & Profile | Real Hardware Setup | External HTTPS | Measured Download | Host Firewall Isolation (`:22`) |
|---|---|---:|---:|---|
| **TB4 Internet Sharing** (`neodesk-shared-isolated`) | Air Ethernet → `thunderbolt0` → ThinkPad (Wi-Fi OFF) | `HTTP/2 200` | **`47.93 MB/s` (`383.4 Mbps`)** | **BLOCKED** (`ConnectionRefusedError`) |
| **Wi-Fi 6 Hotspot — Private** (`trusted`, unlimited) | ThinkPad `RTL8852AE` AP → Air `wlan0` client | `HTTP/2 200` | **`6.90 MB/s` (`55.2 Mbps`)** | **ALLOWED** (`SSH-2.0-OpenSSH_10.6`) |
| **Wi-Fi 6 Hotspot — Guest** (`neodesk-shared-isolated`, `ap-isolation 1`, `25/10 Mbps` `tc`) | ThinkPad `RTL8852AE` AP → Air `wlan0` client | `HTTP/2 200` | **`2.14 MB/s` (`17.15 Mbps` < `25 Mbps` cap)** | **BLOCKED** (`ConnectionRefusedError`) |

---

## Automated 19-Budget OS & Gaming Suite (`just bench-os`)

`benchmarks/bench_os.py` enforces **19 production latency, idle-CPU, and RSS budgets** inside an isolated PID/sandbox namespace (`packaging/test-scope.sh`) with **0 violations** (`reports/benchmarks-os.json`):

| Component / Metric | Measured (`i5-8210Y`, Linux `7.2.11`) | Enforced Budget |
|---|---:|---:|
| `neodesk --version` (p50 / p95) | `7.85 ms` / `7.92 ms` | `≤ 12 ms` |
| `neodesk config check` (p50 / p95) | `7.85 ms` / `7.90 ms` | `≤ 18 ms` |
| `neodesk compat --caps` (p50 / p95) | `7.91 ms` / `7.98 ms` | `≤ 15 ms` |
| `neodesk compat --recipes` (63 recipes, p50 / p95) | `7.96 ms` / `7.99 ms` | `≤ 15 ms` |
| `neodesk compat --systems` (43 console systems, p50 / p95) | `7.97 ms` / `8.04 ms` | `≤ 15 ms` |
| `neodesk compat --firmware` (p50 / p95) | `7.97 ms` / `8.01 ms` | `≤ 15 ms` |
| `neodesk compat --inspect` (Rich PE32+ binary, p50 / p95) | `7.85 ms` / `7.88 ms` | `≤ 15 ms` |
| `neodesk compat --inspect` (Console N64 `.z64` ROM, p50 / p95) | `8.18 ms` / `9.15 ms` | `≤ 15 ms` |
| `neodesk theme list` (p50 / p95) | `7.98 ms` / `8.06 ms` | `≤ 18 ms` |
| `neodesk-indexer status` (p50 / p95) | `3.82 ms` / `3.86 ms` | `≤ 20 ms` |
| `neodesk-explorer` 10,000-file ICU4X natural sort | `16.5 ms` | `≤ 35 ms` |
| `neodesk-installer` dry-run plan JSON (p50 / p95) | `64.28 ms` / `64.60 ms` | `≤ 95 ms` |
| `neodesk-comp` cold startup (isolated `bench_os.py`) | `14.22 ms` | `≤ 100 ms` |
| `neodesk-comp` IPC `ping` (p50 / p95) | `49.3 µs` / `69.7 µs` | `≤ 250 µs` (p95) |
| `neodesk-comp` IPC `switch_workspace` (p50 / p95) | `37.7 µs` / `45.2 µs` | `≤ 250 µs` (p95) |
| `neodesk-comp` IPC `set_game_mode` (p50 / p95) | `54.3 µs` / `60.1 µs` | `≤ 250 µs` (p95) |
| `neodesk-comp` IPC `reload_config` (p50 / p95) | `488.4 µs` / `720.5 µs` | `≤ 5000 µs` (p95) |
| `neodesk-comp` idle CPU / peak RSS (headless) | `0.0%` / `11.77 MiB` | `≤ 0.5%` / `≤ 32 MiB` |
| Kernel 1 ms timer wake-up jitter (400 samples, p50 / p95 / p99) | `62.6 µs` / `81.9 µs` / `118.4 µs` | Verified live |

### Verified Host Gaming Stack Probes (`gaming_stack`)

- **Direct Kernel Windows Sync (`/dev/ntsync`):** Active (`true`)
- **BPF Extensible Scheduler (`/sys/kernel/sched_ext` + `scx_lavd`):** Active across all 3 physical fleet machines (`lavd_1.1.5`)
- **Micro-Compositor & HUD (`gamescope`, `mangohud`):** Installed & wired into Game Mode
- **Memory Map Ceiling (`vm.max_map_count`):** `2,147,483,642` (prevents Steam/AAA/Star Citizen VMA exhaustion)

### Multi-Hardware Bare-Metal Fleet Telemetry (`v0.2.3`, 2026-12-23)

Measured directly on all 3 physical NeoDesk OS fleet machines (zero VMs, zero synthetic stubs):

| Machine | GPU & Driver | Kernel | Userspace Boot (`graphical.target`) | Scheduler / Memory / Network | Resident Idle Footprint (`comp` / `bar` / `shell` / `explorer`) | Failed Systemd Units |
| --- | --- | --- | --- | --- | --- | --- |
| **Lenovo ThinkPad L14 Gen 2** (ThinkPad L14 Gen 2, i5-1135G7) | Intel Iris Xe · Mesa `26.3.2` (Vulkan `1.4.363`) | `7.3.9-zen1-1-zen` | **`2.162 s`** | `scx_lavd 1.1.5` · MGLRU `0x0007` · THP `always` · `zram0` `15.3G` · `bbr`+`cake` · `/dev/ntsync` | `16.4 MiB` (`0.0%`) / `28.9 MiB` (`0.1%`) / `61.7 MiB` (`0.2%`) / `2.7 MiB` (`0.0%`) | **`0`** |
| **Acer Aspire TC-865** (`desktop-gtx1650`, i5-8400) | NVIDIA GeForce GTX 1650 · `620.85.02` (Vulkan `1.4.357`) | `7.3.9-zen1-1-zen` | **`5.971 s`** | `scx_lavd 1.1.5` · MGLRU `0x0007` · THP `always` · `zram0 lz4` `15.5G` · `bbr`+`cake` · `/dev/ntsync` | GPU idle `0%` (`341 MiB`) · `neodesk-explorer` `13.9 MiB` (`0.0%`) | **`0`** |
| **Apple MacBook Air 8,2** (`macbook-air-t2`, i5-8210Y, T2) | Intel UHD 617 · Mesa `26.3.1` (Vulkan `1.4.363`) | `7.2.11-t2` | **`10.181 s`** | `scx_lavd 1.1.5` · MGLRU `0x0007` · THP `always` · `zram0 lz4` `7.6G` · `bbr`+`cake` · `/dev/ntsync` | `56.9 MiB` / `30.9 MiB` / `40.7 MiB` (`0.0%`) / `9.2 MiB` (`0.0%`) | **`0`** |

Reproduce both suites anytime:

```sh
just bench-os
python3 benchmarks/bench_compare.py
```

---

## Engineering for Gaming, Zero Overhead & Rapid Dev

1. **Zero Interpreter Startup Cost & Lean Compositor Footprint:** All 21 packaged binaries compile with `[profile.release] lto = "fat"`, `codegen-units = 1`, `strip = "symbols"`, and `panic = "abort"`. `neodesk-comp` starts in **`5.82 ms`** with **`7.18 MiB`** idle PSS (`12.02 MiB` RSS) and lazy offscreen capture renderer initialization (`HeadlessCaptureRenderer`).
2. **Event-Driven Idle & Automatic Gaming Yield:**
   - Bare-metal DRM `neodesk-comp` sleeps in true event-driven `epoll` (`None` timeout) when idle instead of 60 Hz polling, and ignores non-damage Wayland traffic for redraws.
   - Resting Arc Burst orb enters automatic 30 s deep-sleep (`0.00%` CPU, 60 fps wake).
   - **Live Wallpapers** pause automatically the instant Game Mode or any fullscreen game activates.
   - **Per-Monitor Empty-Screen OLED Screensaver** drops untouched empty monitors automatically to **0% CPU / 0% GPU pure `#000000` blackout** while Game Mode or a fullscreen game is active.
   - Top-bar mic/camera privacy monitoring is 100% Linux `inotify` event-driven.
3. **Gaming & Pro-Audio Tuning:** `linux-zen` kernel, `zram` compressed swap, `scx_lavd` gaming scheduler, `/dev/ntsync`, `vm.max_map_count = 2147483642`, full `[multilib]` Vulkan drivers, `umu-launcher`, `innoextract`, `qt6-wayland`, and `< 5 ms` pro-audio PAM realtime limits (`/etc/security/limits.d/98-neodesk-audio.conf`).
4. **Resident Warm Hosting & Zero-Logout Dev Live-Reload:** `neodesk-shell` (`neodesk-warm.service`) maps overlays directly over `$XDG_RUNTIME_DIR/neodesk-warm.sock` (`neodesk stats` reports live key-to-screen latency). Prototype UI, bar, compat, explorer, setup, icon, and compositor config changes without logging out via `scripts/dev-live-reload.sh [all|shell|bar|compat|explorer|setup|assets|comp-preview]`.
