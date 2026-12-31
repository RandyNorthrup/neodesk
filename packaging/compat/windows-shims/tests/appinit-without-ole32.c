/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Opens a window without loading ole32.dll and reports whether AppInit_DLLs loaded and activated
 * neodesk_compat_shim.dll cleanly (issue #198). Used by run.sh.
 */
#include <stdio.h>
#include <windows.h>

int main(void)
{
    HWND window = CreateWindowExW(0, L"STATIC", L"", 0, 0, 0, 10, 10, HWND_MESSAGE, NULL, NULL, NULL);
    HMODULE shim = GetModuleHandleW(L"neodesk_compat_shim.dll");
    HMODULE ole32 = GetModuleHandleW(L"ole32.dll");
    LONG active = 0;

    if (shim)
    {
        LONG *flag = (LONG *)(void *)GetProcAddress(shim, "ms365_shim_active");
        if (flag) active = *flag;
    }
    printf("window %d, shim loaded %d, shim active %ld, ole32 loaded %d\n",
           window != NULL, shim != NULL, active, ole32 != NULL);
    if (window) DestroyWindow(window);
    return 0;
}
