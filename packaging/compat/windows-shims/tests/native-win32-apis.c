/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Verifies the universal Win32 APIs implemented natively in Wine (patch 106) work in both 64-bit
 * and 32-bit processes without any AppInit or ole32 shim loaded (issue #198). Used by run.sh.
 */
#include <stdio.h>
#include <windows.h>
#include <oleacc.h>

typedef BOOL (WINAPI *pCalculatePopupWindowPosition)(const POINT *, const SIZE *, UINT, RECT *, RECT *);
typedef BOOL (WINAPI *pSetFileShortNameW)(HANDLE, LPCWSTR);
typedef BOOL (WINAPI *pSetFileShortNameA)(HANDLE, LPCSTR);
typedef HRESULT (WINAPI *pCreateStdAccessibleProxyW)(HWND, LPCWSTR, LONG, REFIID, void **);
typedef HRESULT (WINAPI *pCreateStdAccessibleProxyA)(HWND, LPCSTR, LONG, REFIID, void **);

int main(void)
{
    int fails = 0;
    HWND w = CreateWindowExW(0, L"STATIC", L"native", 0, 0, 0, 40, 40, HWND_MESSAGE, NULL, NULL, NULL);
    HMODULE u32 = GetModuleHandleW(L"user32.dll");
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE acc = LoadLibraryW(L"oleacc.dll");

    /* 1. CalculatePopupWindowPosition clamps to monitor work area when anchor is inside rcWork */
    pCalculatePopupWindowPosition fn_pop = (pCalculatePopupWindowPosition)(void *)GetProcAddress(u32, "CalculatePopupWindowPosition");
    MONITORINFO mi;
    mi.cbSize = sizeof(mi);
    POINT origin = { 0, 0 };
    HMONITOR mon = MonitorFromPoint(origin, MONITOR_DEFAULTTONEAREST);
    BOOL has_mon = mon && GetMonitorInfoW(mon, &mi);
    POINT anchor = { has_mon ? mi.rcWork.left + 10 : 10, has_mon ? mi.rcWork.bottom - 10 : 100 };
    SIZE sz = { 200, 80 };
    RECT pos = { 0, 0, 0, 0 };
    BOOL pop_ok = fn_pop && fn_pop(&anchor, &sz, 0, NULL, &pos) &&
                  (pos.right - pos.left == 200) && (pos.bottom - pos.top == 80) &&
                  (!has_mon || (pos.top >= mi.rcWork.top && pos.bottom <= mi.rcWork.bottom &&
                                pos.left >= mi.rcWork.left && pos.right <= mi.rcWork.right)) &&
                  !fn_pop(NULL, &sz, 0, NULL, &pos) && GetLastError() == ERROR_INVALID_PARAMETER;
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

    /* 3. SetFileShortNameA/W validates arguments and returns ERROR_PRIVILEGE_NOT_HELD */
    pSetFileShortNameW fn_sfnw = (pSetFileShortNameW)(void *)GetProcAddress(k32, "SetFileShortNameW");
    pSetFileShortNameA fn_sfna = (pSetFileShortNameA)(void *)GetProcAddress(k32, "SetFileShortNameA");
    BOOL sfn_ok = fn_sfnw && fn_sfna &&
                  !fn_sfnw((HANDLE)1, L"SHORT.TXT") && GetLastError() == ERROR_PRIVILEGE_NOT_HELD &&
                  !fn_sfna((HANDLE)1, "SHORT.TXT") && GetLastError() == ERROR_PRIVILEGE_NOT_HELD &&
                  !fn_sfnw(INVALID_HANDLE_VALUE, L"SHORT.TXT") && GetLastError() == ERROR_INVALID_HANDLE;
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

    if (w) DestroyWindow(w);
    return fails;
}
