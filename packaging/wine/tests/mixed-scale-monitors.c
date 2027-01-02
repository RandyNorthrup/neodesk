/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Checks how a DPI-unaware program sees two monitors of different scale, windows placed on the second monitor by a
 * per-monitor-aware process (both in the same process and in another process), and a window it creates on the second
 * monitor (issue #401). Used by windows-answers.py with two outputs.
 */
#define WIN32_LEAN_AND_MEAN
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>

typedef DPI_AWARENESS_CONTEXT(WINAPI *set_thread_dpi_ctx_fn)(DPI_AWARENESS_CONTEXT);
typedef BOOL(WINAPI *set_process_dpi_ctx_fn)(DPI_AWARENESS_CONTEXT);

struct monitors {
    HMONITOR handle[4];
    RECT rect[4];
    int count;
};

static BOOL CALLBACK collect_monitor(HMONITOR monitor, HDC dc, LPRECT clip, LPARAM param)
{
    struct monitors *list = (struct monitors *)param;
    MONITORINFO info = {.cbSize = sizeof(info)};

    (void)dc;
    (void)clip;
    if (list->count < 4 && GetMonitorInfoW(monitor, &info)) {
        int slot = list->count;
        if ((info.dwFlags & MONITORINFOF_PRIMARY) && slot > 0) {
            memmove(&list->handle[1], &list->handle[0], (size_t)slot * sizeof(list->handle[0]));
            memmove(&list->rect[1], &list->rect[0], (size_t)slot * sizeof(list->rect[0]));
            slot = 0;
        }
        list->handle[slot] = monitor;
        list->rect[slot] = info.rcMonitor;
        list->count++;
    }
    return list->count < 4;
}

static int monitor_number(const struct monitors *list, HMONITOR monitor)
{
    int i;

    for (i = 0; i < list->count; i++) {
        if (list->handle[i] == monitor) return i + 1;
    }
    return 0;
}

static int run_child(const char *arg, const char *label)
{
    HMODULE user32 = GetModuleHandleW(L"user32.dll");
    set_process_dpi_ctx_fn set_proc =
        (set_process_dpi_ctx_fn)(void *)GetProcAddress(user32, "SetProcessDpiAwarenessContext");
    struct monitors list = {0};
    HWND hwnd = (HWND)(ULONG_PTR)strtoull(arg, NULL, 16);
    RECT rect = {0};
    POINT origin = {0, 0};
    HMONITOR mon;

    if (set_proc) set_proc((DPI_AWARENESS_CONTEXT)-1);
    EnumDisplayMonitors(NULL, NULL, collect_monitor, (LPARAM)&list);
    if (!GetWindowRect(hwnd, &rect)) {
        printf("%s: GetWindowRect failed\n", label);
        return 1;
    }
    MapWindowPoints(hwnd, NULL, &origin, 1);
    mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL);
    printf("%s: %ld,%ld %ldx%ld, origin %ld,%ld, monitor %d\n", label, rect.left, rect.top,
           rect.right - rect.left, rect.bottom - rect.top, origin.x, origin.y, monitor_number(&list, mon));
    return 0;
}

static void check_other_process(HWND hwnd, const char *tag)
{
    WCHAR exe[MAX_PATH], cmd[MAX_PATH + 96];
    STARTUPINFOW si = {.cb = sizeof(si)};
    PROCESS_INFORMATION pi = {0};

    if (!GetModuleFileNameW(NULL, exe, ARRAYSIZE(exe))) {
        printf("other process: GetModuleFileNameW failed\n");
        return;
    }
    swprintf(cmd, ARRAYSIZE(cmd), L"\"%ls\" %hs %llx", exe, tag, (unsigned long long)(ULONG_PTR)hwnd);
    fflush(stdout);
    if (!CreateProcessW(NULL, cmd, NULL, NULL, TRUE, 0, NULL, NULL, &si, &pi)) {
        printf("other process: CreateProcessW failed\n");
        return;
    }
    WaitForSingleObject(pi.hProcess, 10000);
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
}

int main(int argc, char **argv)
{
    HMODULE user32 = GetModuleHandleW(L"user32.dll");
    set_process_dpi_ctx_fn set_proc =
        (set_process_dpi_ctx_fn)(void *)GetProcAddress(user32, "SetProcessDpiAwarenessContext");
    set_thread_dpi_ctx_fn set_thread =
        (set_thread_dpi_ctx_fn)(void *)GetProcAddress(user32, "SetThreadDpiAwarenessContext");
    WNDCLASSW wc = {0};
    struct monitors pm = {0}, unaware = {0};
    HWND w1, w2, w3, made;
    RECT r;
    POINT corner, origin;
    HMONITOR m_win, m_pt;

    setvbuf(stdout, NULL, _IONBF, 0);
    if (argc >= 3 && strcmp(argv[1], "child") == 0) return run_child(argv[2], "other process");
    if (argc >= 3 && strcmp(argv[1], "child-straddle") == 0) return run_child(argv[2], "other process straddle");
    if (!set_proc || !set_thread) {
        printf("missing DPI awareness API\n");
        return 1;
    }

    set_proc((DPI_AWARENESS_CONTEXT)-4);
    wc.lpfnWndProc = DefWindowProcW;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"neodesk_mixed_scale_probe";
    RegisterClassW(&wc);

    EnumDisplayMonitors(NULL, NULL, collect_monitor, (LPARAM)&pm);
    if (pm.count < 2) {
        printf("need 2 monitors, got %d\n", pm.count);
        return 1;
    }

    w1 = CreateWindowExW(WS_EX_NOACTIVATE, wc.lpszClassName, L"w1", WS_POPUP | WS_VISIBLE, pm.rect[1].left + 100,
                         pm.rect[1].top + 50, 300, 240, NULL, NULL, wc.hInstance, NULL);
    w2 = CreateWindowExW(WS_EX_NOACTIVATE, wc.lpszClassName, L"w2", WS_POPUP | WS_VISIBLE, pm.rect[1].left + 700,
                         pm.rect[1].top + 350, 300, 240, NULL, NULL, wc.hInstance, NULL);
    w3 = CreateWindowExW(WS_EX_NOACTIVATE, wc.lpszClassName, L"w3", WS_POPUP | WS_VISIBLE, pm.rect[1].left - 100,
                         pm.rect[1].top + 50, 600, 240, NULL, NULL, wc.hInstance, NULL);

    set_thread((DPI_AWARENESS_CONTEXT)-1);
    EnumDisplayMonitors(NULL, NULL, collect_monitor, (LPARAM)&unaware);
    printf("first: %ld,%ld %ldx%ld\n", unaware.rect[0].left, unaware.rect[0].top,
           unaware.rect[0].right - unaware.rect[0].left, unaware.rect[0].bottom - unaware.rect[0].top);
    printf("second: %ld,%ld %ldx%ld\n", unaware.rect[1].left, unaware.rect[1].top,
           unaware.rect[1].right - unaware.rect[1].left, unaware.rect[1].bottom - unaware.rect[1].top);
    printf("virtual screen: %d,%d %dx%d\n", GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN),
           GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN));

    GetWindowRect(w1, &r);
    m_win = MonitorFromWindow(w1, MONITOR_DEFAULTTONULL);
    corner.x = r.left + 5;
    corner.y = r.top + 5;
    m_pt = MonitorFromPoint(corner, MONITOR_DEFAULTTONULL);
    printf("window at 1700,50: %ld,%ld %ldx%ld, monitor %d, corner %d\n", r.left, r.top, r.right - r.left,
           r.bottom - r.top, monitor_number(&unaware, m_win), monitor_number(&unaware, m_pt));

    GetWindowRect(w2, &r);
    m_win = MonitorFromWindow(w2, MONITOR_DEFAULTTONULL);
    corner.x = r.left + 5;
    corner.y = r.top + 5;
    m_pt = MonitorFromPoint(corner, MONITOR_DEFAULTTONULL);
    printf("window at 2300,350: %ld,%ld %ldx%ld, monitor %d, corner %d\n", r.left, r.top, r.right - r.left,
           r.bottom - r.top, monitor_number(&unaware, m_win), monitor_number(&unaware, m_pt));

    check_other_process(w1, "child");

    GetWindowRect(w3, &r);
    origin.x = 0;
    origin.y = 0;
    MapWindowPoints(w3, NULL, &origin, 1);
    m_win = MonitorFromWindow(w3, MONITOR_DEFAULTTONULL);
    printf("straddle at 1500,50: %ld,%ld %ldx%ld, origin %ld,%ld, monitor %d\n", r.left, r.top, r.right - r.left,
           r.bottom - r.top, origin.x, origin.y, monitor_number(&unaware, m_win));
    check_other_process(w3, "child-straddle");

    made = CreateWindowExW(WS_EX_NOACTIVATE, wc.lpszClassName, L"made", WS_POPUP | WS_VISIBLE,
                           unaware.rect[1].left + 40, unaware.rect[1].top + 30, 200, 100, NULL, NULL, wc.hInstance,
                           NULL);
    GetWindowRect(made, &r);
    printf("made on second: %ld,%ld %ldx%ld", r.left, r.top, r.right - r.left, r.bottom - r.top);
    set_thread((DPI_AWARENESS_CONTEXT)-4);
    GetWindowRect(made, &r);
    printf(", per monitor %ld,%ld %ldx%ld\n", r.left, r.top, r.right - r.left, r.bottom - r.top);

    DestroyWindow(made);
    DestroyWindow(w3);
    DestroyWindow(w2);
    DestroyWindow(w1);
    return 0;
}
