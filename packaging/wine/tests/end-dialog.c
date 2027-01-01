/* SPDX-License-Identifier: MIT */
/* Copyright (c) 2026 Randy Northrup */
/*
 * A dialog that another thread ends (issue #450), as programs do that show their progress in a dialog: the program
 * waits for that thread right after the dialog, and answers no messages while it waits.
 */
#include <windows.h>
#include <stdio.h>

#define ROUNDS 100
#define ANSWER 7
#define LONGEST_WAIT 2000 /* milliseconds */

static HWND dialog, owner;
static BOOL owner_was_enabled;

static INT_PTR CALLBACK dialog_proc(HWND window, UINT message, WPARAM wide, LPARAM parameter)
{
    (void)wide;
    (void)parameter;
    if (message == WM_INITDIALOG) dialog = window;
    if (message == WM_DESTROY && owner && !IsWindowEnabled(owner)) owner_was_enabled = FALSE;
    return message == WM_INITDIALOG;
}

static DWORD WINAPI work(void *parameter)
{
    (void)parameter;
    while (!dialog || !IsWindowVisible(dialog)) Sleep(1);
    EndDialog(dialog, ANSWER);
    return 0;
}

static void check(const char *name)
{
    static const struct
    {
        DLGTEMPLATE template;
        WORD no_menu, no_class, no_title;
    } box = {{.style = WS_POPUP | WS_VISIBLE | WS_CAPTION, .x = 10, .y = 10, .cx = 90, .cy = 40}, 0, 0, 0};
    int round, answers = 0;

    owner_was_enabled = TRUE;
    for (round = 0; round < ROUNDS; round++)
    {
        HANDLE thread;
        DWORD waited;

        dialog = NULL;
        thread = CreateThread(NULL, 0, work, NULL, 0, NULL);
        answers += DialogBoxIndirectParamW(NULL, &box.template, owner, dialog_proc, 0) == ANSWER;
        waited = WaitForSingleObject(thread, LONGEST_WAIT);
        CloseHandle(thread);
        if (waited == WAIT_OBJECT_0) continue;
        printf("%s: the program waits for the thread, and the thread for the program\n", name);
        return;
    }
    printf("%s: %d of %d answers", name, answers, ROUNDS);
    if (owner) printf(", the owner is enabled before the dialog goes: %s", owner_was_enabled ? "yes" : "no");
    printf("\n");
}

int main(void)
{
    WNDCLASSW class = {.lpfnWndProc = DefWindowProcW, .lpszClassName = L"end-dialog owner"};

    check("no owner");
    RegisterClassW(&class);
    owner = CreateWindowW(class.lpszClassName, L"end-dialog", WS_OVERLAPPEDWINDOW | WS_VISIBLE, 50, 50, 300, 200, NULL,
                          NULL, NULL, NULL);
    check("an owner");
    return 0;
}
