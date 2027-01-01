/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Tells which font a program gets when there are several versions of it, some for all programs and some only for this
 * one, and when another program takes a font away and adds it again. Used by windows-answers.py. The fonts are copies of
 * Tahoma with another name and version.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>

enum place { FOR_ALL, OWN, MEMORY };

/* The 64-bit and the 32-bit program run at the same time and have fonts of their own. */
static const WCHAR NAME[] = {sizeof(void *) == 8 ? 'V' : 'W', 'a', 'h', 'o', 'm', 'a', 0};

static struct {
    WCHAR path[MAX_PATH + 32];
    BYTE *data;
    HANDLE handle;
} fonts[4];
static DWORD size;

static DWORD get32(const BYTE *at)
{
    return (DWORD)at[0] << 24 | at[1] << 16 | at[2] << 8 | at[3];
}

/* The version of the font that a program gets, or 0 if it gets another one. */
static int version(void)
{
    HFONT font = CreateFontW(-20, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0, NAME);
    HDC dc = CreateCompatibleDC(NULL);
    HGDIOBJ old = SelectObject(dc, font);
    WCHAR name[LF_FACESIZE] = L"";
    BYTE head[8] = {0};

    GetTextFaceW(dc, LF_FACESIZE, name);
    GetFontData(dc, 0x64616568, 0, head, sizeof(head)); /* "head" */
    SelectObject(dc, old);
    DeleteObject(font);
    DeleteDC(dc);
    return lstrcmpiW(name, NAME) ? 0 : head[5];
}

static void add(enum place place, int number)
{
    static const char *const names[] = {"for all", "own", "memory"};
    DWORD count = 0;

    if (place == FOR_ALL) count = AddFontResourceW(fonts[number].path);
    if (place == OWN) count = AddFontResourceExW(fonts[number].path, FR_PRIVATE, NULL);
    if (place == MEMORY) fonts[number].handle = AddFontMemResourceEx(fonts[number].data, size, NULL, &count);
    printf(" +%d %s%s: %d", number, names[place], count == 1 ? "" : " failed", version());
}

static void take_away(enum place place, int number)
{
    BOOL done = FALSE;

    if (place == FOR_ALL) done = RemoveFontResourceW(fonts[number].path);
    if (place == OWN) done = RemoveFontResourceExW(fonts[number].path, FR_PRIVATE, NULL);
    if (place == MEMORY) done = RemoveFontMemResourceEx(fonts[number].handle);
    printf(" -%d%s: %d", number, done ? "" : " failed", version());
}

/* What the other program does: like an installer, take a font away and add it again, with this version in the file. */
static int renew(int number, int version)
{
    if (!RemoveFontResourceW(fonts[number].path)) return 1;
    if (version != number && !CopyFileW(fonts[version].path, fonts[number].path, FALSE)) return 2;
    return AddFontResourceW(fonts[number].path) ? 0 : 3;
}

static void let_renew(int number, int new_version)
{
    WCHAR program[MAX_PATH], command[MAX_PATH + 32];
    STARTUPINFOW startup = {.cb = sizeof(startup)};
    PROCESS_INFORMATION process;
    DWORD result = ~0u;

    GetModuleFileNameW(NULL, program, MAX_PATH);
    swprintf(command, ARRAYSIZE(command), L"\"%ls\" %d %d", program, number, new_version);
    if (CreateProcessW(NULL, command, NULL, NULL, FALSE, 0, NULL, NULL, &startup, &process)) {
        WaitForSingleObject(process.hProcess, INFINITE);
        GetExitCodeProcess(process.hProcess, &result);
        CloseHandle(process.hThread);
        CloseHandle(process.hProcess);
    }
    printf(" %d renewed%s: %d", number, result ? " failed" : "", version());
}

static void name_files(void)
{
    WCHAR folder[MAX_PATH];
    int number;

    GetTempPathW(MAX_PATH, folder);
    for (number = 1; number < (int)ARRAYSIZE(fonts); number++)
        swprintf(fonts[number].path, ARRAYSIZE(fonts[number].path), L"%ls%ls %d.ttf", folder, NAME, number);
}

static void make_fonts(BYTE *data)
{
    static const char wide[] = "\0T\0a\0h\0o\0m\0a", narrow[] = "Tahoma";
    BYTE *head = NULL;
    DWORD i, written;
    int number;

    for (i = 0; i + sizeof(wide) <= size; i++) {
        if (!memcmp(data + i, wide, sizeof(wide) - 1)) data[i + 1] = (BYTE)NAME[0];
        if (!memcmp(data + i, narrow, sizeof(narrow) - 1)) data[i] = (BYTE)NAME[0];
    }
    for (i = 0; i < (DWORD)(data[4] << 8 | data[5]); i++)
        if (!memcmp(data + 12 + 16 * i, "head", 4)) head = data + get32(data + 12 + 16 * i + 8);
    for (number = 1; head && number < (int)ARRAYSIZE(fonts); number++) {
        HANDLE file;

        memcpy(head + 4, "\0\0\0", 4);
        head[5] = (BYTE)number;
        fonts[number].data = malloc(size);
        memcpy(fonts[number].data, data, size);
        file = CreateFileW(fonts[number].path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
        WriteFile(file, data, size, &written, NULL);
        CloseHandle(file);
    }
}

int main(int count, char **arguments)
{
    static const enum place PLACES[][2] = {{FOR_ALL, FOR_ALL}, {FOR_ALL, OWN},   {FOR_ALL, MEMORY},
                                           {OWN, OWN},         {OWN, MEMORY},    {MEMORY, MEMORY}};
    HDC dc = CreateCompatibleDC(NULL);
    BYTE *data;
    size_t i;
    int number;

    name_files();
    if (count > 2) return renew(atoi(arguments[1]), atoi(arguments[2]));

    SelectObject(dc, CreateFontW(-20, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0, L"Tahoma"));
    size = GetFontData(dc, 0, 0, NULL, 0);
    if (size == GDI_ERROR || !(data = malloc(size)) || GetFontData(dc, 0, 0, data, size) != size) return 1;
    make_fonts(data);

    for (i = 0; i < ARRAYSIZE(PLACES); i++) {
        const enum place first = PLACES[i][0], second = PLACES[i][1];

        /* the newer one is the second, then the first */
        for (number = 1; number <= 2; number++) {
            add(first, number);
            add(second, 3 - number);
            take_away(second, 3 - number);
            add(second, 3 - number);
            take_away(first, number);
            add(first, number);
            take_away(second, 3 - number);
            take_away(first, number);
            printf("\n");
        }
    }
    add(FOR_ALL, 3);
    add(FOR_ALL, 1);
    add(MEMORY, 2);
    take_away(FOR_ALL, 3);
    take_away(MEMORY, 2);
    take_away(FOR_ALL, 1);
    printf("\n");
    add(FOR_ALL, 1);
    add(FOR_ALL, 2);
    let_renew(1, 1);
    let_renew(2, 2);
    let_renew(1, 3);
    take_away(FOR_ALL, 2);
    take_away(FOR_ALL, 1);
    printf("\n");
    for (number = 1; number < (int)ARRAYSIZE(fonts); number++) DeleteFileW(fonts[number].path);
    return 0;
}
