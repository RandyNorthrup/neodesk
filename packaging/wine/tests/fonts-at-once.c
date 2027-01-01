/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Tells if a program goes on while another one adds and removes many fonts for everybody. Used by windows-answers.py. The fonts
 * are the same copy of Tahoma under many file names, and the last name comes first, so that each one is put in front of the
 * others in a list that is sorted by names. This program looks for the first time when half of them are there, so that it is
 * still busy with these when the next ones come.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>

#define FILES 100

static void name_file(char path[MAX_PATH + 32], const char *folder, int number)
{
    snprintf(path, MAX_PATH + 32, "%s%s-at-once-%03d.ttf", folder, sizeof(void *) == 8 ? "64" : "32", number);
}

static HANDLE half_are_there(void)
{
    return CreateEventA(NULL, TRUE, FALSE, sizeof(void *) == 8 ? "64-at-once" : "32-at-once");
}

/* This is the other program. */
static int add_and_remove(const char *folder)
{
    char path[MAX_PATH + 32];
    int i, added = 0, removed = 0;

    for (i = FILES - 1; i >= 0; i--) {
        if (i == FILES / 2) SetEvent(half_are_there());
        name_file(path, folder, i);
        added += AddFontResourceA(path) != 0;
    }
    for (i = 0; i < FILES; i++) {
        name_file(path, folder, i);
        removed += RemoveFontResourceA(path) != 0;
    }
    return added == FILES && removed == FILES;
}

static HFONT create_font(void)
{
    return CreateFontA(-20, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0, "Tahoma");
}

int main(int count, char **words)
{
    char folder[MAX_PATH], path[MAX_PATH + 32], first[MAX_PATH + 32], self[MAX_PATH], command[2 * MAX_PATH + 16], face[LF_FACESIZE];
    HDC dc = CreateCompatibleDC(NULL);
    STARTUPINFOA start = {.cb = sizeof(start)};
    PROCESS_INFORMATION other;
    DWORD size, written, result = 0;
    HGDIOBJ old;
    HANDLE file, half = half_are_there();
    void *data;
    int i, looked = 0, right = 0;

    if (count == 2) return add_and_remove(words[1]);

    old = SelectObject(dc, create_font());
    size = GetFontData(dc, 0, 0, NULL, 0);
    if (size == GDI_ERROR || !(data = malloc(size))) return 1;
    GetFontData(dc, 0, 0, data, size);
    GetTempPathA(MAX_PATH, folder);
    name_file(first, folder, 0);
    file = CreateFileA(first, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    WriteFile(file, data, size, &written, NULL);
    CloseHandle(file);
    free(data);
    for (i = 1; i < FILES; i++) {
        name_file(path, folder, i);
        DeleteFileA(path);
        if (!CreateHardLinkA(path, first, NULL)) printf("no second name for the file\n");
    }

    GetModuleFileNameA(NULL, self, MAX_PATH);
    folder[strlen(folder) - 1] = '/'; /* a backslash in front of the quotation mark would belong to it */
    snprintf(command, sizeof(command), "\"%s\" \"%s\"", self, folder);
    if (!CreateProcessA(self, command, NULL, NULL, FALSE, 0, NULL, NULL, &start, &other)) return 1;
    WaitForSingleObject(half, INFINITE);
    while (WaitForSingleObject(other.hProcess, 0) == WAIT_TIMEOUT) {
        DeleteObject(SelectObject(dc, create_font()));
        GetTextFaceA(dc, LF_FACESIZE, face);
        right += !strcmp(face, "Tahoma");
        looked++;
    }
    GetExitCodeProcess(other.hProcess, &result);
    printf("the other program added and removed all fonts: %s\n", result ? "yes" : "no");
    printf("this one went on with its own font: %s\n", looked && right == looked ? "yes" : "no");

    DeleteObject(SelectObject(dc, old));
    DeleteDC(dc);
    for (i = 0; i < FILES; i++) {
        name_file(path, folder, i);
        DeleteFileA(path);
    }
    return 0;
}
