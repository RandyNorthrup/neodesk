/* SPDX-License-Identifier: MIT
 * Copyright (c) 2026 Randy Northrup
 *
 * Measures text in several threads at the same time, which must not crash (issue #208). Used by windows-answers.py.
 */
#include <stdio.h>
#include <windows.h>
#include <usp10.h>

#define THREADS 4
#define TEXTS 3000

static DWORD WINAPI measure(void *arg)
{
    static const WCHAR text[] = L"Open the file";
    HDC dc = CreateCompatibleDC(NULL);
    DWORD measured = 0;
    int i;

    (void)arg;
    for (i = 0; i < TEXTS; i++)
    {
        HFONT font = CreateFontW(-10 - i % 30, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0, L"Arial");
        HGDIOBJ old = SelectObject(dc, font);
        SCRIPT_STRING_ANALYSIS analysis;

        if (SUCCEEDED(ScriptStringAnalyse(dc, text, ARRAYSIZE(text) - 1, 40, -1, SSA_GLYPHS | SSA_FALLBACK, 0, NULL,
                                          NULL, NULL, NULL, NULL, &analysis)))
        {
            measured++;
            ScriptStringFree(&analysis);
        }
        SelectObject(dc, old);
        DeleteObject(font);
    }
    DeleteDC(dc);
    return measured;
}

int main(void)
{
    HANDLE threads[THREADS];
    int i;

    for (i = 0; i < THREADS; i++) threads[i] = CreateThread(NULL, 0, measure, NULL, 0, NULL);
    WaitForMultipleObjects(THREADS, threads, TRUE, INFINITE);
    for (i = 0; i < THREADS; i++)
    {
        DWORD measured = 0;

        GetExitCodeThread(threads[i], &measured);
        printf("thread %d: %lu of %d texts\n", i, measured, TEXTS);
    }
    return 0;
}
