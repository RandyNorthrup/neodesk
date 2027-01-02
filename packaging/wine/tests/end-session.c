// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

/* Tests Windows session-end behavior for #434:
 *   --api                      verify ShutdownBlockReasonCreate/Destroy/Query against the Windows 11 contract
 *   --tray <state_dir>         run a background window (configurable via flag files in <state_dir>)
 *   --console-user32 <dir>     run a console handler with user32.dll loaded (must get NO console event)
 *   --child <hwnd_hex>         helper mode used by --api to verify cross-process Query / Create / Destroy
 *   (-DCONSOLE_ONLY) --console <state_dir>  pure console app without user32.dll testing CTRL_LOGOFF/SHUTDOWN_EVENT
 */

#ifndef UNICODE
#define UNICODE
#endif
#ifndef _UNICODE
#define _UNICODE
#endif
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>

#ifdef CONSOLE_ONLY

static WCHAR g_con_dir[MAX_PATH];
static BOOL g_con_hang = FALSE;

static void con_append(const char *line)
{
    WCHAR path[MAX_PATH];
    FILE *f;
    swprintf(path, ARRAYSIZE(path), L"%ls\\events.log", g_con_dir);
    f = _wfopen(path, L"a");
    if (f)
    {
        fprintf(f, "%s\n", line);
        fflush(f);
        fclose(f);
    }
}

static BOOL WINAPI con_ctrl_handler(DWORD event)
{
    char line[128];
    snprintf(line, sizeof(line), "CTRL_EVENT=%lu tick=%lu", (unsigned long)event, (unsigned long)GetTickCount());
    con_append(line);
    if (g_con_hang)
    {
        Sleep(12000);
    }
    return TRUE;
}

int wmain(int argc, wchar_t **argv)
{
    WCHAR path[MAX_PATH];
    FILE *f;

    if (argc < 3 || wcscmp(argv[1], L"--console") != 0)
    {
        fprintf(stderr, "usage: end-session-console.exe --console <state_dir>\n");
        return 2;
    }
    lstrcpynW(g_con_dir, argv[2], ARRAYSIZE(g_con_dir));
    swprintf(path, ARRAYSIZE(path), L"%ls\\hang-ctrl", g_con_dir);
    g_con_hang = GetFileAttributesW(path) != INVALID_FILE_ATTRIBUTES;

    /* Ignore CTRL_C_EVENT to verify ConsoleFlags & 1 does NOT block CTRL_LOGOFF/SHUTDOWN_EVENT. */
    SetConsoleCtrlHandler(NULL, TRUE);
    SetConsoleCtrlHandler(con_ctrl_handler, TRUE);

    swprintf(path, ARRAYSIZE(path), L"%ls\\ready", g_con_dir);
    f = _wfopen(path, L"w");
    if (f)
    {
        fprintf(f, "%lu\n", (unsigned long)GetCurrentProcessId());
        fflush(f);
        fclose(f);
    }

    for (;;)
        Sleep(1000);
    return 0;
}

#else

typedef BOOL (WINAPI *pShutdownBlockReasonCreate_t)(HWND, LPCWSTR);
typedef BOOL (WINAPI *pShutdownBlockReasonDestroy_t)(HWND);
typedef BOOL (WINAPI *pShutdownBlockReasonQuery_t)(HWND, LPWSTR, DWORD *);

static pShutdownBlockReasonCreate_t pCreate;
static pShutdownBlockReasonDestroy_t pDestroy;
static pShutdownBlockReasonQuery_t pQuery;
static int failures = 0;

static void check_cond(int cond, const char *fmt, ...)
{
    if (!cond)
    {
        va_list ap;
        failures++;
        fprintf(stderr, "FAIL: ");
        va_start(ap, fmt);
        vfprintf(stderr, fmt, ap);
        va_end(ap);
        fprintf(stderr, "\n");
    }
}

static int load_apis(void)
{
    HMODULE u32 = GetModuleHandleW(L"user32.dll");
    if (!u32) u32 = LoadLibraryW(L"user32.dll");
    pCreate = (pShutdownBlockReasonCreate_t)(void *)GetProcAddress(u32, "ShutdownBlockReasonCreate");
    pDestroy = (pShutdownBlockReasonDestroy_t)(void *)GetProcAddress(u32, "ShutdownBlockReasonDestroy");
    pQuery = (pShutdownBlockReasonQuery_t)(void *)GetProcAddress(u32, "ShutdownBlockReasonQuery");
    check_cond(pCreate != NULL, "ShutdownBlockReasonCreate missing from user32.dll");
    check_cond(pDestroy != NULL, "ShutdownBlockReasonDestroy missing from user32.dll");
    check_cond(pQuery != NULL, "ShutdownBlockReasonQuery missing from user32.dll");
    return pCreate && pDestroy && pQuery;
}

static DWORD WINAPI same_proc_thread(LPVOID param)
{
    HWND hwnd = (HWND)param;
    BOOL ok;
    DWORD err;

    SetLastError(0);
    ok = pCreate(hwnd, L"From worker thread");
    err = GetLastError();
    check_cond(ok == 1 && err == 0, "other thread Create: ok=%d err=%lu", ok, (unsigned long)err);

    SetLastError(0);
    ok = pDestroy(hwnd);
    err = GetLastError();
    check_cond(ok == 1 && err == 0, "other thread Destroy: ok=%d err=%lu", ok, (unsigned long)err);
    return 0;
}

static int run_child_check(HWND parent_hwnd)
{
    WCHAR buf[128];
    DWORD len = 128, err;
    BOOL ok;

    if (!load_apis()) return 1;

    SetLastError(0);
    ok = pQuery(parent_hwnd, buf, &len);
    err = GetLastError();
    check_cond(ok == 1 && len == 18 && wcscmp(buf, L"Cross-proc reason") == 0,
               "cross-proc Query: ok=%d err=%lu len=%lu", ok, (unsigned long)err, (unsigned long)len);

    SetLastError(0);
    ok = pCreate(parent_hwnd, L"Hijack");
    err = GetLastError();
    check_cond(ok == ERROR_ACCESS_DENIED && err == 0,
               "cross-proc Create: expected ok=5 err=0, got ok=%d err=%lu", ok, (unsigned long)err);

    SetLastError(0);
    ok = pDestroy(parent_hwnd);
    err = GetLastError();
    check_cond(ok == ERROR_ACCESS_DENIED && err == 0,
               "cross-proc Destroy: expected ok=5 err=0, got ok=%d err=%lu", ok, (unsigned long)err);

    return failures ? 1 : 0;
}

static int run_api_tests(const wchar_t *self_exe)
{
    WNDCLASSW wc;
    HWND hwnd, child, msg_hwnd, desktop;
    WCHAR buf[300], s256[257], s257[258];
    DWORD len, err, exit_code = 1;
    BOOL ok;
    HANDLE th;
    STARTUPINFOW si;
    PROCESS_INFORMATION pi;
    WCHAR cmdline[1024];

    if (!load_apis()) return 1;

    memset(&wc, 0, sizeof(wc));
    wc.lpfnWndProc = DefWindowProcW;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"NeoDeskEndSessionApiTest";
    RegisterClassW(&wc);

    hwnd = CreateWindowExW(0, wc.lpszClassName, L"HiddenTop", WS_OVERLAPPEDWINDOW,
                           0, 0, 100, 100, NULL, NULL, wc.hInstance, NULL);
    child = CreateWindowExW(0, L"STATIC", L"Child", WS_CHILD,
                            0, 0, 20, 20, hwnd, NULL, wc.hInstance, NULL);
    msg_hwnd = CreateWindowExW(0, wc.lpszClassName, L"MsgOnly", 0,
                               0, 0, 0, 0, HWND_MESSAGE, NULL, wc.hInstance, NULL);
    desktop = GetDesktopWindow();

    /* 1. Invalid / NULL hwnd and NULL reason */
    SetLastError(0);
    ok = pCreate(NULL, L"bad");
    err = GetLastError();
    check_cond(ok == 0 && err == ERROR_INVALID_WINDOW_HANDLE, "Create(NULL): ok=%d err=%lu", ok, (unsigned long)err);

    SetLastError(0);
    ok = pCreate(hwnd, NULL);
    err = GetLastError();
    check_cond(ok == 0 && err == ERROR_INVALID_PARAMETER, "Create(NULL reason): ok=%d err=%lu", ok, (unsigned long)err);

    /* 2. Query / Destroy when nothing set */
    len = 64;
    SetLastError(0);
    ok = pQuery(hwnd, buf, &len);
    err = GetLastError();
    check_cond(ok == 0 && err == ERROR_INVALID_PARAMETER && len == 0,
               "Query unset: ok=%d err=%lu len=%lu", ok, (unsigned long)err, (unsigned long)len);

    SetLastError(0);
    ok = pDestroy(hwnd);
    err = GetLastError();
    check_cond(ok == 0 && err == ERROR_INVALID_PARAMETER, "Destroy unset: ok=%d err=%lu", ok, (unsigned long)err);

    /* 3. Empty string is accepted and Query(NULL) returns 1 (NUL) */
    SetLastError(0);
    ok = pCreate(hwnd, L"");
    check_cond(ok == 1, "Create(empty): ok=%d err=%lu", ok, (unsigned long)GetLastError());
    len = 99;
    ok = pQuery(hwnd, NULL, &len);
    check_cond(ok == 1 && len == 1, "Query(NULL) empty: ok=%d len=%lu", ok, (unsigned long)len);

    /* 4. Overwrite, NULL-buffer sizing, small-buffer truncation (returns 1!), zero-size error */
    ok = pCreate(hwnd, L"Saving project");
    check_cond(ok == 1, "Create(text): ok=%d", ok);

    len = 0;
    ok = pQuery(hwnd, NULL, &len);
    check_cond(ok == 1 && len == 15, "Query(NULL) text: ok=%d len=%lu", ok, (unsigned long)len);

    SetLastError(0);
    ok = pQuery(hwnd, buf, NULL);
    err = GetLastError();
    check_cond(ok == 0 && err == ERROR_INVALID_PARAMETER, "Query(size=NULL): ok=%d err=%lu", ok, (unsigned long)err);

    len = 0;
    SetLastError(0);
    ok = pQuery(hwnd, buf, &len);
    err = GetLastError();
    check_cond(ok == 0 && err == ERROR_INVALID_PARAMETER, "Query(buf,*size=0): ok=%d err=%lu", ok, (unsigned long)err);

    len = 1;
    buf[0] = L'X';
    ok = pQuery(hwnd, buf, &len);
    check_cond(ok == 1 && len == 15 && buf[0] == 0, "Query(*size=1): ok=%d len=%lu ch=%u", ok, (unsigned long)len, buf[0]);

    len = 7;
    ok = pQuery(hwnd, buf, &len);
    check_cond(ok == 1 && len == 15 && wcscmp(buf, L"Saving") == 0,
               "Query(small=7): ok=%d len=%lu", ok, (unsigned long)len);

    len = 64;
    ok = pQuery(hwnd, buf, &len);
    check_cond(ok == 1 && len == 15 && wcscmp(buf, L"Saving project") == 0,
               "Query(full): ok=%d len=%lu", ok, (unsigned long)len);

    /* 5. Length limit: 256 accepted; 257 rejected AND old text preserved */
    wmemset(s256, L'a', 256); s256[256] = 0;
    wmemset(s257, L'b', 257); s257[257] = 0;
    ok = pCreate(hwnd, s256);
    check_cond(ok == 1, "Create(256): ok=%d", ok);
    len = 0;
    ok = pQuery(hwnd, NULL, &len);
    check_cond(ok == 1 && len == 257, "Query(256): ok=%d len=%lu", ok, (unsigned long)len);

    SetLastError(0);
    ok = pCreate(hwnd, s257);
    err = GetLastError();
    check_cond(ok == 0 && err == ERROR_INVALID_PARAMETER, "Create(257): ok=%d err=%lu", ok, (unsigned long)err);
    len = 300;
    ok = pQuery(hwnd, buf, &len);
    check_cond(ok == 1 && len == 257 && wcscmp(buf, s256) == 0, "Create(257) preserved 256");

    /* 6. Child window rejected, message-only window accepted, desktop returns 5 with err=0 */
    SetLastError(0);
    ok = pCreate(child, L"child");
    err = GetLastError();
    check_cond(ok == 0 && err == ERROR_INVALID_PARAMETER, "Create(child): ok=%d err=%lu", ok, (unsigned long)err);

    ok = pCreate(msg_hwnd, L"msg-only");
    check_cond(ok == 1, "Create(HWND_MESSAGE): ok=%d", ok);
    ok = pDestroy(msg_hwnd);
    check_cond(ok == 1, "Destroy(HWND_MESSAGE): ok=%d", ok);

    SetLastError(0);
    ok = pCreate(desktop, L"desk");
    err = GetLastError();
    check_cond(ok == ERROR_ACCESS_DENIED && err == 0, "Create(desktop): ok=%d err=%lu", ok, (unsigned long)err);

    SetLastError(0);
    ok = pDestroy(desktop);
    err = GetLastError();
    check_cond(ok == ERROR_ACCESS_DENIED && err == 0, "Destroy(desktop): ok=%d err=%lu", ok, (unsigned long)err);

    /* 7. Another thread in same process allowed */
    th = CreateThread(NULL, 0, same_proc_thread, hwnd, 0, NULL);
    WaitForSingleObject(th, 10000);
    CloseHandle(th);

    /* 8. Cross-process Query succeeds, Create/Destroy return 5 with err=0 */
    ok = pCreate(hwnd, L"Cross-proc reason");
    check_cond(ok == 1, "Create(cross-proc): ok=%d", ok);
    memset(&si, 0, sizeof(si));
    si.cb = sizeof(si);
    memset(&pi, 0, sizeof(pi));
    swprintf(cmdline, ARRAYSIZE(cmdline), L"\"%ls\" --child %Ix", self_exe, (ULONG_PTR)hwnd);
    if (CreateProcessW(NULL, cmdline, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi))
    {
        WaitForSingleObject(pi.hProcess, 15000);
        GetExitCodeProcess(pi.hProcess, &exit_code);
        CloseHandle(pi.hThread);
        CloseHandle(pi.hProcess);
        check_cond(exit_code == 0, "cross-proc child exited %lu", (unsigned long)exit_code);
    }
    else
    {
        check_cond(0, "CreateProcessW failed: %lu", (unsigned long)GetLastError());
    }

    /* 9. Destroy twice + DestroyWindow cleanup */
    ok = pDestroy(hwnd);
    check_cond(ok == 1, "Destroy #1: ok=%d", ok);
    SetLastError(0);
    ok = pDestroy(hwnd);
    err = GetLastError();
    check_cond(ok == 0 && err == ERROR_INVALID_PARAMETER, "Destroy #2: ok=%d err=%lu", ok, (unsigned long)err);

    ok = pCreate(hwnd, L"gone soon");
    check_cond(ok == 1, "Create before DestroyWindow: ok=%d", ok);
    DestroyWindow(hwnd);
    len = 64;
    SetLastError(0);
    ok = pQuery(hwnd, buf, &len);
    err = GetLastError();
    check_cond(ok == 0 && err == ERROR_INVALID_WINDOW_HANDLE, "Query after DestroyWindow: ok=%d err=%lu", ok, (unsigned long)err);

    DestroyWindow(msg_hwnd);
    printf("api_tests_done failures=%d\n", failures);
    fflush(stdout);
    return failures ? 1 : 0;
}

/* ---------- Hidden background tray-style app mode ---------- */

static WCHAR g_state_dir[MAX_PATH];
static BOOL g_blocking = FALSE;
static BOOL g_reason_set = FALSE;
static WCHAR g_reason_text[260];
static DWORD g_sleep_query_ms = 0;
static DWORD g_sleep_end_ms = 0;
static BOOL g_post_quit = TRUE;
static BOOL g_destroy_secondary_on_query = FALSE;
static HWND g_secondary_hwnd = NULL;

static void append_event(const char *line)
{
    WCHAR path[MAX_PATH];
    FILE *f;
    swprintf(path, ARRAYSIZE(path), L"%ls\\events.log", g_state_dir);
    f = _wfopen(path, L"a");
    if (f)
    {
        fprintf(f, "%s\n", line);
        fflush(f);
        fclose(f);
    }
}

static BOOL file_exists(const WCHAR *name)
{
    WCHAR path[MAX_PATH];
    swprintf(path, ARRAYSIZE(path), L"%ls\\%ls", g_state_dir, name);
    return GetFileAttributesW(path) != INVALID_FILE_ATTRIBUTES;
}

static DWORD read_file_u32(const WCHAR *name)
{
    WCHAR path[MAX_PATH];
    FILE *f;
    unsigned long val = 0;

    swprintf(path, ARRAYSIZE(path), L"%ls\\%ls", g_state_dir, name);
    f = _wfopen(path, L"r");
    if (!f) return 0;
    if (fscanf(f, "%lu", &val) != 1) val = 0;
    fclose(f);
    return (DWORD)val;
}

static void save_state_on_exit(LPARAM lparam)
{
    HKEY key = NULL;
    WCHAR path[MAX_PATH];
    DWORD lp = (DWORD)lparam;
    FILE *f;

    if (RegCreateKeyExW(HKEY_CURRENT_USER, L"Software\\NeoDeskEndSessionTest", 0, NULL,
                        REG_OPTION_NON_VOLATILE, KEY_WRITE, NULL, &key, NULL) == ERROR_SUCCESS)
    {
        const WCHAR val[] = L"saved-cleanly";
        RegSetValueExW(key, L"Status", 0, REG_SZ, (const BYTE *)val, (DWORD)(wcslen(val) + 1) * sizeof(WCHAR));
        RegSetValueExW(key, L"LParam", 0, REG_DWORD, (const BYTE *)&lp, sizeof(lp));
        RegFlushKey(key);
        RegCloseKey(key);
    }
    swprintf(path, ARRAYSIZE(path), L"%ls\\saved.txt", g_state_dir);
    f = _wfopen(path, L"w");
    if (f)
    {
        fprintf(f, "saved lparam=0x%08lx\n", (unsigned long)lparam);
        fflush(f);
        fclose(f);
    }
}

static LRESULT CALLBACK tray_wndproc(HWND hwnd, UINT msg, WPARAM wparam, LPARAM lparam)
{
    char line[160];

    switch (msg)
    {
    case WM_TIMER:
        if (g_blocking && file_exists(L"unblock"))
        {
            g_blocking = FALSE;
            if (g_reason_set && pDestroy)
            {
                pDestroy(hwnd);
                g_reason_set = FALSE;
            }
            append_event("UNBLOCKED");
        }
        return 0;

    case WM_CLOSE:
        append_event("WM_CLOSE");
        return 0;

    case WM_QUERYENDSESSION:
        snprintf(line, sizeof(line), "WM_QUERYENDSESSION wparam=%lu lparam=0x%08lx blocking=%d tick=%lu",
                 (unsigned long)wparam, (unsigned long)lparam, g_blocking ? 1 : 0, (unsigned long)GetTickCount());
        append_event(line);
        if (g_destroy_secondary_on_query && hwnd == g_secondary_hwnd)
        {
            DestroyWindow(hwnd);
            return FALSE;
        }
        if (g_sleep_query_ms > 0)
            Sleep(g_sleep_query_ms);
        if (g_blocking)
        {
            if (!g_reason_set && pCreate && g_reason_text[0])
            {
                pCreate(hwnd, g_reason_text);
                g_reason_set = TRUE;
            }
            return FALSE;
        }
        return TRUE;

    case WM_ENDSESSION:
        snprintf(line, sizeof(line), "WM_ENDSESSION wparam=%lu lparam=0x%08lx tick=%lu",
                 (unsigned long)wparam, (unsigned long)lparam, (unsigned long)GetTickCount());
        append_event(line);
        if (wparam)
        {
            if (g_sleep_end_ms > 0)
                Sleep(g_sleep_end_ms);
            save_state_on_exit(lparam);
            if (g_post_quit)
                PostQuitMessage(0);
        }
        return 0;
    }
    return DefWindowProcW(hwnd, msg, wparam, lparam);
}

static int run_tray_app(const wchar_t *state_dir)
{
    WNDCLASSW wc;
    HWND hwnd;
    WCHAR path[MAX_PATH];
    FILE *f;
    MSG msg;
    DWORD style = WS_OVERLAPPEDWINDOW;
    HWND parent = NULL;

    load_apis();
    lstrcpynW(g_state_dir, state_dir, ARRAYSIZE(g_state_dir));

    /* Check if caller requested a shutdown block reason. */
    swprintf(path, ARRAYSIZE(path), L"%ls\\block-reason", g_state_dir);
    f = _wfopen(path, L"r");
    if (f)
    {
        char utf8[512];
        if (fgets(utf8, sizeof(utf8), f))
        {
            size_t n = strlen(utf8);
            while (n > 0 && (utf8[n - 1] == '\n' || utf8[n - 1] == '\r')) utf8[--n] = 0;
            MultiByteToWideChar(CP_UTF8, 0, utf8, -1, g_reason_text, ARRAYSIZE(g_reason_text));
        }
        fclose(f);
        g_blocking = TRUE;
    }
    if (file_exists(L"refuse-no-reason"))
        g_blocking = TRUE;
    if (file_exists(L"visible"))
        style |= WS_VISIBLE;
    if (file_exists(L"msg-only"))
    {
        style = 0;
        parent = HWND_MESSAGE;
    }
    if (file_exists(L"no-post-quit"))
        g_post_quit = FALSE;
    if (file_exists(L"destroy-secondary-on-query"))
        g_destroy_secondary_on_query = TRUE;
    g_sleep_query_ms = read_file_u32(L"sleep-query-ms");
    g_sleep_end_ms = read_file_u32(L"sleep-end-ms");

    memset(&wc, 0, sizeof(wc));
    wc.lpfnWndProc = tray_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"NeoDeskTrayTestClass";
    RegisterClassW(&wc);

    hwnd = CreateWindowExW(0, wc.lpszClassName, L"Tray Backup", style,
                           0, 0, 200, 120, parent, NULL, wc.hInstance, NULL);
    if (!hwnd) return 1;

    if (file_exists(L"two-windows"))
    {
        g_secondary_hwnd = CreateWindowExW(0, wc.lpszClassName, L"Tray Backup Secondary", style,
                                           0, 0, 200, 120, NULL, NULL, wc.hInstance, NULL);
    }

    if (g_blocking && pCreate && g_reason_text[0])
    {
        pCreate(hwnd, g_reason_text);
        g_reason_set = TRUE;
    }

    SetTimer(hwnd, 1, 100, NULL);

    swprintf(path, ARRAYSIZE(path), L"%ls\\ready", g_state_dir);
    f = _wfopen(path, L"w");
    if (f)
    {
        fprintf(f, "%lu\n", (unsigned long)GetCurrentProcessId());
        fflush(f);
        fclose(f);
    }

    while (GetMessageW(&msg, NULL, 0, 0) > 0)
    {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    return 0;
}

static BOOL WINAPI user32_console_handler(DWORD event)
{
    char line[128];
    snprintf(line, sizeof(line), "CTRL_EVENT=%lu", (unsigned long)event);
    append_event(line);
    return TRUE;
}

static int run_console_with_user32(const wchar_t *state_dir)
{
    WCHAR path[MAX_PATH];
    FILE *f;

    lstrcpynW(g_state_dir, state_dir, ARRAYSIZE(g_state_dir));
    /* Touch user32.dll so builtin classes are registered (no top-level window created). */
    GetDesktopWindow();
    SetConsoleCtrlHandler(user32_console_handler, TRUE);

    swprintf(path, ARRAYSIZE(path), L"%ls\\ready", g_state_dir);
    f = _wfopen(path, L"w");
    if (f)
    {
        fprintf(f, "%lu\n", (unsigned long)GetCurrentProcessId());
        fflush(f);
        fclose(f);
    }

    for (;;)
        Sleep(1000);
    return 0;
}

int wmain(int argc, wchar_t **argv)
{
    if (argc >= 2 && wcscmp(argv[1], L"--api") == 0)
        return run_api_tests(argv[0]);
    if (argc >= 3 && wcscmp(argv[1], L"--child") == 0)
    {
        ULONG_PTR raw = (ULONG_PTR)_wcstoui64(argv[2], NULL, 16);
        return run_child_check((HWND)raw);
    }
    if (argc >= 3 && wcscmp(argv[1], L"--tray") == 0)
        return run_tray_app(argv[2]);
    if (argc >= 3 && wcscmp(argv[1], L"--console-user32") == 0)
        return run_console_with_user32(argv[2]);
    fprintf(stderr, "usage: end-session.exe --api | --tray <state_dir> | --console-user32 <state_dir>\n");
    return 2;
}

#endif /* CONSOLE_ONLY */
