/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Crashes. The program has to end by itself, without a question (issue #189). Used by windows-answers.py.
 */
#include <stdio.h>
#include <windows.h>

int main(void)
{
    /* Wine only asks when user32 is there to show the question. */
    printf("before the crash, desktop window: %d\n", GetDesktopWindow() != NULL);
    fflush(stdout);
    *(volatile int *)16 = 1;
    printf("after the crash\n");
    return 0;
}
