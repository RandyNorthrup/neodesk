/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Tells what a command line program learns about its standard handles (issue #202). Used by windows-answers.py.
 */
#include <stdio.h>
#include <windows.h>

static void tell(const char *who)
{
    STARTUPINFOW info = {.cb = sizeof(info)};
    BOOL given, same;

    GetStartupInfoW(&info);
    given = (info.dwFlags & STARTF_USESTDHANDLES) != 0;
    same = info.hStdInput == GetStdHandle(STD_INPUT_HANDLE) && info.hStdOutput == GetStdHandle(STD_OUTPUT_HANDLE) &&
           info.hStdError == GetStdHandle(STD_ERROR_HANDLE);
    printf("%s: standard handles were given: %d, they are the same: %d\n", who, given, !given || same);
    fflush(stdout);
}

int main(int argc, char **argv)
{
    STARTUPINFOW info = {.cb = sizeof(info)};
    PROCESS_INFORMATION process;
    WCHAR line[MAX_PATH + 16];

    (void)argv;
    if (argc > 1)
    {
        tell("child without own handles");
        return 0;
    }
    tell("program");
    line[0] = '"';
    GetModuleFileNameW(NULL, line + 1, MAX_PATH);
    lstrcatW(line, L"\" child");
    if (!CreateProcessW(NULL, line, NULL, NULL, TRUE, 0, NULL, NULL, &info, &process)) return 1;
    WaitForSingleObject(process.hProcess, 20000);
    return 0;
}
