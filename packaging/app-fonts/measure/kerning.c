/* Kerning pairs of each style, as GetKerningPairs reports them at one pixel per font unit. Input: "family|weight|italic|em" lines. */
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
int main(void)
{
    static char line[512];
    HDC dc = CreateCompatibleDC(0);
    while (fgets(line, sizeof line, stdin)) {
        char *f = strtok(line, "|"), *w = strtok(0, "|"), *i = strtok(0, "|"), *e = strtok(0, "|\r\n");
        WCHAR name[64], got[64];
        if (!e) continue;
        MultiByteToWideChar(CP_UTF8, 0, f, -1, name, 64);
        HFONT h = CreateFontW(-atoi(e), 0, 0, 0, atoi(w), atoi(i), 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0, name), old = SelectObject(dc, h);
        GetTextFaceW(dc, 64, got);
        DWORD n = GetKerningPairsW(dc, 0, NULL);
        KERNINGPAIR *k = malloc((n + 1) * sizeof *k);
        n = n ? GetKerningPairsW(dc, n, k) : 0;
        printf("%s|%s|%s|%d|%lu|", f, w, i, !lstrcmpiW(name, got), n);
        for (DWORD j = 0; j < n; j++) if (k[j].iKernAmount) printf("%x,%x,%d ", k[j].wFirst, k[j].wSecond, k[j].iKernAmount);
        putchar('\n');
        free(k); SelectObject(dc, old); DeleteObject(h);
    }
    return 0;
}
