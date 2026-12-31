#!/usr/bin/env bash
# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup
# Build NeoDesk OS universal x86_64 Windows compatibility shims cleanly from source
# using host clang (--target=x86_64-pc-windows-msvc) + lld-link + Wine headers.
# Zero mingw cross-compiler required.
#
# Usage: build.sh <output_dir> [wine_ole32_dll] [wine_include_dir]
set -euo pipefail

OUT_DIR="${1:?usage: build.sh <output_dir> [wine_ole32_dll] [wine_include_dir]}"
WINE_OLE32="${2:-/usr/lib/wine/x86_64-windows/ole32.dll}"
WINE_INC="${3:-/usr/include/wine}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

if [ ! -f "$WINE_OLE32" ]; then
    echo "error: Wine builtin ole32.dll not found at $WINE_OLE32" >&2
    exit 1
fi

LLD_LINK=""
if command -v lld-link >/dev/null 2>&1; then
    LLD_LINK="$(command -v lld-link)"
else
    LLD_LINK="$(find "${RUSTUP_HOME:-$HOME/.rustup}" /usr/lib/rustlib -name lld-link -type f 2>/dev/null | head -n 1 || true)"
fi
if [ -z "$LLD_LINK" ]; then
    echo "error: lld-link not found (install lld or rustup)" >&2
    exit 1
fi

TMP_BUILD="$(mktemp -d)"
trap 'rm -rf "$TMP_BUILD"' EXIT

CFLAGS=(
    --target=x86_64-pc-windows-msvc
    -O2
    -fno-stack-protector
    -mno-stack-arg-probe
    -fno-builtin
    -D_WIN64
    -D__WIN64__
    -isystem "$WINE_INC/windows"
    -isystem "$WINE_INC/msvcrt"
)

# Minimal _fltused definition for freestanding MSVC-target objects using float math
printf 'int _fltused = 0;\n' > "$TMP_BUILD/flt.c"
clang "${CFLAGS[@]}" -c "$TMP_BUILD/flt.c" -o "$TMP_BUILD/flt.obj"

# Generate import libraries from standard Windows DLLs needed by our shims
cat > "$TMP_BUILD/kernel32.def" <<'EOF'
LIBRARY kernel32.dll
EXPORTS
    AcquireSRWLockExclusive
    CloseHandle
    CreateDirectoryA
    CreateDirectoryW
    CreateFileA
    CreateFileW
    DeleteCriticalSection
    DeleteFileA
    DisableThreadLibraryCalls
    EnterCriticalSection
    FindClose
    FindFirstFileA
    FindFirstFileW
    FindNextFileA
    FindNextFileW
    FlushInstructionCache
    GetCurrentProcess
    GetCurrentThreadId
    GetEnvironmentVariableA
    GetEnvironmentVariableW
    GetFileAttributesW
    GetFileInformationByHandle
    GetFileSize
    GetFileSizeEx
    GetLastError
    GetLocalTime
    GetModuleFileNameA
    GetModuleHandleA
    GetModuleHandleExA
    GetModuleHandleW
    GetProcAddress
    GetProcessHeap
    GetSystemDirectoryW
    GetSystemTimeAsFileTime
    GetTempPathW
    GetTickCount64
    GetUserDefaultLocaleName
    HeapAlloc
    HeapFree
    HeapReAlloc
    InitializeCriticalSection
    IsBadReadPtr
    IsBadStringPtrW
    K32EnumProcessModules
    K32GetModuleBaseNameA
    LeaveCriticalSection
    LoadLibraryA
    LoadLibraryW
    LocalAlloc
    LocalFree
    MultiByteToWideChar
    OutputDebugStringA
    ReadFile
    ReleaseSRWLockExclusive
    SetEvent
    SetLastError
    SetThreadpoolTimer
    VirtualProtect
    WideCharToMultiByte
    WriteFile
    lstrcmpW
    lstrcmpiA
    lstrcmpiW
    lstrcpyA
    lstrcpyW
    lstrcpynW
    lstrlenW
EOF

cat > "$TMP_BUILD/user32.def" <<'EOF'
LIBRARY user32.dll
EXPORTS
    CallWindowProcW
    DefWindowProcW
    EnumThreadWindows
    GetActiveWindow
    GetAncestor
    GetClassNameW
    GetForegroundWindow
    GetMonitorInfoW
    GetPropW
    GetWindowLongPtrW
    GetWindowLongW
    GetWindowThreadProcessId
    IsWindow
    MonitorFromPoint
    RemovePropW
    SetPropW
    SetWindowLongPtrW
    ShowWindow
    wsprintfA
    wvsprintfA
EOF

cat > "$TMP_BUILD/msvcrt.def" <<'EOF'
LIBRARY msvcrt.dll
EXPORTS
    _stricmp
    _wcsicmp
    memcmp
    memcpy
    memmove
    memset
    snprintf
    strchr
    strcmp
    strlen
    strncmp
    strrchr
    strstr
    strtoul
    wcschr
    wcsncmp
    wcsrchr
    wcsstr
EOF

"$LLD_LINK" /lib /machine:x64 /def:"$TMP_BUILD/kernel32.def" /out:"$TMP_BUILD/kernel32.lib" >/dev/null
"$LLD_LINK" /lib /machine:x64 /def:"$TMP_BUILD/user32.def" /out:"$TMP_BUILD/user32.lib" >/dev/null
"$LLD_LINK" /lib /machine:x64 /def:"$TMP_BUILD/msvcrt.def" /out:"$TMP_BUILD/msvcrt.lib" >/dev/null

mkdir -p "$OUT_DIR"

# 1. Signature-blanked copy of Wine's builtin ole32.dll -> ole32_wine.dll
cp -f "$WINE_OLE32" "$OUT_DIR/ole32_wine.dll"
chmod 644 "$OUT_DIR/ole32_wine.dll"
python3 - "$OUT_DIR/ole32_wine.dll" <<'PY'
import sys
p = sys.argv[1]
data = bytearray(open(p, "rb").read())
sig = b"Wine builtin DLL"
if data[64:80] == sig:
    data[64:80] = b"neodesk-nativDLL"
    open(p, "wb").write(data)
PY

# 2. Generate ole32.def forwarding all 300+ exports to ole32_wine / combase
python3 "$SCRIPT_DIR/gen-def.py" "$WINE_OLE32" "$TMP_BUILD/ole32.def"

# 3. Compile ole32.dll + universal AppInit neodesk_compat_shim.dll
clang "${CFLAGS[@]}" -c "$SCRIPT_DIR/shim.c" -o "$TMP_BUILD/shim.obj"
"$LLD_LINK" /dll /nodefaultlib /entry:DllMain /def:"$TMP_BUILD/ole32.def" \
    /out:"$OUT_DIR/ole32.dll" \
    "$TMP_BUILD/shim.obj" "$TMP_BUILD/flt.obj" \
    "$TMP_BUILD/kernel32.lib" "$TMP_BUILD/user32.lib" "$TMP_BUILD/msvcrt.lib" >/dev/null
cp -f "$OUT_DIR/ole32.dll" "$OUT_DIR/neodesk_compat_shim.dll"

# 4. Compile honest sppc.dll
clang "${CFLAGS[@]}" -c "$SCRIPT_DIR/sppc.c" -o "$TMP_BUILD/sppc.obj"
"$LLD_LINK" /dll /nodefaultlib /entry:DllMain \
    /out:"$OUT_DIR/sppc.dll" \
    "$TMP_BUILD/sppc.obj" "$TMP_BUILD/flt.obj" \
    "$TMP_BUILD/kernel32.lib" "$TMP_BUILD/user32.lib" "$TMP_BUILD/msvcrt.lib" >/dev/null

# 5. Compile neodesk_uia.dll (CLSID_CUIAutomationRegistrar + CLSID_InkDisp)
cat > "$TMP_BUILD/guids.c" <<'EOF'
#define INITGUID
#include <windows.h>
#include <unknwn.h>
#include <oaidl.h>
EOF
clang "${CFLAGS[@]}" -c "$TMP_BUILD/guids.c" -o "$TMP_BUILD/guids.obj"
clang "${CFLAGS[@]}" -c "$SCRIPT_DIR/uia.c" -o "$TMP_BUILD/uia.obj"
"$LLD_LINK" /dll /nodefaultlib /entry:DllMain \
    /out:"$OUT_DIR/neodesk_uia.dll" \
    "$TMP_BUILD/uia.obj" "$TMP_BUILD/guids.obj" \
    "$TMP_BUILD/kernel32.lib" "$TMP_BUILD/msvcrt.lib" >/dev/null

# 6. Compile AppVIsvSubsystems64.dll direct-disk Click-to-Run bridge
clang "${CFLAGS[@]}" -c "$SCRIPT_DIR/appv_bridge.c" -o "$TMP_BUILD/appv_bridge.obj"
"$LLD_LINK" /dll /nodefaultlib /entry:DllMain \
    /out:"$OUT_DIR/AppVIsvSubsystems64.dll" \
    "$TMP_BUILD/appv_bridge.obj" >/dev/null

# 6b. Compile clean-room Windows 10/11 WebAuthn shim (`webauthn.dll`)
clang "${CFLAGS[@]}" -c "$SCRIPT_DIR/webauthn.c" -o "$TMP_BUILD/webauthn.obj"
"$LLD_LINK" /dll /nodefaultlib /entry:DllMain \
    /out:"$OUT_DIR/webauthn.dll" \
    "$TMP_BUILD/webauthn.obj" >/dev/null

# 7. Compile OfficeC2RClient.exe native Click-to-Run update client bridge
cat > "$TMP_BUILD/advapi32.def" <<'EOF'
LIBRARY advapi32.dll
EXPORTS
    RegCreateKeyExW
    RegSetValueExW
    RegCloseKey
EOF
"$LLD_LINK" /lib /machine:x64 /def:"$TMP_BUILD/advapi32.def" /out:"$TMP_BUILD/advapi32.lib" >/dev/null
cat > "$TMP_BUILD/c2r_kernel32.def" <<'EOF'
LIBRARY kernel32.dll
EXPORTS
    CloseHandle
    CreateProcessW
    ExitProcess
    GetCommandLineW
    GetEnvironmentVariableW
    GetExitCodeProcess
    WaitForSingleObject
EOF
"$LLD_LINK" /lib /machine:x64 /def:"$TMP_BUILD/c2r_kernel32.def" /out:"$TMP_BUILD/c2r_kernel32.lib" >/dev/null
clang "${CFLAGS[@]}" -c "$SCRIPT_DIR/office_c2r_client.c" -o "$TMP_BUILD/office_c2r_client.obj"
"$LLD_LINK" /subsystem:windows /nodefaultlib /entry:wWinMainCRTStartup \
    /out:"$OUT_DIR/OfficeC2RClient.exe" \
    "$TMP_BUILD/office_c2r_client.obj" \
    "$TMP_BUILD/c2r_kernel32.lib" "$TMP_BUILD/advapi32.lib" >/dev/null

# 8. Compile native Win32 console PE32+ package manager bridges (`winget.exe` & `choco.exe`)
clang "${CFLAGS[@]}" -DPKGMGR_TARGET_WINGET -c "$SCRIPT_DIR/pkgmgr_bridge.c" -o "$TMP_BUILD/winget_bridge.obj"
"$LLD_LINK" /subsystem:console /nodefaultlib /entry:wmainCRTStartup \
    /out:"$OUT_DIR/winget.exe" \
    "$TMP_BUILD/winget_bridge.obj" \
    "$TMP_BUILD/c2r_kernel32.lib" >/dev/null

clang "${CFLAGS[@]}" -DPKGMGR_TARGET_CHOCO -c "$SCRIPT_DIR/pkgmgr_bridge.c" -o "$TMP_BUILD/choco_bridge.obj"
"$LLD_LINK" /subsystem:console /nodefaultlib /entry:wmainCRTStartup \
    /out:"$OUT_DIR/choco.exe" \
    "$TMP_BUILD/choco_bridge.obj" \
    "$TMP_BUILD/c2r_kernel32.lib" >/dev/null

rm -f "$OUT_DIR"/*.lib "$OUT_DIR"/*.exp
chmod 644 "$OUT_DIR"/*.dll
chmod 755 "$OUT_DIR/OfficeC2RClient.exe" "$OUT_DIR/winget.exe" "$OUT_DIR/choco.exe"
ls -lh "$OUT_DIR"/*.dll "$OUT_DIR/OfficeC2RClient.exe" "$OUT_DIR/winget.exe" "$OUT_DIR/choco.exe"
