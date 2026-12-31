/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Tells what Windows answers about the standard input and standard error streams (issue #187). Used by unix-pipes.py.
 */
#include <stdio.h>
#include <windows.h>
#include <winternl.h>

#define FilePipeLocalInformation ((FILE_INFORMATION_CLASS)24)

/* The mingw headers do not have it. */
struct pipe_information {
    ULONG type, configuration, instances_max, instances, in_size, unread, out_size, room, state, end;
};

typedef NTSTATUS(NTAPI *query_file)(HANDLE, IO_STATUS_BLOCK *, void *, ULONG, FILE_INFORMATION_CLASS);

static void tell_result(const char *name, BOOL ok)
{
    printf(" %s=%lu", name, ok ? 0 : GetLastError());
}

static void tell(query_file query, const char *name, HANDLE stream)
{
    DWORD mode = PIPE_READMODE_BYTE | PIPE_WAIT, state, flags;
    struct pipe_information info;
    IO_STATUS_BLOCK io;

    printf("%s type=%lu", name, GetFileType(stream));
    tell_result("set", SetNamedPipeHandleState(stream, &mode, NULL, NULL));
    tell_result("info", GetNamedPipeInfo(stream, &flags, NULL, NULL, NULL));
    tell_result("mode", GetNamedPipeHandleStateA(stream, &state, NULL, NULL, NULL, NULL, 0));
    if (!query(stream, &io, &info, sizeof(info), FilePipeLocalInformation))
        printf(" configuration=%lu instances=%lu/%lu unread=%lu waiting=%lu state=%lu end=%lu", info.configuration,
               info.instances, info.instances_max, info.unread, info.out_size - info.room, info.state, info.end);
    printf("\n");
}

int main(void)
{
    query_file query = (query_file)(void *)GetProcAddress(GetModuleHandleA("ntdll"), "NtQueryInformationFile");

    tell(query, "input", GetStdHandle(STD_INPUT_HANDLE));
    tell(query, "error", GetStdHandle(STD_ERROR_HANDLE));
    return 0;
}
