/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Statically imports both user32.dll and ole32.dll to verify that loading neodesk_compat_shim.dll
 * via AppInit_DLLs activates the shim instead of leaving both instances passive (issue #198).
 * Used by run.sh.
 */
#include <stdio.h>
#include <windows.h>
#include <objbase.h>

int main(void)
{
    HWND window = CreateWindowExW(0, L"STATIC", L"", 0, 0, 0, 10, 10, HWND_MESSAGE, NULL, NULL, NULL);
    HRESULT hr = CoInitialize(NULL);
    HMODULE shim = GetModuleHandleW(L"neodesk_compat_shim.dll");
    HMODULE ole32 = GetModuleHandleW(L"ole32.dll");
    LONG shim_active = 0, ole32_active = 0;

    if (shim)
    {
        LONG *flag = (LONG *)(void *)GetProcAddress(shim, "ms365_shim_active");
        if (flag) shim_active = *flag;
    }
    if (ole32)
    {
        LONG *flag = (LONG *)(void *)GetProcAddress(ole32, "ms365_shim_active");
        if (flag) ole32_active = *flag;
    }
    printf("window %d, active instances %ld, com ok %d\n",
           window != NULL, shim_active + ole32_active, SUCCEEDED(hr));
    if (SUCCEEDED(hr)) CoUninitialize();
    if (window) DestroyWindow(window);
    return 0;
}
