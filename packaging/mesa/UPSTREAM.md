# Upstream Mesa Submission Pack (`gitlab.freedesktop.org/mesa/mesa`)

All four Rusticl / Intel `iris` / NIR / `brw` patches in `packaging/mesa/patches/` and the Intel ANV Wayland WSI flicker bug report are verified on bare-metal Intel Gen9.5 (UHD 617) and Gen12 (Iris Xe, RPL-P & TGL GT2) hardware.

**The owner submits these, not an agent.** [Mesa's rules](https://docs.mesa3d.org/submittingpatches.html) want commit messages, code comments, descriptions and answers in the contributor's own words, allow no submission by an autonomous tool, and require `Generated-by: LLM` on code written with AI. An agent rebases and tests the code and explains it; the texts below are notes, not text to paste. Before that, each patch has to be tested on Mesa's `main`.

## 1. Four Rusticl / Intel OpenCL Patches (Merge Requests)

Tracked downstream in `le-birnes/LinDobe#164` and `Nico-LaFoucate/neutron-wine#7`.

1. **`packaging/mesa/patches/01-iris-tex2d-from-buf-offset.patch`**
   - **Title:** `iris: Honor tex2d_from_buf.offset for sampler views and shader images`
   - **Fix:** Widens `fill_surface_state()` `extra_main_offset` to `uint64_t`, passes `(uint64_t)tex2d_from_buf.offset * cpp` in `iris_create_sampler_view()` and `iris_set_shader_images()`, and records `util_range_add()` on `valid_buffer_range`.
   - **Proof:** `repro_subbuf_matrix` stops at its first case (stock) -> `10/10` PASS on both Intel UHD 617 (Gen9.5, Mesa 26.3.1) and Intel Iris Xe (RPL-P, Gen12, Mesa 26.3.2, independently verified by `@le-birnes`).

2. **`packaging/mesa/patches/02-nir-top-down-constant-pruning-inline.patch`**
   - **Title:** `nir: Inline single-entrypoint non-driver-function shaders top-down with constant pruning`
   - **Fix:** Iteratively inlines single-entrypoint `!driver_functions` shaders top-down with constant folding + dead-CF + DCE between rounds before large dead branches explode IR/RAM (`16k -> 136k+` instructions, `>2 GiB` RAM).

3. **`packaging/mesa/patches/03-brw-ra-sweep-line-interference.patch`**
   - **Title:** `intel/brw: Use O(V log V + E) sweep-line for VGRF live-range interference`
   - **Fix:** Replaces `O(V^2)` pairwise live-range interference scanning in `brw_reg_alloc::build_interference_graph()` with an `O(V log V + E)` sweep-line active set producing the identical interference graph.

4. **`packaging/mesa/patches/04-rusticl-lazy-cso-and-binary-build.patch`**
   - **Title:** `rusticl: Lazy SharedCSOWrapper compilation and skip redundant binary rebuild`
   - **Fix:** Defers `SharedCSOWrapper` backend compilation and `compute_state_object_info()` to first use (`OnceLock`), and skips `clBuildProgram`'s redundant second `rebuild_kernels()` for binary-loaded programs.

### Combined Measured Speedups (Gen9.5 + Gen12)

- **Intel UHD 617 (Gen9.5, Mesa 26.3.1, Premiere `PixelFormatConvert_BiPlanar_Frame`, 16 kernels):**
  - Cold `WithBinary + BuildProgram`: **`91.2 s -> 5.64 s` (16x faster)**
  - Warm `WithBinary + BuildProgram`: **`0.089 s`**
  - Peak RSS: **`621 MiB -> <350 MiB`**
- **Intel Iris Xe (RPL-P, Gen12, Mesa 26.3.2, independent test by `@le-birnes`, Premiere Pro 2027 cold cache):**
  - All **309/309** OpenCL programs compiled with zero errors in **`88 s` cold / `12 s` warm** (stock reached only 119/309 after 313 s)
  - 118 directly comparable programs: **`301 s -> 27.5 s` (10.9x faster)**
  - `TurbulentDisplaceFrac1DKernel` (2 kernels): **`99.4 s -> 0.3 s` (331x faster)**
  - `VRFractalNoiseGPU` (1 kernel): **`26.6 s -> 0.7 s` (38x faster)**
  - `PixelFormatConvert_AYUV_4444_16u_601_To_BGRA_4444_32f` (32 kernels): **`31.7 s -> 4.3 s` (7.4x faster)**
  - `PixelFormatConvert_YUV420_BiPlanarBuffer_FRAME_709` (16 kernels): **`26.0 s -> 4.8 s` (5.4x faster)**
  - Live Premiere Pro 2027 timeline playback with `GPU Acceleration (OpenCL)` renderer verified cleanly.

## 2. Intel ANV Vulkan Wayland WSI Swapchain Flicker Issue

Tracked downstream in `Nico-LaFoucate/Neutron#84`.

- **Title:** `anv/wsi/wayland: Swapchain surface flicker under unordered submits in Substance 3D Modeler (fixed by vk_wsi_disable_unordered_submits=true)`
- **Hardware / Stack:** Intel Iris Xe (`TGL GT2`, PCI `8086:9a49`), Mesa `26.3.2` ANV, native Wayland (`winewayland.drv` + DXVK/Vulkan), Smithay 0.7 Wayland compositor (`neodesk-comp`).
- **Symptom:** Entire application window flickers / blanks rapidly during interactive viewport rendering in Adobe Substance 3D Modeler under ANV Wayland WSI when unordered submits are enabled.
- **Root-Cause Isolation:** Setting `vk_wsi_disable_unordered_submits=true` (`drirc` or env) eliminates the flicker 100% (`0/10` frames flickered) with zero measurable regression on Intel Iris Xe:
  - Photoshop 2027 (4K 16-bit GPU filters + 30x WSI presents, interleaved A/B): `2337 ms` (`false`) vs `2297 ms` (`true`).
  - Premiere Pro 2027 `GPUSniffer` + UI map: `4209 ms` / `7298 ms` (`false`) vs `3264 ms` / `7366 ms` (`true`).
- **Once the owner has filed it:** post the `gitlab.freedesktop.org/mesa/mesa/-/issues/<N>` link on `Nico-LaFoucate/Neutron#84` and the MR links on `le-birnes/LinDobe#164`.
