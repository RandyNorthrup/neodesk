# NeoDesk Wine Runtime (`wine-neodesk`) — Upstream Attribution & Licenses

`wine-neodesk` is NeoDesk OS's unified Windows compatibility runtime combining upstream
**Wine**, **Wine-Staging**, clean **Neutron Wine** (`Nico-LaFoucate/neutron-wine`) patches and
open-source graphics/video translation bridges, curated upstream **Wine / GE-Proton** hotfixes,
and **NeoDesk OS** original patches.

## Component & License Matrix

| Component | Upstream Project | License | Notes |
| --- | --- | --- | --- |
| Wine `11.10` | [WineHQ](https://gitlab.winehq.org/wine/wine) | LGPL-2.1-or-later | Base Win32/WoW64/Wayland/NTsync runtime |
| Wine-Staging `v11.10` | [wine-staging](https://gitlab.winehq.org/wine/wine-staging) | LGPL-2.1-or-later | Staging patchset (excluding `dcomp-DCompositionCreateDevice2` in favor of Neutron's full DComp bridge) |
| Neutron Wine `11.10-269` | [Nico-LaFoucate/neutron-wine](https://github.com/Nico-LaFoucate/neutron-wine) (Nico LaFoucate & Ficus Media Group) | LGPL-2.1-or-later | Clean upstream patches (`dcomp`, `winewayland`, `dwrite`, `d2d1`, `riched20`, `comdlg32`, `dxcore`, `dxdiagn` DX12 + dynamic driver date, HKCR WOW64 inheritance, `NEUTRON_CLIPBOARD_ONE_PROCESS`, `NEUTRON_NATIVE_FILE_MANAGER`, `NEUTRON_FILES_TO_DESKTOP`, `NEUTRON_CXX_MS_UNWIND`, `NEUTRON_WINMM_ID_SIZE`, plus NeoDesk's upstreamed clean-room `mspatcha` PA19, `winhttp`, `taskschd`, `advapi32`, `mshtml`, Intel OpenCL Rusticl, `msi`, and `windows.web` JSON collections) — **strictly excluding** `173-mspatcha-pa19-lindobe-0097` |
| DXVK + `dxvk-dxgi` | [doitsujin/dxvk](https://github.com/doitsujin/dxvk) + Neutron DXGI DirectComposition patches | zlib | Direct3D 8/9/10/11 → Vulkan + DirectComposition swapchain bridge |
| VKD3D-Proton | [HansKristian-Work/vkd3d-proton](https://github.com/HansKristian-Work/vkd3d-proton) + `D3D_FEATURE_LEVEL_1_0_CORE` DirectML patch | LGPL-2.1 | Direct3D 12 → Vulkan + DirectML compute-only device support (Photoshop on-device AI) |
| `libmfx64-gen` | `neutron-wine` (`external/libmfx64-gen`) | LGPL-2.1-or-later | Intel Quick Sync / oneVPL → VA-API bridge (built against MIT oneVPL headers; no Intel binary code) |
| `amfrt64` | `neutron-wine` (`external/amfrt64`) | LGPL-2.1-or-later | AMD AMF → VA-API bridge |
| `dxvk-nvapi` | [jp7677/dxvk-nvapi](https://github.com/jp7677/dxvk-nvapi) | MIT | NVIDIA NVAPI / NVOFAPI translation |
| `nvcuda` / `nvenc` / `wine-nvoptix` | [SveSop](https://github.com/SveSop) | LGPL-2.1 / MIT | NVIDIA CUDA, NVENC/NVDEC, and OptiX bridges |
| `Selawik 1.01` | Microsoft Selawik | SIL OFL 1.1 | Metric-compatible Segoe UI replacement |
| `EmojiOneColor.otf` | [adobe-fonts/emojione-color](https://github.com/adobe-fonts/emojione-color) | CC-BY 4.0 / MIT | Scalable OpenType-SVG color emoji font (satisfies Adobe CoolType script `0x21`) |
| NeoDesk OS Patches (`06`–`40`) | [RandyNorthrup/neodesk](https://github.com/RandyNorthrup/neodesk) | LGPL-2.1-or-later / MIT | `mshtml` `X-UA-Compatible` (`06`), XWayland WebView2 focus/flush/clipping (`07`/`08`), `wow64` `TokenLinkedToken` (`12`), `MSO_BORDEREFFECT_WINDOW_CLASS` shadow suppression (`28`), opt-in perf caches/THP/AVX2 (`29`–`32`), Wayland DirectComposition overlap/sync (`33`), `wow64` `PS_ATTRIBUTE_GROUP_AFFINITY` (`34`), Logitech HID reference-string resolution (`37`), `hnetcfg` empty `IEnumVARIANT` (`38`), `i386` `kernel32` no-SSE export compatibility (`39`), `winebuild` standard PE DOS header (`40`), and DXVK DirectComposition bridges |
| Upstream Wine / GE-Proton Hotfixes (`41`–`45`) | [GloriousEggroll/proton-ge-custom](https://github.com/GloriousEggroll/proton-ge-custom) & WineHQ contributors | LGPL-2.1-or-later | `wintrust` RFC 3161 Authenticode timestamp counter-signers (`41`), `server` owned `/dev/ntsync` mutex abandonment (`42`, Wine-Bug 60417), `ntdll` exiting-`wineserver` reconnect (`43`), `wininet` RFC 6265 `Max-Age`-only cookie persistence (`44`), and `ntdll` `RtlWaitOnAddress` timeout alert consumption (`45`) |

## Clean-Room Policy (`mspatcha.dll`)

NeoDesk strictly excludes Neutron patch `173-mspatcha-pa19-lindobe-0097` (and `LinDobe` patch
`0097`) from both source preparation and binary distribution. Every byte of PA19 PE32 and
>32 MiB delta patching in `wine-neodesk` comes exclusively from NeoDesk's independent
clean-room implementation (upstreamed into Neutron `11.10-260+` as `NEUTRON_MSPATCHA_PA19`,
authored solely from public Microsoft PatchAPI/PE-COFF documentation, MIT-licensed
`jlevere/msdelta` `src/pe/lock_prefixes.rs` — Copyright (c) 2025 Jackson Leverett — and
black-box delta/CRC-32 verification across 3,967 real Adobe Acrobat DC 26.003.22210 patches).

## Trademark Notice

Adobe, Microsoft, Apple, Intel, AMD, and NVIDIA and their respective product names are
trademarks of their respective owners. NeoDesk OS is an independent open-source project and is
not affiliated with or endorsed by any of those companies.
