// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

/*
 * Native NeoDesk Click-to-Run update client bridge (OfficeC2RClient.exe) for Microsoft Office / M365.
 *
 * When a user clicks File -> Account -> Update Options -> Update Now (or Disable/Enable Updates)
 * inside Word, Excel, PowerPoint, Outlook, or OneNote, Office invokes:
 *   C:\Program Files\Common Files\Microsoft Shared\ClickToRun\OfficeC2RClient.exe /update user ...
 *   C:\Program Files\Common Files\Microsoft Shared\ClickToRun\OfficeC2RClient.exe /changesetting UpdatesEnabled=False|True
 *
 * This lightweight PE32+ executable handles `/changesetting UpdatesEnabled=...` directly in the
 * ClickToRun Configuration registry key and delegates `/update ...` to NeoDesk OS's native
 * `neodesk-compat --update-office-prefix` engine so Office updates run cleanly from Microsoft's
 * signed CDN without losing sign-in/activation or displaying broken ClickToRunSvc errors.
 */
#define WIN32_LEAN_AND_MEAN
#include <windows.h>

static int wtolower_ascii(WCHAR c)
{
    return (c >= L'A' && c <= L'Z') ? (c - L'A' + L'a') : c;
}

static int wcontains_ci(const WCHAR *hay, const WCHAR *needle)
{
    if (!hay || !needle || !*needle) return 0;
    for (; *hay; hay++) {
        const WCHAR *h = hay, *n = needle;
        while (*h && *n && wtolower_ascii(*h) == wtolower_ascii(*n)) {
            h++;
            n++;
        }
        if (!*n) return 1;
    }
    return 0;
}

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

static DWORD set_updates_enabled(const WCHAR *val)
{
    HKEY key = NULL;
    LONG rc = RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        L"Software\\Microsoft\\Office\\ClickToRun\\Configuration",
        0, NULL, 0, KEY_SET_VALUE | KEY_WOW64_64KEY, NULL, &key, NULL);
    if (rc != ERROR_SUCCESS) return (DWORD)rc;
    rc = RegSetValueExW(
        key, L"UpdatesEnabled", 0, REG_SZ,
        (const BYTE *)val, (DWORD)((wlen(val) + 1) * sizeof(WCHAR)));
    RegCloseKey(key);
    return (DWORD)rc;
}

int WINAPI wWinMainCRTStartup(void)
{
    const WCHAR *cmd = GetCommandLineW();
    if (!cmd) ExitProcess(0);

    if (wcontains_ci(cmd, L"/changesetting")) {
        if (wcontains_ci(cmd, L"updatesenabled=false") || wcontains_ci(cmd, L"updatesenabled=0")) {
            ExitProcess(set_updates_enabled(L"False"));
        }
        if (wcontains_ci(cmd, L"updatesenabled=true") || wcontains_ci(cmd, L"updatesenabled=1")) {
            ExitProcess(set_updates_enabled(L"True"));
        }
        ExitProcess(0);
    }

    if (wcontains_ci(cmd, L"/update")) {
        WCHAR pfx[1024];
        WCHAR args[2048];
        STARTUPINFOW si;
        PROCESS_INFORMATION pi;
        DWORD n = GetEnvironmentVariableW(L"WINEPREFIX", pfx, 1024);

        args[0] = 0;
        wappend(args, 2048, L"\"Z:\\usr\\bin\\neodesk-compat\" --update-office-prefix");
        if (n > 0 && n < 1024) {
            wappend(args, 2048, L" \"");
            wappend(args, 2048, pfx);
            wappend(args, 2048, L"\"");
        }
        if (wcontains_ci(cmd, L"displaylevel=false")) {
            wappend(args, 2048, L" --quiet");
        }

        zero_bytes(&si, sizeof(si));
        si.cb = sizeof(si);
        zero_bytes(&pi, sizeof(pi));

        if (CreateProcessW(L"Z:\\usr\\bin\\neodesk-compat", args, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi)) {
            DWORD exit_code = 0;
            WaitForSingleObject(pi.hProcess, INFINITE);
            GetExitCodeProcess(pi.hProcess, &exit_code);
            CloseHandle(pi.hProcess);
            CloseHandle(pi.hThread);
            ExitProcess(exit_code);
        }
        ExitProcess(1);
    }

    ExitProcess(0);
}
