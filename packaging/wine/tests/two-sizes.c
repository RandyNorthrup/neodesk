/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * A new window that gets its second size while it still takes the first one (issue #462). It needs a Wayland compositor
 * that tiles windows to show more than whether the program gets to its end: the first window is made larger, and while
 * it takes that size, the second window takes half of the screen from it. Used by windows-answers.py.
 */
#include <stdio.h>
#include <windows.h>

#define ROUNDS 5
#define NEXT_SIZE_MS 40 /* the compositor sends the next size meanwhile */
#define MAX_PICTURES 6  /* of each window while it takes a size */

static HWND second;
static BOOL takes_sizes;

static void draw(HWND window)
{
    HDC dc = GetDC(window);
    RECT area;

    GetClientRect(window, &area);
    FillRect(dc, &area, (HBRUSH)GetStockObject(GRAY_BRUSH));
    ReleaseDC(window, dc);
    GdiFlush();
}

static LRESULT CALLBACK draws_while_sized(HWND window, UINT message, WPARAM wparam, LPARAM lparam)
{
    LONG_PTR pictures = GetWindowLongPtrW(window, GWLP_USERDATA);

    if (takes_sizes && (message == WM_WINDOWPOSCHANGING || message == WM_SIZE) && pictures < MAX_PICTURES)
    {
        SetWindowLongPtrW(window, GWLP_USERDATA, pictures + 1);
        if (!second)
            second = CreateWindowW(L"second", L"second", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 100, 100, 400, 300, NULL,
                                   NULL, NULL, NULL);
        Sleep(NEXT_SIZE_MS);
        draw(window);
    }
    return DefWindowProcW(window, message, wparam, lparam);
}

static void handle_messages(ULONGLONG duration)
{
    ULONGLONG end = GetTickCount64() + duration;
    MSG message;

    while (GetTickCount64() < end)
    {
        while (PeekMessageW(&message, NULL, 0, 0, PM_REMOVE)) DispatchMessageW(&message);
        /* Wine shows what was drawn when a program waits. The size has to come before that. */
        MsgWaitForMultipleObjects(0, NULL, FALSE, 5, QS_ALLINPUT);
    }
}

int main(void)
{
    WNDCLASSW first_class = {.lpfnWndProc = draws_while_sized, .lpszClassName = L"first"};
    WNDCLASSW second_class = {.lpfnWndProc = DefWindowProcW, .lpszClassName = L"second"};
    int round;

    RegisterClassW(&first_class);
    RegisterClassW(&second_class);
    for (round = 1; round <= ROUNDS; round++)
    {
        HWND first = CreateWindowW(L"first", L"first", WS_OVERLAPPEDWINDOW, 100, 100, 400, 300, NULL, NULL, NULL, NULL);

        second = NULL;
        /* Without a picture: that would take the first size before the program handles it. */
        SetWindowPos(first, NULL, 0, 0, 0, 0,
                     SWP_SHOWWINDOW | SWP_NOREDRAW | SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER);
        Sleep(NEXT_SIZE_MS);
        takes_sizes = TRUE;
        handle_messages(300);
        takes_sizes = FALSE;
        DestroyWindow(first);
        DestroyWindow(second);
        handle_messages(60);
        printf("round %d\n", round);
        fflush(stdout);
    }
    return 0;
}
