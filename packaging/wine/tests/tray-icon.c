/* SPDX-License-Identifier: MIT
 * Copyright (c) 2027 Randy Northrup
 *
 * A program with a tray icon that does what it is told, one word per line: add, hide, show, delete. After each word
 * it prints what Shell_NotifyIcon returned, and whether the window of the taskbar can be seen. For tray-host.py. */

#include <stdio.h>
#include <string.h>

#include <windows.h>
#include <shellapi.h>

static BOOL tell(DWORD message, NOTIFYICONDATAW *icon, DWORD state)
{
    icon->uFlags = NIF_ICON | NIF_TIP | NIF_MESSAGE | NIF_STATE;
    icon->dwStateMask = NIS_HIDDEN;
    icon->dwState = state;
    return Shell_NotifyIconW(message, icon);
}

int main(void)
{
    HWND owner = CreateWindowW(L"Static", L"Tray icon", WS_OVERLAPPEDWINDOW, 0, 0, 100, 100, NULL, NULL, NULL, NULL);
    NOTIFYICONDATAW icon = {.cbSize = sizeof(icon), .hWnd = owner, .uID = 1, .uCallbackMessage = WM_APP,
                            .szTip = L"Tray icon"};
    char word[16];

    icon.hIcon = LoadIconW(NULL, (const WCHAR *)IDI_INFORMATION);
    while (fgets(word, sizeof(word), stdin))
    {
        BOOL done = FALSE;
        HWND taskbar;

        word[strcspn(word, "\r\n")] = 0;
        if (!strcmp(word, "add")) done = tell(NIM_ADD, &icon, 0);
        else if (!strcmp(word, "hide")) done = tell(NIM_MODIFY, &icon, NIS_HIDDEN);
        else if (!strcmp(word, "show")) done = tell(NIM_MODIFY, &icon, 0);
        else if (!strcmp(word, "delete")) done = tell(NIM_DELETE, &icon, 0);
        Sleep(500); /* the taskbar shows its window a moment later */
        taskbar = FindWindowW(L"Shell_TrayWnd", NULL);
        printf("%s %d, taskbar %s\n", word, done, taskbar && IsWindowVisible(taskbar) ? "visible" : "hidden");
        fflush(stdout);
    }
    DestroyWindow(owner);
    return 0;
}
