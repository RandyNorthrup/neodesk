/* SPDX-License-Identifier: MIT */
/* Copyright (c) 2026 Randy Northrup */

/*
 * Asks for a file that is not there, makes it with the other letter case, and asks again. Windows finds it every time.
 * Then changes the letter case of the name and changes it back.
 *
 * It works in the current folder. To test a USB stick, start it there: Linux itself ignores the letter case on FAT, but
 * only that of ASCII letters. A file system with whole seconds as times is worth a test too ("mkfs.ext4 -I 128"),
 * because Wine must not take an old list of the folder for a new one.
 */

#include <stdio.h>
#include <wchar.h>
#include <windows.h>

#define ROUNDS 15

static const struct {
    const char *what;
    const WCHAR *asked;
    const WCHAR *made;
} names[] = {
    {"ASCII letters", L"some name", L"SOME Name"},
    {"other letters", L"\u00e4\u00f6\u00fc \u0436\u0434 \u03c9 name", L"\u00c4\u00d6\u00dc \u0416\u0434 \u03a9 Name"},
    {"a short name", L"\u00e4\u00f6", L"\u00c4\u00f6"}, /* FAT keeps these in another way */
};

/* whether a name can be changed to another one, and is then listed like that */
static int renamed(const WCHAR *from, const WCHAR *to)
{
    WIN32_FIND_DATAW data;
    HANDLE find;

    if (!MoveFileW(from, to))
        return 0;
    find = FindFirstFileW(to, &data);
    if (find == INVALID_HANDLE_VALUE)
        return 0;
    FindClose(find);
    return !wcscmp(data.cFileName, wcschr(to, '\\') + 1);
}

int main(void)
{
    WCHAR folder[MAX_PATH], asked[MAX_PATH], made[MAX_PATH];

    setvbuf(stdout, NULL, _IONBF, 0);
    for (unsigned int i = 0; i < ARRAYSIZE(names); i++) {
        int found = 0, changed = 0;

        swprintf(folder, MAX_PATH, L"letter-case-%u-%lu", i, GetCurrentProcessId());
        if (!CreateDirectoryW(folder, NULL)) {
            printf("no folder: %lu\n", GetLastError());
            return 1;
        }
        for (int number = 0; number < ROUNDS; number++) {
            HANDLE file;

            swprintf(asked, MAX_PATH, L"%ls\\%ls%d.txt", folder, names[i].asked, number);
            swprintf(made, MAX_PATH, L"%ls\\%ls%d.txt", folder, names[i].made, number);
            GetFileAttributesW(asked);
            Sleep(25 + 5 * number); /* another point of the second every time */
            if (GetFileAttributesW(asked) != INVALID_FILE_ATTRIBUTES)
                printf("%d is there too early\n", number);
            file = CreateFileW(made, GENERIC_WRITE, 0, NULL, CREATE_NEW, 0, NULL);
            if (file == INVALID_HANDLE_VALUE) {
                printf("no file %d: %lu\n", number, GetLastError());
                continue;
            }
            CloseHandle(file);
            found += GetFileAttributesW(asked) != INVALID_FILE_ATTRIBUTES;
        }
        for (int number = 0; number < ROUNDS; number++) {
            swprintf(asked, MAX_PATH, L"%ls\\%ls%d.txt", folder, names[i].asked, number);
            swprintf(made, MAX_PATH, L"%ls\\%ls%d.txt", folder, names[i].made, number);
            changed += renamed(made, asked) && renamed(asked, made);
            DeleteFileW(made);
        }
        printf("%s: %d of %d found, %d changed\n", names[i].what, found, ROUNDS, changed);
        if (!RemoveDirectoryW(folder))
            printf("files are left: %lu\n", GetLastError());
    }
    return 0;
}
