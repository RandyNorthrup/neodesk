/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * A window that is shown minimized at first, as behind a splash screen, and opens later (issue #301). It needs a Wayland
 * compositor that tiles windows to show more than whether the program gets to its end. Used by windows-answers.py.
 */
#include <stdio.h>
#include <windows.h>

static LRESULT CALLBACK draws_when_sized(HWND window, UINT message, WPARAM wparam, LPARAM lparam)
{
    if (message == WM_SIZE) RedrawWindow(window, NULL, NULL, RDW_INVALIDATE | RDW_ERASE | RDW_FRAME | RDW_UPDATENOW);
    return DefWindowProcW(window, message, wparam, lparam);
}

static void wait_and_tell(HWND window, const char *what)
{
    ULONGLONG end = GetTickCount64() + 1000;
    MSG message;

    while (GetTickCount64() < end)
    {
        while (PeekMessageW(&message, NULL, 0, 0, PM_REMOVE)) DispatchMessageW(&message);
        MsgWaitForMultipleObjects(0, NULL, FALSE, 50, QS_ALLINPUT);
    }
    printf("%s: minimized=%d\n", what, IsIconic(window));
    fflush(stdout);
}

int main(void)
{
    WNDCLASSW class = {.lpfnWndProc = draws_when_sized,
                       .hInstance = GetModuleHandleW(NULL),
                       .lpszClassName = L"start-minimized",
                       .hbrBackground = (HBRUSH)(COLOR_WINDOW + 1)};
    HWND window;

    RegisterClassW(&class);
    window = CreateWindowW(class.lpszClassName, L"Main window", WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, CW_USEDEFAULT, 600, 400,
                           NULL, NULL, class.hInstance, NULL);
    ShowWindow(window, SW_SHOWMINIMIZED);
    wait_and_tell(window, "shown minimized");
    ShowWindow(window, SW_RESTORE);
    wait_and_tell(window, "restored");
    ShowWindow(window, SW_MINIMIZE);
    wait_and_tell(window, "minimized");
    ShowWindow(window, SW_RESTORE);
    wait_and_tell(window, "restored");
    DestroyWindow(window);
    return 0;
}
