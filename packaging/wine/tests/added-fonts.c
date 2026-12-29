/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Tells if fonts that a program adds and removes count at once, also when it used their name before.
 * Used by windows-answers.py. The font is a copy of Tahoma with another name.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>

static HDC dc;

/* Select a font by this name and tell if it is really the one that has it. */
static BOOL is_there(const WCHAR *name)
{
    HFONT font = CreateFontW(-20, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0, name);
    HFONT previous = SelectObject(dc, font);
    OUTLINETEXTMETRICW *metrics = NULL;
    UINT size = GetOutlineTextMetricsW(dc, 0, NULL);
    BOOL there = FALSE;

    if (size && (metrics = malloc(size)) && GetOutlineTextMetricsW(dc, size, metrics))
        there = !lstrcmpiW((WCHAR *)((BYTE *)metrics + (ULONG_PTR)metrics->otmpFamilyName), name);
    free(metrics);
    SelectObject(dc, previous);
    DeleteObject(font);
    return there;
}

/* Replace the name everywhere, in both forms that a font has it. */
static void rename_font(BYTE *data, DWORD size)
{
    static const char wide[] = "\0T\0a\0h\0o\0m\0a", narrow[] = "Tahoma";
    DWORD i;

    for (i = 0; i + sizeof(wide) <= size; i++)
    {
        if (!memcmp(data + i, wide, sizeof(wide) - 1)) data[i + 1] = 'Z';
        if (!memcmp(data + i, narrow, sizeof(narrow) - 1)) data[i] = 'Z';
    }
}

int main(void)
{
    WCHAR folder[MAX_PATH], path[MAX_PATH];
    DWORD size, count, written = 0;
    HANDLE file, added;
    HFONT font;
    BYTE *data;
    int files;

    dc = CreateCompatibleDC(NULL);
    font = CreateFontW(-20, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0, L"Tahoma");
    SelectObject(dc, font);
    size = GetFontData(dc, 0, 0, NULL, 0);
    if (size == GDI_ERROR || !(data = malloc(size)) || GetFontData(dc, 0, 0, data, size) != size) return 1;
    rename_font(data, size);
    printf("before: %d\n", is_there(L"Zahoma"));

    added = AddFontMemResourceEx(data, size, NULL, &count);
    printf("added from memory %d: %d\n", added != NULL, is_there(L"Zahoma"));
    printf("removed %d: ", RemoveFontMemResourceEx(added) != 0);
    printf("%d\n", is_there(L"Zahoma"));
    printf("removed again: %d\n", RemoveFontMemResourceEx(added) != 0);

    GetTempPathW(MAX_PATH, folder);
    GetTempFileNameW(folder, L"fnt", 0, path);
    file = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    WriteFile(file, data, size, &written, NULL);
    CloseHandle(file);
    files = AddFontResourceExW(path, FR_PRIVATE, NULL);
    printf("added from a file %d: %d\n", files, is_there(L"Zahoma"));
    printf("removed %d: ", RemoveFontResourceExW(path, FR_PRIVATE, NULL) != 0);
    printf("%d\n", is_there(L"Zahoma"));
    DeleteFileW(path);
    return 0;
}
