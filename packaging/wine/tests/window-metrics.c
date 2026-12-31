/* SPDX-License-Identifier: MIT */
/* Copyright (c) 2026 Randy Northrup */
/*
 * Asks for the fonts and sizes of window parts before anything else (issue #396), and tells how the frame of a window
 * is split into the border and the padded border (issue #148). Windows answers programs that are marked for a version
 * before Vista in another way, so windows-answers.py builds this twice.
 */
#define _WIN32_WINNT 0x0A00
#include <windows.h>

#include <stdio.h>

#define OLD_SIZE ((UINT)FIELD_OFFSET(NONCLIENTMETRICSW, iPaddedBorderWidth))
#define UNTOUCHED 0x5a5a5a5a

static void show(const char *name, UINT size, UINT dpi)
{
    NONCLIENTMETRICSW metrics;
    BOOL done;

    memset(&metrics, 0x5a, sizeof(metrics));
    metrics.cbSize = size;
    done = dpi ? SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS, size, &metrics, 0, dpi)
               : SystemParametersInfoW(SPI_GETNONCLIENTMETRICS, size, &metrics, 0);
    printf("%s: ", name);
    if (!done)
    {
        printf("refused\n");
        return;
    }
    printf("border %d, padded border ", metrics.iBorderWidth);
    if (metrics.iPaddedBorderWidth == UNTOUCHED)
        printf("not touched");
    else
        printf("%d", metrics.iPaddedBorderWidth);
    printf(", fonts have names: %d\n", metrics.lfCaptionFont.lfFaceName[0] && metrics.lfSmCaptionFont.lfFaceName[0]
                                           && metrics.lfMenuFont.lfFaceName[0] && metrics.lfStatusFont.lfFaceName[0]
                                           && metrics.lfMessageFont.lfFaceName[0]);
}

int main(void)
{
    /* This has to stay the first call into user32. */
    show("first call", sizeof(NONCLIENTMETRICSW), 0);
    show("without the padded border", OLD_SIZE, 0);
    show("a wrong size", sizeof(NONCLIENTMETRICSW) + 4, 0);
    show("for 96 DPI", sizeof(NONCLIENTMETRICSW), 96);
    show("for 192 DPI", sizeof(NONCLIENTMETRICSW), 192);
    show("for 96 DPI without the padded border", OLD_SIZE, 96);
    printf("frame %d, padded border %d\n", GetSystemMetrics(SM_CXFRAME), GetSystemMetrics(SM_CXPADDEDBORDER));
    printf("for 192 DPI: frame %d, padded border %d\n", GetSystemMetricsForDpi(SM_CXFRAME, 192),
           GetSystemMetricsForDpi(SM_CXPADDEDBORDER, 192));
    return 0;
}
