# NeoDesk Wine Runtime (`wine-neodesk`) — Upstream Attribution & Licenses

`wine-neodesk` is NeoDesk OS's unified Windows compatibility runtime combining upstream
**Wine**, **Wine-Staging**, clean **Neutron Wine** (`Nico-LaFoucate/neutron-wine`) patches and
open-source graphics/video translation bridges, and **NeoDesk OS** original patches — including
NeoDesk's 100% clean-room `mspatcha.dll` PA19 PE32 + >32 MiB delta engine.

## Component & License Matrix

| Component | Upstream Project | License | Notes |
| --- | --- | --- | --- |
| Wine `11.10` | [WineHQ](https://gitlab.winehq.org/wine/wine) | LGPL-2.1-or-later | Base Win32/WoW64/Wayland/NTsync runtime |
| Wine-Staging `v11.10` | [wine-staging](https://gitlab.winehq.org/wine/wine-staging) | LGPL-2.1-or-later | Staging patchset (excluding `dcomp-DCompositionCreateDevice2` in favor of Neutron's full DComp bridge) |
| Neutron Wine `11.10-256` | [Nico-LaFoucate/neutron-wine](https://github.com/Nico-LaFoucate/neutron-wine) (Nico LaFoucate & Ficus Media Group) | LGPL-2.1-or-later | 582 clean patches (`dcomp`, `winewayland`, `dwrite`, `d2d1`, `riched20`, `comdlg32`, `dxcore`, etc.) — **strictly excluding** `173-mspatcha-pa19-lindobe-0097` |
| DXVK + `dxvk-dxgi` | [doitsujin/dxvk](https://github.com/doitsujin/dxvk) + Neutron DXGI DirectComposition patches | zlib | Direct3D 8/9/10/11 → Vulkan + DirectComposition swapchain bridge |
| VKD3D-Proton | [HansKristian-Work/vkd3d-proton](https://github.com/HansKristian-Work/vkd3d-proton) | LGPL-2.1 | Direct3D 12 → Vulkan |
| `libmfx64-gen` | `neutron-wine` (`external/libmfx64-gen`) | LGPL-2.1-or-later | Intel Quick Sync / oneVPL → VA-API bridge (built against MIT oneVPL headers; no Intel binary code) |
| `amfrt64` | `neutron-wine` (`external/amfrt64`) | LGPL-2.1-or-later | AMD AMF → VA-API bridge |
| `dxvk-nvapi` | [jp7677/dxvk-nvapi](https://github.com/jp7677/dxvk-nvapi) | MIT | NVIDIA NVAPI / NVOFAPI translation |
| `nvcuda` / `nvenc` / `wine-nvoptix` | [SveSop](https://github.com/SveSop) | LGPL-2.1 / MIT | NVIDIA CUDA, NVENC/NVDEC, and OptiX bridges |
| `Selawik 1.01` | Microsoft Selawik | SIL OFL 1.1 | Metric-compatible Segoe UI replacement |
| `EmojiOneColor.otf` | [adobe-fonts/emojione-color](https://github.com/adobe-fonts/emojione-color) | CC-BY 4.0 / MIT | Scalable OpenType-SVG color emoji font (satisfies Adobe CoolType script `0x21`) |
| NeoDesk OS Patches (`06`–`27`) | [RandyNorthrup/neodesk](https://github.com/RandyNorthrup/neodesk) | LGPL-2.1-or-later / MIT | Clean-room `mspatcha` PA19 PE32 + >32 MiB engine & `NormalizeFileForPatchSignature` (`16`, with LOCK-prefix restoration ported from MIT `jlevere/msdelta`, Copyright (c) 2025 Jackson Leverett), `winhttp` `gzip_fill_buffer` offset & per-flag decompression fix (`14`), AGS `taskschd`/`advapi32`/`wow64` (`09`/`10`/`12`), `mshtml` `file://` script `onload` & `X-UA-Compatible` (`06`/`13`), XWayland WebView2 focus/flush/clipping (`07`/`08`), Mesa Rusticl Intel OpenCL presentation (`17` — sub-buffer image, NIR inliner, Intel brw RA, and Rusticl lazy CSO root fixes live natively in `opencl-mesa-neodesk`), Wayland `wp_viewport` `out_of_buffer` (`20`) & pure-WoW64 reader-thread (`21`), D2D1 `PushLayer` stencil params (`22`), `ntdll` clang alignment (`23`), `win32u` scaled layered alpha (`24`), `ntdll` WoW64 LAA default & top-down guard (`25`), `msi` `query_feature_state` registry keypath classification (`26`), and `windows.web` `Windows.Data.Json` `IVector`/`IMap`/`IIterable`/`IJsonValue`/`IStringable`/`Stringify` (`27`) |

## Clean-Room Policy (`mspatcha.dll`)

NeoDesk strictly excludes Neutron patch `173-mspatcha-pa19-lindobe-0097` (and `LinDobe` patch
`0097`) from both source preparation and binary distribution. Every byte of PA19 PE32 and
>32 MiB delta patching in `wine-neodesk` comes exclusively from NeoDesk's independent
clean-room implementation in `packaging/wine/patches/16-mspatcha-pe32.patch` (authored solely
from public Microsoft PatchAPI/PE-COFF documentation, MIT-licensed `jlevere/msdelta`
`src/pe/lock_prefixes.rs` — Copyright (c) 2025 Jackson Leverett — and black-box delta/CRC-32
verification across 3,967 real Adobe Acrobat DC 26.003.22210 patches).

## Trademark Notice

Adobe, Microsoft, Apple, Intel, AMD, and NVIDIA and their respective product names are
trademarks of their respective owners. NeoDesk OS is an independent open-source project and is
not affiliated with or endorsed by any of those companies.
