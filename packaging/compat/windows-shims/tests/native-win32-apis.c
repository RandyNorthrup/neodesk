/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Verifies the universal Win32 APIs implemented natively in Wine (patches 106, 128) work in both 64-bit
 * and 32-bit processes without any AppInit or ole32 shim loaded (issues #198, #349). Used by run.sh.
 */
#include <stdio.h>
#include <string.h>
#include <windows.h>
#include <shellapi.h>
#include <oleacc.h>

typedef BOOL (WINAPI *pCalculatePopupWindowPosition)(const POINT *, const SIZE *, UINT, RECT *, RECT *);
typedef BOOL (WINAPI *pSetFileShortNameW)(HANDLE, LPCWSTR);
typedef BOOL (WINAPI *pSetFileShortNameA)(HANDLE, LPCSTR);
typedef HRESULT (WINAPI *pCreateStdAccessibleProxyW)(HWND, LPCWSTR, LONG, REFIID, void **);
typedef HRESULT (WINAPI *pCreateStdAccessibleProxyA)(HWND, LPCSTR, LONG, REFIID, void **);
typedef BOOL (WINAPI *pEnableNonClientDpiScaling)(HWND);
typedef BOOL (WINAPI *pInheritWindowMonitor)(HWND, HWND);
typedef DPI_AWARENESS_CONTEXT (WINAPI *pSetThreadDpiAwarenessContext)(DPI_AWARENESS_CONTEXT);
typedef LONG (WINAPI *pD3DKMTSetProcessSchedulingPriorityClass)(HANDLE, LONG);
typedef LONG (WINAPI *pD3DKMTGetProcessSchedulingPriorityClass)(HANDLE, LONG *);
typedef LONG (WINAPI *pD3DKMTSetProcessSchedulingPriorityBand)(const void *);
typedef LONG (WINAPI *pD3DKMTGetProcessSchedulingPriorityBand)(void *);

static pEnableNonClientDpiScaling g_fn_nc_dpi;
static BOOL g_nc_dpi_ret;
static DWORD g_nc_dpi_err;
static BOOL g_nc_dpi_called;

static LRESULT CALLBACK nc_dpi_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp)
{
    if (msg == WM_NCCREATE && g_fn_nc_dpi) {
        SetLastError(0x4321);
        g_nc_dpi_ret = g_fn_nc_dpi(hwnd);
        g_nc_dpi_err = GetLastError();
        g_nc_dpi_called = TRUE;
    }
    return DefWindowProcW(hwnd, msg, wp, lp);
}

struct other_thread_ctx {
    HWND hwnd;
    BOOL ret;
    DWORD err;
};

static DWORD WINAPI call_nc_dpi_on_other_thread(void *arg)
{
    struct other_thread_ctx *ctx = (struct other_thread_ctx *)arg;
    SetLastError(0x2468);
    ctx->ret = g_fn_nc_dpi(ctx->hwnd);
    ctx->err = GetLastError();
    return 0;
}

static BOOL probe_nc_dpi_in_nccreate(pSetThreadDpiAwarenessContext set_ctx, DPI_AWARENESS_CONTEXT ctx,
                                     const WCHAR *cls, BOOL expect_ret)
{
    DPI_AWARENESS_CONTEXT prev = set_ctx ? set_ctx(ctx) : NULL;
    g_nc_dpi_called = FALSE;
    g_nc_dpi_ret = FALSE;
    g_nc_dpi_err = 0;
    HWND hw = CreateWindowExW(0, cls, L"dpi", WS_OVERLAPPEDWINDOW, 0, 0, 120, 80, NULL, NULL, NULL, NULL);
    if (hw) DestroyWindow(hw);
    if (set_ctx && prev) set_ctx(prev);
    return g_nc_dpi_called && (g_nc_dpi_ret == expect_ret) && (g_nc_dpi_err == 0x4321);
}

static int run_d3dkmt_child(const WCHAR *ready_name, const WCHAR *go_name, const WCHAR *done_name)
{
    HMODULE g32 = LoadLibraryW(L"gdi32.dll");
    pD3DKMTSetProcessSchedulingPriorityClass fn_set =
        (pD3DKMTSetProcessSchedulingPriorityClass)(void *)GetProcAddress(g32, "D3DKMTSetProcessSchedulingPriorityClass");
    pD3DKMTGetProcessSchedulingPriorityClass fn_get =
        (pD3DKMTGetProcessSchedulingPriorityClass)(void *)GetProcAddress(g32, "D3DKMTGetProcessSchedulingPriorityClass");
    HANDLE ev_ready = OpenEventW(EVENT_MODIFY_STATE, FALSE, ready_name);
    HANDLE ev_go = OpenEventW(SYNCHRONIZE, FALSE, go_name);
    HANDLE ev_done = OpenEventW(EVENT_MODIFY_STATE, FALSE, done_name);
    LONG prio = -1;
    int rc = 1;

    if (!fn_set || !fn_get || !ev_ready || !ev_go || !ev_done) goto out;
    if (fn_get(GetCurrentProcess(), &prio) != 0 || prio != 2) goto out;
    SetEvent(ev_ready);
    if (WaitForSingleObject(ev_go, 10000) != WAIT_OBJECT_0) goto out;
    /* Must see HIGH (4) assigned remotely by parent via a PROCESS_SET_INFORMATION-only handle. */
    prio = -1;
    if (fn_get(GetCurrentProcess(), &prio) != 0 || prio != 4) goto out;
    /* Update self to IDLE (0) so parent can observe the cross-process update back. */
    if (fn_set(GetCurrentProcess(), 0) != 0) goto out;
    SetEvent(ev_done);
    rc = 0;
out:
    if (ev_ready) CloseHandle(ev_ready);
    if (ev_go) CloseHandle(ev_go);
    if (ev_done) CloseHandle(ev_done);
    return rc;
}

static BOOL test_d3dkmt_cross_process(pD3DKMTSetProcessSchedulingPriorityClass fn_set,
                                      pD3DKMTGetProcessSchedulingPriorityClass fn_get)
{
    WCHAR exe[MAX_PATH];
    WCHAR ev_ready_name[64], ev_go_name[64], ev_done_name[64];
    WCHAR cmdline[MAX_PATH + 256];
    HANDLE ev_ready = NULL, ev_go = NULL, ev_done = NULL;
    HANDLE h_set_only = NULL, h_qry_only = NULL;
    STARTUPINFOW si;
    PROCESS_INFORMATION pi;
    DWORD pid = GetCurrentProcessId();
    DWORD child_rc = 99;
    LONG self_prio = -1, child_prio = -1, tmp = 55;
    BOOL ok = FALSE;

    if (!fn_set || !fn_get || !GetModuleFileNameW(NULL, exe, MAX_PATH)) return FALSE;
    swprintf(ev_ready_name, 64, L"NeoDeskD3dkmtReady_%lu", (unsigned long)pid);
    swprintf(ev_go_name, 64, L"NeoDeskD3dkmtGo_%lu", (unsigned long)pid);
    swprintf(ev_done_name, 64, L"NeoDeskD3dkmtDone_%lu", (unsigned long)pid);

    ev_ready = CreateEventW(NULL, TRUE, FALSE, ev_ready_name);
    ev_go = CreateEventW(NULL, TRUE, FALSE, ev_go_name);
    ev_done = CreateEventW(NULL, TRUE, FALSE, ev_done_name);
    if (!ev_ready || !ev_go || !ev_done) goto out;

    /* Set parent to BELOW_NORMAL (1) so cross-process calls cannot confuse parent and child state. */
    if (fn_set(GetCurrentProcess(), 1) != 0) goto out;

    memset(&si, 0, sizeof(si));
    si.cb = sizeof(si);
    memset(&pi, 0, sizeof(pi));
    swprintf(cmdline, MAX_PATH + 256, L"\"%ls\" --child-d3dkmt %ls %ls %ls",
             exe, ev_ready_name, ev_go_name, ev_done_name);
    if (!CreateProcessW(exe, cmdline, NULL, NULL, FALSE, 0, NULL, NULL, &si, &pi)) goto out;

    if (WaitForSingleObject(ev_ready, 10000) != WAIT_OBJECT_0) goto wait_child;

    h_set_only = OpenProcess(PROCESS_SET_INFORMATION, FALSE, pi.dwProcessId);
    h_qry_only = OpenProcess(PROCESS_QUERY_INFORMATION, FALSE, pi.dwProcessId);
    if (!h_set_only || !h_qry_only) goto wait_child;

    /* Set child to HIGH (4) through a PROCESS_SET_INFORMATION-only handle; parent must remain 1. */
    if (fn_set(h_set_only, 4) != 0) goto wait_child;
    if (fn_get(h_set_only, &tmp) != (LONG)0xC0000022 || tmp != 55) goto wait_child;
    if (fn_set(h_qry_only, 3) != (LONG)0xC0000022) goto wait_child;
    if (fn_get(GetCurrentProcess(), &self_prio) != 0 || self_prio != 1) goto wait_child;
    if (fn_get(h_qry_only, &child_prio) != 0 || child_prio != 4) goto wait_child;

    /* Wake child; child asserts GetCurrentProcess() == 4, then sets self to IDLE (0). */
    SetEvent(ev_go);
    if (WaitForSingleObject(ev_done, 10000) != WAIT_OBJECT_0) goto wait_child;
    child_prio = -1;
    if (fn_get(h_qry_only, &child_prio) != 0 || child_prio != 0) goto wait_child;

wait_child:
    SetEvent(ev_go);
    if (WaitForSingleObject(pi.hProcess, 10000) == WAIT_OBJECT_0 &&
        GetExitCodeProcess(pi.hProcess, &child_rc) && child_rc == 0 && child_prio == 0)
        ok = TRUE;
    CloseHandle(pi.hThread);
    CloseHandle(pi.hProcess);
out:
    if (h_set_only) CloseHandle(h_set_only);
    if (h_qry_only) CloseHandle(h_qry_only);
    if (ev_ready) CloseHandle(ev_ready);
    if (ev_go) CloseHandle(ev_go);
    if (ev_done) CloseHandle(ev_done);
    return ok;
}

/* Minimal Vulkan 1.0 structs for verifying win32u_vkCreateDevice applies process GPU priority cleanly. */
typedef struct { int sType; const void *pNext; unsigned int flags; const void *pApp; unsigned int layerCount; const char *const *layers; unsigned int extCount; const char *const *exts; } MiniVkInstanceCreateInfo;
typedef struct { int sType; const void *pNext; unsigned int flags; unsigned int queueFamilyIndex; unsigned int queueCount; const float *pQueuePriorities; } MiniVkDeviceQueueCreateInfo;
typedef struct { int sType; const void *pNext; unsigned int flags; unsigned int queueCreateInfoCount; const MiniVkDeviceQueueCreateInfo *pQueueCreateInfos; unsigned int layerCount; const char *const *layers; unsigned int extCount; const char *const *exts; const void *pEnabledFeatures; } MiniVkDeviceCreateInfo;
typedef struct { int sType; const void *pNext; unsigned int globalPriorityQuery; } MiniVkGlobalPriorityQueryFeatures;
typedef struct { char extensionName[256]; unsigned int specVersion; } MiniVkExtensionProperties;
typedef int (WINAPI *pVkCreateInstance)(const MiniVkInstanceCreateInfo *, const void *, void **);
typedef void (WINAPI *pVkDestroyInstance)(void *, const void *);
typedef int (WINAPI *pVkEnumeratePhysicalDevices)(void *, unsigned int *, void **);
typedef int (WINAPI *pVkEnumerateDeviceExtensionProperties)(void *, const char *, unsigned int *, MiniVkExtensionProperties *);
typedef int (WINAPI *pVkCreateDevice)(void *, const MiniVkDeviceCreateInfo *, const void *, void **);
typedef void (WINAPI *pVkDestroyDevice)(void *, const void *);

static BOOL device_has_ext(pVkEnumerateDeviceExtensionProperties fn_ext, void *phys, const char *want)
{
    unsigned int n = 0;
    if (!fn_ext || fn_ext(phys, NULL, &n, NULL) != 0 || n == 0) return FALSE;
    MiniVkExtensionProperties *props = (MiniVkExtensionProperties *)HeapAlloc(GetProcessHeap(), 0, n * sizeof(*props));
    if (!props) return FALSE;
    BOOL found = FALSE;
    if (fn_ext(phys, NULL, &n, props) == 0) {
        for (unsigned int i = 0; i < n; i++) {
            if (strcmp(props[i].extensionName, want) == 0) { found = TRUE; break; }
        }
    }
    HeapFree(GetProcessHeap(), 0, props);
    return found;
}

static BOOL test_d3dkmt_vulkan_device(pD3DKMTSetProcessSchedulingPriorityClass fn_set)
{
    HMODULE vk = LoadLibraryW(L"vulkan-1.dll");
    if (!vk) return FALSE;
    pVkCreateInstance fn_ci = (pVkCreateInstance)(void *)GetProcAddress(vk, "vkCreateInstance");
    pVkDestroyInstance fn_di = (pVkDestroyInstance)(void *)GetProcAddress(vk, "vkDestroyInstance");
    pVkEnumeratePhysicalDevices fn_epd = (pVkEnumeratePhysicalDevices)(void *)GetProcAddress(vk, "vkEnumeratePhysicalDevices");
    pVkEnumerateDeviceExtensionProperties fn_ext = (pVkEnumerateDeviceExtensionProperties)(void *)GetProcAddress(vk, "vkEnumerateDeviceExtensionProperties");
    pVkCreateDevice fn_cd = (pVkCreateDevice)(void *)GetProcAddress(vk, "vkCreateDevice");
    pVkDestroyDevice fn_dd = (pVkDestroyDevice)(void *)GetProcAddress(vk, "vkDestroyDevice");
    if (!fn_ci || !fn_di || !fn_epd || !fn_cd || !fn_dd) return FALSE;

    MiniVkInstanceCreateInfo ici;
    memset(&ici, 0, sizeof(ici));
    ici.sType = 1; /* VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO */
    void *inst = NULL;
    if (fn_ci(&ici, NULL, &inst) != 0 || !inst) return FALSE;

    unsigned int count = 0;
    void *phys[8];
    BOOL ok = FALSE;
    if (fn_epd(inst, &count, NULL) == 0 && count > 0) {
        if (count > 8) count = 8;
        if (fn_epd(inst, &count, phys) == 0 && count > 0) {
            float qprio = 1.0f;
            MiniVkDeviceQueueCreateInfo qci;
            memset(&qci, 0, sizeof(qci));
            qci.sType = 2; /* VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO */
            qci.queueFamilyIndex = 0;
            qci.queueCount = 1;
            qci.pQueuePriorities = &qprio;
            MiniVkDeviceCreateInfo dci;
            memset(&dci, 0, sizeof(dci));
            dci.sType = 3; /* VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO */
            dci.queueCreateInfoCount = 1;
            dci.pQueueCreateInfos = &qci;

            /* 1. Exercise LOW (IDLE=0), HIGH (4), and REALTIME (5) with automatic fallback if unpermitted/unsupported. */
            LONG classes[3] = { 0, 4, 5 };
            ok = TRUE;
            for (int i = 0; i < 3; i++) {
                void *dev = NULL;
                if (fn_set(GetCurrentProcess(), classes[i]) != 0) { ok = FALSE; break; }
                if (fn_cd(phys[0], &dci, NULL, &dev) != 0 || !dev) { ok = FALSE; break; }
                fn_dd(dev, NULL);
            }

            /* 2. Changing priority after device #1 is created cleanly applies to subsequent device #2. */
            if (ok) {
                void *dev1 = NULL, *dev2 = NULL;
                if (fn_set(GetCurrentProcess(), 2) != 0 || fn_cd(phys[0], &dci, NULL, &dev1) != 0 || !dev1) {
                    ok = FALSE;
                } else {
                    if (fn_set(GetCurrentProcess(), 0) != 0 || fn_cd(phys[0], &dci, NULL, &dev2) != 0 || !dev2) {
                        ok = FALSE;
                    }
                    if (dev2) fn_dd(dev2, NULL);
                    fn_dd(dev1, NULL);
                }
            }

            /* 3. Enabling globalPriorityQuery must never cause vkCreateDevice to fail under unsupported priority classes. */
            if (ok && (device_has_ext(fn_ext, phys[0], "VK_KHR_global_priority") ||
                       device_has_ext(fn_ext, phys[0], "VK_EXT_global_priority_query"))) {
                const char *qext = device_has_ext(fn_ext, phys[0], "VK_KHR_global_priority")
                                   ? "VK_KHR_global_priority" : "VK_EXT_global_priority_query";
                MiniVkGlobalPriorityQueryFeatures qfeat;
                memset(&qfeat, 0, sizeof(qfeat));
                qfeat.sType = 1000388000; /* VK_STRUCTURE_TYPE_PHYSICAL_DEVICE_GLOBAL_PRIORITY_QUERY_FEATURES */
                qfeat.globalPriorityQuery = 1;
                MiniVkDeviceCreateInfo qdci = dci;
                qdci.pNext = &qfeat;
                qdci.extCount = 1;
                qdci.exts = &qext;
                for (int i = 0; i < 3; i++) {
                    void *dev = NULL;
                    if (fn_set(GetCurrentProcess(), classes[i]) != 0) { ok = FALSE; break; }
                    if (fn_cd(phys[0], &qdci, NULL, &dev) != 0 || !dev) { ok = FALSE; break; }
                    fn_dd(dev, NULL);
                }
            }
            if (fn_set(GetCurrentProcess(), 2) != 0) ok = FALSE;
        }
    }
    fn_di(inst, NULL);
    return ok;
}

int main(void)
{
    int argc = 0;
    LPWSTR *argv = CommandLineToArgvW(GetCommandLineW(), &argc);
    if (argv && argc == 5 && wcscmp(argv[1], L"--child-d3dkmt") == 0) {
        int rc = run_d3dkmt_child(argv[2], argv[3], argv[4]);
        LocalFree(argv);
        return rc;
    }
    if (argv) LocalFree(argv);
    int fails = 0;
    HWND w = CreateWindowExW(0, L"STATIC", L"native", 0, 0, 0, 40, 40, HWND_MESSAGE, NULL, NULL, NULL);
    HMODULE u32 = GetModuleHandleW(L"user32.dll");
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE g32 = GetModuleHandleW(L"gdi32.dll");
    HMODULE acc = LoadLibraryW(L"oleacc.dll");

    /* 1. CalculatePopupWindowPosition: work-area clamp before exclude, alignment preference, error codes */
    pCalculatePopupWindowPosition fn_pop = (pCalculatePopupWindowPosition)(void *)GetProcAddress(u32, "CalculatePopupWindowPosition");
    MONITORINFO mi;
    mi.cbSize = sizeof(mi);
    POINT origin = { 0, 0 };
    HMONITOR mon = MonitorFromPoint(origin, MONITOR_DEFAULTTONEAREST);
    BOOL has_mon = mon && GetMonitorInfoW(mon, &mi);
    POINT anchor = { has_mon ? mi.rcWork.left + 10 : 10, has_mon ? mi.rcWork.bottom - 10 : 100 };
    SIZE sz = { 200, 80 };
    RECT pos = { 0, 0, 0, 0 };
    /* NULL anchor must return FALSE without changing GetLastError() */
    SetLastError(0x1234);
    BOOL null_anchor_ok = fn_pop && !fn_pop(NULL, &sz, 0, NULL, &pos) && GetLastError() == 0x1234;
    /* Invalid flags 0x200 and 0x20000 must return ERROR_INVALID_FLAGS (1004) */
    BOOL bad_flags_ok = fn_pop &&
                        !fn_pop(&anchor, &sz, 0x200, NULL, &pos) && GetLastError() == ERROR_INVALID_FLAGS &&
                        !fn_pop(&anchor, &sz, 0x20000, NULL, &pos) && GetLastError() == ERROR_INVALID_FLAGS;
    /* Negative size must return ERROR_INVALID_PARAMETER (87) */
    SIZE bad_sz = { -1, 80 };
    BOOL bad_sz_ok = fn_pop && !fn_pop(&anchor, &bad_sz, 0, NULL, &pos) && GetLastError() == ERROR_INVALID_PARAMETER;
    /* TPM_RIGHTALIGN avoids exclude rectangle to the LEFT first when space exists on both sides */
    POINT mid = { has_mon ? (mi.rcWork.left + mi.rcWork.right) / 2 : 500, has_mon ? (mi.rcWork.top + mi.rcWork.bottom) / 2 : 400 };
    RECT excl = { mid.x - 40, mid.y - 40, mid.x + 40, mid.y + 40 };
    RECT pos_right = { 0, 0, 0, 0 };
    BOOL right_excl_ok = fn_pop && fn_pop(&mid, &sz, TPM_RIGHTALIGN, &excl, &pos_right) &&
                         pos_right.right == excl.left;
    /* TPM_BOTTOMALIGN | TPM_VERTICAL avoids exclude rectangle ABOVE first */
    RECT pos_bot = { 0, 0, 0, 0 };
    BOOL bot_excl_ok = fn_pop && fn_pop(&mid, &sz, TPM_BOTTOMALIGN | TPM_VERTICAL, &excl, &pos_bot) &&
                       pos_bot.bottom == excl.top;
    BOOL pop_ok = fn_pop && fn_pop(&anchor, &sz, 0, NULL, &pos) &&
                  (pos.right - pos.left == 200) && (pos.bottom - pos.top == 80) &&
                  (!has_mon || (pos.top >= mi.rcWork.top && pos.bottom <= mi.rcWork.bottom &&
                                pos.left >= mi.rcWork.left && pos.right <= mi.rcWork.right)) &&
                  null_anchor_ok && bad_flags_ok && bad_sz_ok && right_excl_ok && bot_excl_ok;
    printf("CalculatePopupWindowPosition: %s\n", pop_ok ? "ok" : "FAIL");
    if (!pop_ok) fails++;

    /* 2. GetDllDirectoryA/W clears LastError to ERROR_SUCCESS when returning 0 */
    SetDllDirectoryW(NULL);
    WCHAR wbuf[64];
    char abuf[64];
    SetLastError(ERROR_ENVVAR_NOT_FOUND);
    DWORD gw = GetDllDirectoryW(64, wbuf);
    DWORD ew = GetLastError();
    SetLastError(ERROR_ENVVAR_NOT_FOUND);
    DWORD ga = GetDllDirectoryA(64, abuf);
    DWORD ea = GetLastError();
    BOOL gdd_ok = (gw == 0 && ew == ERROR_SUCCESS && ga == 0 && ea == ERROR_SUCCESS);
    printf("GetDllDirectory: %s\n", gdd_ok ? "ok" : "FAIL");
    if (!gdd_ok) fails++;

    /* 3. SetFileShortNameA/W matches Windows 11 handle and 8.3 validation rules */
    pSetFileShortNameW fn_sfnw = (pSetFileShortNameW)(void *)GetProcAddress(k32, "SetFileShortNameW");
    pSetFileShortNameA fn_sfna = (pSetFileShortNameA)(void *)GetProcAddress(k32, "SetFileShortNameA");
    WCHAR tmp_dir[MAX_PATH], tmp_file[MAX_PATH];
    HANDLE hf = INVALID_HANDLE_VALUE;
    if (GetTempPathW(MAX_PATH, tmp_dir) && GetTempFileNameW(tmp_dir, L"sfn", 0, tmp_file)) {
        hf = CreateFileW(tmp_file, GENERIC_ALL, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                         NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL | FILE_FLAG_DELETE_ON_CLOSE, NULL);
    }
    BOOL sfn_ok = fn_sfnw && fn_sfna && hf != INVALID_HANDLE_VALUE &&
                  fn_sfnw(hf, L"SHORT.TXT") &&
                  fn_sfna(hf, "SHORT2.TXT") &&
                  !fn_sfnw(hf, L"LONGFILENAME.TEXT") && GetLastError() == ERROR_INVALID_PARAMETER &&
                  !fn_sfna(hf, "bad/name.txt") && GetLastError() == ERROR_INVALID_PARAMETER &&
                  !fn_sfnw((HANDLE)1, L"SHORT.TXT") && GetLastError() == ERROR_INVALID_HANDLE &&
                  !fn_sfna((HANDLE)1, "SHORT.TXT") && GetLastError() == ERROR_INVALID_HANDLE &&
                  !fn_sfnw(INVALID_HANDLE_VALUE, L"SHORT.TXT") && GetLastError() == ERROR_INVALID_HANDLE;
    if (hf != INVALID_HANDLE_VALUE) CloseHandle(hf);
    printf("SetFileShortName: %s\n", sfn_ok ? "ok" : "FAIL");
    if (!sfn_ok) fails++;

    /* 4. CreateStdAccessibleProxyA/W delegates to CreateStdAccessibleObject */
    pCreateStdAccessibleProxyW fn_accw = (pCreateStdAccessibleProxyW)(void *)GetProcAddress(acc, "CreateStdAccessibleProxyW");
    pCreateStdAccessibleProxyA fn_acca = (pCreateStdAccessibleProxyA)(void *)GetProcAddress(acc, "CreateStdAccessibleProxyA");
    void *obj1 = NULL, *obj2 = NULL;
    HRESULT hr1 = fn_accw ? fn_accw(w, L"STATIC", OBJID_CLIENT, &IID_IAccessible, &obj1) : E_FAIL;
    HRESULT hr2 = fn_acca ? fn_acca(w, "STATIC", OBJID_CLIENT, &IID_IAccessible, &obj2) : E_FAIL;
    HRESULT hr3 = fn_accw ? fn_accw(w, L"STATIC", OBJID_CLIENT, &IID_IAccessible, NULL) : E_FAIL;
    BOOL acc_ok = SUCCEEDED(hr1) && obj1 && SUCCEEDED(hr2) && obj2 && hr3 == E_INVALIDARG;
    if (obj1) ((IUnknown *)obj1)->lpVtbl->Release((IUnknown *)obj1);
    if (obj2) ((IUnknown *)obj2)->lpVtbl->Release((IUnknown *)obj2);
    printf("CreateStdAccessibleProxy: %s\n", acc_ok ? "ok" : "FAIL");
    if (!acc_ok) fails++;

    /* 5. EnableNonClientDpiScaling: matches Windows 11 WM_NCCREATE, thread awareness, and error rules (#349) */
    g_fn_nc_dpi = (pEnableNonClientDpiScaling)(void *)GetProcAddress(u32, "EnableNonClientDpiScaling");
    pSetThreadDpiAwarenessContext fn_set_dpi =
        (pSetThreadDpiAwarenessContext)(void *)GetProcAddress(u32, "SetThreadDpiAwarenessContext");
    WNDCLASSW wc = { 0 };
    wc.lpfnWndProc = nc_dpi_wndproc;
    wc.hInstance = GetModuleHandleW(NULL);
    wc.lpszClassName = L"NeoDeskNcDpiProbeClass";
    RegisterClassW(&wc);

    BOOL nc_pm1 = probe_nc_dpi_in_nccreate(fn_set_dpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE, wc.lpszClassName, TRUE);
    BOOL nc_pm2 = probe_nc_dpi_in_nccreate(fn_set_dpi, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, wc.lpszClassName, TRUE);
    BOOL nc_unaware = probe_nc_dpi_in_nccreate(fn_set_dpi, DPI_AWARENESS_CONTEXT_UNAWARE, wc.lpszClassName, FALSE);
    BOOL nc_sys = probe_nc_dpi_in_nccreate(fn_set_dpi, DPI_AWARENESS_CONTEXT_SYSTEM_AWARE, wc.lpszClassName, FALSE);

    HWND own_top = CreateWindowExW(0, L"STATIC", L"top", WS_OVERLAPPEDWINDOW, 0, 0, 80, 60, NULL, NULL, NULL, NULL);
    HWND own_child = CreateWindowExW(0, L"STATIC", L"child", WS_CHILD, 0, 0, 20, 20, own_top, NULL, NULL, NULL);
    HWND destroyed = CreateWindowExW(0, L"STATIC", L"gone", 0, 0, 0, 20, 20, HWND_MESSAGE, NULL, NULL, NULL);
    DestroyWindow(destroyed);

    SetLastError(0x5555);
    BOOL nc_after_top = g_fn_nc_dpi && !g_fn_nc_dpi(own_top) && GetLastError() == 0x5555;
    SetLastError(0x5556);
    BOOL nc_after_child = g_fn_nc_dpi && !g_fn_nc_dpi(own_child) && GetLastError() == 0x5556;
    SetLastError(0x5557);
    BOOL nc_after_msg = g_fn_nc_dpi && !g_fn_nc_dpi(w) && GetLastError() == 0x5557;
    SetLastError(0x5558);
    BOOL nc_desktop = g_fn_nc_dpi && !g_fn_nc_dpi(GetDesktopWindow()) && GetLastError() == 0x5558;

    struct other_thread_ctx ot = { own_top, TRUE, 0 };
    HANDLE th = CreateThread(NULL, 0, call_nc_dpi_on_other_thread, &ot, 0, NULL);
    if (th) { WaitForSingleObject(th, 5000); CloseHandle(th); }
    BOOL nc_other_thread = (th != NULL) && !ot.ret && ot.err == 0x2468;

    SetLastError(0);
    BOOL nc_null = g_fn_nc_dpi && !g_fn_nc_dpi(NULL) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE;
    SetLastError(0);
    BOOL nc_bad = g_fn_nc_dpi && !g_fn_nc_dpi((HWND)(ULONG_PTR)0x123456) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE;
    SetLastError(0);
    BOOL nc_destroyed = g_fn_nc_dpi && !g_fn_nc_dpi(destroyed) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE;

    BOOL nc_ok = nc_pm1 && nc_pm2 && nc_unaware && nc_sys &&
                 nc_after_top && nc_after_child && nc_after_msg && nc_desktop && nc_other_thread &&
                 nc_null && nc_bad && nc_destroyed;
    printf("EnableNonClientDpiScaling: %s\n", nc_ok ? "ok" : "FAIL");
    if (!nc_ok) {
        printf("  pm1=%d pm2=%d un=%d sys=%d top=%d ch=%d msg=%d desk=%d oth=%d null=%d bad=%d dst=%d\n",
               nc_pm1, nc_pm2, nc_unaware, nc_sys, nc_after_top, nc_after_child, nc_after_msg,
               nc_desktop, nc_other_thread, nc_null, nc_bad, nc_destroyed);
        fails++;
    }

    /* 6. InheritWindowMonitor: matches Windows 11 valid/desktop/NULL/invalid handle rules (#349) */
    pInheritWindowMonitor fn_inh = (pInheritWindowMonitor)(void *)GetProcAddress(u32, "InheritWindowMonitor");
    HWND own_top2 = CreateWindowExW(0, L"STATIC", L"top2", WS_OVERLAPPEDWINDOW, 0, 0, 80, 60, NULL, NULL, NULL, NULL);
    SetLastError(0x6101);
    BOOL inh_own = fn_inh && fn_inh(own_top, own_top2) && GetLastError() == 0x6101;
    SetLastError(0x6102);
    BOOL inh_self = fn_inh && fn_inh(own_top, own_top) && GetLastError() == 0x6102;
    SetLastError(0x6103);
    BOOL inh_child_src = fn_inh && fn_inh(own_top, own_child) && GetLastError() == 0x6103;
    SetLastError(0x6104);
    BOOL inh_desk_src = fn_inh && fn_inh(own_top, GetDesktopWindow()) && GetLastError() == 0x6104;
    SetLastError(0x6105);
    BOOL inh_null_src = fn_inh && fn_inh(own_top, NULL) && GetLastError() == 0x6105;
    SetLastError(0x6106);
    BOOL inh_child_dst = fn_inh && fn_inh(own_child, own_top) && GetLastError() == 0x6106;
    SetLastError(0);
    BOOL inh_null_dst = fn_inh && !fn_inh(NULL, own_top) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE;
    SetLastError(0);
    BOOL inh_bad_dst = fn_inh && !fn_inh((HWND)(ULONG_PTR)0x123456, own_top) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE;
    SetLastError(0);
    BOOL inh_bad_src = fn_inh && !fn_inh(own_top, (HWND)(ULONG_PTR)0x123456) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE;
    SetLastError(0x6109);
    BOOL inh_desk_dst = fn_inh && !fn_inh(GetDesktopWindow(), own_top) && GetLastError() == 0x6109;
    BOOL inh_ok = inh_own && inh_self && inh_child_src && inh_desk_src && inh_null_src &&
                  inh_child_dst && inh_null_dst && inh_bad_dst && inh_bad_src && inh_desk_dst;
    printf("InheritWindowMonitor: %s\n", inh_ok ? "ok" : "FAIL");
    if (!inh_ok) {
        printf("  own=%d self=%d csrc=%d dsrc=%d nsrc=%d cdst=%d ndst=%d bdst=%d bsrc=%d ddst=%d\n",
               inh_own, inh_self, inh_child_src, inh_desk_src, inh_null_src,
               inh_child_dst, inh_null_dst, inh_bad_dst, inh_bad_src, inh_desk_dst);
        fails++;
    }
    if (own_top2) DestroyWindow(own_top2);
    if (own_top) DestroyWindow(own_top);

    /* 7. D3DKMTSet/GetProcessSchedulingPriorityClass (gdi32.dll, matches Windows 11 status & LastError rules, #349) */
    pD3DKMTSetProcessSchedulingPriorityClass fn_set_prio =
        (pD3DKMTSetProcessSchedulingPriorityClass)(void *)GetProcAddress(g32, "D3DKMTSetProcessSchedulingPriorityClass");
    pD3DKMTGetProcessSchedulingPriorityClass fn_get_prio =
        (pD3DKMTGetProcessSchedulingPriorityClass)(void *)GetProcAddress(g32, "D3DKMTGetProcessSchedulingPriorityClass");
    LONG prio = -1;
    SetLastError(0x7001);
    BOOL prio_init = fn_get_prio && fn_get_prio(GetCurrentProcess(), &prio) == 0 && prio == 2 && GetLastError() == 0x7001;

    BOOL prio_range = (fn_set_prio != NULL && fn_get_prio != NULL);
    for (LONG c = 0; c <= 5 && prio_range; c++) {
        LONG got = -1;
        SetLastError(0x7100 + (DWORD)c);
        if (fn_set_prio(GetCurrentProcess(), c) != 0 || GetLastError() != 0x7100 + (DWORD)c) prio_range = FALSE;
        if (fn_get_prio(GetCurrentProcess(), &got) != 0 || got != c || GetLastError() != 0x7100 + (DWORD)c) prio_range = FALSE;
    }

    /* Invalid classes leave stored class unchanged */
    LONG bad_classes[] = { -1, 6, 7, 100 };
    BOOL prio_bad_class = (fn_set_prio != NULL && fn_get_prio != NULL);
    for (size_t i = 0; i < sizeof(bad_classes) / sizeof(bad_classes[0]) && prio_bad_class; i++) {
        LONG got = -1;
        SetLastError(0x7200 + (DWORD)i);
        if (fn_set_prio(GetCurrentProcess(), bad_classes[i]) != (LONG)0xC000000D ||
            GetLastError() != 0x7200 + (DWORD)i)
            prio_bad_class = FALSE;
        if (fn_get_prio(GetCurrentProcess(), &got) != 0 || got != 5) prio_bad_class = FALSE;
    }

    /* Invalid handles (checked before class), thread handle, limited-info handle, NULL out pointer */
    LONG sentinel = 77;
    SetLastError(0x7301);
    BOOL prio_bad_hdl = fn_set_prio && fn_get_prio &&
                        fn_set_prio(NULL, 99) == (LONG)0xC0000008 &&
                        fn_set_prio((HANDLE)(ULONG_PTR)0x123456, 99) == (LONG)0xC0000008 &&
                        fn_get_prio(NULL, &sentinel) == (LONG)0xC0000008 && sentinel == 77 &&
                        fn_get_prio((HANDLE)(ULONG_PTR)0x123456, &sentinel) == (LONG)0xC0000008 && sentinel == 77 &&
                        fn_get_prio(GetCurrentThread(), &sentinel) == (LONG)0xC0000024 && sentinel == 77 &&
                        fn_get_prio(GetCurrentProcess(), NULL) == (LONG)0xC000000D &&
                        GetLastError() == 0x7301;

    HANDLE h_lim = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, GetCurrentProcessId());
    HANDLE h_qry = OpenProcess(PROCESS_QUERY_INFORMATION, FALSE, GetCurrentProcessId());
    LONG qgot = -1;
    SetLastError(0x7302);
    BOOL prio_access = (h_lim != NULL && h_qry != NULL) && fn_set_prio && fn_get_prio &&
                       fn_set_prio(h_lim, 2) == (LONG)0xC0000022 &&
                       fn_get_prio(h_lim, &sentinel) == (LONG)0xC0000022 && sentinel == 77 &&
                       fn_get_prio(h_qry, &qgot) == 0 && qgot == 5 &&
                       GetLastError() == 0x7302;
    if (h_lim) CloseHandle(h_lim);
    if (h_qry) CloseHandle(h_qry);

    BOOL prio_xproc = test_d3dkmt_cross_process(fn_set_prio, fn_get_prio);
    BOOL prio_vk = test_d3dkmt_vulkan_device(fn_set_prio);

    BOOL prio_ok = prio_init && prio_range && prio_bad_class && prio_bad_hdl && prio_access && prio_xproc && prio_vk;
    printf("D3DKMTProcessSchedulingPriorityClass: %s\n", prio_ok ? "ok" : "FAIL");
    if (!prio_ok) {
        printf("  init=%d range=%d bad_cls=%d bad_hdl=%d access=%d xproc=%d vk=%d\n",
               prio_init, prio_range, prio_bad_class, prio_bad_hdl, prio_access, prio_xproc, prio_vk);
        fails++;
    }

    /* 8. D3DKMTSet/GetProcessSchedulingPriorityBand (gdi32.dll, 1 pointer arg, STATUS_ACCESS_DENIED, #349) */
    pD3DKMTSetProcessSchedulingPriorityBand fn_set_band =
        (pD3DKMTSetProcessSchedulingPriorityBand)(void *)GetProcAddress(g32, "D3DKMTSetProcessSchedulingPriorityBand");
    pD3DKMTGetProcessSchedulingPriorityBand fn_get_band =
        (pD3DKMTGetProcessSchedulingPriorityBand)(void *)GetProcAddress(g32, "D3DKMTGetProcessSchedulingPriorityBand");
    unsigned char band_buf[64];
    memset(band_buf, 0, sizeof(band_buf));
    BOOL band_ok = (fn_set_band != NULL && fn_get_band != NULL);
    /* Call repeatedly in a loop so any stdcall stack mismatch on 32-bit immediately faults. */
    for (int i = 0; i < 8 && band_ok; i++) {
        SetLastError(0x7400 + (DWORD)i);
        if (fn_set_band(NULL) != (LONG)0xC0000022 ||
            fn_set_band(band_buf) != (LONG)0xC0000022 ||
            fn_get_band(NULL) != (LONG)0xC0000022 ||
            fn_get_band(band_buf) != (LONG)0xC0000022 ||
            GetLastError() != 0x7400 + (DWORD)i)
            band_ok = FALSE;
    }
    printf("D3DKMTProcessSchedulingPriorityBand: %s\n", band_ok ? "ok" : "FAIL");
    if (!band_ok) fails++;

    if (w) DestroyWindow(w);
    return fails;
}
