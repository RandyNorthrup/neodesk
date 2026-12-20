// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

/*
 * Native NeoDesk Win32 console PE32+ package manager bridge (`winget.exe` / `choco.exe`).
 *
 * Staged automatically into `C:\Windows\System32\` of every NeoDesk Windows prefix so Windows
 * scripts, installers, cmd.exe, and Windows PowerShell sessions calling `winget` or `choco`
 * transparently invoke NeoDesk OS's native `/usr/bin/neodesk-compat` package manager engine
 * with full stdout/stderr/stdin inheritance and exact exit code propagation.
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>

#ifdef PKGMGR_TARGET_CHOCO
#define PKGMGR_PREFIX L"\"Z:\\usr\\bin\\neodesk-compat\" --choco"
#else
#define PKGMGR_PREFIX L"\"Z:\\usr\\bin\\neodesk-compat\" --winget"
#endif

static void zero_bytes(void *ptr, size_t n)
{
    volatile unsigned char *p = (volatile unsigned char *)ptr;
    for (size_t i = 0; i < n; i++) p[i] = 0;
}

static size_t wlen(const WCHAR *s)
{
    size_t n = 0;
    while (s && s[n]) n++;
    return n;
}

static void wappend(WCHAR *dst, size_t cap, const WCHAR *src)
{
    size_t len = wlen(dst);
    size_t i = 0;
    if (len >= cap) return;
    while (src && src[i] && len + i + 1 < cap) {
        dst[len + i] = src[i];
        i++;
    }
    dst[len + i] = 0;
}

static const WCHAR *skip_argv0(const WCHAR *cmd)
{
    if (!cmd) return L"";
    while (*cmd == L' ' || *cmd == L'\t') cmd++;
    if (*cmd == L'"') {
        cmd++;
        while (*cmd && *cmd != L'"') cmd++;
        if (*cmd == L'"') cmd++;
    } else {
        while (*cmd && *cmd != L' ' && *cmd != L'\t') cmd++;
    }
    while (*cmd == L' ' || *cmd == L'\t') cmd++;
    return cmd;
}

int WINAPI wmainCRTStartup(void)
{
    const WCHAR *rest = skip_argv0(GetCommandLineW());
    WCHAR args[8192];
    STARTUPINFOW si;
    PROCESS_INFORMATION pi;

    args[0] = 0;
    wappend(args, 8192, PKGMGR_PREFIX);
    if (rest && *rest) {
        wappend(args, 8192, L" ");
        wappend(args, 8192, rest);
    }

    zero_bytes(&si, sizeof(si));
    si.cb = sizeof(si);
    zero_bytes(&pi, sizeof(pi));

    if (CreateProcessW(L"Z:\\usr\\bin\\neodesk-compat", args, NULL, NULL, TRUE, 0, NULL, NULL, &si, &pi)) {
        DWORD exit_code = 0;
        WaitForSingleObject(pi.hProcess, INFINITE);
        GetExitCodeProcess(pi.hProcess, &exit_code);
        CloseHandle(pi.hProcess);
        CloseHandle(pi.hThread);
        ExitProcess(exit_code);
    }
    ExitProcess(1);
}
