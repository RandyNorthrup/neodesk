/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Creates windows in other threads while ole32.dll is loaded for the first time, as many programs do at their start.
 * Used by run.sh.
 */
#include <stdio.h>
#include <windows.h>

#define THREADS 3

static LONG windows, stop;

static DWORD WINAPI create_windows(void *unused)
{
    (void)unused;
    while (!stop)
    {
        HWND window = CreateWindowExW(0, L"STATIC", L"", 0, 0, 0, 1, 1, HWND_MESSAGE, NULL, NULL, NULL);
        if (window) DestroyWindow(window), InterlockedIncrement(&windows);
    }
    return 0;
}

int main(void)
{
    HANDLE threads[THREADS];
    HMODULE ole32;
    int i;

    for (i = 0; i < THREADS; i++) threads[i] = CreateThread(NULL, 0, create_windows, NULL, 0, NULL);
    while (windows < 10) Sleep(1);
    ole32 = LoadLibraryW(L"ole32.dll");
    printf("shim loaded: %d\n", GetProcAddress(ole32, "ms365_shim_present") != NULL);
    stop = 1;
    printf("threads that crashed: %d\n", WaitForMultipleObjects(THREADS, threads, TRUE, 3000) != WAIT_OBJECT_0);
    return 0;
}
