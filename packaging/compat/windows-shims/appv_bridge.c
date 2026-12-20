// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

/*
 * Direct-disk Click-to-Run AppVIsvSubsystems64 bridge for NeoDesk OS.
 *
 * When a Microsoft Office Click-to-Run package is unpacked natively onto disk
 * by neodesk-compat (with its VFS trees mirrored into their real locations),
 * Office executables still statically import 6 helper entry points from
 * AppVIsvSubsystems64.dll. Returning non-virtualized (0) lets Office read its
 * real on-disk files and registry cleanly without requiring the Windows App-V
 * kernel filter driver.
 */
typedef unsigned int DWORD;
typedef int BOOL;
typedef void *PVOID;

BOOL __stdcall DllMain(PVOID h, DWORD reason, PVOID reserved)
{
    (void)h;
    (void)reason;
    (void)reserved;
    return 1;
}

__declspec(dllexport) int APIExportForDetours(void) { return 0; }
__declspec(dllexport) int CurrentThreadIsVirtualized(void) { return 0; }
__declspec(dllexport) int RequestUnhookedFunctionList(void) { return 0; }
__declspec(dllexport) int VirtualizeCurrentProcess(void) { return 0; }
__declspec(dllexport) int VirtualizeCurrentThread(void) { return 0; }
__declspec(dllexport) int IsProcessHooked(void) { return 0; }
