/* What each style shows for a character that it doesn't have, one pixel per font unit: family|weight|italic|advance x y width height (y is the upper edge; no size: nothing is drawn). Input: "family|weight|italic|em" lines. */
#include <windows.h>
#include <stdio.h>
#include <stdlib.h>
int main(void)
{
    static const MAT2 same = {{0, 1}, {0, 0}, {0, 0}, {0, 1}};
    static char line[512];
    HDC dc = CreateCompatibleDC(0);
    while (fgets(line, sizeof line, stdin)) {
        char *f = strtok(line, "|"), *w = strtok(0, "|"), *i = strtok(0, "|"), *e = strtok(0, "|\r\n");
        WCHAR name[64], got[64];
        GLYPHMETRICS g = {0};
        if (!e) continue;
        MultiByteToWideChar(CP_UTF8, 0, f, -1, name, 64);
        HFONT h = CreateFontW(-atoi(e), 0, 0, 0, atoi(w), atoi(i), 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0, name), old = SelectObject(dc, h);
        GetTextFaceW(dc, 64, got);
        DWORD size = GetGlyphOutlineW(dc, 0, GGO_NATIVE | GGO_GLYPH_INDEX | GGO_UNHINTED, &g, 0, NULL, &same);
        if (lstrcmpiW(name, got) || size == GDI_ERROR) fprintf(stderr, "%s %s %s: not there\n", f, w, i);
        else if (!size) printf("%s|%s|%s|%d 0 0 0 0\n", f, w, i, g.gmCellIncX);
        else printf("%s|%s|%s|%d %ld %ld %u %u\n", f, w, i, g.gmCellIncX, g.gmptGlyphOrigin.x, g.gmptGlyphOrigin.y, g.gmBlackBoxX, g.gmBlackBoxY);
        SelectObject(dc, old); DeleteObject(h);
    }
    return 0;
}
