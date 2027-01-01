/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Tells which programs have a font that was added while they run, and when it is gone again. Used by
 * windows-answers.py. The font is a copy of Tahoma with another name.
 *
 * Windows reads the list of installed fonts only when it starts, so that part is not done there.
 */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <windows.h>

/* The 64-bit and the 32-bit program run at the same time and have a font each. */
static const WCHAR NAME[] = {sizeof(void *) == 8 ? 'X' : 'Y', 'a', 'h', 'o', 'm', 'a', 0};
static const WCHAR LIST[] = L"Software\\Microsoft\\Windows NT\\CurrentVersion\\Fonts";

static WCHAR path[MAX_PATH + 32];

/* Tell if this program has the font, not another one in its place. */
static int is_here(void)
{
    HFONT font = CreateFontW(-20, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0, NAME);
    HDC dc = CreateCompatibleDC(NULL);
    WCHAR name[LF_FACESIZE] = L"";
    HGDIOBJ old = SelectObject(dc, font);

    GetTextFaceW(dc, LF_FACESIZE, name);
    SelectObject(dc, old);
    DeleteObject(font);
    DeleteDC(dc);
    return !lstrcmpiW(name, NAME);
}

static int do_it(const char *action)
{
    if (!strcmp(action, "adds")) return AddFontResourceW(path);
    if (!strcmp(action, "removes")) return RemoveFontResourceW(path) != 0;
    if (!strcmp(action, "adds for itself")) return AddFontResourceExW(path, FR_PRIVATE, NULL);
    if (!strcmp(action, "removes for itself")) return RemoveFontResourceExW(path, FR_PRIVATE, NULL) != 0;
    return is_here();
}

/* Let another program do it. */
static int let_do(const char *action)
{
    STARTUPINFOW start = {.cb = sizeof(start)};
    WCHAR command[MAX_PATH + 32], self[MAX_PATH];
    PROCESS_INFORMATION process;
    DWORD result = 0;

    GetModuleFileNameW(NULL, self, MAX_PATH);
    swprintf(command, ARRAYSIZE(command), L"\"%ls\" \"%hs\"", self, action);
    if (!CreateProcessW(NULL, command, NULL, NULL, FALSE, 0, NULL, NULL, &start, &process)) return -1;
    WaitForSingleObject(process.hProcess, INFINITE);
    GetExitCodeProcess(process.hProcess, &result);
    CloseHandle(process.hProcess);
    CloseHandle(process.hThread);
    return (int)result;
}

static void step(BOOL other, const char *action)
{
    int result = other ? let_do(action) : do_it(action);

    printf("%s %s: %d, here %d, new program %d\n", other ? "another program" : "this program", action, result,
           is_here(), let_do("looks"));
}

static void write_font(const BYTE *data, DWORD size)
{
    HANDLE file = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    DWORD written = 0;

    WriteFile(file, data, size, &written, NULL);
    CloseHandle(file);
}

/* Replace the name everywhere, in both forms that a font has it. */
static void rename_font(BYTE *data, DWORD size)
{
    static const char wide[] = "\0T\0a\0h\0o\0m\0a", narrow[] = "Tahoma";
    DWORD i;

    for (i = 0; i + sizeof(wide) <= size; i++) {
        if (!memcmp(data + i, wide, sizeof(wide) - 1)) data[i + 1] = (BYTE)NAME[0];
        if (!memcmp(data + i, narrow, sizeof(narrow) - 1)) data[i] = (BYTE)NAME[0];
    }
}

static void test_list(void)
{
    WCHAR long_name[200], name[32];
    HKEY list;
    size_t i;

    /* A collection has the names of all its fonts in one value. This one is before the font in the list. */
    for (i = 0; i < ARRAYSIZE(long_name) - 1; i++) long_name[i] = NAME[0] - 1;
    long_name[i] = 0;
    swprintf(name, ARRAYSIZE(name), L"%ls (TrueType)", NAME);

    if (RegOpenKeyExW(HKEY_LOCAL_MACHINE, LIST, 0, KEY_SET_VALUE, &list)) return;
    RegSetValueExW(list, long_name, 0, REG_SZ, (const BYTE *)L"none.ttc", sizeof(L"none.ttc"));
    RegSetValueExW(list, name, 0, REG_SZ, (const BYTE *)path, (lstrlenW(path) + 1) * sizeof(WCHAR));
    printf("installed: new program %d, ", let_do("looks"));
    printf("next program %d\n", let_do("looks"));
    RegDeleteValueW(list, name);
    RegDeleteValueW(list, long_name);
    RegCloseKey(list);
    printf("not installed any more: new program %d\n", let_do("looks"));
}

int main(int count, char **arguments)
{
    HDC dc = CreateCompatibleDC(NULL);
    WCHAR folder[MAX_PATH];
    DWORD size;
    BYTE *data;

    GetTempPathW(MAX_PATH, folder);
    swprintf(path, ARRAYSIZE(path), L"%ls%ls.ttf", folder, NAME);
    if (count > 1) return do_it(arguments[1]);

    SelectObject(dc, CreateFontW(-20, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0, L"Tahoma"));
    size = GetFontData(dc, 0, 0, NULL, 0);
    if (size == GDI_ERROR || !(data = malloc(size)) || GetFontData(dc, 0, 0, data, size) != size) return 1;
    rename_font(data, size);
    write_font(data, size);

    step(FALSE, "looks");
    step(FALSE, "adds");
    step(TRUE, "adds");
    step(FALSE, "removes");
    step(TRUE, "removes");
    step(FALSE, "removes");
    step(TRUE, "adds");
    step(FALSE, "removes");
    step(FALSE, "adds for itself");
    step(FALSE, "removes");
    step(TRUE, "removes for itself");
    step(FALSE, "adds");
    step(FALSE, "removes for itself");
    step(TRUE, "removes");
    step(TRUE, "adds for itself");
    DeleteFileW(path);

    if (GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "wine_get_version")) {
        swprintf(path, ARRAYSIZE(path), L"%lsinstalled %ls.ttf", folder, NAME);
        write_font(data, size);
        test_list();
        DeleteFileW(path);
    }
    return 0;
}
