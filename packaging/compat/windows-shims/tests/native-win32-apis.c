/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Verifies the universal Win32 APIs moved into Wine (patch 106) work natively in both 64-bit and
 * 32-bit processes without any AppInit or ole32 shim loaded (issue #198). Used by run.sh.
 */
#include <stdio.h>
#include <windows.h>
#include <oleacc.h>

typedef BOOL (WINAPI *pEnableNonClientDpiScaling)(HWND);
typedef BOOL (WINAPI *pCalculatePopupWindowPosition)(const POINT *, const SIZE *, UINT, RECT *, RECT *);
typedef BOOL (WINAPI *pInheritWindowMonitor)(HWND, HWND);
typedef BOOL (WINAPI *pSetFileShortNameW)(HANDLE, LPCWSTR);
typedef BOOL (WINAPI *pSetFileShortNameA)(HANDLE, LPCSTR);
typedef HRESULT (WINAPI *pCreateStdAccessibleProxyW)(HWND, LPCWSTR, LONG, REFIID, void **);
typedef HRESULT (WINAPI *pCreateStdAccessibleProxyA)(HWND, LPCSTR, LONG, REFIID, void **);
typedef LONG (WINAPI *pD3DKMTSetPrio)(HANDLE, LONG);
typedef LONG (WINAPI *pD3DKMTGetPrio)(HANDLE, LONG *);
typedef LONG (WINAPI *pD3DKMTSetBand)(HANDLE, UINT);

int main(void)
{
    int fails = 0;
    HWND w = CreateWindowExW(0, L"STATIC", L"native", 0, 0, 0, 40, 40, HWND_MESSAGE, NULL, NULL, NULL);
    HMODULE u32 = GetModuleHandleW(L"user32.dll");
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE g32 = GetModuleHandleW(L"gdi32.dll");
    HMODULE acc = LoadLibraryW(L"oleacc.dll");

    pEnableNonClientDpiScaling fn_dpi = (pEnableNonClientDpiScaling)(void *)GetProcAddress(u32, "EnableNonClientDpiScaling");
    BOOL dpi_ok = fn_dpi && fn_dpi(w) && GetLastError() == ERROR_SUCCESS &&
                  !fn_dpi(NULL) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE;
    printf("EnableNonClientDpiScaling: %s\n", dpi_ok ? "ok" : "FAIL");
    if (!dpi_ok) fails++;

    pCalculatePopupWindowPosition fn_pop = (pCalculatePopupWindowPosition)(void *)GetProcAddress(u32, "CalculatePopupWindowPosition");
    pInheritWindowMonitor fn_inh = (pInheritWindowMonitor)(void *)GetProcAddress(u32, "InheritWindowMonitor");
    POINT anchor = { 100, 100 };
    SIZE sz = { 200, 100 };
    RECT pos = { 0, 0, 0, 0 };
    BOOL pop_ok = fn_pop && fn_pop(&anchor, &sz, 0x10000, NULL, &pos) &&
                  (pos.right - pos.left == 200) && (pos.bottom - pos.top == 100) &&
                  !fn_pop(NULL, &sz, 0, NULL, &pos) && GetLastError() == ERROR_INVALID_PARAMETER &&
                  fn_inh && fn_inh(w, NULL) && !fn_inh(NULL, NULL) && GetLastError() == ERROR_INVALID_WINDOW_HANDLE;
    printf("PopupAndMonitor: %s\n", pop_ok ? "ok" : "FAIL");
    if (!pop_ok) fails++;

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

    pSetFileShortNameW fn_sfnw = (pSetFileShortNameW)(void *)GetProcAddress(k32, "SetFileShortNameW");
    pSetFileShortNameA fn_sfna = (pSetFileShortNameA)(void *)GetProcAddress(k32, "SetFileShortNameA");
    BOOL sfn_ok = fn_sfnw && fn_sfna &&
                  !fn_sfnw((HANDLE)1, L"SHORT.TXT") && GetLastError() == ERROR_PRIVILEGE_NOT_HELD &&
                  !fn_sfna((HANDLE)1, "SHORT.TXT") && GetLastError() == ERROR_PRIVILEGE_NOT_HELD &&
                  !fn_sfnw(INVALID_HANDLE_VALUE, L"SHORT.TXT") && GetLastError() == ERROR_INVALID_HANDLE;
    printf("SetFileShortName: %s\n", sfn_ok ? "ok" : "FAIL");
    if (!sfn_ok) fails++;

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

    pD3DKMTSetPrio fn_sp = (pD3DKMTSetPrio)(void *)GetProcAddress(g32, "D3DKMTSetProcessSchedulingPriorityClass");
    pD3DKMTGetPrio fn_gp = (pD3DKMTGetPrio)(void *)GetProcAddress(g32, "D3DKMTGetProcessSchedulingPriorityClass");
    pD3DKMTSetBand fn_sb = (pD3DKMTSetBand)(void *)GetProcAddress(g32, "D3DKMTSetProcessSchedulingPriorityBand");
    LONG prio = -1;
    BOOL d3d_ok = fn_sp && fn_gp && fn_sb &&
                  fn_gp(GetCurrentProcess(), &prio) == 0 && prio == 2 &&
                  fn_sp(GetCurrentProcess(), 4) == 0 &&
                  fn_gp(GetCurrentProcess(), &prio) == 0 && prio == 4 &&
                  fn_sp(GetCurrentProcess(), 99) == (LONG)0xC000000D &&
                  fn_sb(GetCurrentProcess(), 1) == 0;
    printf("D3DKMTSchedulingPriority: %s\n", d3d_ok ? "ok" : "FAIL");
    if (!d3d_ok) fails++;

    if (w) DestroyWindow(w);
    return fails;
}
