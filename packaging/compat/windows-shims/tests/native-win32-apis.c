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

    if (w) DestroyWindow(w);
    return fails;
}
