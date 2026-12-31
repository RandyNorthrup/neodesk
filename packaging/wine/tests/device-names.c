/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Opens this program by the name of its device (\Device\HarddiskVolume1\...), also when there is another drive whose
 * device name only starts the same, such as \Device\HarddiskVolume10. Then asks for every shorter part of that name
 * while the rest still follows in memory, as programs do that go up from folder to folder.
 */
#include <stdio.h>
#include <windows.h>
/* this needs windows.h */
#include <winternl.h>

typedef NTSTATUS(WINAPI *query_attributes)(const OBJECT_ATTRIBUTES *, void *);

static query_attributes query;

static NTSTATUS ask(WCHAR *name, int length)
{
    LONGLONG info[5]; /* FILE_BASIC_INFORMATION */
    UNICODE_STRING string = {(USHORT)(length * sizeof(WCHAR)), (USHORT)(length * sizeof(WCHAR)), name};
    OBJECT_ATTRIBUTES attributes;

    InitializeObjectAttributes(&attributes, &string, OBJ_CASE_INSENSITIVE, NULL, NULL);
    return query(&attributes, info);
}

int main(void)
{
    WCHAR program[MAX_PATH], drive[3] = {0}, other[] = L"A:";
    WCHAR device[MAX_PATH], longer[MAX_PATH + 1], name[2 * MAX_PATH];
    int length, found = 0;

    setvbuf(stdout, NULL, _IONBF, 0);
    query = (query_attributes)(void *)GetProcAddress(GetModuleHandleW(L"ntdll.dll"), "NtQueryAttributesFile");
    GetModuleFileNameW(NULL, program, MAX_PATH);
    memcpy(drive, program, 2 * sizeof(WCHAR));
    if (!query || !QueryDosDeviceW(drive, device, MAX_PATH)) return 1;
    swprintf(name, ARRAYSIZE(name), L"%ls%ls", device, program + 2);
    printf("by device name: %#lx\n", ask(name, lstrlenW(name)));

    /* a drive letter that is looked at before this one */
    while (GetLogicalDrives() & (1 << (other[0] - L'A'))) other[0]++;
    swprintf(longer, ARRAYSIZE(longer), L"%ls0", device);
    if (!DefineDosDeviceW(DDD_RAW_TARGET_PATH | DDD_NO_BROADCAST_SYSTEM, other, longer)) return 1;
    printf("with a similar device: %#lx\n", ask(name, lstrlenW(name)));
    DefineDosDeviceW(DDD_RAW_TARGET_PATH | DDD_REMOVE_DEFINITION | DDD_EXACT_MATCH_ON_REMOVE | DDD_NO_BROADCAST_SYSTEM,
                     other, longer);

    for (length = lstrlenW(name) - 1; length > 0; length--) found += !ask(name, length);
    printf("parts of the name: %s\n", found ? "answered" : "none is there");
    return 0;
}
