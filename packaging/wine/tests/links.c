/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Deletes, moves and replaces links to folders and files in all the ways that programs use, and tells what is left
 * (issue #235), and renames files so that only upper and lower case change (issue #236). windows-answers.py makes a
 * folder for every case first, because a program cannot make Linux links:
 *   home     the real files: file.txt, full\in.txt, full\deep\d.txt and the folder "empty"
 *   app      own.txt, and links to file.txt, "full" and "empty"; also file.txt and "full" in the folder "sub"
 */
#include <stdio.h>
#include <windows.h>
/* these need windows.h */
#include <shellapi.h>
#include <winioctl.h>

#define SYMLINK_NAME_OFFSET 20 /* PathBuffer in the data of a symbolic link */

static WCHAR top[MAX_PATH];

static WCHAR *path(const WCHAR *name)
{
    static WCHAR names[4][MAX_PATH + 2];
    static int next;
    WCHAR *full = names[next++ % 4];

    /* SHFileOperationW wants two zeros at the end */
    memset(full, 0, sizeof(names[0]));
    swprintf(full, MAX_PATH, L"%ls\\%ls", top, name);
    return full;
}

/* add what is in a folder to the text: a backslash marks folders, @ links to folders */
static void list(const WCHAR *folder, WCHAR *text)
{
    WCHAR search[MAX_PATH], inside[MAX_PATH];
    WIN32_FIND_DATAW data;
    HANDLE find;

    swprintf(search, MAX_PATH, L"%ls\\*", path(folder));
    find = FindFirstFileW(search, &data);
    if (find == INVALID_HANDLE_VALUE) return;
    do
    {
        if (!lstrcmpW(data.cFileName, L".") || !lstrcmpW(data.cFileName, L"..")) continue;
        swprintf(inside, MAX_PATH, L"%ls\\%ls", folder, data.cFileName);
        lstrcatW(lstrcatW(text, L" "), wcschr(inside, L'\\') + 1);
        if (!(data.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY)) continue;
        if (data.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT)
            lstrcatW(text, data.dwReserved0 == IO_REPARSE_TAG_SYMLINK ? L"@" : L"@?");
        else
        {
            lstrcatW(text, L"\\");
            list(inside, text);
        }
    } while (FindNextFileW(find, &data));
    FindClose(find);
}

/* tell which of the real files are lost, and what is in the folder of the app */
static void tell(void)
{
    static const WCHAR *const real[] = {L"empty", L"file.txt", L"full", L"full\\in.txt", L"full\\deep",
                                        L"full\\deep\\d.txt"};
    static const WCHAR *const folders[] = {L"app", L"new"};
    WCHAR text[4096] = L"home\\";
    int i;

    for (i = 0; i < (int)ARRAYSIZE(real); i++)
    {
        lstrcpyW(text + 5, real[i]);
        if (GetFileAttributesW(path(text)) == INVALID_FILE_ATTRIBUTES) printf(" lost %ls;", real[i]);
    }
    for (i = 0; i < (int)ARRAYSIZE(folders); i++)
    {
        DWORD attributes = GetFileAttributesW(path(folders[i]));

        if (attributes == INVALID_FILE_ATTRIBUTES) continue;
        text[0] = 0;
        if (attributes & FILE_ATTRIBUTE_REPARSE_POINT) lstrcpyW(text, L" a link");
        else list(folders[i], text);
        printf(" %ls:%ls;", folders[i], text);
    }
    printf("\n");
    fflush(stdout);
}

static void run(const WCHAR *command)
{
    STARTUPINFOW info = {.cb = sizeof(info)};
    PROCESS_INFORMATION process;
    WCHAR line[2 * MAX_PATH];

    lstrcpyW(line, command);
    if (!CreateProcessW(NULL, line, NULL, NULL, FALSE, CREATE_NO_WINDOW, NULL, top, &info, &process))
    {
        printf(" (does not start)");
        return;
    }
    WaitForSingleObject(process.hProcess, 15000);
    CloseHandle(process.hProcess);
    CloseHandle(process.hThread);
}

static void shell(UINT what, const WCHAR *from, const WCHAR *to)
{
    SHFILEOPSTRUCTW operation = {.wFunc = what, .pFrom = path(from), .pTo = to ? path(to) : NULL, .fFlags = FOF_NO_UI};

    if (SHFileOperationW(&operation)) printf(" (failed)");
}

static void script(void)
{
    static const char text[] = "CreateObject(\"Scripting.FileSystemObject\").DeleteFolder \"app\", True\r\n";
    WCHAR line[2 * MAX_PATH];
    DWORD written;
    HANDLE file = CreateFileW(path(L"delete.vbs"), GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);

    if (file == INVALID_HANDLE_VALUE) return;
    WriteFile(file, text, sizeof(text) - 1, &written, NULL);
    CloseHandle(file);
    swprintf(line, 2 * MAX_PATH, L"cscript.exe //nologo \"%ls\"", path(L"delete.vbs"));
    run(line);
    DeleteFileW(path(L"delete.vbs"));
}

static void node(void)
{
    typedef HRESULT(WINAPI * delete_node)(const WCHAR *, DWORD);
    HMODULE module = LoadLibraryW(L"advpack.dll");
    delete_node function = (delete_node)(void *)GetProcAddress(module, "DelNodeW");

    if (!function || function(path(L"app"), 0)) printf(" (failed)");
}

static HANDLE open_link(const WCHAR *name, DWORD access, DWORD flags)
{
    return CreateFileW(path(name), access, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE, NULL, OPEN_EXISTING,
                       flags | FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, NULL);
}

/* what the runtimes of Rust, C++ and others look at before they go into a folder */
static void look(void)
{
    static LONGLONG buffer[2048];
    FILE_ID_BOTH_DIR_INFO *info = (void *)buffer;
    const BYTE *data = (const BYTE *)buffer;
    FILE_ATTRIBUTE_TAG_INFO tag;
    HANDLE file = open_link(L"app\\full", FILE_LIST_DIRECTORY | SYNCHRONIZE, 0);
    DWORD size;

    if (file == INVALID_HANDLE_VALUE) return;
    if (GetFileInformationByHandleEx(file, FileAttributeTagInfo, &tag, sizeof(tag)))
        printf(" %lx, link %lx, entries:", tag.FileAttributes, tag.ReparseTag);
    if (GetFileInformationByHandleEx(file, FileIdBothDirectoryInfo, buffer, sizeof(buffer)))
        for (;;)
        {
            printf(" %.*ls", (int)(info->FileNameLength / sizeof(WCHAR)), info->FileName);
            if (!info->NextEntryOffset) break;
            info = (void *)((BYTE *)info + info->NextEntryOffset);
        }
    if (DeviceIoControl(file, FSCTL_GET_REPARSE_POINT, NULL, 0, buffer, sizeof(buffer), &size, NULL))
    {
        /* the offset and length of the name that is shown come after the ones of the name that is used */
        WCHAR name[MAX_PATH] = {0};
        USHORT offset = *(const USHORT *)(data + 12), length = *(const USHORT *)(data + 14);

        memcpy(name, data + SYMLINK_NAME_OFFSET + offset, min(length, sizeof(name) - sizeof(WCHAR)));
        printf(", leads there: %d;", !lstrcmpiW(name, path(L"home\\full")));
    }
    CloseHandle(file);
}

static void close_deletes(const WCHAR *name)
{
    HANDLE file = open_link(name, DELETE, FILE_FLAG_DELETE_ON_CLOSE);

    if (file == INVALID_HANDLE_VALUE) printf(" (failed)");
    else CloseHandle(file);
}

static void new_file(void)
{
    HANDLE file = CreateFileW(path(L"app\\file.txt"), GENERIC_WRITE, FILE_SHARE_READ, NULL, CREATE_ALWAYS,
                              FILE_FLAG_OPEN_REPARSE_POINT, NULL);
    WIN32_FILE_ATTRIBUTE_DATA real;
    DWORD written;

    if (file == INVALID_HANDLE_VALUE) return;
    WriteFile(file, "longer than before", 18, &written, NULL);
    CloseHandle(file);
    if (GetFileAttributesExW(path(L"home\\file.txt"), GetFileExInfoStandard, &real))
        printf(" size of the real file: %lu;", real.nFileSizeLow);
}

static void move(const WCHAR *from, const WCHAR *to)
{
    if (!MoveFileExW(path(from), path(to), MOVEFILE_REPLACE_EXISTING)) printf(" (error %lu)", GetLastError());
}

int main(void)
{
    static const char *const names[] = {
        "rmdir /s", "del /s", "shell deletes", "shell deletes link", "script", "DelNode", "RemoveDirectory",
        "DeleteFile", "closing deletes folder link", "closing deletes file link", "look", "shell moves",
        "shell moves link", "move folder link", "move file link", "move over file", "move over link to the same",
        "file over link", "new file", "case of file", "case of folder", "case of link", "case of replaced file"};
    WCHAR program[MAX_PATH], *end;
    int number;

    GetModuleFileNameW(NULL, program, MAX_PATH);
    if ((end = wcsrchr(program, L'.'))) *end = 0;
    for (number = 0; number < (int)ARRAYSIZE(names); number++)
    {
        swprintf(top, MAX_PATH, L"%ls\\%d", program, number);
        if (GetFileAttributesW(top) == INVALID_FILE_ATTRIBUTES) return 1;
        printf("%s:", names[number]);
        fflush(stdout);
        switch (number)
        {
        case 0: run(L"cmd.exe /c rmdir /s /q app"); break;
        case 1: run(L"cmd.exe /c del /s /q app\\*.*"); break;
        case 2: shell(FO_DELETE, L"app", NULL); break;
        case 3: shell(FO_DELETE, L"app\\full", NULL); break;
        case 4: script(); break;
        case 5: node(); break;
        case 6: if (!RemoveDirectoryW(path(L"app\\full"))) printf(" (failed)"); break;
        case 7: if (!DeleteFileW(path(L"app\\file.txt"))) printf(" (failed)"); break;
        case 8: close_deletes(L"app\\full"); break;
        case 9: close_deletes(L"app\\file.txt"); break;
        case 10: look(); break;
        case 11: shell(FO_MOVE, L"app", L"new"); break;
        case 12: shell(FO_MOVE, L"app\\full", L"new"); break;
        case 13: move(L"app\\full", L"app\\new"); break;
        case 14: move(L"app\\file.txt", L"app\\new.txt"); break;
        case 15: move(L"app\\full", L"app\\own.txt"); break;
        case 16: move(L"app\\sub\\file.txt", L"app\\file.txt"); break;
        case 17: DeleteFileW(path(L"app\\sub\\file.txt")); move(L"home\\file.txt", L"app\\file.txt"); break;
        case 18: new_file(); break;
        case 19: move(L"app\\own.txt", L"app\\OWN.txt"); break;
        case 20: move(L"app\\sub", L"app\\Sub"); break;
        case 21: move(L"app\\full", L"app\\FULL"); break;
        case 22:
            CopyFileW(path(L"app\\own.txt"), path(L"app\\old.txt"), TRUE);
            move(L"app\\own.txt", L"app\\Old.txt");
            break;
        }
        tell();
    }
    return 0;
}
