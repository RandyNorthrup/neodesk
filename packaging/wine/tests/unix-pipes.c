/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Writes down what Windows answers about the standard error stream (issue #187). Used by unix-pipes.sh.
 */
#include <stdio.h>
#include <windows.h>

static void write_result(FILE *out, const char *name, BOOL ok)
{
    fprintf(out, " %s=%lu", name, ok ? 0 : GetLastError());
}

int main(int argc, char **argv)
{
    HANDLE stream = GetStdHandle(STD_ERROR_HANDLE);
    DWORD mode = PIPE_READMODE_BYTE | PIPE_WAIT, state, flags;
    FILE *out;

    if (argc != 2 || !(out = fopen(argv[1], "w"))) return 1;
    fprintf(out, "type=%lu", GetFileType(stream));
    write_result(out, "set", SetNamedPipeHandleState(stream, &mode, NULL, NULL));
    write_result(out, "info", GetNamedPipeInfo(stream, &flags, NULL, NULL, NULL));
    write_result(out, "state", GetNamedPipeHandleStateA(stream, &state, NULL, NULL, NULL, NULL, 0));
    fprintf(out, "\n");
    return fclose(out) != 0;
}
