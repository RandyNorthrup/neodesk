/* SPDX-License-Identifier: MIT */
/* Copyright (c) 2026 Randy Northrup */

/*
 * Gives files every combination of Read-only (1), Hidden (2), and System (4) in all the ways an app can do that, and
 * prints which ones the files have afterwards.
 *
 * Wine keeps Hidden and System in an extended attribute, and Linux does not let anyone change those of a file without
 * write permission, which is what Read-only is.
 */

#include <stdio.h>
#include <wchar.h>
#include <windows.h>
#include <winternl.h>

#define COMBINATIONS 8

static WCHAR name[MAX_PATH], copy[MAX_PATH];

static void new_file(const WCHAR *path, DWORD attributes)
{
    HANDLE file;

    SetFileAttributesW(path, FILE_ATTRIBUTE_NORMAL);
    DeleteFileW(path);
    file = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_NEW, attributes ? attributes : FILE_ATTRIBUTE_NORMAL, NULL);
    if (file == INVALID_HANDLE_VALUE)
        printf(" (no file: %lu)", GetLastError());
    CloseHandle(file);
}

static void show(const WCHAR *path, BOOL done)
{
    if (done)
        printf(" %lu", GetFileAttributesW(path) & (COMBINATIONS - 1));
    else
        printf(" (error %lu)", GetLastError());
}

static BOOL set(const WCHAR *path, DWORD attributes)
{
    return SetFileAttributesW(path, attributes ? attributes : FILE_ATTRIBUTE_NORMAL);
}

static BOOL supersede(const WCHAR *path, DWORD attributes)
{
    OBJECT_ATTRIBUTES object;
    UNICODE_STRING string;
    IO_STATUS_BLOCK io;
    WCHAR full[MAX_PATH + 4] = L"\\??\\";
    NTSTATUS status;
    HANDLE file;

    GetFullPathNameW(path, MAX_PATH, full + 4, NULL);
    RtlInitUnicodeString(&string, full);
    InitializeObjectAttributes(&object, &string, OBJ_CASE_INSENSITIVE, NULL, NULL);
    status = NtCreateFile(&file, GENERIC_READ, &object, &io, NULL, attributes, 0, FILE_SUPERSEDE, 0, NULL, 0);
    if (!status)
        CloseHandle(file);
    SetLastError(RtlNtStatusToDosError(status));
    return !status;
}

int main(void)
{
    setvbuf(stdout, NULL, _IONBF, 0);
    swprintf(name, MAX_PATH, L"attributes-%lu.txt", GetCurrentProcessId());
    swprintf(copy, MAX_PATH, L"attributes-%lu copy.txt", GetCurrentProcessId());

    printf("create:");
    for (DWORD to = 0; to < COMBINATIONS; to++) {
        new_file(name, to);
        show(name, TRUE);
    }
    for (DWORD from = 0; from < COMBINATIONS; from++) {
        printf("\nchange %lu:", from);
        for (DWORD to = 0; to < COMBINATIONS; to++) {
            new_file(name, 0);
            show(name, set(name, from) && set(name, to));
        }
    }
    printf("\nchange the time:");
    for (DWORD to = 0; to < COMBINATIONS; to++) {
        const FILETIME time = {0, 0x01d90000};
        HANDLE file;
        BOOL done;

        new_file(name, to);
        file = CreateFileW(name, FILE_WRITE_ATTRIBUTES, 0, NULL, OPEN_EXISTING, 0, NULL);
        done = SetFileTime(file, NULL, NULL, &time);
        CloseHandle(file);
        show(name, done);
    }
    printf("\ncopy:");
    for (DWORD to = 0; to < COMBINATIONS; to++) {
        new_file(name, to);
        set(copy, 0);
        DeleteFileW(copy);
        show(copy, CopyFileW(name, copy, TRUE));
    }
    printf("\ncopy over a file:");
    for (DWORD to = 0; to < COMBINATIONS; to++) {
        new_file(name, to);
        new_file(copy, 0);
        show(copy, CopyFileW(name, copy, FALSE));
    }
    printf("\noverwrite:");
    for (DWORD to = 0; to < COMBINATIONS; to++) {
        HANDLE file;

        new_file(name, 0);
        file = CreateFileW(name, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, to ? to : FILE_ATTRIBUTE_NORMAL, NULL);
        show(name, file != INVALID_HANDLE_VALUE);
        CloseHandle(file);
    }
    printf("\nreplace a read-only file:");
    for (DWORD to = 0; to < COMBINATIONS; to++) {
        new_file(name, FILE_ATTRIBUTE_READONLY);
        show(name, supersede(name, to));
    }
    printf("\n");

    set(name, 0);
    DeleteFileW(name);
    set(copy, 0);
    DeleteFileW(copy);
    return 0;
}
